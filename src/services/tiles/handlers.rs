use bytes::Bytes;
use salvo::http::{StatusCode, header::HeaderValue};
use salvo::prelude::*;
use std::collections::HashMap;
use std::time::Instant;
use tracing::warn;

use super::builder::{TileCoord, TileRequester, Via, get_tile};
use crate::services::utils::{get_request_user, validate_user_groups};
use crate::{
    error::{AppError, AppResult},
    filters, get_cache_wrapper, get_catalog, get_db_registry, get_plugin_registry,
    models::catalog::{Layer, StateLayer},
    monitor::record_latency,
};

/// FNV-1a 64-bit hash of an arbitrary string. Used to produce ETags from
/// structured inputs (layer_name:z:x:y:version) without touching tile bytes.
pub(crate) fn compute_etag(input: &[u8]) -> String {
    let mut hash: u64 = 14695981039346656037;
    for byte in input {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    format!("\"{hash:x}\"")
}

/// Cache-Control value based on the layer's max_cache_age (0, an infinite
/// server cache, gives clients one hour). `restricted` tiles depend on who
/// asks, so only that user's browser may keep them, never a shared proxy.
pub(crate) fn cache_control(max_cache_age: u64, restricted: bool) -> String {
    let scope = if restricted { "private" } else { "public" };
    let max_age = if max_cache_age == 0 {
        3600
    } else {
        max_cache_age
    };
    format!("{scope}, max-age={max_age}")
}

/// HTTP status and client-facing message for a failed tile. The cause goes to
/// the log only: it may carry table names or SQL.
fn tile_error_status(error: &AppError, has_request_filter: bool) -> (StatusCode, &'static str) {
    match error {
        AppError::SQLError(sqlx::Error::Database(e)) => {
            sqlstate_status(e.code().as_deref().unwrap_or_default(), has_request_filter)
        }
        AppError::SQLError(
            sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed
            | sqlx::Error::Io(_)
            | sqlx::Error::Tls(_),
        ) => (StatusCode::SERVICE_UNAVAILABLE, DATABASE_UNAVAILABLE),
        // Only the request's own filter gets this far unvalidated.
        AppError::SqlInjectionError(_) => (StatusCode::BAD_REQUEST, INVALID_FILTER),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, TILE_FAILED),
    }
}

const INVALID_FILTER: &str = "Invalid filter";
const DATABASE_UNAVAILABLE: &str = "Database unavailable";
const TILE_FAILED: &str = "Could not generate the tile";

/// Same, from a Postgres SQLSTATE.
fn sqlstate_status(code: &str, has_request_filter: bool) -> (StatusCode, &'static str) {
    // query_canceled: the query hit `tile_timeout_secs`.
    if code == "57014" {
        return (StatusCode::GATEWAY_TIMEOUT, "The tile query timed out");
    }
    match code.get(..2) {
        // Data exception, or syntax error / unknown column.
        Some("22" | "42") if has_request_filter => (StatusCode::BAD_REQUEST, INVALID_FILTER),
        // Connection exception, insufficient resources, operator intervention.
        Some("08" | "53" | "57") => (StatusCode::SERVICE_UNAVAILABLE, DATABASE_UNAVAILABLE),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, TILE_FAILED),
    }
}

fn render_tile_error(res: &mut Response, layer: &str, error: &AppError, has_request_filter: bool) {
    let (status, message) = tile_error_status(error, has_request_filter);
    if status.is_server_error() {
        tracing::error!(layer = %layer, status = status.as_u16(), error = %error, "Tile failed");
    } else {
        warn!(layer = %layer, status = status.as_u16(), error = %error, "Tile rejected");
    }
    res.status_code(status);
    res.headers_mut().remove("content-type");
    set_no_store(res);
    res.render(Json(serde_json::json!({ "error": message })));
}

fn set_no_store(res: &mut Response) {
    res.headers_mut().insert(
        "Cache-Control",
        HeaderValue::from_static("no-store, no-cache"),
    );
}

pub(crate) fn is_restricted(layer: &Layer) -> bool {
    layer.groups.as_ref().is_some_and(|g| !g.is_empty())
}

/// Several layers' tiles joined into one.
struct CombinedTile {
    body: Bytes,
    hits: usize,
    misses: usize,
    /// Layers missing from `body` because their query failed.
    failed: Vec<String>,
}

/// Joins what could be generated: one broken layer shouldn't blank the whole
/// map. Fails only when no layer succeeded.
fn combine_tiles(results: Vec<(String, AppResult<(Bytes, Via)>)>) -> AppResult<CombinedTile> {
    let (mut hits, mut misses) = (0, 0);
    let mut tiles = Vec::new();
    let mut failed = Vec::new();
    let mut last_error = None;
    for (layer, result) in results {
        match result {
            Ok((tile, via)) => {
                match via {
                    Via::Database => misses += 1,
                    Via::Cache => hits += 1,
                }
                tiles.push(tile);
            }
            Err(e) => {
                tracing::error!(layer = %layer, error = %e, "Layer missing from combined tile");
                failed.push(layer);
                last_error = Some(e);
            }
        }
    }
    if let Some(error) = last_error
        && tiles.is_empty()
    {
        return Err(error);
    }
    Ok(CombinedTile {
        body: tiles.concat().into(),
        hits,
        misses,
        failed,
    })
}

/// Whether an `If-None-Match` value names `etag`. Uses weak comparison, as
/// RFC 9110 requires for this header: whoever compresses the response (a
/// proxy or this server) turns the ETag into its `W/` form.
fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    if_none_match
        .split(',')
        .any(|candidate| candidate.trim().trim_start_matches("W/") == etag)
}

/// Returns true if the client already has the current version (ETag match).
pub(crate) fn is_not_modified(req: &Request, etag: &str) -> bool {
    req.headers()
        .get("if-none-match")
        .and_then(|v| v.to_str().ok())
        .map(|v| etag_matches(v, etag))
        .unwrap_or(false)
}

fn set_cache_headers(res: &mut Response, etag: &str, max_cache_age: u64, restricted: bool) {
    if let Ok(v) = HeaderValue::from_str(etag) {
        res.headers_mut().insert("ETag", v);
    }
    if let Ok(v) = HeaderValue::from_str(&cache_control(max_cache_age, restricted)) {
        res.headers_mut().insert("Cache-Control", v);
    }
}

#[handler]
pub async fn get_single_layer_tile(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
) -> AppResult<()> {
    res.headers_mut().insert(
        "content-type",
        "application/x-protobuf;type=mapbox-vector".parse()?,
    );

    let layer_name = req.param::<String>("layer_name").unwrap_or_default();
    let (category, name) = layer_name.split_once(':').unwrap_or(("", ""));
    let x = req.param::<u32>("x").unwrap_or(0);
    let y = req.param::<u32>("y").unwrap_or(0);
    let z = req.param::<u32>("z").unwrap_or(0);

    let known_params = ["layer_name", "x", "y", "z"];
    let mut filter_params: HashMap<String, String> = HashMap::new();
    for (key, values) in req.queries() {
        if !known_params.contains(&key.as_str())
            && let Some(value) = values.first()
        {
            filter_params.insert(key.to_string(), value.to_string());
        }
    }
    let has_filters = !filter_params.is_empty();

    let filters = filters::parse_query_params(&filter_params);
    let mut builder = filters::SqlQueryBuilder::new(9);
    let (where_clause, bindings) = builder.build(&filters);

    let layer = {
        let catalog = get_catalog().await.read().await;
        catalog
            .find_layer_by_category_and_name(category, name, StateLayer::Published)
            .cloned()
    };

    let Some(layer) = layer else {
        warn!(category = %category, name = %name, "Layer not found");
        res.status_code(StatusCode::NOT_FOUND);
        res.body(salvo::http::ResBody::Once(Bytes::new()));
        return Ok(());
    };

    let pg_pool = get_db_registry()
        .get_pool(&layer.database_id)
        .cloned()
        .ok_or_else(|| {
            warn!(db = %layer.database_id, "Database pool not found");
            AppError::DatabaseError("Pool not found".to_string())
        })?;

    let (user, groups) = get_request_user(req, depot).await;
    let requester = TileRequester { user, groups };

    if !validate_user_groups(req, &layer, depot).await? {
        warn!(category = %category, name = %name, "User not authorized for layer");
        res.status_code(StatusCode::FORBIDDEN);
        res.body(salvo::http::ResBody::Once(Bytes::new()));
        return Ok(());
    };

    let zmin = layer.zmin.unwrap_or(0);
    let zmax = layer.zmax.unwrap_or(22);
    if z < zmin || z > zmax {
        warn!(
            category = %category,
            name = %name,
            z = %z,
            zmin = %zmin,
            zmax = %zmax,
            "Zoom level out of range"
        );
        res.status_code(StatusCode::BAD_REQUEST);
        res.body(salvo::http::ResBody::Once(Bytes::new()));
        return Ok(());
    }

    let max_cache_age = layer.max_cache_age.unwrap_or(0);
    let layer_key = format!("{}_{}", layer.category.name, layer.name);
    let has_plugin = get_plugin_registry().has_plugin(&layer_key, category);

    // Filtered or plugin-driven requests are dynamic: skip ETags and client cache.
    // Plugin layers can change per request (time, user) independently of tile version.
    if !has_filters && !has_plugin {
        let version = get_cache_wrapper().get_layer_version(&layer_key).await;
        let etag = compute_etag(format!("{layer_key}:{z}:{x}:{y}:{version}").as_bytes());

        // Early exit: browser already has the current version.
        // No DB query, no cache read.
        if is_not_modified(req, &etag) {
            set_cache_headers(res, &etag, max_cache_age, is_restricted(&layer));
            res.status_code(StatusCode::NOT_MODIFIED);
            return Ok(());
        }

        let start_time = Instant::now();

        let (tile, via) = match get_tile(
            pg_pool,
            layer.clone(),
            TileCoord { z, x, y },
            where_clause,
            bindings,
            requester,
        )
        .await
        {
            Ok(result) => result,
            Err(e) => {
                render_tile_error(res, &layer_name, &e, has_filters);
                return Ok(());
            }
        };

        let elapsed_time = start_time.elapsed();
        record_latency(elapsed_time.as_secs_f64());

        res.headers_mut().insert(
            "X-Data-Source-Time",
            HeaderValue::from_str(&elapsed_time.as_millis().to_string())
                .unwrap_or_else(|_| HeaderValue::from_static("0")),
        );
        res.headers_mut().insert(
            "X-Cache",
            match via {
                Via::Database => HeaderValue::from_static("MISS"),
                Via::Cache => HeaderValue::from_static("HIT"),
            },
        );

        set_cache_headers(res, &etag, max_cache_age, is_restricted(&layer));
        res.body(salvo::http::ResBody::Once(tile));
    } else {
        // Filtered or plugin-driven request: always hits the DB, no server cache, no ETag.
        let start_time = Instant::now();

        let (tile, _) = match get_tile(
            pg_pool,
            layer.clone(),
            TileCoord { z, x, y },
            where_clause,
            bindings,
            requester,
        )
        .await
        {
            Ok(result) => result,
            Err(e) => {
                render_tile_error(res, &layer_name, &e, has_filters);
                return Ok(());
            }
        };

        let elapsed_time = start_time.elapsed();
        record_latency(elapsed_time.as_secs_f64());

        res.headers_mut().insert(
            "X-Data-Source-Time",
            HeaderValue::from_str(&elapsed_time.as_millis().to_string())
                .unwrap_or_else(|_| HeaderValue::from_static("0")),
        );
        res.headers_mut()
            .insert("X-Cache", HeaderValue::from_static("BYPASS"));

        if has_plugin {
            set_no_store(res);
        }

        res.body(salvo::http::ResBody::Once(tile));
    }

    Ok(())
}

#[handler]
pub async fn get_composite_layers_tile(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
) -> AppResult<()> {
    res.headers_mut().insert(
        "content-type",
        "application/x-protobuf;type=mapbox-vector".parse()?,
    );

    let layers = req.param::<String>("layers").unwrap_or_default();
    let x = req.param::<u32>("x").unwrap_or(0);
    let y = req.param::<u32>("y").unwrap_or(0);
    let z = req.param::<u32>("z").unwrap_or(0);

    let layers_vec: Vec<String> = layers
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let candidates: Vec<_> = {
        let catalog = get_catalog().await.read().await;
        layers_vec
            .iter()
            .filter_map(|layer_name| {
                let (category, name) = layer_name.split_once(':').unwrap_or(("", ""));
                catalog
                    .find_layer_by_category_and_name(category, name, StateLayer::Published)
                    .cloned()
            })
            .collect()
    };

    render_combined_tile(req, res, depot, candidates, TileCoord { z, x, y }).await
}

#[handler]
pub async fn get_category_layers_tile(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
) -> AppResult<()> {
    res.headers_mut().insert(
        "content-type",
        "application/x-protobuf;type=mapbox-vector".parse()?,
    );

    let category = req.param::<String>("category").unwrap_or_default();
    let x = req.param::<u32>("x").unwrap_or(0);
    let y = req.param::<u32>("y").unwrap_or(0);
    let z = req.param::<u32>("z").unwrap_or(0);

    let candidates: Vec<_> = {
        let catalog = get_catalog().await.read().await;
        catalog
            .find_layers_by_category(&category, StateLayer::Published)
            .into_iter()
            .cloned()
            .collect()
    };

    render_combined_tile(req, res, depot, candidates, TileCoord { z, x, y }).await
}

/// Responds with one tile joining every candidate the user may see at this zoom.
async fn render_combined_tile(
    req: &mut Request,
    res: &mut Response,
    depot: &mut Depot,
    candidates: Vec<Layer>,
    coord: TileCoord,
) -> AppResult<()> {
    let TileCoord { z, x, y } = coord;
    let (user, groups) = get_request_user(req, depot).await;
    let requester = TileRequester { user, groups };
    // Judged before dropping the forbidden layers: the tile without them is
    // also specific to whoever asked.
    let restricted = candidates.iter().any(is_restricted);

    let mut layer_configs = Vec::new();
    for layer in candidates {
        if validate_user_groups(req, &layer, depot).await? {
            let zmin = layer.zmin.unwrap_or(0);
            let zmax = layer.zmax.unwrap_or(22);
            if z >= zmin && z <= zmax {
                layer_configs.push(layer);
            }
        }
    }

    // Use the most restrictive (smallest) max_cache_age across all layers.
    let min_cache_age = layer_configs
        .iter()
        .map(|l| l.max_cache_age.unwrap_or(0))
        .filter(|&v| v > 0)
        .min()
        .unwrap_or(0);

    let any_has_plugin = layer_configs.iter().any(|l| {
        let key = format!("{}_{}", l.category.name, l.name);
        get_plugin_registry().has_plugin(&key, &l.category.name)
    });

    // Build version-based ETag from all layer versions combined.
    // Skipped when any layer has a plugin (dynamic content).
    let cache_wrapper = get_cache_wrapper();
    let mut etag_input = format!("{z}:{x}:{y}");
    for layer in &layer_configs {
        let key = format!("{}_{}", layer.category.name, layer.name);
        let version = cache_wrapper.get_layer_version(&key).await;
        etag_input.push(':');
        etag_input.push_str(&key);
        etag_input.push(':');
        etag_input.push_str(&version.to_string());
    }
    let etag = compute_etag(etag_input.as_bytes());

    if !any_has_plugin && is_not_modified(req, &etag) {
        set_cache_headers(res, &etag, min_cache_age, restricted);
        res.status_code(StatusCode::NOT_MODIFIED);
        return Ok(());
    }

    let mut futures = Vec::new();
    for layer in layer_configs {
        let requester = requester.clone();
        futures.push(async move {
            let id = format!("{}:{}", layer.category.name, layer.name);
            let result = match get_db_registry().get_pool(&layer.database_id) {
                Some(pool) => {
                    get_tile(
                        pool.clone(),
                        layer,
                        TileCoord { z, x, y },
                        String::new(),
                        Vec::new(),
                        requester,
                    )
                    .await
                }
                None => Err(AppError::DatabaseError("Pool not found".to_string())),
            };
            (id, result)
        });
    }

    let tile = match combine_tiles(futures::future::join_all(futures).await) {
        Ok(tile) => tile,
        Err(e) => {
            render_tile_error(res, "combined", &e, false);
            return Ok(());
        }
    };

    res.headers_mut().insert(
        "X-Cache",
        HeaderValue::from_str(&format!("HIT: {}, MISS: {}", tile.hits, tile.misses))
            .unwrap_or_else(|_| HeaderValue::from_static("UNKNOWN")),
    );
    if let Ok(failed) = HeaderValue::from_str(&tile.failed.join(","))
        && !failed.is_empty()
    {
        res.headers_mut().insert("X-Failed-Layers", failed);
    }

    // An incomplete tile must be asked for again, not kept for an hour.
    if any_has_plugin || !tile.failed.is_empty() {
        set_no_store(res);
    } else {
        set_cache_headers(res, &etag, min_cache_age, restricted);
    }
    res.body(salvo::http::ResBody::Once(tile.body));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compressing a response (here or in a proxy) turns its ETag weak, and
    // that weak form is what the client sends back.
    #[test]
    fn if_none_match_accepts_the_weak_form_of_the_etag() {
        assert!(etag_matches("W/\"abc\"", "\"abc\""));
        assert!(etag_matches("\"abc\"", "\"abc\""));
    }

    #[test]
    fn if_none_match_accepts_a_list_and_rejects_other_etags() {
        assert!(etag_matches("\"old\", W/\"abc\"", "\"abc\""));
        assert!(!etag_matches("\"old\", W/\"other\"", "\"abc\""));
        assert!(!etag_matches("", "\"abc\""));
    }

    // A shared cache (nginx, a CDN) would hand a `public` tile to anyone.
    #[test]
    fn restricted_layers_are_never_publicly_cacheable() {
        assert_eq!(cache_control(60, false), "public, max-age=60");
        assert_eq!(cache_control(60, true), "private, max-age=60");
        assert_eq!(cache_control(0, true), "private, max-age=3600");
    }

    #[test]
    fn only_a_bad_request_filter_is_the_clients_fault() {
        // undefined_column, invalid_text_representation
        for code in ["42703", "22P02"] {
            assert_eq!(sqlstate_status(code, true).0, StatusCode::BAD_REQUEST);
            assert_eq!(
                sqlstate_status(code, false).0,
                StatusCode::INTERNAL_SERVER_ERROR
            );
        }
        for filter in [true, false] {
            // query_canceled (statement_timeout)
            let (timeout, _) = sqlstate_status("57014", filter);
            assert_eq!(timeout, StatusCode::GATEWAY_TIMEOUT);
            // too_many_connections, admin_shutdown, connection_failure
            for code in ["53300", "57P01", "08006"] {
                let (status, _) = sqlstate_status(code, filter);
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{code}");
            }
        }
    }

    #[test]
    fn an_unreachable_database_is_a_503_and_a_broken_plugin_a_500() {
        let unreachable = AppError::SQLError(sqlx::Error::PoolTimedOut);
        assert_eq!(
            tile_error_status(&unreachable, true).0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        let plugin = AppError::PluginError("boom".into());
        assert_eq!(
            tile_error_status(&plugin, true).0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    fn failure() -> AppResult<(Bytes, Via)> {
        Err(AppError::SQLError(sqlx::Error::PoolTimedOut))
    }

    #[test]
    fn a_combined_tile_reports_the_layers_it_is_missing() {
        let tile = combine_tiles(vec![
            ("a:one".into(), Ok((Bytes::from_static(b"1"), Via::Cache))),
            ("a:two".into(), failure()),
            (
                "a:three".into(),
                Ok((Bytes::from_static(b"3"), Via::Database)),
            ),
        ])
        .unwrap();
        assert_eq!(tile.body, "13");
        assert_eq!((tile.hits, tile.misses), (1, 1));
        assert_eq!(tile.failed, ["a:two"]);
    }

    #[test]
    fn a_combined_tile_fails_only_when_every_layer_does() {
        assert!(combine_tiles(vec![("a:one".into(), failure())]).is_err());
        assert!(combine_tiles(vec![]).unwrap().body.is_empty());
    }
}
