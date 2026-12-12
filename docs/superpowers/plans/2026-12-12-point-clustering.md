# Server-side Point Clustering Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let an admin enable per-layer server-side clustering for `points`
layers, so the tile query emits MapLibre-compatible clusters
(`point_count` only) for dense grid cells and raw points (with attributes)
for sparse ones.

**Architecture:** Four new `Layer` fields travel the usual path
(SQLite column → `Layer` → admin API/HTML → `services/tiles/builder.rs`).
A new pure module `src/services/tiles/cluster_grid.rs` computes the global
EPSG:3857 grid for a tile (cell size, buffer-expanded envelope, valid cell
key range). When clustering is active, `query_database` renders a
dedicated clustered SQL (one scan, `GROUP BY` cells, `UNION ALL` of sparse
points and dense-cell clusters) instead of the CTE/subquery templates.

**Tech Stack:** Rust, Salvo, SQLx (SQLite config, PostgreSQL/PostGIS tiles),
Askama, Fluent.

**Spec:** `docs/superpowers/specs/2026-12-12-point-clustering-design.md`

## Global Constraints

- Layers without `point_clustering = true`, or whose `geometry != "points"`,
  must produce byte-for-byte the same SQL as before.
- Field names: `point_clustering: bool` (default `false`),
  `point_cluster_radius: Option<u32>` (default `50`),
  `point_cluster_min_points: Option<u32>` (default `2`, values `< 2`
  treated as `2`), `point_cluster_max_zoom: Option<u32>` (default unset =
  no cap). Never use a bare `cluster_` prefix (collides with `src/cluster/`).
- Clustering is active iff `point_clustering && geometry == "points" &&
  (point_cluster_max_zoom is None || z < point_cluster_max_zoom)`.
- Grid: `WORLD = 20037508.342789244`; tile width `2*WORLD / 2^z`;
  cells per tile side `n = max(1, round(512 / radius))` with radius clamped
  to `1..=512`; `cell = tile_width / n`; cell key
  `floor((coord + WORLD) / cell)`.
- Envelope read = tile envelope expanded by the tile buffer
  (`buffer / extent * tile_width`), rounded **out** to whole cells; only
  cells whose keys fall inside that expanded range are emitted.
- Cell key and centroid use `ST_PointOnSurface(ST_Transform(geom, 3857))`;
  single points keep `ST_Transform(geom, 3857)`.
- `max_records` is not applied while clustering is active.
- The clustered SQL uses only binds `$1`–`$8` (same meaning as today);
  filter binds keep starting at `$9` (`handlers.rs:86`). Grid numbers are
  formatted as literals (computed in Rust from z/x/y and admin config,
  never from request strings).
- Internal SQL aliases are prefixed `__mvt_` to avoid colliding with user
  columns.
- Views have no `ctid`, so attributes are carried through the single scan
  (the spec explicitly allows this; update the spec's Performance bullet
  in Task 5).
- Commits: the user commits. Agents stage files and propose a
  conventional-commit message; never `git commit`, never `git push`, no
  AI attribution.

## Review Focus

1. A layer with a column literally named `point_count` in its fields:
   expected no duplicate key/SQL error; the field is dropped from the
   clustered query so `point_count` means only the cluster count (test in
   Task 3).
2. A layer with an empty field list: expected valid SQL (singles emit only
   geometry, clusters only `point_count`) (test in Task 3).
3. Out-of-range admin values (`radius` 0 or 10000, `min_points` 0/1,
   `buffer` 0): expected clamping, never invalid SQL or division by zero
   (tests in Task 2).
4. `point_clustering = true` on a polygons layer: expected SQL identical to
   the unclustered layer (test in Task 3).
5. `z == point_cluster_max_zoom`: expected no clustering; `z == max - 1`
   and dense data at z20 with no cap: expected clustering (tests in Task 2).

---

### Task 1: Config plumbing for the four fields

**Files:**
- Create: `migrations/20261212120000_point_clustering.sql`
- Modify: `src/config/consts.rs`, `src/models/catalog.rs` (struct ~:54,
  getters ~:111, `info_html` ~:203, test helper ~:448),
  `src/config/layers.rs` (row reads :62/:124, INSERT :150/:176,
  UPDATE :228/:250, `test_layer` :455)
- Modify (add `point_clustering: false` + three `None`s to each
  `Layer { .. }` literal): `src/services/tilejson.rs:318`,
  `src/services/metadata/rules.rs:192`, `src/services/metadata/ogc.rs:452`,
  `src/html/admin/metadata.rs:1128`, `src/api/metadata.rs:914`,
  `src/models/category.rs:167`, `src/html/catalog.rs:163`,
  `src/cache/disk.rs:248`, `src/auth/tests.rs:98`, plus the API/HTML
  builders in `src/api/catalog.rs` and `src/html/admin/catalog.rs`
  (temporarily `false`/`None`; Task 4 wires the form values)
- Test: `src/config/layers.rs` tests module

**Interfaces:**
- Produces: `Layer.point_clustering: bool`,
  `Layer.point_cluster_radius/min_points/max_zoom: Option<u32>`;
  consts `DEFAULT_POINT_CLUSTER_RADIUS: u32 = 50`,
  `DEFAULT_POINT_CLUSTER_MIN_POINTS: u32 = 2`; getters
  `get_point_cluster_radius() -> u32`,
  `get_point_cluster_min_points() -> u32` (applies the `max(2)` floor).
- `point_clustering` must carry `#[serde(default)]`: during a rolling
  upgrade of a multi-instance deployment, a new instance can read a catalog
  snapshot serialized by an old one, which has no such key; a plain `bool`
  would fail to deserialize it.

- [ ] **Step 1: Write the failing test** `layer_deserializes_without_point_clustering_key`: a `Layer` JSON without the four keys deserializes with `point_clustering == false` and `None`s. Then `create_layer_round_trips_point_cluster_fields`: set `point_clustering = true`, radius `Some(80)`, min_points `Some(5)`, max_zoom `Some(17)`; after `create_layer` + `get_layers`, assert all four equal. Add `update_layer_round_trips_point_cluster_fields` the same way through `update_layer`, and in `src/models/catalog.rs` tests: `get_point_cluster_min_points` returns `2` for `Some(0)`, `Some(1)`, `None`, and `7` for `Some(7)`.
- [ ] **Step 2: Run** `cargo test point_cluster` — expected: compile FAIL (unknown fields).
- [ ] **Step 3: Implement** migration (`point_clustering INTEGER NOT NULL DEFAULT 0`, `point_cluster_radius INTEGER`, `point_cluster_min_points INTEGER`, `point_cluster_max_zoom INTEGER`), consts, struct fields with doc comments, getters, three `info_html` rows ("Point clustering" badge, "Cluster radius (px)", "Cluster min points", "Cluster max zoom" showing `-` when unset), SQLite read/insert/update, every literal.
- [ ] **Step 4: Run** `cargo test` — expected: all pass; `cargo clippy --all-targets` clean.
- [ ] **Step 5: Stage** files; propose `feat: add point clustering layer config fields`.

### Task 2: Grid math (`cluster_grid.rs`)

**Files:**
- Create: `src/services/tiles/cluster_grid.rs` (with `#[cfg(test)] mod tests`)
- Modify: `src/services/tiles/mod.rs` (`mod cluster_grid;`)

**Interfaces:**
- Consumes: `Layer` fields from Task 1.
- Produces:
  ```rust
  pub fn clustering_active(layer: &Layer, z: u32) -> bool;
  pub struct ClusterGrid {
      pub cell: f64,                          // meters
      pub envelope: [f64; 4],                 // xmin, ymin, xmax, ymax (3857), expanded
      pub cx_range: (i64, i64),               // inclusive
      pub cy_range: (i64, i64),               // inclusive
  }
  impl ClusterGrid {
      pub fn new(z: u32, x: u32, y: u32, radius_px: u32, buffer: u32, extent: u32) -> Self;
  }
  pub const WORLD: f64 = 20037508.342789244;
  ```

- [ ] **Step 1: Write the failing tests**
  - `n_defaults_to_ten_cells_for_radius_50`: `ClusterGrid::new(0,0,0,50,0,4096).cell == 2.0*WORLD/10.0`.
  - `radius_is_clamped`: radius `0` behaves like `1` (n=512); radius `10000` gives `n == 1` (`cell == tile width`).
  - `tile_edges_are_cell_edges`: for z=5,x=7,y=11,radius=50,buffer=0, `(envelope[0] + WORLD) / cell` and `(envelope[2] + WORLD) / cell` are integers within `1e-6`.
  - `buffer_expands_to_whole_cells`: z=3,x=2,y=2,radius=50,buffer=256,extent=4096 → buffer = 1/16 tile = 0.625 cells → expanded by exactly 1 cell each side; `cx_range.1 - cx_range.0 + 1 == 12`.
  - `zero_extent_does_not_divide_by_zero`: extent `0` treated as `DEFAULT_EXTENT`.
  - `clustering_active_*`: false when flag off; false for `"polygons"`; true at z20 with no max_zoom; false at `z == max_zoom`; true at `z == max_zoom - 1`.
- [ ] **Step 2: Run** `cargo test cluster_grid` — expected: FAIL (module missing).
- [ ] **Step 3: Implement.** Tile bounds: `xmin = -WORLD + x*w`, `ymax = WORLD - y*w`. Buffer cells `= ceil((buffer/extent*w) / cell)`; key ranges from the expanded envelope (`floor` of xmin offset, end exclusive → inclusive by `-1`).
- [ ] **Step 4: Run** `cargo test cluster_grid` — expected: PASS.
- [ ] **Step 5: Stage**; propose `feat: add tile-aligned grid math for point clustering`.

### Task 3: Clustered tile SQL and wiring

**Files:**
- Modify: `src/services/tiles/builder.rs` (new fn + branch in `query_database` ~:181-299), `src/services/utils.rs` (extract a `field_list(fields: &[String]) -> Vec<String>` used by `convert_fields`, unquoted trimmed names)
- Test: `src/services/tiles/builder.rs` tests module

**Interfaces:**
- Consumes: `clustering_active`, `ClusterGrid` (Task 2); `get_point_cluster_radius/min_points` (Task 1).
- Produces:
  ```rust
  fn render_clustered_sql(fields: &[String], schema: &str, table: &str, geom: &str,
                          query_placeholder: Option<&str>, grid: &ClusterGrid,
                          min_points: u32) -> String;
  ```

SQL shape (fixed by the spec + constraints; exact whitespace is the
implementer's):

```sql
WITH keyed AS MATERIALIZED (
  SELECT {fields_quoted_or_nothing}
         ST_Transform({geom}, 3857) AS __mvt_g,
         ST_PointOnSurface(ST_Transform({geom}, 3857)) AS __mvt_p
  FROM "{schema}"."{table}"
  WHERE {geom} && ST_Transform(ST_MakeEnvelope({xmin},{ymin},{xmax},{ymax},3857), $7)
    AND {geom} IS NOT NULL {query_placeholder}
), keyed2 AS (
  SELECT *, floor((ST_X(__mvt_p)+WORLD)/{cell})::bigint AS __mvt_cx,
            floor((ST_Y(__mvt_p)+WORLD)/{cell})::bigint AS __mvt_cy FROM keyed
), cells AS (
  SELECT __mvt_cx, __mvt_cy, count(*) AS __mvt_n,
         avg(ST_X(__mvt_p)) AS __mvt_mx, avg(ST_Y(__mvt_p)) AS __mvt_my
  FROM keyed2
  WHERE __mvt_cx BETWEEN {cx0} AND {cx1} AND __mvt_cy BETWEEN {cy0} AND {cy1}
  GROUP BY __mvt_cx, __mvt_cy
)
SELECT ST_AsMVT(tile, $8, $4, 'geom') FROM (
  SELECT {fields}, NULL::bigint AS point_count,
         ST_AsMVTGeom(k.__mvt_g, ST_TileEnvelope($1,$2,$3), $4, $5, $6) AS geom
  FROM keyed2 k JOIN cells c USING (__mvt_cx, __mvt_cy) WHERE c.__mvt_n < {min}
  UNION ALL
  SELECT {NULL repeated per field}, __mvt_n,
         ST_AsMVTGeom(ST_SetSRID(ST_MakePoint(__mvt_mx, __mvt_my), 3857),
                      ST_TileEnvelope($1,$2,$3), $4, $5, $6)
  FROM cells WHERE __mvt_n >= {min}
) AS tile;
```

The cluster branch is inline (not a CTE) so bare `NULL`s resolve to the
first branch's column types. `$2`/`$3` are still bound even if unused by
the read envelope — keep the existing bind list unchanged.

- [ ] **Step 1: Write the failing tests**
  - `clustered_sql_uses_expanded_envelope_and_min_points`: rendered SQL contains `ST_MakeEnvelope(` with the grid's four numbers, `__mvt_n < 5`, `__mvt_n >= 5`, `UNION ALL`, `NULL::bigint AS point_count`.
  - `clustered_sql_null_count_matches_fields`: fields `["a","b","c"]` → cluster branch selects exactly three bare `NULL` before `__mvt_n`.
  - `clustered_sql_drops_point_count_field` (Review Focus 1): fields `["name","point_count"]` → `"point_count"` (quoted) appears nowhere; one bare `NULL`.
  - `clustered_sql_with_no_fields_is_well_formed` (Review Focus 2): fields `[]` → no `SELECT ,` and no `, ,` substrings.
  - `clustered_sql_has_no_limit_and_no_dollar_nine`: no `LIMIT`, no `$9` (filter binds are appended by `query_placeholder` only).
  - `query_placeholder_is_inside_keyed_scan`: placeholder `" AND \"x\" = $9"` appears before `), keyed2`.
  - `non_points_layer_with_flag_renders_legacy_sql` (Review Focus 4): extract the existing template selection in `query_database` into `fn select_sql(layer: &Layer, z, x, y, fields, query_placeholder, limit_clause) -> String` and assert a polygons layer with `point_clustering = true` returns the same string as with the flag off.
- [ ] **Step 2: Run** `cargo test clustered_sql` — expected: FAIL.
- [ ] **Step 3: Implement** `render_clustered_sql`, `select_sql`, and the branch in `query_database`: when `clustering_active`, use the clustered SQL, empty `limit_clause`, and no label query. Format floats with `{:?}`-style full precision (not truncated) so tile edges stay exact.
- [ ] **Step 4: Run** `cargo test` and `cargo clippy --all-targets` — expected: all green.
- [ ] **Step 5: Manual PostGIS check** (no Postgres harness exists): publish a points layer from a ~100k-row table, enable clustering, request two horizontally adjacent tiles at z8 and decode them (e.g. `tippecanoe-decode` or MapLibre preview); expected: no SQL errors, `sum(point_count) + singles` across the tile core areas equals `SELECT count(*)` for that bbox, border clusters appear in both tiles with identical `point_count`. Record z0–z4 uncached latency in the hand-off.
- [ ] **Step 6: Stage**; propose `feat: emit server-side point clusters in tile SQL`.

### Task 4: Admin API, HTML form, i18n, TileJSON

**Files:**
- Modify: `src/api/catalog.rs` (create form :65 / build :112, update form :155 / build :214), `src/html/admin/catalog.rs` (form :66, create :191, update :268), `templates/admin/catalog/layers/new.html` (~:335) and `edit.html` (~:260), `locales/{en-US,es-ES,es-AR,fr-FR,it-IT,pt-BR}.ftl`, `src/services/tilejson.rs` (~:109)
- Test: `src/services/tilejson.rs` tests; `src/api/catalog.rs` tests

**Interfaces:**
- Consumes: Task 1 fields.
- Produces: JSON/form keys `point_clustering` (bool, absent = false), `point_cluster_radius`, `point_cluster_min_points`, `point_cluster_max_zoom` (optional integers). Fluent keys `point-clustering`, `point-cluster-radius`, `point-cluster-min-points`, `point-cluster-max-zoom`.

- [ ] **Step 1: Write the failing tests**
  - `tilejson_adds_point_count_when_clustering`: points layer with flag on → `vector_layers[0].fields["point_count"] == "Number"`.
  - `tilejson_no_point_count_when_clustering_off_or_not_points`: absent for flag off and for a polygons layer with flag on.
  - API: deserializing a create payload without the four keys yields `point_clustering == false` and `None`s; with them yields the values.
- [ ] **Step 2: Run** `cargo test tilejson point_cluster` — expected: FAIL.
- [ ] **Step 3: Implement** form/API wiring (mirror `label_layer` for the bool, `zoom_simplify` for the integers), template inputs (radio true/false for the flag like `label_layer`; number inputs with `min="1"` / `min="2"` / `min="0" max="22"`), shown in a group that the existing geometry select hides unless `points` (small inline JS toggling `hidden`; values still submit), translations in all six locales, TileJSON field.
- [ ] **Step 4: Run** `cargo test`; then `cargo run` and check in the browser that the new/edit forms save and reload the four values and the group hides for polygons.
- [ ] **Step 5: Stage**; propose `feat: expose point clustering in admin API, forms and TileJSON`.

### Task 5: Documentation

**Files:**
- Modify: `TUTORIAL.md`, `TUTORIAL.es.md` (next to the `zoom_simplify` section ~:247), `docs/superpowers/specs/2026-12-12-point-clustering-design.md` (Performance bullet: attributes are carried through the single scan because views have no `ctid`)

- [ ] **Step 1: Write** a "Point clustering" section in both tutorials: what the four fields do, that density per cell decides (not zoom), the `max_records` exception, a MapLibre style snippet with three layers on the same `source-layer` — `circle` with `["has","point_count"]`, `symbol` with `"text-field": ["get","point_count"]` and the same filter, `circle` with `["!", ["has","point_count"]]` — and the advice to use `zmin` or a (materialized) view for multi-million-point tables.
- [ ] **Step 2: Verify** both files render (headings, language switcher intact) and the snippet is valid JSON.
- [ ] **Step 3: Stage**; propose `docs: document server-side point clustering`.
