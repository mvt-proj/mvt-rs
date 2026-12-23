use crate::{
    error::{AppError, AppResult},
    get_db_registry,
    models::catalog::Layer,
    services::utils::validate_filter,
};
use moka::future::Cache;
use serde::Serialize;
use sqlx::{FromRow, PgPool, Row};
use std::{sync::LazyLock, time::Duration};

#[derive(FromRow, Serialize, Debug)]
pub struct Schema {
    pub name: String,
}

#[derive(FromRow, Serialize, Debug)]
pub struct Table {
    pub name: String,
    pub geometry: String,
}

#[derive(FromRow, Serialize, Debug)]
pub struct Field {
    pub name: String,
    pub udt: String,
}

#[derive(FromRow, Serialize, Debug)]
pub struct FieldWithComment {
    pub name: String,
    pub udt: String,
    pub description: Option<String>,
}

#[derive(FromRow, Serialize, Debug)]
pub struct Srid {
    pub name: i32,
}

#[derive(FromRow, Serialize, Debug, Clone)]
pub struct Extent {
    pub xmin: f64,
    pub ymin: f64,
    pub xmax: f64,
    pub ymax: f64,
}

#[derive(FromRow, Serialize, Debug)]
pub struct SpatialIndex {
    pub has_index: bool,
    pub is_view: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryIndexStatus {
    Indexed,
    Missing,
    /// Views and foreign tables can't carry an index of their own.
    Unverifiable,
    /// The relation or its geometry column doesn't exist.
    NotFound,
}

#[derive(Serialize, Debug)]
pub struct DistinctValue {
    pub value: serde_json::Value,
    pub count: i64,
}

#[derive(Serialize, Debug)]
pub struct DistinctValuesResult {
    pub field: String,
    pub limit: u32,
    pub truncated: bool,
    pub values: Vec<DistinctValue>,
}

fn escape_identifier(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

pub async fn query_schemas(database_id: &str) -> AppResult<Vec<Schema>> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();
    let sql = r#"
            SELECT schema_name name
            FROM information_schema.schemata
            WHERE schema_name NOT IN ('information_schema', 'pg_catalog', 'pg_toast')
            ORDER BY schema_name;
        "#;
    let data = sqlx::query_as::<_, Schema>(sql).fetch_all(&pg_pool).await?;
    Ok(data)
}

pub async fn query_tables(database_id: &str, schema: String) -> AppResult<Vec<Table>> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();

    let sql = r#"
        SELECT
            c.relname as name,
            gc.f_geometry_column as geometry
        FROM pg_class c
        JOIN pg_namespace n
            ON n.oid = c.relnamespace
        JOIN geometry_columns gc
            ON c.relname = gc.f_table_name
            AND n.nspname = gc.f_table_schema
        WHERE n.nspname = $1
          AND c.relkind IN ('r', 'p', 'v', 'm')
        ORDER BY c.relname;
    "#;

    let data = sqlx::query_as::<_, Table>(sql)
        .bind(schema)
        .fetch_all(&pg_pool)
        .await?;

    Ok(data)
}

pub async fn query_fields(
    database_id: &str,
    schema: String,
    table: String,
) -> AppResult<Vec<Field>> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();

    let sql = r#"
        SELECT
            a.attname AS name,
            t.typname AS udt
        FROM pg_attribute a
        JOIN pg_class c      ON a.attrelid = c.oid
        JOIN pg_namespace n  ON c.relnamespace = n.oid
        JOIN pg_type t       ON a.atttypid = t.oid
        WHERE n.nspname = $1
          AND c.relname = $2
          AND a.attnum > 0
          AND NOT a.attisdropped
        ORDER BY a.attnum;
    "#;

    let data = sqlx::query_as::<_, Field>(sql)
        .bind(schema)
        .bind(table)
        .fetch_all(&pg_pool)
        .await?;

    Ok(data)
}

pub async fn query_fields_with_comments(
    database_id: &str,
    schema: String,
    table: String,
) -> AppResult<Vec<FieldWithComment>> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();

    let sql = r#"
        SELECT
            a.attname AS name,
            t.typname AS udt,
            col_description(c.oid, a.attnum) AS description
        FROM pg_attribute a
        JOIN pg_class c      ON a.attrelid = c.oid
        JOIN pg_namespace n  ON c.relnamespace = n.oid
        JOIN pg_type t       ON a.atttypid = t.oid
        WHERE n.nspname = $1
          AND c.relname = $2
          AND a.attnum > 0
          AND NOT a.attisdropped
        ORDER BY a.attnum;
    "#;

    let data = sqlx::query_as::<_, FieldWithComment>(sql)
        .bind(schema)
        .bind(table)
        .fetch_all(&pg_pool)
        .await?;

    Ok(data)
}

pub async fn query_srid(
    database_id: &str,
    schema: String,
    table: String,
    geometry: String,
) -> AppResult<Srid> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();

    let sql = r#"
        SELECT srid as name
        FROM geometry_columns
        WHERE f_table_schema = $1
          AND f_table_name = $2
          AND f_geometry_column = $3
    "#;

    let data: Option<Srid> = sqlx::query_as::<_, Srid>(sql)
        .bind(schema)
        .bind(table)
        .bind(geometry)
        .fetch_optional(&pg_pool)
        .await?;

    Ok(data.unwrap_or(Srid { name: 0 }))
}

/// Results of `extent_scan_sql`, keyed by database and query. Concurrent
/// requests for the same relation share a single scan; failures aren't kept.
static EXTENT_SCANS: LazyLock<Cache<String, Extent>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(1_000)
        .time_to_live(Duration::from_secs(10 * 60))
        .build()
});

/// Extent of every row in EPSG:4326, for relations without usable statistics
/// (views, tables never analyzed). Reads the whole relation, but only
/// transforms the aggregated box: doing it per vertex took ~20x longer. The
/// box edges are segmentized because they curve when reprojected.
fn extent_scan_sql(schema: &str, table: &str, geom: &str) -> String {
    let geom_col = escape_identifier(geom);
    let schema_safe = escape_identifier(schema);
    let table_safe = escape_identifier(table);

    format!(
        r#"
        WITH box AS (
            SELECT ST_SetSRID(ST_Extent({geom})::geometry, MAX(ST_SRID({geom}))) AS g
            FROM {schema}.{table}
        ), extent AS (
            SELECT ST_Transform(
                ST_Segmentize(
                    g,
                    COALESCE(NULLIF(GREATEST(
                        ST_XMax(g) - ST_XMin(g), ST_YMax(g) - ST_YMin(g)
                    ) / 50, 0), 1)
                ),
                4326
            ) AS g
            FROM box
        )
        SELECT
            COALESCE(ST_XMin(g), -180) AS xmin,
            COALESCE(ST_YMin(g), -90) AS ymin,
            COALESCE(ST_XMax(g), 180) AS xmax,
            COALESCE(ST_YMax(g), 90) AS ymax
        FROM extent
        "#,
        geom = geom_col,
        schema = schema_safe,
        table = table_safe
    )
}

pub async fn query_extent(layer: &Layer) -> AppResult<Extent> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(&layer.database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();

    let sql_estimate = r#"
        SELECT
            ST_XMin(box) as xmin, ST_YMin(box) as ymin,
            ST_XMax(box) as xmax, ST_YMax(box) as ymax
        FROM (
            SELECT ST_Transform(ST_SetSRID(ST_EstimatedExtent($1, $2, $3), $4), 4326) as box
        ) as sub
    "#;

    let estimate = sqlx::query_as::<_, Extent>(sql_estimate)
        .bind(&layer.schema)
        .bind(&layer.table_name)
        .bind(layer.get_geom())
        .fetch_optional(&pg_pool)
        .await;

    if let Ok(Some(ext)) = estimate
        && (ext.xmax != 0.0 || ext.xmin != 0.0)
    {
        return Ok(ext);
    }

    let sql_calc = extent_scan_sql(&layer.schema, &layer.table_name, &layer.get_geom());

    let key = format!("{}\n{sql_calc}", layer.database_id);
    EXTENT_SCANS
        .try_get_with(key, async {
            sqlx::query_as::<_, Extent>(sqlx::AssertSqlSafe(sql_calc))
                .fetch_one(&pg_pool)
                .await
        })
        .await
        .map_err(|e| AppError::DatabaseError(e.to_string()))
}

/// Returns the distinct values of `field` on `schema.table`, grouped and
/// counted, ordered by frequency descending. `udt` selects how the grouped
/// `value` column is decoded (it varies per call since it's the real
/// Postgres type of `field`, which isn't known at compile time). `filter`,
/// when non-empty, is validated and appended as a `WHERE` clause.
///
/// `filter` must come from layer config (`Layer::get_filter()`), never from
/// an untrusted/request-supplied source: `validate_filter` is a heuristic
/// blocklist, not a full SQL parser, so this function's safety against SQL
/// injection depends on that provenance.
pub async fn query_distinct_values(
    database_id: &str,
    schema: &str,
    table: &str,
    field: &str,
    udt: &str,
    filter: &str,
    limit: u32,
) -> AppResult<DistinctValuesResult> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();

    let field_safe = escape_identifier(field);
    let schema_safe = escape_identifier(schema);
    let table_safe = escape_identifier(table);

    // sqlx's `Row::try_get` enforces strict SQL-type compatibility (no
    // widening), so for every udt we don't decode natively below, cast the
    // selected column to `::text` here. This only affects the `value`
    // column in the SELECT list, not `GROUP BY`, so grouping is unaffected.
    // `numeric` gets its own `::float8` cast (handled below) rather than
    // falling through to `::text`, so it decodes as a real JSON number.
    let value_select = match udt {
        "int2" | "int4" | "int8" | "float4" | "float8" | "bool" => field_safe.clone(),
        "numeric" => format!("{field_safe}::float8"),
        _ => format!("{field_safe}::text"),
    };

    let mut sql = format!(
        r#"
        SELECT {value_select} AS value, COUNT(*) AS count
        FROM {schema}.{table}
        "#,
        value_select = value_select,
        schema = schema_safe,
        table = table_safe
    );

    if !filter.is_empty() {
        validate_filter(filter)?;
        sql.push_str(&format!(" WHERE ({filter})\n"));
    }

    sql.push_str(&format!(
        r#"
        GROUP BY {field}
        ORDER BY COUNT(*) DESC, {field} ASC
        LIMIT {limit}
        "#,
        field = field_safe,
        limit = limit as i64 + 1
    ));

    // Bound the worst case (e.g. a pathological view-backed layer, where the
    // cardinality guard above is a structural no-op since views have no
    // `pg_stats` rows) to a few seconds rather than leaving this unbounded.
    // Scoped via `SET LOCAL` inside a transaction so it only affects this
    // one query, not the whole connection/pool.
    let mut tx = pg_pool.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;

    let values = rows
        .into_iter()
        .map(|row| {
            let count: i64 = row.try_get("count")?;
            let value = match udt {
                "int2" => null_or_value(row.try_get::<Option<i16>, _>("value")?.map(|v| v as i64)),
                "int4" => null_or_value(row.try_get::<Option<i32>, _>("value")?.map(|v| v as i64)),
                "int8" => null_or_value(row.try_get::<Option<i64>, _>("value")?),
                "float4" => {
                    null_or_value(row.try_get::<Option<f32>, _>("value")?.map(|v| v as f64))
                }
                // `numeric` is cast to `::float8` above, so it decodes the
                // same way as `float8` itself.
                "float8" | "numeric" => null_or_value(row.try_get::<Option<f64>, _>("value")?),
                "bool" => null_or_value(row.try_get::<Option<bool>, _>("value")?),
                // Everything else was selected with an `::text` cast above,
                // so it's always decoded as a string.
                _ => null_or_value(row.try_get::<Option<String>, _>("value")?),
            };
            Ok::<DistinctValue, sqlx::Error>(DistinctValue { value, count })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let (values, truncated) = truncate_with_flag(values, limit as usize);

    Ok(DistinctValuesResult {
        field: field.to_string(),
        limit,
        truncated,
        values,
    })
}

/// Estimates the number of distinct values for `field` on `schema.table`
/// using PostgreSQL's `pg_stats.n_distinct` statistic (via
/// `estimate_from_n_distinct`). Returns `Ok(None)` when there is no matching
/// `pg_stats` row — e.g. the column has never been `ANALYZE`d, or `table` is
/// a view (views aren't analyzed and have no `pg_stats` entries).
pub async fn estimate_distinct_count(
    database_id: &str,
    schema: &str,
    table: &str,
    field: &str,
) -> AppResult<Option<i64>> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();

    let sql = r#"
        SELECT s.n_distinct, c.reltuples
        FROM pg_stats s
        JOIN pg_class c ON c.relname = s.tablename
        JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = s.schemaname
        WHERE s.schemaname = $1 AND s.tablename = $2 AND s.attname = $3
    "#;

    let row = sqlx::query(sql)
        .bind(schema)
        .bind(table)
        .bind(field)
        .fetch_optional(&pg_pool)
        .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    // `pg_stats.n_distinct` and `pg_class.reltuples` are Postgres `real`
    // (float4), not `double precision` (float8). sqlx's strict type
    // decoding requires matching the exact SQL type, so decode as `f32`
    // and widen to `f64` (lossless) before calling `estimate_from_n_distinct`.
    let n_distinct: f32 = row.try_get("n_distinct")?;
    let reltuples: f32 = row.try_get("reltuples")?;

    Ok(Some(estimate_from_n_distinct(
        n_distinct as f64,
        reltuples as f64,
    )))
}

/// Checks whether `geometry` on `schema.table` is covered by a spatial index
/// (GiST, SP-GiST or BRIN). Advisory only: if the relation can't be found in
/// the catalog, defaults to `has_index: true` so a lookup edge case doesn't
/// surface a misleading warning.
pub async fn query_has_spatial_index(
    database_id: &str,
    schema: String,
    table: String,
    geometry: String,
) -> AppResult<SpatialIndex> {
    let pg_pool: PgPool = get_db_registry()
        .get_pool(database_id)
        .ok_or(AppError::DatabaseError("DB not found".to_string()))?
        .clone();

    let sql = r#"
        SELECT
            (c.relkind = 'v') AS is_view,
            EXISTS (
                SELECT 1
                FROM pg_index i
                JOIN pg_class ic ON ic.oid = i.indexrelid
                JOIN pg_am am ON am.oid = ic.relam
                JOIN pg_attribute a
                    ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey)
                WHERE i.indrelid = c.oid
                  AND a.attname = $3
                  AND am.amname IN ('gist', 'spgist', 'brin')
            ) AS has_index
        FROM pg_class c
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = $1
          AND c.relname = $2
    "#;

    let data: Option<SpatialIndex> = sqlx::query_as::<_, SpatialIndex>(sql)
        .bind(schema)
        .bind(table)
        .bind(geometry)
        .fetch_optional(&pg_pool)
        .await?;

    Ok(data.unwrap_or(SpatialIndex {
        has_index: true,
        is_view: false,
    }))
}

/// Spatial index status of many `(schema, table, geometry)` columns in a single
/// query, in the order given. Unlike `query_has_spatial_index`, a missing
/// relation is reported as such instead of being assumed indexed.
pub async fn query_spatial_index_statuses(
    pool: &PgPool,
    targets: &[(String, String, String)],
) -> AppResult<Vec<GeometryIndexStatus>> {
    let sql = r#"
        SELECT
            a.attnum IS NOT NULL AS found,
            COALESCE(c.relkind IN ('v', 'f'), false) AS unverifiable,
            NOT EXISTS (
                -- A partitioned table is indexed when all its partitions are,
                -- whether or not the parent has an index of its own.
                SELECT 1
                FROM (
                    SELECT c.oid AS relid WHERE c.relkind <> 'p'
                    UNION ALL
                    SELECT p.relid::oid
                    FROM pg_partition_tree(c.oid) p
                    WHERE c.relkind = 'p' AND p.isleaf
                ) part
                WHERE NOT EXISTS (
                    SELECT 1
                    FROM pg_index i
                    JOIN pg_class ic ON ic.oid = i.indexrelid
                    JOIN pg_am am ON am.oid = ic.relam
                    JOIN pg_attribute ia
                        ON ia.attrelid = i.indrelid AND ia.attnum = ANY(i.indkey)
                    WHERE i.indrelid = part.relid
                      AND i.indisvalid
                      AND ia.attname = t.geom
                      AND am.amname IN ('gist', 'spgist', 'brin')
                )
            ) AS has_index
        FROM unnest($1::text[], $2::text[], $3::text[])
            WITH ORDINALITY AS t(schema_name, table_name, geom, ord)
        LEFT JOIN pg_namespace n ON n.nspname = t.schema_name
        LEFT JOIN pg_class c ON c.relnamespace = n.oid AND c.relname = t.table_name
        LEFT JOIN pg_attribute a
            ON a.attrelid = c.oid AND a.attname = t.geom AND NOT a.attisdropped
        ORDER BY t.ord
    "#;

    let schemas: Vec<&str> = targets.iter().map(|t| t.0.as_str()).collect();
    let tables: Vec<&str> = targets.iter().map(|t| t.1.as_str()).collect();
    let geometries: Vec<&str> = targets.iter().map(|t| t.2.as_str()).collect();

    let rows: Vec<(bool, bool, bool)> = sqlx::query_as(sql)
        .bind(schemas)
        .bind(tables)
        .bind(geometries)
        .fetch_all(pool)
        .await?;

    Ok(rows
        .into_iter()
        .map(|(found, unverifiable, has_index)| {
            if !found {
                GeometryIndexStatus::NotFound
            } else if unverifiable {
                GeometryIndexStatus::Unverifiable
            } else if has_index {
                GeometryIndexStatus::Indexed
            } else {
                GeometryIndexStatus::Missing
            }
        })
        .collect())
}

/// `CREATE INDEX` suggestion for a missing spatial index, with identifiers
/// escaped the same way as the rest of this module.
pub fn suggested_spatial_index_sql(schema: &str, table: &str, geometry: &str) -> String {
    format!(
        "CREATE INDEX {} ON {}.{} USING GIST ({});",
        escape_identifier(&format!("idx_{table}_{geometry}")),
        escape_identifier(schema),
        escape_identifier(table),
        escape_identifier(geometry),
    )
}

/// Estimates the number of distinct values for a column based on PostgreSQL's
/// `n_distinct` statistic. Positive values are used directly; negative values
/// are interpreted as a proportion of reltuples (e.g., -0.5 means 50% are distinct).
/// The result is floored at 0: an unvacuumed table on PG14+ can report
/// `reltuples = -1`, which would otherwise combine with a negative
/// `n_distinct` to produce a negative estimate that silently fails the
/// cardinality guard open (a negative number is never `> server_max * 3`).
pub fn estimate_from_n_distinct(n_distinct: f64, reltuples: f64) -> i64 {
    let estimate = if n_distinct >= 0.0 {
        n_distinct.round() as i64
    } else {
        (-n_distinct * reltuples).round() as i64
    };
    estimate.max(0)
}

/// Checks whether a data type (udt) is allowed for distinct value queries.
/// Denies geometry, geography, json, jsonb, bytea, and array types (starting with '_').
/// Allows all other scalar types.
pub fn is_distinct_allowed_udt(udt: &str) -> bool {
    if udt.starts_with('_') {
        return false;
    }
    !matches!(udt, "geometry" | "geography" | "json" | "jsonb" | "bytea")
}

/// Truncates a vector to a maximum length, returning the truncated vector and a flag
/// indicating whether truncation occurred (true only if rows.len() > limit).
pub fn truncate_with_flag<T>(mut rows: Vec<T>, limit: usize) -> (Vec<T>, bool) {
    let truncated = rows.len() > limit;
    if truncated {
        rows.truncate(limit);
    }
    (rows, truncated)
}

/// Converts an optional value to a serde_json::Value.
/// Maps None to JSON null, and Some(v) to the JSON representation of v.
pub fn null_or_value<T: Into<serde_json::Value>>(v: Option<T>) -> serde_json::Value {
    v.map(Into::into).unwrap_or(serde_json::Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggested_spatial_index_sql_escapes_identifiers() {
        assert_eq!(
            suggested_spatial_index_sql("public", "parcels", "geom"),
            r#"CREATE INDEX "idx_parcels_geom" ON "public"."parcels" USING GIST ("geom");"#
        );
    }

    #[test]
    fn suggested_spatial_index_sql_escapes_quotes_in_identifiers() {
        assert_eq!(
            suggested_spatial_index_sql("public", r#"weird"table"#, "geom"),
            "CREATE INDEX \"idx_weird\"\"table_geom\" ON \"public\".\"weird\"\"table\" USING GIST (\"geom\");"
        );
    }

    #[test]
    fn estimate_from_n_distinct_uses_positive_value_directly() {
        assert_eq!(estimate_from_n_distinct(42.0, 1_000_000.0), 42);
    }

    #[test]
    fn estimate_from_n_distinct_scales_negative_value_by_reltuples() {
        // n_distinct == -1.0 means "every row is distinct"
        assert_eq!(estimate_from_n_distinct(-1.0, 1_000_000.0), 1_000_000);
        // n_distinct == -0.5 means "half the rows are distinct"
        assert_eq!(estimate_from_n_distinct(-0.5, 1_000_000.0), 500_000);
    }

    #[test]
    fn is_distinct_allowed_udt_denies_geometry_json_bytea_and_arrays() {
        assert!(!is_distinct_allowed_udt("geometry"));
        assert!(!is_distinct_allowed_udt("geography"));
        assert!(!is_distinct_allowed_udt("json"));
        assert!(!is_distinct_allowed_udt("jsonb"));
        assert!(!is_distinct_allowed_udt("bytea"));
        assert!(!is_distinct_allowed_udt("_int4"));
        assert!(!is_distinct_allowed_udt("_text"));
    }

    #[test]
    fn is_distinct_allowed_udt_allows_unlisted_scalar_types() {
        assert!(is_distinct_allowed_udt("uuid"));
        assert!(is_distinct_allowed_udt("date"));
        assert!(is_distinct_allowed_udt("text"));
        assert!(is_distinct_allowed_udt("int4"));
    }

    #[test]
    fn truncate_with_flag_marks_truncated_only_when_one_row_over_limit() {
        let (rows, truncated) = truncate_with_flag(vec![1, 2, 3], 3);
        assert_eq!(rows, vec![1, 2, 3]);
        assert!(!truncated);

        let (rows, truncated) = truncate_with_flag(vec![1, 2, 3, 4], 3);
        assert_eq!(rows, vec![1, 2, 3]);
        assert!(truncated);
    }

    #[test]
    fn null_or_value_maps_none_to_json_null() {
        assert_eq!(null_or_value::<i64>(None), serde_json::Value::Null);
        assert_eq!(null_or_value(Some(5i64)), serde_json::json!(5));
    }

    #[test]
    fn extent_scan_transforms_the_aggregated_box_and_not_each_row() {
        let sql = extent_scan_sql("public", "parcels", "geom");
        assert!(sql.contains(r#"ST_Extent("geom")"#), "{sql}");
        assert!(!sql.contains(r#"ST_Transform("geom""#), "{sql}");
        assert!(sql.contains(r#"FROM "public"."parcels""#));
    }

    /// Needs a PostgreSQL with PostGIS and postgres_fdw, so it only runs on demand:
    /// `MVT_TEST_DATABASE_URL=postgres://... cargo test index_statuses -- --ignored`
    #[tokio::test]
    #[ignore = "needs MVT_TEST_DATABASE_URL"]
    async fn index_statuses_cover_every_kind_of_relation() {
        use GeometryIndexStatus::*;

        let url = std::env::var("MVT_TEST_DATABASE_URL").expect("MVT_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        sqlx::raw_sql(
            r#"
            CREATE EXTENSION IF NOT EXISTS postgis;
            CREATE EXTENSION IF NOT EXISTS postgres_fdw;
            DROP SCHEMA IF EXISTS mvt_health_test CASCADE;
            CREATE SCHEMA mvt_health_test;
            SET search_path = mvt_health_test, public;
            CREATE TABLE indexed (id int, geom geometry);
            CREATE INDEX ON indexed USING gist (geom);
            CREATE TABLE plain (id int PRIMARY KEY, geom geometry);
            CREATE MATERIALIZED VIEW matview AS SELECT * FROM plain;
            CREATE INDEX ON matview USING gist (geom);
            CREATE TABLE parted (id int, geom geometry) PARTITION BY RANGE (id);
            CREATE TABLE parted_1 PARTITION OF parted FOR VALUES FROM (0) TO (10);
            CREATE INDEX ON parted_1 USING gist (geom);
            CREATE TABLE half (id int, geom geometry) PARTITION BY RANGE (id);
            CREATE TABLE half_1 PARTITION OF half FOR VALUES FROM (0) TO (10);
            CREATE TABLE half_2 PARTITION OF half FOR VALUES FROM (10) TO (20);
            CREATE INDEX ON half_1 USING gist (geom);
            CREATE TABLE broken (id int, geom geometry);
            CREATE INDEX broken_idx ON broken USING gist (geom);
            UPDATE pg_index SET indisvalid = false WHERE indexrelid = 'broken_idx'::regclass;
            CREATE VIEW simple_view AS SELECT * FROM indexed;
            DROP SERVER IF EXISTS mvt_health_srv CASCADE;
            CREATE SERVER mvt_health_srv FOREIGN DATA WRAPPER postgres_fdw;
            CREATE FOREIGN TABLE remote (id int, geom geometry) SERVER mvt_health_srv;
            "#,
        )
        .execute(&pool)
        .await
        .unwrap();

        let cases = [
            ("indexed", "geom", Indexed),
            ("plain", "geom", Missing),
            ("matview", "geom", Indexed),
            ("parted", "geom", Indexed),
            ("half", "geom", Missing),
            ("broken", "geom", Missing),
            ("simple_view", "geom", Unverifiable),
            ("remote", "geom", Unverifiable),
            ("nope", "geom", NotFound),
            ("plain", "nope", NotFound),
        ];
        let targets: Vec<_> = cases
            .iter()
            .map(|(table, geom, _)| {
                (
                    "mvt_health_test".to_string(),
                    table.to_string(),
                    geom.to_string(),
                )
            })
            .collect();
        let statuses = query_spatial_index_statuses(&pool, &targets).await.unwrap();

        sqlx::raw_sql("DROP SCHEMA mvt_health_test CASCADE; DROP SERVER mvt_health_srv CASCADE;")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(statuses, cases.map(|(_, _, expected)| expected));
    }
}
