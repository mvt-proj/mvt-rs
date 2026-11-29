# Zoom-based geometry simplification + `zmax_do_not_simplify` rename — Design

**Date:** 2026-11-29
**Status:** Approved by user (brainstorming session)
**Scope:** Two independent but related changes to the catalog `Layer` model
and `services/tiles/builder.rs`:

1. A new opt-in per-layer setting that applies `ST_SimplifyPreserveTopology`
   to the rendered geometry below a configurable zoom, to reduce vertex
   count (and therefore tile size / encode cost / client render cost) for
   heavy geometries at zoomed-out levels.
2. A rename of the existing `zmax_do_not_simplify` field (and its default
   constant) to `zoom_full_detail`, because the old name reads backwards
   relative to what it actually does, and because it's about to sit right
   next to a genuinely different "simplify" concept that would otherwise
   collide with it in a user's head.

No other repo is touched. No external API consumers exist for this field
(webUI + mvt-rs's own JSON API are the only callers), so the rename is a
breaking change to nothing outside this app, and a pure `ALTER TABLE …
RENAME COLUMN` preserves every existing stored value.

## Problem

### 1. No way to cheaply render heavy geometries at low zoom

`services/tiles/builder.rs::build_sql_template` always does
`ST_AsMVTGeom(ST_Transform({geom}, 3857), …)` with the full, unsimplified
source geometry. For a layer with vertex-heavy features (administrative
boundaries, coastlines, dissolved parcel unions, anything imported from
OSM) viewed at a zoomed-out level, every vertex still gets transformed,
clipped, and quantized by `ST_AsMVTGeom`, then varint-encoded into the MVT
output, even though most of that detail collapses to the same output pixel
once rendered. This costs server CPU (clip + encode), tile bytes (transfer,
cache storage), and client CPU (parse + render) — with zero benefit, since
none of that detail survives rendering at that zoom anyway.

### 2. `zmax_do_not_simplify` reads backwards

`src/models/catalog.rs` and `src/services/tiles/builder.rs` already have a
mechanism for zoom-dependent tile tuning, used today (per the user, during
brainstorming) to fix irregular parcels where the "identify" click tool
would pick a neighboring parcel: at low zoom, `buffer`/`extent` favor smooth
continuous rendering (larger buffer is fine); at high zoom, where a user
is clicking to identify one specific parcel, the server switches to
`buffer_do_not_simplify`/`extent_do_not_simplify` (tighter buffer, higher
extent) so a neighbor's buffered geometry doesn't bleed into the clicked
tile and the parcel boundary isn't distorted by coarse quantization.

The switch condition is `z >= zmax_do_not_simplify` (`builder.rs:152`). The
name reads as if it were an upper bound ("the z-max for not simplifying"),
but it's used as a **floor** — "from this zoom upward, use the
full-detail/no-bleed values". That's backwards from what `zmax` suggests,
and it's about to sit next to a real `ST_Simplify`-based feature that could
easily be confused with it despite being conceptually unrelated (one tunes
clip/quantization precision for click accuracy; the other reduces vertex
count for render/transfer cost).

## Decisions (locked during brainstorming, 2026-11-29)

1. **Simplification function: `ST_SimplifyPreserveTopology`**, not plain
   `ST_Simplify`. Plain `ST_Simplify` can produce self-intersecting/invalid
   polygons at aggressive tolerances, which risks corrupting the tile or
   confusing downstream renderers; the preserve-topology variant costs a
   bit more but that cost is marginal next to tile generation as a whole.
2. **Tolerance unit: meters, applied after `ST_Transform(geom, 3857)`**,
   not in the layer's native SRID. This keeps the tolerance meaning
   consistent across layers regardless of source SRID (4326 degrees vs. an
   already-projected CRS), at the cost of not saving the `ST_Transform`
   step itself (it still runs over every original vertex — see "Performance
   rationale" below for why this is still worth it).
3. **Two new layer fields**, mirroring the existing `zmax_do_not_simplify` /
   `buffer_do_not_simplify` pattern (a zoom threshold field + a value field
   used once that threshold is crossed):
   - `zoom_simplify: Option<u32>` — when `z < zoom_simplify`, apply
     `ST_SimplifyPreserveTopology`. `0` or unset (`None`) = disabled. This
     direction (`<`, not `>=`) is intentionally the mirror image of
     `zoom_full_detail`: one says "below this zoom, simplify geometry
     for cost", the other says "at/above this zoom, use full-precision
     buffer/extent for click accuracy" — different axes, same shape.
   - `simplify_tolerance: Option<f64>` — tolerance in meters. Falls back to
     `DEFAULT_SIMPLIFY_TOLERANCE` (`10.0`) when `zoom_simplify` is active
     but no tolerance was set.
   - **Default `zoom_simplify = 0` means zero behavior change for every
     existing layer** — satisfies "must not break working installations".
4. **The spatial-index filter (`WHERE {geom} && …`) must never be
   simplified.** Only the geometry fed into `ST_AsMVTGeom` gets wrapped;
   the bbox filter and `IS NOT NULL` check keep using the raw indexed
   column, so the GiST index keeps being used exactly as today. This
   requires decoupling the SQL template's geometry placeholder, see
   "Template changes" below.
5. **Rename `zmax_do_not_simplify` → `zoom_full_detail`** (field, column,
   API key, form field, Rust getter, default const). Direction/semantics
   unchanged (`z >= zoom_full_detail` → use `buffer_do_not_simplify` /
   `extent_do_not_simplify`) — this is a pure rename, not a logic change.
   `buffer_do_not_simplify` / `extent_do_not_simplify` keep their names:
   those are value pairs, not thresholds, and "do not simplify" correctly
   describes what they're for (precise, unbuffered boundaries) — only the
   `zmax` threshold's name was wrong.
6. **Rename is a breaking DB/API/UI change, confirmed acceptable**: no
   external integrations exist against this field (user-confirmed) — only
   mvt-rs's own webUI and JSON API consume it. A plain
   `ALTER TABLE layers RENAME COLUMN zmax_do_not_simplify TO
   zoom_full_detail;` preserves every existing stored value (SQLite ≥
   3.25 supports `RENAME COLUMN`; this repo bundles 3.54.1). No data
   migration logic needed beyond the rename itself.

### Performance rationale (why simplification is worth it despite not saving `ST_Transform`)

Because simplification happens *after* the transform (decision 2),
`ST_Transform` still processes every original vertex — no savings there.
The win is entirely downstream of that: `ST_AsMVTGeom`'s clip cost scales
with vertex count, MVT encoding is dominated by per-vertex varint-encoded
geometry commands, and both tile size (storage + transfer) and client
parse/render cost scale the same way. For geometrically simple layers the
effect is negligible either way (and the extra function call is cheap);
for vertex-heavy layers at zoomed-out levels — the case this feature is
for — the reduction in encoded tile size and render cost is the
well-established reason tools like Tippecanoe/Mapnik simplify by zoom.
Note also that this mostly matters on cache misses or layers with
dynamic filters/Lua plugins (which already bypass the tile cache in
`get_tile`) — a fully cached, static layer pays this cost once per
invalidation window regardless.

## Design

### Migration

New file `migrations/20261129120000_zoom_simplify.sql`:

```sql
ALTER TABLE layers RENAME COLUMN zmax_do_not_simplify TO zoom_full_detail;
ALTER TABLE layers ADD COLUMN zoom_simplify INTEGER;
ALTER TABLE layers ADD COLUMN simplify_tolerance REAL;
```

### `src/config/consts.rs`

```rust
pub const DEFAULT_ZOOM_FULL_DETAIL: u32 = 16; // renamed from DEFAULT_ZMAX_DO_NOT_SIMPLIFY
pub const DEFAULT_ZOOM_SIMPLIFY: u32 = 0;
pub const DEFAULT_SIMPLIFY_TOLERANCE: f64 = 10.0;
```

### `src/models/catalog.rs` (`Layer`)

- Rename field `zmax_do_not_simplify: Option<u32>` → `zoom_full_detail: Option<u32>`.
- Rename getter `get_zmax_do_not_simplify()` → `get_zoom_full_detail()`
  (still falls back to `DEFAULT_ZOOM_FULL_DETAIL`).
- Add fields `zoom_simplify: Option<u32>`, `simplify_tolerance: Option<f64>`.
- Add getters `get_zoom_simplify() -> u32` (default `DEFAULT_ZOOM_SIMPLIFY`)
  and `get_simplify_tolerance() -> f64` (default `DEFAULT_SIMPLIFY_TOLERANCE`).
- `info_html()`: rename the "Zmax no-simplify" row to "Full detail from
  zoom", add two rows for the new fields, same `row(...)` pattern already
  used there.
- Doc comment on `zoom_full_detail` should describe the real motivation
  (click/identify precision via buffer+extent at high zoom), not just the
  mechanical "buffer/extent switch" description the old comment had.

### `src/config/layers.rs`

Mechanical rename of `zmax_do_not_simplify` → `zoom_full_detail` in
`get_layers`'s `row.get(...)` and the `Layer { … }` construction, plus
`create_layer`/`update_layer`'s `INSERT`/`UPDATE` column lists and
`.bind(...)` calls. Add `zoom_simplify`/`simplify_tolerance` the same way,
in both functions and both SQL statements (`row.get::<Option<i64>,_>` for
`simplify_tolerance` is wrong — it's `REAL`, so use
`row.get::<Option<f64>, _>("simplify_tolerance")` directly, no cast needed;
`zoom_simplify` follows the existing `Option<i32>` → `.map(|v| v as u32)`
pattern used for every other zoom/count field in this file).

### Template changes (`src/services/tiles/builder.rs`)

The template currently reuses a single `{geom}` placeholder for three
roles: the `ST_AsMVTGeom` argument, the bbox filter, and the `IS NOT NULL`
check. Per decision 4, the rendered (possibly simplified) geometry must be
decoupled from the filter geometry. New placeholder `{mvt_geom}` takes over
the `ST_AsMVTGeom` role; `{geom}` keeps the filter role only:

```rust
pub fn build_sql_template(sql_mode: &str) -> &'static str {
    match sql_mode {
        "CTE" => r#"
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
        "#,
        _ => r#"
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
        "#,
    }
}
```

`run_layer_query` gains a `mvt_geom_expr: &str` parameter (the full,
already-built expression — e.g. `"ST_Transform(geom, 3857)"` or
`"ST_SimplifyPreserveTopology(ST_Transform(geom, 3857), 10)"`), and its
`.replace(...)` chain replaces `{mvt_geom}` with it, independently of the
existing `{geom}` replacement (order between the two doesn't matter —
`"{mvt_geom}"` is not a substring of `"{geom}"` or vice versa):

```rust
let sql_query = sql_template
    .replace("{fields}", fields)
    .replace("{schema}", schema)
    .replace("{table}", table)
    .replace("{mvt_geom}", mvt_geom_expr)
    .replace("{geom}", geom_expr)
    .replace("{query_placeholder}", query_placeholder.unwrap_or(""))
    .replace("{limit_placeholder}", limit_clause);
```

`geom_expr` keeps its current meaning/role (raw column for the main query,
`ST_PointOnSurface(geom)` for the label query) — unchanged.

### Simplification expression (`query_database`)

Built once in `query_database`, before calling `run_layer_query` for the
main query:

```rust
let zoom_simplify = layer_conf.zoom_simplify.unwrap_or(DEFAULT_ZOOM_SIMPLIFY);
let mvt_geom_expr = if zoom_simplify > 0 && z < zoom_simplify {
    let tolerance = layer_conf.simplify_tolerance.unwrap_or(DEFAULT_SIMPLIFY_TOLERANCE);
    format!("ST_SimplifyPreserveTopology(ST_Transform({geom}, 3857), {tolerance})")
} else {
    format!("ST_Transform({geom}, 3857)")
};
```

`tolerance` (`f64`) is interpolated directly into the SQL string, the same
trust level as `fields`/`schema`/`table`/`max_records` already get —
it's an admin-configured value from the layer's own config row, never
user/request input. No extra escaping needed.

The **label query** (`_labels` sub-layer, `ST_PointOnSurface`) does **not**
get this treatment — a single point has nothing to simplify — so it keeps
building its `mvt_geom_expr` as a plain `format!("ST_Transform({expr}, 3857)")`
regardless of `zoom_simplify`.

`buffer`/`extent` selection (the existing `zoom_full_detail` branch) is
untouched by this change — it's an orthogonal `if` that already runs
earlier in `query_database`, just renamed per decision 5.

### `src/api/catalog.rs`

`NewLayerRequest` / `UpdateLayerRequest`: rename `zmax_do_not_simplify` →
`zoom_full_detail`, add `zoom_simplify: Option<u32>` and
`simplify_tolerance: Option<f64>`. Both handlers' `Layer { … }`
construction updated the same way (mechanical, mirrors every other field
in those two nearly-identical handlers).

### `src/html/admin/catalog.rs`

Same rename + two new fields on the shared `NewLayer<'a>` struct (used by
both `new_layer` and `update_layer` admin handlers), same mechanical
`Layer { … }` construction update.

### Templates

`templates/admin/catalog/layers/new.html` and `edit.html`: rename the
`zmax_do_not_simplify` input's `name`/`id` to `zoom_full_detail` (keep the
existing `base.translate["zmax-change-buffer-extent"]` label key as-is —
it's an opaque i18n key, not tied to the Rust field name, renaming it adds
diff across 6 locale files for no functional benefit). Add two new input
blocks, same shape as the existing numeric fields (`type="text"`, default
value, `required`, a `<p class="help is-info">` line):

- `zoom_simplify`, default `"0"`, new translate key `zoom-simplify`.
- `simplify_tolerance`, default `"10"`, new translate key
  `simplify-tolerance`.

`edit.html`'s values come from the new getters: `layer.get_zoom_full_detail()`,
`layer.get_zoom_simplify()`, `layer.get_simplify_tolerance()`.

### Locales

Add `zoom-simplify` and `simplify-tolerance` (+ matching `info-*` help
text keys) to all six `locales/*.ftl` files
(`en-US`, `es-ES`, `es-AR`, `fr-FR`, `it-IT`, `pt-BR`), following the exact
style of the neighboring `buffer-higher-zoom`/`extent-higher-zoom` keys.
`zmax-change-buffer-extent` and friends are left untouched (no rename, see
above).

### Mechanical rename elsewhere (exhaustive `Layer` struct literals)

`Layer` derives no `Default`, so adding `zoom_simplify`/`simplify_tolerance`
makes every exhaustive struct literal fail to compile until updated — this
is a feature, not a problem: the compiler enumerates every site that needs
the rename + two new `None`/`Some(...)` fields. Known sites (from `grep -rn
"zmax_do_not_simplify"`): `src/auth/tests.rs`, `src/services/metadata/ogc.rs`,
`src/models/category.rs`, `src/html/admin/metadata.rs`,
`src/services/metadata/rules.rs`, `src/services/tilejson.rs`,
`src/api/metadata.rs`, `src/cache/disk.rs`, `src/html/catalog.rs`,
`src/models/catalog.rs` (test), `src/config/layers.rs` (test). All of these
are mock/placeholder `Layer { … }` literals — rename the field, add the two
new ones as `None`.

### Cache invalidation

No new logic needed: changing `zoom_simplify`/`simplify_tolerance` on a
layer goes through the existing `update_layer` API path, which already
calls `invalidate_layer_tile_cache(&layer_key)` — the same mechanism that
already covers every other layer-config change (buffer, extent, filter,
…).

## Testing

Following this module's existing practice (`services/tiles/tests.rs`
currently only unit-tests `label_geometry_expr`, nothing that hits a real
database — there is no Postgres-backed test harness anywhere in this repo):

- Unit test for the `zoom_simplify`/`z` threshold decision and the exact
  `mvt_geom_expr` string it produces (both branches: simplified and
  plain), isolated from any DB connection — same spirit as the existing
  `label_geometry_expr_*` tests in `builder.rs`.
- No new integration/DB test harness introduced as a side effect — the
  actual `ST_SimplifyPreserveTopology` SQL path gets verified manually
  against a real Postgres instance before calling this done, same as every
  other SQL-emitting function in `builder.rs` today.
- `cargo build` surfaces every exhaustive-literal site that needs the
  rename; `cargo test` must pass after updating all of them.

## Notes from builder-check (settled, builder's call)

- **Cluster snapshot sync** (`src/cluster/snapshot.rs` serializes the whole
  `Catalog`, including `Layer`, as JSON for `shared`/`owner`/`client`
  cluster modes): during a rolling upgrade where nodes briefly run
  different binary versions, an old node receiving a snapshot with the
  renamed `zoom_full_detail` key would silently deserialize it as `None`
  (defaulting to `16`) rather than erroring, since `Layer` derives plain
  `Deserialize` with no `deny_unknown_fields`. This is a transient,
  non-crashing default during a mixed-version window, not a data-loss or
  correctness issue once all nodes are on the same version — accepted as-is,
  consistent with how any other field rename/addition already behaves
  across a rolling upgrade in this cluster design. Not addressed further
  here.
- **`zoom_simplify` vs. `zoom_full_detail` overlap**: if an admin sets
  `zoom_simplify` higher than `zoom_full_detail`, both branches can fire
  for the same zoom (geometry gets simplified at a zoom the admin also
  configured for precise click identification). No cross-validation is
  added for this — the same lack of cross-validation already exists today
  between `zmin`/`zmax`, and misconfiguring these threshold pairs is a
  config mistake the admin can correct, not a crash risk.

## Out of scope

- Any formula that derives `simplify_tolerance` automatically from zoom
  level (tile resolution in meters/pixel) instead of a static per-layer
  value — rejected in favor of matching the existing `zmax_do_not_simplify`
  precedent (a static threshold + a static value), simpler to reason about
  and tune per layer.
- Exposing a choice between `ST_Simplify` and `ST_SimplifyPreserveTopology`
  in the admin UI — the safe default is hardcoded; revisit only if a real
  need for the faster/riskier variant shows up.
- Renaming `buffer_do_not_simplify`/`extent_do_not_simplify` or the
  `zmax-change-buffer-extent` family of i18n keys — out of scope per
  decision 5.
- Any change to how `label_layer`/`_labels` sub-layers are generated beyond
  not applying simplification to them.
