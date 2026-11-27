# Distinct Field Values for a Catalog Layer — Design

**Date:** 2026-11-26
**Status:** Approved by user (brainstorming session)
**Scope:** A new read-only mvt-rs endpoint that returns the distinct values
(with per-value record counts) of one field already exposed by a catalog
layer, bounded by cardinality so it can't be pointed at a high-cardinality
column (`id`, a UUID, …) on a huge table. Companion change in
mvt-server-mcp: one new MCP tool wrapping it. No other repo is touched.

## Problem

A model driving mvt-rs through mvt-server-mcp is regularly asked to color
or categorize a layer by a field's values (e.g. "color every department by
its name", "categorize layer A by field b"). It has no way to discover
those values today — `list_table_fields` only reports a column's name and
Postgres type, never its data. Without this, the model can only guess at
values or ask the human for them.

The naive fix — `SELECT DISTINCT field FROM table` — is unsafe to expose
generally: for a high-cardinality column (a primary key, a UUID, a
timestamp) on a large table, Postgres must scan and aggregate every row
before any `LIMIT` on the *output* can apply, so capping the response size
does not cap the query cost. The feature needs a cardinality guard that
rejects (or at least doesn't pay for) that case, not just a truncated
response.

## Decisions (locked during brainstorming, 2026-11-26)

1. **Scope: layer-based, not raw table-based.** The endpoint takes a
   catalog `layer_id` + field name, not a bare `schema`/`table`/`field`
   triple. It resolves the layer, then applies the layer's own `filter` SQL
   (`Layer.get_filter()`) the same way `services/tiles/builder.rs` already
   does for tile rendering — the distinct values of a filtered layer (e.g.
   "published = true") should reflect what that layer actually renders, not
   the whole underlying table. (Rejected alternative: a raw
   `database/distinct/{schema}/{table}/{field}` endpoint matching the
   `schemas`/`tables`/`fields` family — simpler, but blind to a layer's
   filter and not what the motivating use case needs.)
2. **Field must be one of the layer's own exposed fields** (`layer.fields`,
   the same list `build_layer_view` already restricts to in
   mvt-server-mcp), not any column of the underlying table. This keeps the
   surface consistent with what `list_layers`/`get_layer` already show a
   model, and avoids exposing a column the layer author deliberately left
   off.
3. **Type guard.** Reject fields whose Postgres type can't sensibly be
   "distinct-valued" for categorization: `geometry`/`geography`, `json`/
   `jsonb`, `bytea`, and array types. Use the same `udt` lookup
   `query_fields` already does for this.
4. **Always return per-value counts, ordered by frequency descending.**
   `GROUP BY field, COUNT(*)`, not a bare `DISTINCT`. This is what makes a
   truncated response still useful for categorization: the N most common
   values, with the ones that would get lumped into a style's fallback/
   "other" bucket implicitly identified as whatever didn't make the cut.
5. **Cardinality guard: estimate before running the real query**, mirroring
   the estimate-then-fallback pattern `db/metadata.rs::query_extent` already
   uses (`ST_EstimatedExtent` first, real `ST_Extent` scan only if that
   comes back empty). Concretely:
   - Look up `pg_stats.n_distinct` for `(schema, table, field)` — a catalog
     read, not a table scan. Convert to an absolute estimate: if
     `n_distinct >= 0`, use it as-is; if negative, Postgres's convention is
     "approximately `-n_distinct * reltuples` distinct values", so multiply
     by `pg_class.reltuples` for that table.
   - If the estimate exists and `estimate > server_max * SAFETY_MARGIN`
     (margin because `ANALYZE` statistics can be stale or approximate —
     pick `3` so a stats-driven false rejection near the limit is
     unlikely), reject immediately with an error that states the estimate
     and the limit, without running the real query. **Crucially, this
     compares against `server_max` (`max_distinct_values`, decision 7),
     not against a smaller caller-supplied `?limit=`.** The guard exists
     to catch genuinely pathological cardinality (a UUID or timestamp
     column on a big table) independent of what the caller happened to
     ask for — it is not a second, stricter version of the output
     truncation in decision 6. A caller requesting `?limit=5` on a field
     with 16 distinct values must still get a normal truncated response
     (`truncated: true`, 5 values back), not a rejection; only a field
     whose real cardinality is orders of magnitude beyond the *server's*
     ceiling should ever be rejected outright.
   - If no estimate is available (column never `ANALYZE`d) or it's under
     the margin, proceed to the real query.
   - This guard runs against the *table*, before the layer's `filter` is
     applied, so it's necessarily conservative (a filter that drops most
     rows could make the real cardinality much lower than the table-wide
     estimate). That's an accepted, documented limitation — it can only
     ever over-reject a filtered layer, never under-protect an unfiltered
     one.
6. **Truncation, not rejection, once the guard is passed.** The real query
   is `SELECT field, COUNT(*) FROM table [WHERE filter] GROUP BY field
   ORDER BY COUNT(*) DESC LIMIT (limit + 1)`. If it returns `limit + 1`
   rows, drop the last one and set `truncated: true` on the response.
7. **Limit is server-configurable, with an optional smaller per-request
   override.** New `max_distinct_values` setting alongside the existing
   `pool_min`/`pool_max` in `PostgresDatabasesConfig`
   (`src/config/settings.rs`), with a default (pick `100`). An optional
   `?limit=N` query param may request fewer than the server max; requesting
   more than the server max is clamped to it, not an error.
8. **Preserve each value's native JSON type**, not stringified. A field's
   values travel into vector tiles as whatever Postgres type they are
   (number, string, bool); if this endpoint stringified everything, a
   model composing a MapLibre `match`/`case` expression against the real
   tile data would get type mismatches. A SQL `NULL` group is reported as
   JSON `null`, not the string `"null"`.
9. **Companion mvt-server-mcp tool**, following the existing
   `list_table_fields` tool pattern (thin wrapper, `success_json`/
   `client_error_to_tool_result`), not a bigger change to that server.

## Design

### mvt-rs: model & queries (`src/db/metadata.rs`)

New types, alongside the existing `Schema`/`Table`/`Field`/`Srid`:

```rust
#[derive(Serialize, Debug)]
pub struct DistinctValue {
    pub value: serde_json::Value, // native type: string, number, bool, or null
    pub count: i64,
}

#[derive(Serialize, Debug)]
pub struct DistinctValuesResult {
    pub field: String,
    pub limit: u32,
    pub truncated: bool,
    pub values: Vec<DistinctValue>,
}
```

Two new functions:

- `estimate_distinct_count(database_id, schema, table, field) -> AppResult<Option<i64>>`
  — queries `pg_stats`/`pg_class` as described in decision 5, returns
  `None` when no estimate exists.
- `query_distinct_values(database_id, schema, table, field, filter: &str, limit: u32) -> AppResult<DistinctValuesResult>`
  (`filter` empty means "no filter" — see the handler section below for why
  this isn't an `Option`)
  — runs the `GROUP BY ... LIMIT limit + 1` query from decision 6.
  Identifiers (`schema`, `table`, `field`) go through the existing
  `escape_identifier` helper in this module, exactly like `query_extent`'s
  manual-SQL fallback does; `filter`, when present, is appended as
  `WHERE ({filter})` the same way `services/tiles/builder.rs` already
  builds its `WHERE` clause from `layer.get_filter()` — including running
  it through the existing `validate_filter` guard first (decision from the
  existing filter-injection defenses in `services/utils.rs`), since this is
  user-authored layer config, same trust level as the tile path.

  Because the column's SQL type varies per call, this can't use a single
  `#[derive(FromRow)]` struct the way other functions in this module do.
  Fetch with `sqlx::query(...)` (not `query_as`), and for each row build the
  `serde_json::Value` by matching on the field's `udt` (already known from
  `query_fields`, fetched once before this call) — map `int2`/`int4`/`int8`
  to `Value::from(row.try_get::<i64,_>(...))`, `float4`/`float8`/`numeric`
  to `f64`, `bool` to `bool`, everything else to `String`; a SQL `NULL`
  becomes `Value::Null` regardless of column type.

### mvt-rs: route & handler

New route, nested under the existing layer-by-id group in
`build_api_catalog_routes()` (`src/routes.rs`), alongside `publish` and
`cache`:

```
GET /api/admin/catalog/layer/{id}/distinct/{field}?limit=N
```

Same auth hoops as the rest of that nest
(`jwt_auth_handler` → `validate_token` → `require_api_admin`).

New handler (in `src/api/catalog.rs`, next to the other layer-by-id
handlers):

1. Resolve the layer by `id` from the catalog — same lookup the other
   layer-by-id handlers in `api/catalog.rs` already use:
   `catalog.find_layer_by_id(&id, StateLayer::Any)`. 404
   (`AppError::NotFound`) if missing.
2. Reject if `field` isn't in `layer.fields` — 400 (`AppError::InvalidInput`
   or equivalent existing variant), naming the field and listing the
   layer's actual fields in the error message.
3. Call `query_fields(layer.database_id.clone(), layer.schema.clone(),
   layer.table_name.clone())` (already exists — note it takes its `schema`/
   `table` args by value, not by reference, so callers clone, same as
   every other call site in this module), find `field`'s `udt`. Reject
   disallowed types per decision 3 — same error variant/style as step 2.
4. Compute `server_max` (the configured `max_distinct_values`) and call
   `estimate_distinct_count`. If it returns `Some(n)` and
   `n > server_max * 3`, reject with a 422 (`UNPROCESSABLE_ENTITY`)
   error stating the estimate and `server_max` — **not** the caller's
   `?limit=`, which hasn't been clamped yet at this point and must never
   be the guard's threshold (see decision 5). **No existing `AppError`
   variant maps to 422** — the codebase's only similar precedent is
   `Conflict` (409), added in the Phase 2 admin-API spec for a different
   semantic ("resource is in a conflicting state"), which doesn't fit
   here. Add a new variant (e.g. `AppError::TooManyDistinctValues(String)`)
   mapped to 422 in `error.rs`'s `status_code()`/`EndpointOutRegister`,
   following the exact mechanics used when `Conflict` was added.
5. Compute `effective_limit = min(query_param_limit.unwrap_or(server_max), server_max)`.
6. Call `query_distinct_values(..., &layer.get_filter(), effective_limit)`
   and return it as `Json<DistinctValuesResult>`, matching the
   `AppResult<Json<T>>` idiom `api/database.rs` already uses. Note
   `Layer::get_filter()` returns `String` (empty when unset, via
   `unwrap_or("")`), not `Option<String>` — `query_distinct_values` checks
   `filter.is_empty()` to decide whether to append a `WHERE` clause, the
   same way `services/tiles/builder.rs` already does, rather than taking
   an `Option`.

### Settings

`src/config/settings.rs`, `PostgresDatabasesConfig`:

```rust
#[serde(default = "default_max_distinct_values")]
pub max_distinct_values: u32,
```

with `default_max_distinct_values() -> u32 { 100 }`, plus the matching
`.set_default("postgres_databases.max_distinct_values", 100)?` in
`Settings::new()`, following the exact pattern `pool_min`/`pool_max`
already use (including `MVT_POSTGRES_DATABASES__MAX_DISTINCT_VALUES` env
override for free, via the existing `Environment::with_prefix` source).

### mvt-server-mcp: new tool

`src/tools.rs`, same shape as `list_table_fields`:

```rust
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetDistinctFieldValuesRequest {
    pub layer_id: String,
    pub field: String,
    pub limit: Option<u32>,
}
```

New `MvtRsClient` method (`src/mvt_rs_client.rs`) calling
`GET /api/admin/catalog/layer/{layer_id}/distinct/{field}` with an optional
`limit` query param, authenticated the same way `list_database_fields`
already is (`get_authorized`). New `RemoteDistinctValuesResult` /
`DistinctValuesView` pair if a view transform is warranted (likely a
pass-through, given decision 8 already shapes the wire JSON for direct
model consumption) — follow whatever `catalog_view.rs` already does for
the simplest existing case (`CategoryView`) rather than inventing a new
pattern.

Tool description should tell the model explicitly: this is scoped to one
layer's own exposed fields, the response may be truncated to the most
common values (check `truncated`), and a rejection naming an estimate means
the field is too high-cardinality to categorize by — pick a different
field or ask the human. This mirrors how existing tool descriptions in
this file (e.g. `list_table_fields`, `update_layer`) already spell out
caller-facing constraints rather than leaving them implicit.

### Testing

**Correction from the builder-check pass:** the original draft of this
section assumed `src/db/metadata.rs`'s existing tests (and `src/db/tests.rs`
generally) were integration tests running against a real Postgres
database, and planned to extend that harness. That's wrong — `db/tests.rs`
has exactly one test (environment-variable-name parsing) and touches no
database; grep across the whole repo (`filters/tests.rs`, `auth/tests.rs`,
`services/tests.rs`, `services/tiles/tests.rs`, `tests/integration/*`)
turns up no Postgres-backed test harness anywhere — not testcontainers, not
a docker-compose fixture, nothing. Every existing function in this module
that runs real SQL against Postgres (`query_schemas`, `query_tables`,
`query_extent`, etc.) has **no automated test at all**; it's verified by
manual/e2e use against a real instance. This feature should follow that
same existing practice, not invent new test infrastructure as a side
effect of this change (that's a separate, bigger decision if ever wanted):

- Pure-logic unit tests only, for the parts that don't need a live
  database: converting a negative `pg_stats.n_distinct` to an absolute
  estimate via `reltuples` (`estimate_distinct_count`'s math, factored out
  as a plain function so it's testable without a connection); the
  type-guard allow/deny list (decision 3); the truncation decision (does
  `limit + 1` rows in ⇒ `truncated: true` and `limit` rows out — testable
  against a `Vec` without touching SQL); identifier escaping, following
  the existing `suggested_spatial_index_sql_escapes_*` tests in this same
  file as the template.
- Everything that actually runs SQL (`estimate_distinct_count`'s `pg_stats`
  query, `query_distinct_values`'s `GROUP BY`, the handler end-to-end)
  gets verified manually against a real mvt-rs instance before calling the
  task done, same as the rest of this module — no new `#[sqlx::test]`/
  testcontainers harness is introduced for this feature.
- mvt-server-mcp: unit tests for the new tool/client method following the
  existing `wiremock`-based tests in `mvt_rs_client.rs`'s `#[cfg(test)]`
  module (request shape, limit param forwarding, error passthrough).

## Out of scope

- Any UI (HTML admin panel) surface for this — API/MCP only, per the
  motivating use case (a model driving styling decisions, not a human
  browsing the admin panel). Could be added later as its own change.
- Raw `schema`/`table`/`field` variant (rejected alternative in decision
  1) — only the layer-scoped endpoint ships.
- Any attempt to auto-bucket low-frequency values into an "other" category
  server-side — the endpoint reports the truncation; deciding what to do
  with it (fold into a style's fallback color, ask the human, pick fewer
  fields) is left to the caller.
- Changing `estimate_distinct_count`'s guard to account for the layer's
  `filter` (e.g. running `EXPLAIN` on the filtered query to get a row-
  estimate) — noted as a known conservative-only limitation in decision 5,
  not solved here.
