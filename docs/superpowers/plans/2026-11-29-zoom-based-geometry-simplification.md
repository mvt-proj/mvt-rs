# Zoom-based Geometry Simplification + `zoom_full_detail` Rename Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let an admin configure a per-layer zoom threshold below which tile
geometry is simplified with `ST_SimplifyPreserveTopology` (reducing vertex
count for heavy geometries at zoomed-out levels), and rename the existing
`zmax_do_not_simplify` field to `zoom_full_detail` so its name stops reading
backwards.

**Architecture:** Two new nullable `Layer` fields (`zoom_simplify`,
`simplify_tolerance`) flow through the same path every existing tunable
(`buffer`, `extent`, …) already takes: SQLite column → `Layer` struct →
admin API/UI → `services/tiles/builder.rs`. In `builder.rs`, a new SQL
template placeholder (`{mvt_geom}`) decouples the geometry expression fed to
`ST_AsMVTGeom` (which may now be wrapped in `ST_SimplifyPreserveTopology`)
from the one used in the spatial-index bbox filter (`{geom}`, left raw so
the GiST index keeps being used). The `zmax_do_not_simplify` → `zoom_full_detail`
rename is a pure identifier rename (field, column, getter, API key, form
field) with no logic change — a single `ALTER TABLE … RENAME COLUMN`
preserves existing data.

**Tech Stack:** Rust, Salvo, SQLx (SQLite for config, PostgreSQL for tile
data), Askama templates, Fluent i18n.

**Spec:** `docs/superpowers/specs/2026-11-29-zoom-based-geometry-simplification-design.md`

## Global Constraints

- `zoom_simplify = 0` (or unset) must leave existing layers' generated SQL
  byte-for-byte unchanged from before this change — this is the
  backward-compatibility requirement from the spec's Problem/Decision 3.
- Tolerance is always meters, applied **after** `ST_Transform(geom, 3857)`
  (Decision 2) — never in the layer's native SRID.
- Only `ST_SimplifyPreserveTopology` is used, never plain `ST_Simplify`
  (Decision 1) — no admin-facing choice between the two.
- The spatial-index bbox filter (`WHERE {geom} && …`) and the
  `{geom} IS NOT NULL` check must never receive the simplified expression
  — only the `ST_AsMVTGeom` argument may be wrapped (Decision 4).
- The `_labels` sub-layer query (`ST_PointOnSurface`) is never simplified,
  regardless of `zoom_simplify`.
- `zmax_do_not_simplify` → `zoom_full_detail` is a rename only: the switch
  condition stays `z >= zoom_full_detail` and the default stays `16`
  (Decision 5). `buffer_do_not_simplify`/`extent_do_not_simplify` keep
  their current names — do not touch them.
- `DEFAULT_SIMPLIFY_TOLERANCE = 10.0`, `DEFAULT_ZOOM_SIMPLIFY = 0`,
  `DEFAULT_ZOOM_FULL_DETAIL = 16` (renamed from `DEFAULT_ZMAX_DO_NOT_SIMPLIFY`,
  same value) — exact values from the spec, defined in `src/config/consts.rs`.
- The existing `zmax-change-buffer-extent` Fluent key (and
  `buffer-higher-zoom`/`extent-higher-zoom`) are **not** renamed — only two
  new Fluent keys (`zoom-simplify`, `simplify-tolerance`) are added, across
  all six `locales/*.ftl` files.
- No new DB test harness is introduced; SQL-emitting code is verified with
  the existing `src/config/test_support.rs::in_memory_pool()` (SQLite) and,
  for the Postgres-facing `ST_SimplifyPreserveTopology` SQL itself, by
  manual verification against a real instance (no automated Postgres
  harness exists anywhere in this repo).

## Review Focus

- **Off-by-one at the `zoom_simplify` boundary.** The spec's condition is
  strictly `z < zoom_simplify` (simplify) vs. `z >= zoom_simplify` (no
  simplify) — this is the opposite inequality direction from the
  neighboring `zoom_full_detail` (`z >= threshold`), making it an easy spot
  to flip by habit. Pinned in Task 3 with tests at `z == zoom_simplify` and
  `z == zoom_simplify - 1`.
- **`zoom_simplify = 0` must reproduce today's exact SQL.** A silent
  regression here (e.g. always wrapping with simplify at `tolerance=0`
  instead of skipping the wrapper entirely) would change output for every
  existing layer with no config change on their part. Pinned in Task 3.
- **Missing `simplify_tolerance` while `zoom_simplify > 0` is active.** An
  admin could set a zoom threshold without setting a tolerance; this must
  fall back to `DEFAULT_SIMPLIFY_TOLERANCE`, not `0` (which would simplify
  away almost everything) or a panic. Pinned in Task 2 (getter-default
  test) and exercised end-to-end by Task 3's `mvt_geom_expr_zero_tolerance_still_formats`
  test, which confirms the call site passes whatever resolved value it
  gets through unchanged.
- **The bbox filter must never see the simplified expression.** The
  template's `{mvt_geom}`/`{geom}` split is new, easy to get backwards by
  accidentally wiring the wrapped expression into both placeholders (which
  would silently defeat the spatial index). Pinned in Task 3 by asserting
  the WHERE clause in the rendered SQL still contains the raw geometry
  column, not the simplified expression.
- **Rename must not drop existing stored values.** `ALTER TABLE … RENAME
  COLUMN` preserves data by construction, but a round-trip test closes the
  gap between "the migration ran without erroring" and "the value I wrote
  under the old name comes back under the new name." Pinned in Task 1.

---

## Task 1: Rename `zmax_do_not_simplify` → `zoom_full_detail`

**Files:**
- Create: `migrations/20261129120000_zoom_simplify.sql` (this task only adds
  the `RENAME COLUMN` statement to it; Task 2 appends the `ADD COLUMN`
  statements to the same file)
- Modify: `src/config/consts.rs` (rename `DEFAULT_ZMAX_DO_NOT_SIMPLIFY` →
  `DEFAULT_ZOOM_FULL_DETAIL`, same value `16`)
- Modify: `src/models/catalog.rs` (`Layer.zmax_do_not_simplify` field →
  `zoom_full_detail`; `get_zmax_do_not_simplify()` → `get_zoom_full_detail()`;
  `info_html()`'s "Zmax no-simplify" row label → "Full detail from zoom";
  doc comment above the field, test literal at the bottom of the file)
- Modify: `src/config/layers.rs` (`get_layers`'s `row.get("zmax_do_not_simplify")`
  and `Layer { … }` field; `create_layer`'s/`update_layer`'s column list and
  `.bind(layer.zmax_do_not_simplify)`; `test_layer()` helper in the test
  module)
- Modify: `src/services/tiles/builder.rs` (the one real usage: `layer_conf.zmax_do_not_simplify`
  in `query_database`'s buffer/extent branch → `layer_conf.zoom_full_detail`)
- Modify: `src/api/catalog.rs` (`NewLayerRequest`/`UpdateLayerRequest` field,
  both handlers' `Layer { … }` construction)
- Modify: `src/html/admin/catalog.rs` (`NewLayer<'a>` field, both handlers'
  `Layer { … }` construction)
- Modify: `templates/admin/catalog/layers/new.html`,
  `templates/admin/catalog/layers/edit.html` (rename the existing input's
  `name`/`id` from `zmax_do_not_simplify` to `zoom_full_detail`; `edit.html`'s
  `value="{{ layer.get_zmax_do_not_simplify() }}"` → `get_zoom_full_detail()`;
  keep the `base.translate["zmax-change-buffer-extent"]` label key as-is)
- Modify (mechanical, field name only, each is a mock/placeholder `Layer { … }`
  literal): `src/auth/tests.rs`, `src/services/metadata/ogc.rs`,
  `src/models/category.rs`, `src/html/admin/metadata.rs`,
  `src/services/metadata/rules.rs`, `src/services/tilejson.rs`,
  `src/api/metadata.rs`, `src/cache/disk.rs`, `src/html/catalog.rs`
- Test: `src/config/layers.rs` (new test in the existing `mod tests`)

**Interfaces:**
- Produces: `Layer.zoom_full_detail: Option<u32>`, `Layer::get_zoom_full_detail() -> u32`
  (default `DEFAULT_ZOOM_FULL_DETAIL`), `consts::DEFAULT_ZOOM_FULL_DETAIL: u32`.
  Task 2 and Task 3 use these names; Task 3's SQL logic reads
  `layer_conf.zoom_full_detail`/`get_zoom_full_detail()` nowhere (it's
  orthogonal to simplify), but Task 4's templates do.

- [ ] **Step 1: Write the failing round-trip test**

In `src/config/layers.rs`'s `mod tests`, add:

```rust
#[tokio::test]
async fn create_layer_round_trips_zoom_full_detail() {
    let pool = in_memory_pool().await;
    let mut layer = test_layer("l1");
    layer.zoom_full_detail = Some(12);
    create_layer(Some(&pool), layer).await.unwrap();

    let layers = get_layers(Some(&pool)).await.unwrap();
    assert_eq!(layers[0].zoom_full_detail, Some(12));
}
```

(`test_layer()` already exists in this module's test helpers — this step
also updates its `zmax_do_not_simplify: None` line to `zoom_full_detail: None`
as part of the rename, per the Files list above.)

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --lib config::layers::tests::create_layer_round_trips_zoom_full_detail`
Expected: FAIL (compile error — `zoom_full_detail` doesn't exist yet)

- [ ] **Step 3: Apply the rename across every file in the Files list**

Write `ALTER TABLE layers RENAME COLUMN zmax_do_not_simplify TO zoom_full_detail;`
as the sole line of `migrations/20261129120000_zoom_simplify.sql` for now
(Task 2 appends to this same file). Apply the mechanical rename everywhere
else listed above — same field, same default value, same `z >= threshold`
comparison direction in `builder.rs`, no logic change anywhere.

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test --lib config::layers::tests::create_layer_round_trips_zoom_full_detail`
Expected: PASS

- [ ] **Step 5: Run the full test suite to confirm nothing else broke**

Run: `cargo build && cargo test`
Expected: builds clean, all tests pass (this surfaces any missed
`zmax_do_not_simplify` reference as a compile error — rely on the compiler
to find them, don't trust the Files list alone)

- [ ] **Step 6: Commit**

```bash
git add -A
git commit -m "refactor: rename zmax_do_not_simplify to zoom_full_detail"
```

---

## Task 2: Add `zoom_simplify` and `simplify_tolerance` fields (additive, no behavior change yet)

**Files:**
- Modify: `migrations/20261129120000_zoom_simplify.sql` (append
  `ALTER TABLE layers ADD COLUMN zoom_simplify INTEGER;` and
  `ALTER TABLE layers ADD COLUMN simplify_tolerance REAL;`)
- Modify: `src/config/consts.rs` (add `DEFAULT_ZOOM_SIMPLIFY: u32 = 0`,
  `DEFAULT_SIMPLIFY_TOLERANCE: f64 = 10.0`)
- Modify: `src/models/catalog.rs` (add `zoom_simplify: Option<u32>`,
  `simplify_tolerance: Option<f64>` fields; `get_zoom_simplify() -> u32`,
  `get_simplify_tolerance() -> f64` getters; two new rows in `info_html()`;
  test literal)
- Modify: `src/config/layers.rs` (`get_layers`: `row.get::<Option<i32>, _>("zoom_simplify")`
  mapped `.map(|v| v as u32)` same as `zmin`/`zmax`; `row.get::<Option<f64>, _>("simplify_tolerance")`
  directly, no cast — it's `REAL`; add both to the `Layer { … }` construction;
  `create_layer`/`update_layer`: add both columns to the SQL column list and
  `.bind(...)` calls; `test_layer()` helper)
- Modify: `src/api/catalog.rs` (`NewLayerRequest`/`UpdateLayerRequest`: add
  `zoom_simplify: Option<u32>`, `simplify_tolerance: Option<f64>`; both
  handlers' `Layer { … }` construction)
- Modify: `src/html/admin/catalog.rs` (`NewLayer<'a>`: same two fields; both
  handlers' `Layer { … }` construction)
- Modify (mechanical, add two `None` fields to each mock/placeholder
  `Layer { … }` literal): `src/auth/tests.rs`, `src/services/metadata/ogc.rs`,
  `src/models/category.rs`, `src/html/admin/metadata.rs`,
  `src/services/metadata/rules.rs`, `src/services/tilejson.rs`,
  `src/api/metadata.rs`, `src/cache/disk.rs`, `src/html/catalog.rs`
- Test: `src/config/layers.rs` (new test in the existing `mod tests`)
- Test: `src/models/catalog.rs` (new test in the existing `mod tests`, next
  to its own `test_layer()` helper)

**Interfaces:**
- Consumes: nothing new from Task 1 beyond the renamed field already being
  in place (this task only adds fields, doesn't touch `zoom_full_detail`
  again).
- Produces: `Layer.zoom_simplify: Option<u32>`, `Layer.simplify_tolerance: Option<f64>`,
  `Layer::get_zoom_simplify() -> u32`, `Layer::get_simplify_tolerance() -> f64`,
  `consts::DEFAULT_ZOOM_SIMPLIFY: u32`, `consts::DEFAULT_SIMPLIFY_TOLERANCE: f64`.
  Task 3 (`builder.rs`) and Task 4 (templates) both consume these exact names.

- [ ] **Step 0: Write the failing getter-default test**

In `src/models/catalog.rs`'s `mod tests`, using its existing `test_layer()`
helper (update it to add `zoom_simplify: None, simplify_tolerance: None,`
per the Files list above):

```rust
#[test]
fn simplify_getters_default_when_unset() {
    let layer = test_layer();
    assert_eq!(layer.get_zoom_simplify(), 0);
    assert_eq!(layer.get_simplify_tolerance(), 10.0);
}
```

Run: `cargo test --lib models::catalog::tests::simplify_getters_default_when_unset`
Expected: FAIL (compile error — fields/getters don't exist yet)

- [ ] **Step 1: Write the failing round-trip test**

In `src/config/layers.rs`'s `mod tests`:

```rust
#[tokio::test]
async fn create_layer_round_trips_zoom_simplify_fields() {
    let pool = in_memory_pool().await;
    let mut layer = test_layer("l1");
    layer.zoom_simplify = Some(10);
    layer.simplify_tolerance = Some(25.5);
    create_layer(Some(&pool), layer).await.unwrap();

    let layers = get_layers(Some(&pool)).await.unwrap();
    assert_eq!(layers[0].zoom_simplify, Some(10));
    assert_eq!(layers[0].simplify_tolerance, Some(25.5));
}
```

(Also update `test_layer()` to add `zoom_simplify: None, simplify_tolerance: None,`
per the Files list.)

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --lib config::layers::tests::create_layer_round_trips_zoom_simplify_fields`
Expected: FAIL (compile error — fields don't exist yet)

- [ ] **Step 3: Add the two fields everywhere listed in Files**

Getter defaults: `get_zoom_simplify()` falls back to `DEFAULT_ZOOM_SIMPLIFY`
(`0`); `get_simplify_tolerance()` falls back to `DEFAULT_SIMPLIFY_TOLERANCE`
(`10.0`). `info_html()` rows follow the exact `row(...)`/`badge(...)` helper
pattern already used for every other field in that function.

- [ ] **Step 4: Run both tests to verify they pass**

Run: `cargo test --lib config::layers::tests::create_layer_round_trips_zoom_simplify_fields models::catalog::tests::simplify_getters_default_when_unset`
Expected: PASS

- [ ] **Step 5: Run the full test suite**

Run: `cargo build && cargo test`
Expected: builds clean, all tests pass

- [ ] **Step 6: Commit**

```bash
git add -A
git commit -m "feat: add zoom_simplify and simplify_tolerance layer fields"
```

---

## Task 3: Implement zoom-based simplification in `services/tiles/builder.rs`

**Files:**
- Modify: `src/services/tiles/builder.rs`:
  - `build_sql_template`: replace the hardcoded `ST_Transform({geom}, 3857)`
    inside `ST_AsMVTGeom(...)` with `{mvt_geom}`, in both the `"CTE"` and
    default branches. The `WHERE {geom} && …` / `AND {geom} IS NOT NULL`
    lines are unchanged.
  - `run_layer_query`: add a `mvt_geom_expr: &str` parameter; its
    `.replace(...)` chain gets `.replace("{mvt_geom}", mvt_geom_expr)` added
    (order relative to the existing `.replace("{geom}", geom_expr)` doesn't
    matter — neither placeholder string is a substring of the other).
  - New function `mvt_geom_expr(geom: &str, z: u32, zoom_simplify: u32, simplify_tolerance: f64) -> String`,
    next to the existing `label_geometry_expr` helper.
  - `query_database`: compute `zoom_simplify`/`simplify_tolerance` from
    `layer_conf` (via the Task 2 getters) and call `mvt_geom_expr(&geom, z, zoom_simplify, simplify_tolerance)`
    for the **main** query's call to `run_layer_query`. The **label** query's
    call to `run_layer_query` instead passes `format!("ST_Transform({expr}, 3857)")`
    directly (`expr` being the existing `label_geometry_expr` result) —
    never routed through `mvt_geom_expr`.
- Test: `src/services/tiles/builder.rs`'s existing `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: `Layer::get_zoom_simplify() -> u32`, `Layer::get_simplify_tolerance() -> f64`
  (Task 2).
- Produces: `mvt_geom_expr(geom: &str, z: u32, zoom_simplify: u32, simplify_tolerance: f64) -> String`
  — pure, no DB access, fully unit-testable.

- [ ] **Step 1: Write the failing tests**

```rust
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
        "ST_SimplifyPreserveTopology(ST_Transform(geom, 3857), 10)"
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
        "ST_SimplifyPreserveTopology(ST_Transform(geom, 3857), 0)"
    );
}
```

(The fourth test pins that an admin-entered `0`/negative tolerance is
passed through as-is — no Rust-side validation is added, matching the
spec's "Out of scope" decision; it's a formatting regression guard, not a
correctness claim about what Postgres does with it.)

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --lib services::tiles::builder::tests::mvt_geom_expr_`
Expected: FAIL (function doesn't exist yet)

- [ ] **Step 3: Implement `mvt_geom_expr`**

```rust
fn mvt_geom_expr(geom: &str, z: u32, zoom_simplify: u32, simplify_tolerance: f64) -> String {
    if zoom_simplify > 0 && z < zoom_simplify {
        format!("ST_SimplifyPreserveTopology(ST_Transform({geom}, 3857), {simplify_tolerance})")
    } else {
        format!("ST_Transform({geom}, 3857)")
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --lib services::tiles::builder::tests::mvt_geom_expr_`
Expected: PASS

- [ ] **Step 5: Write the failing template-wiring test**

This pins Review Focus item "the bbox filter must never see the simplified
expression":

```rust
#[test]
fn cte_template_keeps_filter_on_raw_geom_when_mvt_geom_is_simplified() {
    let sql = build_sql_template("CTE")
        .replace("{fields}", "id")
        .replace("{schema}", "s")
        .replace("{table}", "t")
        .replace("{mvt_geom}", "ST_SimplifyPreserveTopology(ST_Transform(geom, 3857), 10)")
        .replace("{geom}", "geom")
        .replace("{query_placeholder}", "")
        .replace("{limit_placeholder}", "");

    assert!(sql.contains("WHERE geom && ST_Transform"));
    assert!(sql.contains("AND geom IS NOT NULL"));
    assert!(sql.contains("ST_AsMVTGeom(\n                        ST_SimplifyPreserveTopology"));
}
```

- [ ] **Step 6: Run test to verify it fails**

Run: `cargo test --lib services::tiles::builder::tests::cte_template_keeps_filter_on_raw_geom_when_mvt_geom_is_simplified`
Expected: FAIL (`{mvt_geom}` placeholder doesn't exist in the template yet)

- [ ] **Step 7: Wire `{mvt_geom}` into `build_sql_template` and `run_layer_query`, and call `mvt_geom_expr` from `query_database`**

In `build_sql_template`, replace both templates' `ST_Transform({geom}, 3857)`
(inside `ST_AsMVTGeom(...)`) with `{mvt_geom}`. In `run_layer_query`, add the
`mvt_geom_expr: &str` parameter and the corresponding `.replace(...)` call.
In `query_database`, build the main query's expression as
`mvt_geom_expr(&geom, z, layer_conf.get_zoom_simplify(), layer_conf.get_simplify_tolerance())`
and pass it through; build the label query's expression as
`format!("ST_Transform({expr}, 3857)")` (not via `mvt_geom_expr`) and pass
that through instead.

- [ ] **Step 8: Run all builder tests to verify they pass**

Run: `cargo test --lib services::tiles::builder`
Expected: PASS (including the pre-existing `label_geometry_expr_*` tests,
unaffected by this change)

- [ ] **Step 9: Run the full test suite**

Run: `cargo build && cargo test`
Expected: builds clean, all tests pass

- [ ] **Step 10: Manual verification against a real Postgres instance**

Per the spec's Testing section, no automated Postgres harness exists in
this repo. Before this task is considered done: run the server against a
real layer with `zoom_simplify` set above `0` and a vertex-heavy polygon
table, request a tile at a `z` below the threshold, and confirm (a) the
tile renders correctly and (b) the generated SQL (temporarily log
`sql_query` in `run_layer_query`, or capture via `pg_stat_statements`)
shows `ST_SimplifyPreserveTopology` in the `ST_AsMVTGeom` argument and the
raw column name in the `WHERE` clause.

- [ ] **Step 11: Commit**

```bash
git add -A
git commit -m "feat: apply ST_SimplifyPreserveTopology below zoom_simplify threshold"
```

---

## Task 4: Admin UI — new form fields and translations

**Files:**
- Modify: `templates/admin/catalog/layers/new.html` (add two new input
  blocks after the existing `zoom_full_detail` block, same shape as the
  neighboring `buffer_do_not_simplify` block: `type="text"`, default value,
  `required`, a `<p class="help is-info">` line)
- Modify: `templates/admin/catalog/layers/edit.html` (same two blocks, with
  `value="{{ layer.get_zoom_simplify() }}"` / `value="{{ layer.get_simplify_tolerance() }}"`)
- Modify: `locales/en-US.ftl`, `locales/es-ES.ftl`, `locales/es-AR.ftl`,
  `locales/fr-FR.ftl`, `locales/it-IT.ftl`, `locales/pt-BR.ftl` (add
  `zoom-simplify`, `simplify-tolerance`, and matching `info-*` help-text
  keys, next to the existing `zmax-change-buffer-extent`/`buffer-higher-zoom`
  block in each file)

**Interfaces:**
- Consumes: `Layer::get_zoom_simplify() -> u32`, `Layer::get_simplify_tolerance() -> f64`
  (Task 2); form field names `zoom_simplify`/`simplify_tolerance` deserialize
  into `NewLayerRequest`/`UpdateLayerRequest`/`NewLayer<'a>` (Task 2).

- [ ] **Step 1: Add the two new input blocks to `new.html`**

`zoom_simplify`: default value `"0"`, label key `zoom-simplify`.
`simplify_tolerance`: default value `"10"`, label key `simplify-tolerance`.
Both `required`, matching every other numeric field in this form.

- [ ] **Step 2: Add the matching blocks to `edit.html`**

Same two blocks, values from `layer.get_zoom_simplify()` /
`layer.get_simplify_tolerance()`.

- [ ] **Step 3: Add the new Fluent keys to all six locale files**

`zoom-simplify = <label>`, `simplify-tolerance = <label>`, plus one
`info-*` help line each (e.g. "Below this zoom, geometry is simplified for
performance" / tolerance equivalent), translated per-locale, following the
exact style of the neighboring `buffer-higher-zoom`/`extent-higher-zoom`
entries in each file.

- [ ] **Step 4: Verify the templates compile**

Run: `cargo build`
Expected: succeeds — Askama compiles templates at build time and errors on
any `{{ }}` expression referencing a nonexistent field/getter or Fluent key
lookup mismatch, so a clean build is a real check here.

- [ ] **Step 5: Manual verification in the browser**

Start the server (`cargo run`), open `/admin/catalog/layers/new` and the
edit page for an existing layer, confirm both new fields render with their
labels and default/current values, and that saving a layer with
`zoom_simplify` set round-trips correctly on reload.

- [ ] **Step 6: Commit**

```bash
git add -A
git commit -m "feat: expose zoom_simplify and simplify_tolerance in the admin UI"
```
