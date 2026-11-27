# Layer Distinct Field Values Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a read-only mvt-rs endpoint that returns the distinct values (with per-value counts) of one field a catalog layer already exposes, bounded by a cardinality guard, plus a matching mvt-server-mcp tool — so a model can discover a field's real values before using them to color/categorize a layer.

**Architecture:** mvt-rs gets two new `db/metadata.rs` query functions (a cheap `pg_stats`-based cardinality estimate, and the real `GROUP BY ... LIMIT` query), a new `api/catalog.rs` handler nested under the existing `catalog/layer/{id}` route, a new `AppError` variant for the 422 guard rejection, and a new server setting for the max cardinality. mvt-server-mcp gets a thin client method plus one new `#[tool]`, following the existing `list_table_fields` shape exactly.

**Tech Stack:** Rust, salvo, sqlx/Postgres (mvt-rs); Rust, rmcp, reqwest (mvt-server-mcp). Two separate repos/crates in the same working tree (`mvt-rs/`, `mvt-server-mcp/` below, relative to `/home/jose/trabajos/mvt-project/`).

**Spec:** `mvt-rs/docs/superpowers/specs/2026-11-26-layer-distinct-field-values-design.md`

## Global Constraints

- Field must be one of `layer.fields` — never an arbitrary column of the underlying table.
- Disallowed field types (reject, don't query): `geometry`, `geography`, `json`, `jsonb`, `bytea`, and any array type (Postgres array `udt` names are prefixed `_`, e.g. `_int4`, `_text`).
- Cardinality guard compares the `pg_stats`-based estimate against `server_max * 3` (the server's configured `max_distinct_values`, **not** the caller's `?limit=`) and rejects with HTTP 422 when exceeded.
- Real query is `GROUP BY field ORDER BY COUNT(*) DESC LIMIT (effective_limit + 1)`; getting back `effective_limit + 1` rows means `truncated: true` and only `effective_limit` rows are returned.
- `effective_limit = clamp(requested ?limit, 1, server_max)`; `server_max` defaults to `100`, configurable via `PostgresDatabasesConfig.max_distinct_values`.
- Each returned value keeps its native JSON type (string/number/bool); a SQL `NULL` group is JSON `null`, never the string `"null"`.
- Layer's own `filter` SQL (if non-empty) is applied via `WHERE (filter)`, run through the existing `validate_filter` guard first.
- No new Postgres-backed automated test harness is introduced — SQL-executing functions are verified manually against a real mvt-rs instance; only pure logic gets automated unit tests (matches this module's existing practice).

## Review Focus

- A field whose values include a SQL `NULL` must come back as JSON `null` for that group, not the string `"null"` and not a decode panic/error.
- A field with exactly `effective_limit` distinct values (not one more) must come back with `truncated: false` — off-by-one in the truncation check is the classic bug here.
- `?limit=0` or an absent `?limit` must not reach the SQL layer as `LIMIT 0` or `LIMIT NULL` — both must clamp to a sane positive value before any query runs.
- A field type the guard doesn't explicitly recognize (e.g. `uuid`, `date`, `inet`) must be *allowed*, not rejected — the type guard is a denylist of known-bad types, not an allowlist of known-good ones.
- The cardinality guard must key off the server's configured max, not a small caller-supplied `?limit=` — a field with a modest number of distinct values must truncate normally even when the caller asked for very few.

---

### Task 1: Pure helpers in `db/metadata.rs`

**Files:**
- Modify: `mvt-rs/src/db/metadata.rs`

**Interfaces:**
- Produces: `pub fn estimate_from_n_distinct(n_distinct: f64, reltuples: f64) -> i64`, `pub fn is_distinct_allowed_udt(udt: &str) -> bool`, `pub fn truncate_with_flag<T>(rows: Vec<T>, limit: usize) -> (Vec<T>, bool)`, `pub fn null_or_value<T: Into<serde_json::Value>>(v: Option<T>) -> serde_json::Value`. Later tasks (4, 5, 6) call all four.

- [ ] **Step 1: Write the failing tests**

```rust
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
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cd mvt-rs && cargo test db::metadata:: 2>&1 | tail -30`
Expected: FAIL to compile — the four functions don't exist yet.

- [ ] **Step 3: Implement the four functions in `mvt-rs/src/db/metadata.rs`**

Place them above the existing `#[cfg(test)] mod tests` block, near `escape_identifier`. `estimate_from_n_distinct`: if `n_distinct >= 0.0`, round and cast; else `(-n_distinct * reltuples).round() as i64`. `is_distinct_allowed_udt`: deny if `udt.starts_with('_')` or `matches!(udt, "geometry" | "geography" | "json" | "jsonb" | "bytea")`, allow otherwise. `truncate_with_flag`: if `rows.len() > limit`, `rows.truncate(limit)` and return `true`; else return `false` unchanged. `null_or_value`: `v.map(Into::into).unwrap_or(serde_json::Value::Null)`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cd mvt-rs && cargo test db::metadata:: 2>&1 | tail -30`
Expected: all PASS.

- [ ] **Step 5: Commit**

```bash
cd mvt-rs
git add src/db/metadata.rs
git commit -m "feat: add pure helpers for distinct-field-values cardinality/type/truncation logic"
```

---

### Task 2: `AppError::TooManyDistinctValues` → 422

**Files:**
- Modify: `mvt-rs/src/error.rs`

**Interfaces:**
- Produces: `AppError::TooManyDistinctValues(String)`, mapped to `StatusCode::UNPROCESSABLE_ENTITY`. Task 6's handler constructs and returns it.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn too_many_distinct_values_maps_to_422() {
    let err = AppError::TooManyDistinctValues("estimate 500000 exceeds limit 300".into());
    assert_eq!(err.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
}
```

Add this inside `error.rs`'s own `#[cfg(test)] mod tests` block if one exists; if not, add one at the end of the file following the convention used elsewhere in this codebase (plain `#[test]` functions, no fixtures needed).

- [ ] **Step 2: Run test to verify it fails**

Run: `cd mvt-rs && cargo test too_many_distinct_values 2>&1 | tail -20`
Expected: FAIL to compile — variant doesn't exist.

- [ ] **Step 3: Add the variant**

Add to the `AppError` enum: `#[error("Too many distinct values: {0}")] TooManyDistinctValues(String),`. In `status_code()`, add `Self::TooManyDistinctValues(_) => StatusCode::UNPROCESSABLE_ENTITY,` to the match. In `EndpointOutRegister::register`, add `(StatusCode::UNPROCESSABLE_ENTITY, "The field's estimated cardinality exceeds what can be returned.")` to the response list.

- [ ] **Step 4: Run test to verify it passes**

Run: `cd mvt-rs && cargo test too_many_distinct_values 2>&1 | tail -20`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cd mvt-rs
git add src/error.rs
git commit -m "feat: add 422 AppError variant for the distinct-values cardinality guard"
```

---

### Task 3: `max_distinct_values` setting

**Files:**
- Modify: `mvt-rs/src/config/settings.rs`

**Interfaces:**
- Produces: `PostgresDatabasesConfig.max_distinct_values: u32` (default `100`). Task 6's handler reads it via the existing global settings accessor (same one `pool_min`/`pool_max` already go through).

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn default_max_distinct_values_is_100() {
    assert_eq!(default_max_distinct_values(), 100);
}
```

Add inside a `#[cfg(test)] mod tests` block in `settings.rs` (create one if this file doesn't have one yet — check first).

- [ ] **Step 2: Run test to verify it fails**

Run: `cd mvt-rs && cargo test default_max_distinct_values 2>&1 | tail -20`
Expected: FAIL to compile.

- [ ] **Step 3: Add the field and default**

In `PostgresDatabasesConfig`, add `#[serde(default = "default_max_distinct_values")] pub max_distinct_values: u32,` alongside `pool_min`/`pool_max`. Add `fn default_max_distinct_values() -> u32 { 100 }` next to `default_pool_min`/`default_pool_max`. In `Settings::new()`, add `.set_default("postgres_databases.max_distinct_values", 100)?` next to the existing `pool_min`/`pool_max` defaults.

- [ ] **Step 4: Run test to verify it passes, and that the crate still builds**

Run: `cd mvt-rs && cargo test default_max_distinct_values 2>&1 | tail -20 && cargo build 2>&1 | tail -20`
Expected: test PASSes; build succeeds (confirms `Settings::new()`'s new `.set_default` call compiles).

- [ ] **Step 5: Commit**

```bash
cd mvt-rs
git add src/config/settings.rs
git commit -m "feat: add configurable max_distinct_values server setting (default 100)"
```

---

### Task 4: `DistinctValue`/`DistinctValuesResult` types + `query_distinct_values`

**Files:**
- Modify: `mvt-rs/src/db/metadata.rs`

**Interfaces:**
- Consumes: `truncate_with_flag`, `null_or_value` (Task 1); `escape_identifier` (existing, same file); `validate_filter` (existing, `crate::services::utils`).
- Produces: `#[derive(Serialize, Debug)] pub struct DistinctValue { pub value: serde_json::Value, pub count: i64 }`; `#[derive(Serialize, Debug)] pub struct DistinctValuesResult { pub field: String, pub limit: u32, pub truncated: bool, pub values: Vec<DistinctValue> }`; `pub async fn query_distinct_values(database_id: &str, schema: &str, table: &str, field: &str, udt: &str, filter: &str, limit: u32) -> AppResult<DistinctValuesResult>`. Task 6's handler calls this.

No automated test for this function per the Global Constraints (it runs real SQL against Postgres, and this module has no DB-backed test harness today). It's verified manually in Task 7.

- [ ] **Step 1: Implement `query_distinct_values`**

Build the query as:

```sql
SELECT {field} AS value, COUNT(*) AS count
FROM {schema}.{table}
[WHERE ({filter})]
GROUP BY {field}
ORDER BY COUNT(*) DESC
LIMIT {limit + 1}
```

(no `::text` cast — decision 8 in the spec requires the value's *native*
JSON type, not a stringified one) with `schema`/`table`/`field` through
`escape_identifier` (same as `query_extent`'s manual-SQL fallback), and
`filter` appended only `if !filter.is_empty()`, after calling
`validate_filter(filter)?` first. Because the column's real SQL type
varies per call and can't be known at compile time, fetch rows with
`sqlx::query(&sql).fetch_all(&pg_pool).await?` (not `query_as`), and for
each row decode `count: i64` normally, and decode the grouped `value`
according to `udt` (passed in — the caller already looked it up via
`query_fields`, see Task 6), using `null_or_value` in each arm: `"int2" |
"int4" | "int8" => null_or_value(row.try_get::<Option<i64>, _>("value")?)`,
`"float4" | "float8" | "numeric" => null_or_value(row.try_get::<Option<f64>, _>("value")?)`,
`"bool" => null_or_value(row.try_get::<Option<bool>, _>("value")?)`,
everything else `=> null_or_value(row.try_get::<Option<String>, _>("value")?)`.
Collect into `Vec<DistinctValue>`, then
`let (values, truncated) = truncate_with_flag(values, limit as usize);`
and return `DistinctValuesResult { field: field.to_string(), limit, truncated, values }`.

- [ ] **Step 2: Build check**

Run: `cd mvt-rs && cargo build 2>&1 | tail -40`
Expected: builds clean (warnings only if any pre-existing).

- [ ] **Step 3: Commit**

```bash
cd mvt-rs
git add src/db/metadata.rs
git commit -m "feat: add query_distinct_values for layer field value discovery"
```

---

### Task 5: `estimate_distinct_count`

**Files:**
- Modify: `mvt-rs/src/db/metadata.rs`

**Interfaces:**
- Consumes: `estimate_from_n_distinct` (Task 1).
- Produces: `pub async fn estimate_distinct_count(database_id: &str, schema: &str, table: &str, field: &str) -> AppResult<Option<i64>>`. Task 6's handler calls this.

No automated test per the Global Constraints (real SQL against Postgres catalog views); verified manually in Task 7.

- [ ] **Step 1: Implement `estimate_distinct_count`**

Query:

```sql
SELECT s.n_distinct, c.reltuples
FROM pg_stats s
JOIN pg_class c ON c.relname = s.tablename
JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = s.schemaname
WHERE s.schemaname = $1 AND s.tablename = $2 AND s.attname = $3
```

bound to `(schema, table, field)`. `fetch_optional`. If no row (never `ANALYZE`d, or view), return `Ok(None)`. Otherwise decode `n_distinct: f64` and `reltuples: f64`, and return `Ok(Some(estimate_from_n_distinct(n_distinct, reltuples)))`.

- [ ] **Step 2: Build check**

Run: `cd mvt-rs && cargo build 2>&1 | tail -40`
Expected: builds clean.

- [ ] **Step 3: Commit**

```bash
cd mvt-rs
git add src/db/metadata.rs
git commit -m "feat: add estimate_distinct_count for the cardinality guard"
```

---

### Task 6: Guard/limit pure helpers + the `distinct_values` handler + route

**Files:**
- Modify: `mvt-rs/src/api/catalog.rs`
- Modify: `mvt-rs/src/routes.rs`

**Interfaces:**
- Consumes: `catalog::find_layer_by_id` (existing, same pattern as `delete_layer_cache` in this file); `query_fields` (existing, `crate::db::metadata`); `estimate_distinct_count`, `query_distinct_values`, `DistinctValuesResult` (Task 4, 5); `AppError::TooManyDistinctValues` (Task 2); the server's `max_distinct_values` setting (Task 3, via however this codebase's global `Settings` is already read elsewhere — follow the existing accessor pattern, e.g. `get_settings()`/similar used by other handlers for other config values).
- Produces: `pub fn clamp_limit(requested: Option<u32>, server_max: u32) -> u32`, `pub fn cardinality_guard_exceeded(estimate: Option<i64>, server_max: u32) -> bool` (both pure, unit-tested here), and the `#[handler] pub async fn distinct_values(req: &mut Request, res: &mut Response) -> AppResult<()>` wired into the route table. Task 9 (mvt-server-mcp) calls this route over HTTP.

- [ ] **Step 1: Write the failing tests for the two pure helpers**

```rust
#[test]
fn clamp_limit_defaults_to_server_max_when_absent() {
    assert_eq!(clamp_limit(None, 100), 100);
}

#[test]
fn clamp_limit_clamps_zero_up_to_one() {
    assert_eq!(clamp_limit(Some(0), 100), 1);
}

#[test]
fn clamp_limit_clamps_above_server_max_down_to_it() {
    assert_eq!(clamp_limit(Some(9999), 100), 100);
}

#[test]
fn clamp_limit_passes_through_a_reasonable_value() {
    assert_eq!(clamp_limit(Some(5), 100), 5);
}

#[test]
fn cardinality_guard_uses_server_max_not_a_small_requested_limit() {
    // 16 distinct values must NOT trip the guard even though the caller
    // only asked for ?limit=5 — the guard keys off server_max (100), not
    // the caller's limit. This is the bug the brainstorming review caught.
    assert!(!cardinality_guard_exceeded(Some(16), 100));
}

#[test]
fn cardinality_guard_trips_well_beyond_server_max() {
    assert!(cardinality_guard_exceeded(Some(100_000), 100));
}

#[test]
fn cardinality_guard_does_not_trip_when_no_estimate_available() {
    assert!(!cardinality_guard_exceeded(None, 100));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cd mvt-rs && cargo test clamp_limit cardinality_guard 2>&1 | tail -30`
Expected: FAIL to compile.

- [ ] **Step 3: Implement the two pure helpers in `api/catalog.rs`**

`clamp_limit`: `requested.unwrap_or(server_max).clamp(1, server_max)`. `cardinality_guard_exceeded`: `estimate.is_some_and(|n| n > server_max as i64 * 3)`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cd mvt-rs && cargo test clamp_limit cardinality_guard 2>&1 | tail -30`
Expected: PASS.

- [ ] **Step 5: Implement the `distinct_values` handler**

In `api/catalog.rs`:

```rust
#[handler]
pub async fn distinct_values(req: &mut Request, res: &mut Response) -> AppResult<()> {
```

Steps inside: read `id` and `field` path params (`AppError::RequestParamError` if missing, matching this file's existing handlers); read optional `?limit=` query param as `Option<u32>`; look up the layer via `catalog.find_layer_by_id(&id, StateLayer::Any)` under `get_catalog().await.read().await` (`AppError::NotFound` if absent, matching `delete_layer_cache`'s exact pattern); `AppError::InvalidInput` if `field` isn't in `layer.fields` (list the layer's real fields in the message); call `query_fields(layer.database_id.clone(), layer.schema.clone(), layer.table_name.clone())`, find `field`'s `udt`, reject with `AppError::InvalidInput` if `!is_distinct_allowed_udt(udt)`; read `server_max` from settings; call `estimate_distinct_count`, reject with `AppError::TooManyDistinctValues` (message includes the estimate and `server_max`) if `cardinality_guard_exceeded(..)`; compute `effective_limit = clamp_limit(requested, server_max)`; call `query_distinct_values(&layer.database_id, &layer.schema, &layer.table_name, field, udt, &layer.get_filter(), effective_limit)`; `res.render(Json(&result)); Ok(())` — following this file's existing `res.render(Json(...))` + `AppResult<()>` idiom (not `api/database.rs`'s `AppResult<Json<T>>` idiom — this handler lives in `catalog.rs`, so it matches its neighbors here).

- [ ] **Step 6: Wire the route**

In `routes.rs`, inside `build_api_catalog_routes()`, add alongside the existing `publish`/`cache` pushes under the `{id}` nest:

```rust
.push(Router::with_path("distinct/{field}").get(api::catalog::distinct_values))
```

- [ ] **Step 7: Build check**

Run: `cd mvt-rs && cargo build 2>&1 | tail -40 && cargo test 2>&1 | tail -60`
Expected: builds clean; full existing test suite plus this plan's new tests all PASS.

- [ ] **Step 8: Commit**

```bash
cd mvt-rs
git add src/api/catalog.rs src/routes.rs
git commit -m "feat: add GET /api/admin/catalog/layer/{id}/distinct/{field} endpoint"
```

---

### Task 7: mvt-rs manual smoke test against a real instance

**Files:** none (verification-only task; no code changes).

- [ ] **Step 1: Start/confirm the local mvt-rs instance is running**

Use the existing local dev instance (127.0.0.1:5887) if already running, or `cd mvt-rs && cargo run`.

- [ ] **Step 2: Pick a real published layer with a low-cardinality categorical field**

Via `GET /api/catalog/layer`, find a layer id and one of its `fields` entries that's a text/category column (e.g. a department/status/type name).

- [ ] **Step 3: Call the new endpoint and confirm the happy path**

`GET /api/admin/catalog/layer/{id}/distinct/{field}` (authenticated as admin). Confirm: `values` sorted by `count` descending, `truncated: false` if the field's real cardinality is under 100, value types match the column's Postgres type (string stays a JSON string, an integer category code comes back as a JSON number, not a string).

- [ ] **Step 4: Confirm truncation**

Call with `?limit=2` against a field with more than 2 distinct values. Confirm `truncated: true` and exactly 2 values returned, the 2 most frequent.

- [ ] **Step 5: Confirm the cardinality guard**

Call against a high-cardinality column (e.g. the layer's primary key field, if it happens to be in `layer.fields` — otherwise temporarily add it to a test layer's `fields` for this check only). Confirm HTTP 422 with a message naming the estimate and the limit, and that it returns fast (no long scan).

- [ ] **Step 6: Confirm the type guard and the "field not in layer.fields" guard**

Call with a `field` that's the layer's geometry column, or any column not listed in the layer's own `fields` — confirm 400 in both cases with a message that is specific about why.

- [ ] **Step 7: Confirm filtered layers respect their filter**

If a layer with a non-empty `filter` is available, confirm the returned values/counts reflect only rows matching that filter (cross-check manually, e.g. against a direct SQL query with the same `WHERE`).

- [ ] **Step 8: Note results**

No commit for this task — it's a verification gate for Task 6, not a code change. If any check fails, go back and fix Task 6 before proceeding.

---

### Task 8: mvt-server-mcp — `RemoteDistinctValue`/`RemoteDistinctValuesResult` + client method

**Files:**
- Modify: `mvt-server-mcp/src/mvt_rs_client.rs`

**Interfaces:**
- Consumes: `MvtRsClient::get_authorized` (existing).
- Produces: `#[derive(Debug, Clone, Deserialize, Serialize)] pub struct RemoteDistinctValue { pub value: serde_json::Value, pub count: i64 }`; `#[derive(Debug, Clone, Deserialize, Serialize)] pub struct RemoteDistinctValuesResult { pub field: String, pub limit: u32, pub truncated: bool, pub values: Vec<RemoteDistinctValue> }`; `pub async fn get_layer_distinct_values(&self, layer_id: &str, field: &str, limit: Option<u32>) -> Result<RemoteDistinctValuesResult, ClientError>`. Task 9 calls this.

- [ ] **Step 1: Write the failing test**

```rust
#[tokio::test]
async fn get_layer_distinct_values_sends_layer_id_field_and_optional_limit() {
    let server = MockServer::start().await;
    mount_login_success(&server, "tok-123").await;
    Mock::given(method("GET"))
        .and(path("/api/admin/catalog/layer/layer-1/distinct/status"))
        .and(query_param("limit", "5"))
        .and(bearer_token("tok-123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "field": "status",
            "limit": 5,
            "truncated": true,
            "values": [{"value": "active", "count": 120}, {"value": "closed", "count": 40}]
        })))
        .mount(&server)
        .await;

    let client = MvtRsClient::new(server.uri(), "user@example.com", "pw");
    let result = client
        .get_layer_distinct_values("layer-1", "status", Some(5))
        .await
        .expect("expected the distinct-values call to succeed");

    assert_eq!(result.field, "status");
    assert!(result.truncated);
    assert_eq!(result.values.len(), 2);
    assert_eq!(result.values[0].value, serde_json::json!("active"));
    assert_eq!(result.values[0].count, 120);
}

#[tokio::test]
async fn get_layer_distinct_values_omits_limit_query_param_when_not_given() {
    let server = MockServer::start().await;
    mount_login_success(&server, "tok-123").await;
    Mock::given(method("GET"))
        .and(path("/api/admin/catalog/layer/layer-1/distinct/status"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "field": "status", "limit": 100, "truncated": false, "values": []
        })))
        .mount(&server)
        .await;

    let client = MvtRsClient::new(server.uri(), "user@example.com", "pw");
    let result = client.get_layer_distinct_values("layer-1", "status", None).await;

    assert!(result.is_ok(), "expected Ok, got {result:?}");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cd mvt-server-mcp && cargo test get_layer_distinct_values 2>&1 | tail -30`
Expected: FAIL to compile — types/method don't exist.

- [ ] **Step 3: Implement the types and method**

Add the two structs near `RemoteField`/`RemoteDbTable`. Implement `get_layer_distinct_values` calling `self.get_authorized(&format!("/api/admin/catalog/layer/{layer_id}/distinct/{field}"), &query)` where `query` is `&[("limit", &limit.to_string())]` built conditionally — only include the `limit` pair when `limit.is_some()` (an empty slice `&[]` otherwise), matching how `list_database_schemas`/`list_database_tables` already build their query-param slices in this file.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cd mvt-server-mcp && cargo test get_layer_distinct_values 2>&1 | tail -30`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cd mvt-server-mcp
git add src/mvt_rs_client.rs
git commit -m "feat: add get_layer_distinct_values client method"
```

---

### Task 9: mvt-server-mcp — `get_distinct_field_values` tool

**Files:**
- Modify: `mvt-server-mcp/src/tools.rs`

**Interfaces:**
- Consumes: `MvtRsClient::get_layer_distinct_values` (Task 8); `success_json`, `client_error_to_tool_result` (existing, same file).
- Produces: a new `#[tool]`-annotated `async fn get_distinct_field_values` on `MvtMcpServer`, registered automatically via the existing `#[tool_router]` macro (no separate registration step — same as every other tool in this file).

- [ ] **Step 1: Write the failing test**

Following this file's existing test style (`success_json_renders_pretty_json_text_and_is_not_an_error`), add:

```rust
#[test]
fn distinct_values_success_json_round_trips() {
    let result = RemoteDistinctValuesResult {
        field: "status".into(),
        limit: 100,
        truncated: false,
        values: vec![RemoteDistinctValue { value: serde_json::json!("active"), count: 120 }],
    };

    let rendered = success_json(&result);

    assert_ne!(rendered.is_error, Some(true));
    let text = &rendered.content[0].as_text().unwrap().text;
    let round_tripped: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(round_tripped["field"], serde_json::json!("status"));
    assert_eq!(round_tripped["values"][0]["value"], serde_json::json!("active"));
}
```

(Import `RemoteDistinctValue`/`RemoteDistinctValuesResult` from `crate::mvt_rs_client` at the top of the test module, matching how this file already imports `FieldView`/`LayerView`.)

- [ ] **Step 2: Run test to verify it fails**

Run: `cd mvt-server-mcp && cargo test distinct_values_success_json 2>&1 | tail -30`
Expected: FAIL to compile — types not yet imported/used here (they exist from Task 8, but nothing in this file references them yet, so this specific test target doesn't exist until Step 3 wires the import).

- [ ] **Step 3: Implement the request struct and tool**

```rust
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetDistinctFieldValuesRequest {
    pub layer_id: String,
    pub field: String,
    pub limit: Option<u32>,
}
```

Add the `#[tool(description = "...")]` method on `impl MvtMcpServer` (inside the existing `#[tool_router] impl` block), mirroring `list_table_fields`'s shape exactly:

```rust
async fn get_distinct_field_values(
    &self,
    Parameters(req): Parameters<GetDistinctFieldValuesRequest>,
) -> Result<CallToolResult, McpError> {
    match self.client.get_layer_distinct_values(&req.layer_id, &req.field, req.limit).await {
        Ok(result) => Ok(success_json(&result)),
        Err(err) => Ok(client_error_to_tool_result(err)),
    }
}
```

Description text should tell the model: this is scoped to one of the layer's own exposed fields (use `get_layer` first to see them), the response may be `truncated` to the most common values, and a rejection naming an estimate means the field is too high-cardinality to categorize by — pick a different field instead of retrying with a larger `limit`.

- [ ] **Step 4: Run test to verify it passes**

Run: `cd mvt-server-mcp && cargo test distinct_values_success_json 2>&1 | tail -30`
Expected: PASS.

- [ ] **Step 5: Full build and test check for both crates**

Run: `cd mvt-server-mcp && cargo build && cargo test 2>&1 | tail -60`
Run: `cd mvt-rs && cargo build && cargo test 2>&1 | tail -60`
Expected: both build clean; full test suites pass.

- [ ] **Step 6: Commit**

```bash
cd mvt-server-mcp
git add src/tools.rs
git commit -m "feat: add get_distinct_field_values MCP tool"
```
