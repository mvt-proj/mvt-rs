use bytes::Bytes;
use sqlx::PgPool;
use std::time::{Duration, Instant};
use tracing::warn;

use crate::services::tiles::cluster_grid::{ClusterGrid, WORLD, clustering_active};
use crate::services::utils::{convert_fields, field_list, quote_field, validate_filter};
use crate::{
    config::consts::*,
    error::{AppError, AppResult},
    filters::and_clauses,
    get_cache_wrapper, get_plugin_registry, get_tile_timeout_secs,
    models::catalog::Layer,
    monitor::{
        layer_stats::layer_stats, record_cache_hit, record_cache_miss, record_request,
        record_tile_latency,
    },
    plugins::PluginContext,
};

/// Tiles that take longer than this to generate are logged.
const SLOW_TILE: Duration = Duration::from_secs(1);

pub enum Via {
    Database,
    Cache,
}

/// Tile address. Named fields keep callers from swapping the three `u32`s.
#[derive(Debug, Clone, Copy)]
pub struct TileCoord {
    pub z: u32,
    pub x: u32,
    pub y: u32,
}

/// Who is asking for the tile, as exposed to Lua plugin filters.
#[derive(Debug, Clone)]
pub struct TileRequester {
    pub user: Option<String>,
    pub groups: Option<Vec<String>>,
}

pub fn build_sql_template(sql_mode: &str) -> &'static str {
    match sql_mode {
        "CTE" => {
            r#"
            WITH mvtgeom AS (
                SELECT
                    {fields},
                    ST_AsMVTGeom(
                        {mvt_geom},
                        ST_TileEnvelope($1, $2, $3),
                        $4, $5, $6
                    ) AS geom
                FROM "{schema}"."{table}"
                WHERE {geom} && ST_Transform(ST_TileEnvelope($1, $2, $3), $7)
                    AND {geom} IS NOT NULL
                    {query_placeholder}
                {limit_placeholder}
            )
            SELECT ST_AsMVT(mvtgeom.*, $8, $4, 'geom') AS tile FROM mvtgeom;
        "#
        }
        _ => {
            r#"
            SELECT ST_AsMVT(tile, $8, $4, 'geom') FROM (
                SELECT
                    {fields},
                    ST_AsMVTGeom(
                        {mvt_geom},
                        ST_TileEnvelope($1, $2, $3),
                        $4, $5, $6
                    ) AS geom
                FROM "{schema}"."{table}"
                WHERE {geom} && ST_Transform(ST_TileEnvelope($1, $2, $3), $7)
                    AND {geom} IS NOT NULL
                    {query_placeholder}
                {limit_placeholder}
            ) as tile;
        "#
        }
    }
}

/// Point on which a `_labels` MVT layer can anchor a symbol, so a feature
/// that spans several tiles only gets one label instead of one per fragment.
/// `None` for "points" geometries, where a label sub-layer wouldn't add anything.
fn label_geometry_expr(geometry: &str, geom: &str) -> Option<String> {
    match geometry {
        "polygons" | "lines" => Some(format!("ST_PointOnSurface({geom})")),
        _ => None,
    }
}

/// Geometry expression fed into `ST_AsMVTGeom`. Below `zoom_simplify` (and
/// only when it's enabled, i.e. > 0), wraps the transformed geometry in
/// `ST_SimplifyPreserveTopology` using `simplify_tolerance` (meters).
/// `ST_MakeValid` guards against `ST_SimplifyPreserveTopology` raising on
/// self-intersecting/invalid source geometry (common in dissolved unions
/// and OSM imports — exactly the data this feature targets). A non-finite
/// or negative tolerance (bad admin input, never user/request input) falls
/// back to `DEFAULT_SIMPLIFY_TOLERANCE` instead of reaching Postgres, where
/// it would error (non-finite: invalid numeric literal; negative:
/// `ST_SimplifyPreserveTopology` raises `IllegalArgumentException`).
fn mvt_geom_expr(geom: &str, z: u32, zoom_simplify: u32, simplify_tolerance: f64) -> String {
    if zoom_simplify > 0 && z < zoom_simplify {
        let tolerance = if simplify_tolerance.is_finite() && simplify_tolerance >= 0.0 {
            simplify_tolerance
        } else {
            DEFAULT_SIMPLIFY_TOLERANCE
        };
        format!(
            "ST_SimplifyPreserveTopology(ST_MakeValid(ST_Transform({geom}, 3857)), {tolerance})"
        )
    } else {
        format!("ST_Transform({geom}, 3857)")
    }
}

/// Fills the SQL template's placeholders. Kept separate from `run_layer_query`
/// so the real call shape (argument order, real `mvt_geom_expr()` output)
/// is directly unit-testable without a database connection.
#[allow(clippy::too_many_arguments)]
fn render_sql(
    sql_template: &str,
    fields: &str,
    schema: &str,
    table: &str,
    geom_expr: &str,
    mvt_geom_expr: &str,
    query_placeholder: Option<&str>,
    limit_clause: &str,
) -> String {
    sql_template
        .replace("{fields}", fields)
        .replace("{schema}", schema)
        .replace("{table}", table)
        .replace("{geom}", geom_expr)
        .replace("{mvt_geom}", mvt_geom_expr)
        .replace("{query_placeholder}", query_placeholder.unwrap_or(""))
        .replace("{limit_placeholder}", limit_clause)
}

/// Clustered tile SQL (see `docs/superpowers/specs/2026-12-12-point-clustering-design.md`).
///
/// One scan of the buffer-expanded, cell-aligned envelope keys every point
/// into a tile-aligned grid cell; cells with fewer than `min_points` emit
/// their points unchanged, the rest emit one centroid with `point_count`.
/// `fields` are unquoted names (`field_list` output); a field literally named
/// `point_count` is dropped so the cluster count owns that attribute.
/// Uses only binds `$1`–`$8`; filter binds (`$9`+) arrive via
/// `query_placeholder`. Grid numbers are formatted with `{}` (shortest
/// round-trip repr) so tile edges stay exact. `OFFSET 0` fences the
/// `__mvt_src` subquery: otherwise the planner pulls it up and inlines
/// `ST_Transform` at each use of `__mvt_g`, transforming every row twice.
/// The read envelope is segmentized every `cell` meters before it is
/// transformed to the layer SRID: in projected SRIDs (UTM etc.) its straight
/// 3857 edges become curves, and a 4-corner polygon would under-cover them
/// and undercount the edge cells. The `BETWEEN` cell ranges stay the exact cut.
fn render_clustered_sql(
    fields: &[String],
    schema: &str,
    table: &str,
    geom: &str,
    query_placeholder: Option<&str>,
    grid: &ClusterGrid,
    min_points: u32,
) -> String {
    let quoted: Vec<String> = fields
        .iter()
        .filter(|f| !f.is_empty() && f.as_str() != "point_count")
        .map(|f| quote_field(f))
        .collect();
    let keyed_fields: String = quoted.iter().map(|f| format!("{f}, ")).collect();
    let single_fields: String = quoted.iter().map(|f| format!("k.{f}, ")).collect();
    let cluster_nulls = "NULL, ".repeat(quoted.len());
    let [xmin, ymin, xmax, ymax] = grid.envelope;
    let cell = grid.cell;
    let (cx0, cx1) = grid.cx_range;
    let (cy0, cy1) = grid.cy_range;
    let placeholder = query_placeholder.unwrap_or("");
    format!(
        r#"
            WITH keyed AS MATERIALIZED (
                SELECT *, ST_PointOnSurface(__mvt_g) AS __mvt_p
                FROM (
                    SELECT {keyed_fields}ST_Transform({geom}, 3857) AS __mvt_g
                    FROM "{schema}"."{table}"
                    WHERE {geom} && ST_Transform(ST_Segmentize(ST_MakeEnvelope({xmin}, {ymin}, {xmax}, {ymax}, 3857), {cell}), $7)
                        AND {geom} IS NOT NULL
                        {placeholder}
                    OFFSET 0
                ) AS __mvt_src
            ), keyed2 AS (
                SELECT *,
                    floor((ST_X(__mvt_p) + {WORLD}) / {cell})::bigint AS __mvt_cx,
                    floor((ST_Y(__mvt_p) + {WORLD}) / {cell})::bigint AS __mvt_cy
                FROM keyed
            ), cells AS (
                SELECT __mvt_cx, __mvt_cy, count(*) AS __mvt_n,
                    avg(ST_X(__mvt_p)) AS __mvt_mx, avg(ST_Y(__mvt_p)) AS __mvt_my
                FROM keyed2
                WHERE __mvt_cx BETWEEN {cx0} AND {cx1}
                    AND __mvt_cy BETWEEN {cy0} AND {cy1}
                GROUP BY __mvt_cx, __mvt_cy
            )
            SELECT ST_AsMVT(tile, $8, $4, 'geom') FROM (
                SELECT {single_fields}NULL::bigint AS point_count,
                    ST_AsMVTGeom(k.__mvt_g, ST_TileEnvelope($1, $2, $3), $4, $5, $6) AS geom
                FROM keyed2 k JOIN cells c USING (__mvt_cx, __mvt_cy)
                WHERE c.__mvt_n < {min_points}
                UNION ALL
                SELECT {cluster_nulls}__mvt_n,
                    ST_AsMVTGeom(
                        ST_SetSRID(ST_MakePoint(__mvt_mx, __mvt_my), 3857),
                        ST_TileEnvelope($1, $2, $3), $4, $5, $6
                    )
                FROM cells
                WHERE __mvt_n >= {min_points}
            ) AS tile;
        "#
    )
}

/// `(buffer, extent)` for zoom `z`: the `*_do_not_simplify` values apply
/// from `zoom_full_detail` on.
fn tile_buffer_extent(layer: &Layer, z: u32) -> (u32, u32) {
    if z >= layer.zoom_full_detail.unwrap_or(DEFAULT_ZOOM_FULL_DETAIL) {
        (
            layer.buffer_do_not_simplify.unwrap_or(DEFAULT_BUFFER),
            layer.extent_do_not_simplify.unwrap_or(DEFAULT_EXTENT),
        )
    } else {
        (
            layer.buffer.unwrap_or(DEFAULT_BUFFER),
            layer.extent.unwrap_or(DEFAULT_EXTENT),
        )
    }
}

/// SQL for the layer's main MVT sub-layer at z/x/y: the clustered query when
/// clustering is active (no `limit_clause`), otherwise the legacy
/// CTE/subquery template, unchanged.
fn select_sql(
    layer: &Layer,
    z: u32,
    x: u32,
    y: u32,
    query_placeholder: Option<&str>,
    limit_clause: &str,
) -> String {
    let geom = layer.geom.as_deref().unwrap_or("geom");
    if clustering_active(layer, z) {
        let (buffer, extent) = tile_buffer_extent(layer, z);
        let grid = ClusterGrid::new(z, x, y, layer.get_point_cluster_radius(), buffer, extent);
        return render_clustered_sql(
            &field_list(&layer.fields),
            &layer.schema,
            &layer.table_name,
            geom,
            query_placeholder,
            &grid,
            layer.get_point_cluster_min_points(),
        );
    }
    let main_mvt_geom = mvt_geom_expr(
        geom,
        z,
        layer.zoom_simplify.unwrap_or(DEFAULT_ZOOM_SIMPLIFY),
        layer
            .simplify_tolerance
            .unwrap_or(DEFAULT_SIMPLIFY_TOLERANCE),
    );
    render_sql(
        build_sql_template(layer.sql_mode.as_deref().unwrap_or("CTE")),
        &convert_fields(&layer.fields),
        &layer.schema,
        &layer.table_name,
        geom,
        &main_mvt_geom,
        query_placeholder,
        limit_clause,
    )
}

/// SQL for the `_labels` sub-layer, anchored on `label_expr`. The template
/// filters on `label_expr`, which no index covers, so this adds the same
/// check on the indexed `geom`: a point on a surface is always inside the
/// geometry's box, so it never drops a label.
fn render_label_sql(
    layer: &Layer,
    geom: &str,
    label_expr: &str,
    query_placeholder: Option<&str>,
    limit_clause: &str,
) -> String {
    let indexed_filter = format!(
        " AND {geom} && ST_Transform(ST_TileEnvelope($1, $2, $3), $7){}",
        query_placeholder.unwrap_or("")
    );
    render_sql(
        build_sql_template(layer.sql_mode.as_deref().unwrap_or("CTE")),
        &convert_fields(&layer.fields),
        &layer.schema,
        &layer.table_name,
        label_expr,
        &format!("ST_Transform({label_expr}, 3857)"),
        Some(&indexed_filter),
        limit_clause,
    )
}

/// Opens the transaction a tile query runs in. `SET LOCAL` keeps the limit
/// off the other users of the pool and works behind PgBouncer.
fn begin_with_timeout_sql(timeout_secs: u64) -> Option<String> {
    let millis = timeout_secs.saturating_mul(1000).min(i32::MAX as u64);
    (millis > 0).then(|| format!("BEGIN; SET LOCAL statement_timeout = {millis}"))
}

#[allow(clippy::too_many_arguments)]
async fn run_layer_query(
    pg_pool: &PgPool,
    sql_query: String,
    x: u32,
    y: u32,
    z: u32,
    extent: u32,
    buffer: u32,
    clip_geom: bool,
    srid: u32,
    mvt_layer_name: &str,
    where_clause: &str,
    bindings: &[String],
) -> AppResult<Vec<u8>> {
    let mut query_builder = sqlx::query_as::<_, (Option<Vec<u8>>,)>(sqlx::AssertSqlSafe(sql_query))
        .bind(z as i32)
        .bind(x as i32)
        .bind(y as i32)
        .bind(extent as i32)
        .bind(buffer as i32)
        .bind(clip_geom)
        .bind(srid as i32)
        .bind(mvt_layer_name.to_string());

    if !where_clause.is_empty() {
        for binding in bindings {
            if let Ok(num) = binding.parse::<i64>() {
                query_builder = query_builder.bind(num);
            } else if let Ok(num) = binding.parse::<f64>() {
                query_builder = query_builder.bind(num);
            } else {
                query_builder = query_builder.bind(binding.clone());
            }
        }
    }

    let rec = match begin_with_timeout_sql(get_tile_timeout_secs()) {
        Some(begin) => {
            let mut tx = pg_pool.begin_with(sqlx::AssertSqlSafe(begin)).await?;
            let rec = query_builder.fetch_one(&mut *tx).await?;
            tx.commit().await?;
            rec
        }
        None => query_builder.fetch_one(pg_pool).await?,
    };
    Ok(rec.0.unwrap_or_default())
}

pub async fn query_database(
    pg_pool: PgPool,
    layer_conf: Layer,
    x: u32,
    y: u32,
    z: u32,
    where_clause: String,
    bindings: Vec<String>,
) -> AppResult<Bytes> {
    let name = &layer_conf.name;
    let geom = layer_conf.geom.as_deref().unwrap_or("geom");
    let srid = layer_conf.srid.unwrap_or(DEFAULT_SRID);

    let query_placeholder = if !where_clause.is_empty() {
        validate_filter(&where_clause)?;
        Some(format!(" AND {where_clause}"))
    } else {
        None
    };

    let (buffer, extent) = tile_buffer_extent(&layer_conf, z);

    let clip_geom = layer_conf.clip_geom.unwrap_or(true);

    let clustered = clustering_active(&layer_conf, z);

    // `max_records` is not applied while clustering is active.
    let limit_clause = if clustered {
        String::new()
    } else {
        layer_conf
            .max_records
            .filter(|&max| max > 0)
            .map_or_else(String::new, |max| format!("ORDER BY RANDOM() LIMIT {max}"))
    };

    let main_sql = select_sql(
        &layer_conf,
        z,
        x,
        y,
        query_placeholder.as_deref(),
        &limit_clause,
    );

    let main_query = run_layer_query(
        &pg_pool,
        main_sql,
        x,
        y,
        z,
        extent,
        buffer,
        clip_geom,
        srid,
        name,
        &where_clause,
        &bindings,
    );

    // Labels only exist for polygons/lines, so they never coexist with
    // clustering; the explicit guard keeps the clustered path label-free.
    let label_expr = (layer_conf.label_layer && !clustered)
        .then(|| label_geometry_expr(&layer_conf.geometry, geom))
        .flatten();

    let tile = match &label_expr {
        Some(expr) => {
            let label_name = format!("{name}_labels");
            let label_sql = render_label_sql(
                &layer_conf,
                geom,
                expr,
                query_placeholder.as_deref(),
                &limit_clause,
            );
            let label_query = run_layer_query(
                &pg_pool,
                label_sql,
                x,
                y,
                z,
                extent,
                buffer,
                clip_geom,
                srid,
                &label_name,
                &where_clause,
                &bindings,
            );
            let (mut main_tile, label_tile) = tokio::try_join!(main_query, label_query)?;
            main_tile.extend_from_slice(&label_tile);
            main_tile
        }
        None => main_query.await?,
    };

    Ok(tile.into())
}

/// Feeds the layer performance page and logs slow tiles.
struct TileTimer<'a> {
    layer_id: &'a str,
    name: &'a str,
    coord: TileCoord,
    start: Instant,
    finished: bool,
}

impl<'a> TileTimer<'a> {
    fn start(layer_id: &'a str, name: &'a str, coord: TileCoord) -> Self {
        Self {
            layer_id,
            name,
            coord,
            start: Instant::now(),
            finished: false,
        }
    }

    /// Failures other than the time limit say nothing about the layer, so
    /// they aren't recorded.
    fn finish(mut self, result: &AppResult<Bytes>) {
        self.finished = true;
        let TileCoord { z, x, y } = self.coord;
        let elapsed = self.start.elapsed();
        let ms = elapsed.as_millis() as u64;
        match result {
            Ok(tile) => {
                layer_stats().record_tile(self.layer_id, z, elapsed, tile.len());
                if elapsed > SLOW_TILE {
                    warn!(layer = %self.name, z, x, y, ms, bytes = tile.len(), "Slow tile");
                }
            }
            Err(AppError::SQLError(e)) if is_query_canceled(e) => {
                layer_stats().record_timeout(self.layer_id, z, elapsed);
                warn!(layer = %self.name, z, x, y, ms, "Slow tile: reached the time limit");
            }
            Err(_) => {}
        }
    }
}

/// Runs unfinished when the client goes away, as maps do when they are moved.
/// The time so far is only a lower bound: it counts once it is already slow,
/// and otherwise would make the layer look faster than it is.
impl Drop for TileTimer<'_> {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        if self.finished || elapsed <= SLOW_TILE {
            return;
        }
        let TileCoord { z, x, y } = self.coord;
        layer_stats().record_tile(self.layer_id, z, elapsed, 0);
        let ms = elapsed.as_millis() as u64;
        warn!(layer = %self.name, z, x, y, ms, "Slow tile: the client stopped waiting");
    }
}

fn is_query_canceled(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|e| e.code())
        .is_some_and(|code| code == "57014")
}

pub async fn get_tile(
    pg_pool: PgPool,
    layer_conf: Layer,
    coord: TileCoord,
    where_clause: String,
    bindings: Vec<String>,
    requester: TileRequester,
) -> AppResult<(Bytes, Via)> {
    let TileCoord { z, x, y } = coord;
    let TileRequester { user, groups } = requester;
    let start = Instant::now();
    let name_owned = format!("{}_{}", layer_conf.category.name, layer_conf.name);
    let name = &name_owned;
    let max_cache_age = layer_conf.max_cache_age.unwrap_or(0);
    let has_request_filter = !where_clause.is_empty();

    let query = layer_conf.clone().filter.unwrap_or_default();
    let cache_wrapper = get_cache_wrapper();

    record_request();

    // Layers with an active Lua plugin bypass server cache: the plugin may
    // produce different filters depending on context (future: user, time, etc.)
    let category = &layer_conf.category.name;
    let has_plugin = get_plugin_registry().has_plugin(name, category);

    if !has_request_filter
        && !has_plugin
        && let Some(tile) = cache_wrapper.get_tile(name, z, x, y, max_cache_age).await
    {
        record_cache_hit();
        record_tile_latency(name, "cache", start.elapsed().as_secs_f64());
        return Ok((tile, Via::Cache));
    }
    record_cache_miss();

    if !query.is_empty() {
        validate_filter(&query)
            .map_err(|e| AppError::ConfigurationError(format!("filter of layer '{name}': {e}")))?;
    }

    // --- Lua plugin: filter hook ---
    let ctx = PluginContext {
        layer: layer_conf.name.clone(),
        category: category.clone(),
        z,
        x,
        y,
        user,
        groups,
    };
    let lua_filter = get_plugin_registry()
        .call_filter(name, category, &ctx)
        .await?
        .unwrap_or_default();
    if !lua_filter.is_empty() {
        validate_filter(&lua_filter)
            .map_err(|e| AppError::PluginError(format!("filter for layer '{name}': {e}")))?;
    }
    // --- end Lua plugin ---

    let full_where_clause = and_clauses(&[&where_clause, &query, &lua_filter]);

    let timer = TileTimer::start(&layer_conf.id, name, coord);
    let result = query_database(
        pg_pool.clone(),
        layer_conf.clone(),
        x,
        y,
        z,
        full_where_clause,
        bindings,
    )
    .await;
    timer.finish(&result);
    let tile = result?;

    if !has_request_filter && !has_plugin {
        // The tile is good even if it can't be kept (full disk, Redis down).
        if let Err(e) = cache_wrapper
            .write_tile(name, z, x, y, &tile, max_cache_age)
            .await
        {
            warn!(layer = %name, error = %e, "Could not cache tile");
        }
    }

    record_tile_latency(name, "database", start.elapsed().as_secs_f64());
    Ok((tile, Via::Database))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_geometry_expr_polygons_and_lines_use_point_on_surface() {
        assert_eq!(
            label_geometry_expr("polygons", "geom"),
            Some("ST_PointOnSurface(geom)".to_string())
        );
        assert_eq!(
            label_geometry_expr("lines", "the_geom"),
            Some("ST_PointOnSurface(the_geom)".to_string())
        );
    }

    #[test]
    fn label_geometry_expr_none_for_points() {
        assert_eq!(label_geometry_expr("points", "geom"), None);
    }

    #[test]
    fn mvt_geom_expr_disabled_matches_pre_existing_sql() {
        assert_eq!(
            mvt_geom_expr("geom", 5, 0, 10.0),
            "ST_Transform(geom, 3857)"
        );
    }

    #[test]
    fn mvt_geom_expr_below_threshold_wraps_with_simplify() {
        assert_eq!(
            mvt_geom_expr("geom", 9, 10, 10.0),
            "ST_SimplifyPreserveTopology(ST_MakeValid(ST_Transform(geom, 3857)), 10)"
        );
    }

    #[test]
    fn mvt_geom_expr_at_threshold_boundary_is_not_simplified() {
        assert_eq!(
            mvt_geom_expr("geom", 10, 10, 10.0),
            "ST_Transform(geom, 3857)"
        );
    }

    #[test]
    fn mvt_geom_expr_zero_tolerance_still_formats() {
        assert_eq!(
            mvt_geom_expr("geom", 0, 10, 0.0),
            "ST_SimplifyPreserveTopology(ST_MakeValid(ST_Transform(geom, 3857)), 0)"
        );
    }

    #[test]
    fn mvt_geom_expr_negative_tolerance_falls_back_to_default() {
        assert_eq!(
            mvt_geom_expr("geom", 5, 10, -3.0),
            "ST_SimplifyPreserveTopology(ST_MakeValid(ST_Transform(geom, 3857)), 10)"
        );
    }

    #[test]
    fn mvt_geom_expr_non_finite_tolerance_falls_back_to_default() {
        assert_eq!(
            mvt_geom_expr("geom", 5, 10, f64::NAN),
            "ST_SimplifyPreserveTopology(ST_MakeValid(ST_Transform(geom, 3857)), 10)"
        );
        assert_eq!(
            mvt_geom_expr("geom", 5, 10, f64::INFINITY),
            "ST_SimplifyPreserveTopology(ST_MakeValid(ST_Transform(geom, 3857)), 10)"
        );
    }

    #[test]
    fn cte_template_keeps_filter_on_raw_geom_when_mvt_geom_is_simplified() {
        let sql = build_sql_template("CTE")
            .replace("{fields}", "id")
            .replace("{schema}", "s")
            .replace("{table}", "t")
            .replace(
                "{mvt_geom}",
                "ST_SimplifyPreserveTopology(ST_MakeValid(ST_Transform(geom, 3857)), 10)",
            )
            .replace("{geom}", "geom")
            .replace("{query_placeholder}", "")
            .replace("{limit_placeholder}", "");

        assert!(sql.contains("WHERE geom && ST_Transform"));
        assert!(sql.contains("AND geom IS NOT NULL"));
        assert!(sql.contains("ST_AsMVTGeom(\n                        ST_SimplifyPreserveTopology"));
    }

    /// Exercises the exact `render_sql` call `run_layer_query` makes — real
    /// `geom_expr`/`mvt_geom_expr` argument positions, real `mvt_geom_expr()`
    /// output — rather than a hand-written substitute, so swapping the two
    /// adjacent `&str` parameters would make this test fail.
    #[test]
    fn render_sql_wiring_never_puts_simplified_expr_in_the_filter() {
        let mvt_geom = mvt_geom_expr("geom", 5, 10, 10.0);
        let sql = render_sql(
            build_sql_template("CTE"),
            "id",
            "s",
            "t",
            "geom",
            &mvt_geom,
            None,
            "",
        );

        assert!(sql.contains("WHERE geom && ST_Transform"));
        assert!(sql.contains("AND geom IS NOT NULL"));
        assert!(!sql.contains("WHERE ST_SimplifyPreserveTopology"));
        assert!(sql.contains("ST_AsMVTGeom(\n                        ST_SimplifyPreserveTopology"));
    }

    use crate::models::catalog::tests::test_layer;
    use crate::services::tiles::cluster_grid::ClusterGrid;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn clustered(fields: &[&str], placeholder: Option<&str>, min: u32) -> (String, ClusterGrid) {
        let grid = ClusterGrid::new(3, 2, 2, 50, 256, 4096);
        let sql = render_clustered_sql(&names(fields), "s", "t", "geom", placeholder, &grid, min);
        (sql, grid)
    }

    /// The UNION ALL branch that emits cluster centroids.
    fn cluster_branch(sql: &str) -> &str {
        sql.split("UNION ALL").nth(1).expect("UNION ALL present")
    }

    #[test]
    fn clustered_sql_uses_expanded_envelope_and_min_points() {
        let (sql, grid) = clustered(&["name", "pop"], None, 5);
        let [xmin, ymin, xmax, ymax] = grid.envelope;
        assert!(
            sql.contains(&format!(
                "ST_MakeEnvelope({xmin}, {ymin}, {xmax}, {ymax}, 3857)"
            )),
            "{sql}"
        );
        assert!(sql.contains("__mvt_n < 5"), "{sql}");
        assert!(sql.contains("__mvt_n >= 5"), "{sql}");
        assert!(sql.contains("UNION ALL"), "{sql}");
        assert!(sql.contains("NULL::bigint AS point_count"), "{sql}");
        let (cx0, cx1) = grid.cx_range;
        let (cy0, cy1) = grid.cy_range;
        assert!(
            sql.contains(&format!("__mvt_cx BETWEEN {cx0} AND {cx1}")),
            "{sql}"
        );
        assert!(
            sql.contains(&format!("__mvt_cy BETWEEN {cy0} AND {cy1}")),
            "{sql}"
        );
        assert!(sql.contains(&format!("{}", grid.cell)), "{sql}");
        assert!(sql.contains("20037508.342789244"), "{sql}");
    }

    #[test]
    fn clustered_sql_null_count_matches_fields() {
        let (sql, _) = clustered(&["a", "b", "c"], None, 2);
        let branch = cluster_branch(&sql);
        assert!(
            branch.contains("SELECT NULL, NULL, NULL, __mvt_n"),
            "{branch}"
        );
        assert!(!branch.contains("NULL, NULL, NULL, NULL"), "{branch}");
    }

    #[test]
    fn clustered_sql_drops_point_count_field() {
        let (sql, _) = clustered(&["name", "point_count"], None, 2);
        assert!(!sql.contains("\"point_count\""), "{sql}");
        assert!(
            cluster_branch(&sql).contains("SELECT NULL, __mvt_n"),
            "{sql}"
        );
        assert!(!cluster_branch(&sql).contains("NULL, NULL"), "{sql}");
    }

    #[test]
    fn clustered_sql_with_no_fields_is_well_formed() {
        let (sql, _) = clustered(&[], None, 2);
        let compact: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(!compact.contains("SELECT ,"), "{compact}");
        assert!(!compact.contains(", ,"), "{compact}");
        assert!(!compact.contains(",,"), "{compact}");
        assert!(
            compact.contains("SELECT NULL::bigint AS point_count"),
            "{compact}"
        );
        assert!(
            cluster_branch(&compact).contains("SELECT __mvt_n"),
            "{compact}"
        );
    }

    #[test]
    fn clustered_sql_has_no_limit_and_no_dollar_nine() {
        let (sql, _) = clustered(&["name"], None, 2);
        assert!(!sql.contains("LIMIT"), "{sql}");
        assert!(!sql.contains("$9"), "{sql}");
        for bind in ["$1", "$2", "$3", "$4", "$5", "$6", "$7", "$8"] {
            assert!(sql.contains(bind), "{bind} missing: {sql}");
        }
    }

    #[test]
    fn clustered_sql_transforms_geometry_once() {
        let (sql, _) = clustered(&["name"], None, 2);
        assert_eq!(sql.matches("ST_Transform(geom, 3857)").count(), 1, "{sql}");
        assert!(
            sql.contains("ST_PointOnSurface(__mvt_g) AS __mvt_p"),
            "{sql}"
        );
    }

    #[test]
    fn clustered_sql_fences_transform_subquery_with_offset_zero() {
        // Without the fence the planner pulls __mvt_src up into `keyed` and
        // inlines ST_Transform at both uses of __mvt_g (once per use).
        let (sql, _) = clustered(&["name"], Some(" AND \"x\" = $9"), 2);
        let compact: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(compact.contains("OFFSET 0 ) AS __mvt_src"), "{compact}");
        assert_eq!(compact.matches("OFFSET 0").count(), 1, "{compact}");
    }

    #[test]
    fn clustered_sql_segmentizes_read_envelope_by_cell() {
        // Densified edges keep the envelope's bbox covering the whole read
        // area once transformed to a projected SRID (UTM etc.), where the
        // straight 3857 edges become curves.
        let (sql, grid) = clustered(&["name"], None, 2);
        let [xmin, ymin, xmax, ymax] = grid.envelope;
        assert!(
            sql.contains(&format!(
                "ST_Transform(ST_Segmentize(ST_MakeEnvelope({xmin}, {ymin}, {xmax}, {ymax}, 3857), {}), $7)",
                grid.cell
            )),
            "{sql}"
        );
    }

    #[test]
    fn query_placeholder_is_inside_keyed_scan() {
        let placeholder = " AND \"x\" = $9";
        let (sql, _) = clustered(&["name"], Some(placeholder), 2);
        let at = sql.find(placeholder).expect("placeholder present");
        let keyed2 = sql.find("), keyed2").expect("keyed2 present");
        assert!(at < keyed2, "{sql}");
        assert_eq!(sql.matches(placeholder).count(), 1, "{sql}");
    }

    #[test]
    fn non_points_layer_with_flag_renders_legacy_sql() {
        let mut off = test_layer();
        off.fields = names(&["name", "pop"]);
        let mut on = off.clone();
        on.point_clustering = true;
        let a = select_sql(&off, 8, 10, 20, Some(" AND x = $9"), "LIMIT 5");
        let b = select_sql(&on, 8, 10, 20, Some(" AND x = $9"), "LIMIT 5");
        assert_eq!(a, b);
        assert!(!a.contains("__mvt_"));
    }

    #[test]
    fn legacy_select_sql_matches_pre_existing_render() {
        let mut layer = test_layer();
        layer.geometry = "points".to_string();
        layer.fields = names(&["name", "pop"]);
        let expected = render_sql(
            build_sql_template("CTE"),
            "\"name\", \"pop\"",
            "public",
            "parcels",
            "geom",
            "ST_Transform(geom, 3857)",
            None,
            "",
        );
        assert_eq!(select_sql(&layer, 8, 10, 20, None, ""), expected);
    }

    #[test]
    fn clustered_select_sql_ignores_limit_and_respects_max_zoom() {
        let mut layer = test_layer();
        layer.geometry = "points".to_string();
        layer.point_clustering = true;
        layer.point_cluster_max_zoom = Some(9);
        let sql = select_sql(&layer, 8, 10, 20, None, "ORDER BY RANDOM() LIMIT 5");
        assert!(sql.contains("UNION ALL"), "{sql}");
        assert!(!sql.contains("LIMIT"), "{sql}");
        let sql = select_sql(&layer, 9, 10, 20, None, "ORDER BY RANDOM() LIMIT 5");
        assert!(!sql.contains("UNION ALL"), "{sql}");
        assert!(sql.contains("LIMIT 5"), "{sql}");
    }

    // A filter on `ST_PointOnSurface(geom)` alone can't use the GiST index
    // on `geom`, so every label tile would scan the whole table.
    #[test]
    fn label_sql_prefilters_on_the_indexed_geometry_column() {
        let layer = test_layer();
        for sql_mode in ["CTE", "subquery"] {
            let layer = Layer {
                sql_mode: Some(sql_mode.to_string()),
                ..layer.clone()
            };
            let sql = render_label_sql(
                &layer,
                "geom",
                "ST_PointOnSurface(geom)",
                Some(" AND (kind = $9)"),
                "",
            );
            let envelope = "ST_Transform(ST_TileEnvelope($1, $2, $3), $7)";
            assert!(sql.contains(&format!("AND geom && {envelope}")), "{sql}");
            assert!(sql.contains(&format!("WHERE ST_PointOnSurface(geom) && {envelope}")));
            assert!(sql.contains("AND (kind = $9)"));
        }
    }

    // The client disconnecting drops the handler, and the timer with it.
    #[test]
    fn abandoned_tiles_count_only_once_they_are_slow() {
        let coord = TileCoord { z: 7, x: 0, y: 0 };
        let timer = |id, waited| {
            let mut timer = TileTimer::start(id, "l", coord);
            timer.start -= Duration::from_millis(waited);
            timer
        };

        drop(timer("abandoned-slow", 2000));
        let zooms = layer_stats().zooms("abandoned-slow");
        assert_eq!(zooms.len(), 1);
        assert!(zooms[0].longest_ms >= 2000 && zooms[0].is_too_slow());

        // It would make the layer look faster than it is.
        drop(timer("abandoned-early", 300));
        assert!(layer_stats().zooms("abandoned-early").is_empty());

        timer("finished", 2000).finish(&Ok(Bytes::from_static(b"abc")));
        assert_eq!(layer_stats().zooms("finished")[0].tiles, 1);

        timer("failed", 2000).finish(&Err(AppError::TimeoutError));
        assert!(layer_stats().zooms("failed").is_empty());
    }

    #[test]
    fn tile_queries_run_under_a_statement_timeout_unless_disabled() {
        assert_eq!(begin_with_timeout_sql(0), None);
        assert_eq!(
            begin_with_timeout_sql(30).unwrap(),
            "BEGIN; SET LOCAL statement_timeout = 30000"
        );
        // Postgres rejects values over i32::MAX.
        assert!(
            begin_with_timeout_sql(u64::MAX)
                .unwrap()
                .ends_with(" 2147483647")
        );
    }
}
