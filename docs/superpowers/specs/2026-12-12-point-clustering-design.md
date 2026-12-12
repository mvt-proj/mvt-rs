# Server-side point clustering — design

Date: 2026-12-12
Status: draft, pending approval

## Intent

MapLibre can only cluster `geojson` sources (`cluster: true`); it cannot
cluster `vector` sources. Layers served by MVT Server are vector tiles, so
dense point layers render as unreadable blobs. PostGIS can do the grouping,
so the tile query itself should emit clusters when the publisher asks for it.

The goal is that a MapLibre style written for native GeoJSON clustering
works against an MVT Server point layer with only a `source` /
`source-layer` change.

## Goals

- A per-layer opt-in (`point_clustering`) for layers whose `geometry` is
  `points`.
- Clustering is driven by **local density per grid cell**, not by zoom:
  - a cell with fewer than `point_cluster_min_points` points emits its
    points as-is, with all their configured attributes;
  - a cell with at least `point_cluster_min_points` points emits a single
    point at the centroid of its members, carrying only `point_count`.
- Sparse data shows individual points at any zoom; dense data clusters at
  any zoom (including z18–z20), unless the optional
  `point_cluster_max_zoom` cap is set.
- No visible seams or double-counting at tile borders.
- Same MVT layer name as the unclustered layer, so
  `["has", "point_count"]` / `["!", ["has", "point_count"]]` filters work as
  with MapLibre's GeoJSON clustering.

## Non-goals

- Cluster expansion metadata (`cluster_id`, `getClusterExpansionZoom`,
  leaves). Clients zoom in to break clusters apart.
- Aggregated attributes on clusters (sums, averages, etc.). Only
  `point_count`.
- Clustering lines or polygons.
- Distance-based (DBSCAN / k-means) clustering.

## Anti-goals

- Clusters split in two at tile borders, or a point counted in two tiles.
- Cluster counts that do not match the actual number of points (for
  example because of `max_records` sampling or ignoring active filters).
- Attributes leaking onto cluster features, or `point_count` appearing on
  individual points.
- Any behavior change for layers that do not enable the flag.

## Approaches considered

1. **Clusters in the same MVT layer (chosen).** One query per tile groups
   points into fixed grid cells; cells under the threshold emit raw points,
   cells over it emit one cluster feature. Properties that are NULL are
   omitted by `ST_AsMVT`, so clusters and points have disjoint property
   sets. Keeps MapLibre-style compatibility, which was the user's reason
   for picking option B below.
2. **Clusters in a separate sub-layer (`{name}_clusters`)**, following the
   `label_layer` pattern. Simpler SQL per query, but styles need two
   `source-layer`s and stop matching native MapLibre clustering. Rejected.
3. **`ST_ClusterDBSCAN` per tile.** Rejected: each tile is computed
   independently, so a group straddling a tile border becomes two clusters.

Decisions made with the user:

- Single isolated points below the threshold keep their attributes
  ("option B, like MapLibre"), rather than becoming clusters of 1.
- Clustering decided by per-cell density with `point_cluster_min_points`;
  zoom is only an optional cap. A per-tile total threshold was rejected
  because adjacent tiles could disagree and show a straight seam.

## Configuration

New `Layer` fields (names avoid the bare `cluster_` prefix, which already
means multi-instance clustering: `src/cluster/`, `ClusterConfig`,
`docs/clustering.md`):

| Field | Type | Default | Meaning |
|---|---|---|---|
| `point_clustering` | `bool` | `false` | Enables clustering. Ignored unless `geometry == "points"`. |
| `point_cluster_radius` | `Option<u32>` | `50` | Target cell size in screen pixels (MapLibre's `clusterRadius` default). |
| `point_cluster_min_points` | `Option<u32>` | `2` | Minimum points in a cell for it to become a cluster (Supercluster's `minPoints`). Values below 2 are treated as 2. |
| `point_cluster_max_zoom` | `Option<u32>` | unset | If set, at `z >= point_cluster_max_zoom` no clustering happens. Unset means cluster at every zoom. |

Storage: new SQLite migration adding the four columns to `layers`
(`point_clustering INTEGER NOT NULL DEFAULT 0`, the rest nullable), following
`migrations/20261129120000_zoom_simplify.sql`.

## Grid definition

Clustering is "active" for a tile when `point_clustering` is true, the
layer geometry is `points`, and either `point_cluster_max_zoom` is unset or
`z < point_cluster_max_zoom`.

- Tiles are treated as 512 screen pixels wide (MapLibre's vector tile
  rendering size).
- Cells per tile side: `n = max(1, round(512 / point_cluster_radius))`.
  With the default 50 px, `n = 10` (cells of 51.2 px). Rounding to an
  integer divisor is what guarantees cells never straddle tile borders.
- Cells form a **global grid** in EPSG:3857 anchored at the Web Mercator
  origin (`-20037508.342789244`), with
  `cell = (2 * 20037508.342789244 / 2^z) / n`. Cell keys:
  `cx = floor((x + 20037508.342789244) / cell)`,
  `cy = floor((y + 20037508.342789244) / cell)`. Because `n` is an integer,
  tile edges are always cell edges, so every cell belongs wholly to one tile.
  Note: this replaces the `ST_SnapToGrid` mentioned during the discussion;
  `ST_SnapToGrid` rounds to the nearest grid node, which centers cells on
  grid nodes and misaligns them with tile edges by half a cell.
- **Buffer, no cut-off circles** (my call, from the builder check): the
  query reads points in the tile envelope **expanded by the tile buffer,
  rounded up to whole cells**. Every cell it touches is therefore read
  completely, so a cell in the buffer area produces the same count and
  centroid in both adjacent tiles. Clusters near a border are emitted in
  both tiles (inside the buffer for the neighbor) and MapLibre draws the
  circle without a seam. Counts are never split or doubled because the
  cell — not the tile — is the unit of counting.
- Cluster position: average X/Y of the member points (centroid), inside
  its cell.
- **MultiPoint and mislabeled layers** (my call): the cell key and centroid
  use a representative point per feature
  (`ST_PointOnSurface(ST_Transform(geom, 3857))`), so `point_count` counts
  features and MultiPoint data never makes the tile fail. Individual points
  keep their original geometry.

## Query shape (sketch, builder refines)

Only used when clustering is active; otherwise the current templates run
unchanged.

Two stages, so attribute columns are only read for points that end up
shown individually (performance, see below):

```sql
WITH env AS (
    -- tile envelope expanded by the buffer, rounded out to whole cells
    SELECT <expanded envelope in 3857> AS e
),
keyed AS (                       -- stage 1: no attribute columns
    SELECT t.ctid AS rid,
           ST_PointOnSurface(ST_Transform(t.{geom}, 3857)) AS p
    FROM "{schema}"."{table}" t, env
    WHERE t.{geom} && ST_Transform(env.e, $7)
      AND t.{geom} IS NOT NULL
      {query_placeholder}
),
cells AS (
    SELECT <cx>, <cy>, count(*) AS n_in_cell,
           avg(ST_X(p)) AS mx, avg(ST_Y(p)) AS my
    FROM keyed GROUP BY cx, cy
),
clusters AS (
    SELECT NULL AS <each field>..., n_in_cell AS point_count,
           ST_SetSRID(ST_MakePoint(mx, my), 3857) AS g
    FROM cells WHERE n_in_cell >= {min}
),
singles AS (                     -- stage 2: attributes only for sparse cells
    SELECT {fields}, NULL::bigint AS point_count,
           ST_Transform(t.{geom}, 3857) AS g
    FROM keyed k
    JOIN cells c ON <k's cell = c's cell> AND c.n_in_cell < {min}
    JOIN "{schema}"."{table}" t ON t.ctid = k.rid
),
mvtgeom AS (
    SELECT ..., ST_AsMVTGeom(g, ST_TileEnvelope($1,$2,$3), $4, $5, $6) AS geom
    FROM (SELECT * FROM singles UNION ALL SELECT * FROM clusters) u
)
SELECT ST_AsMVT(mvtgeom.*, $8, $4, 'geom') FROM mvtgeom;
```

The `ctid` join is illustrative; the builder may use a primary key, carry
the fields through stage 1, or another technique, as long as the sparse
path stays correct and the dense path does not read attribute columns.
`UNION ALL` needs typed NULLs for the field columns; the builder resolves
the typing (for example by deriving types from `query_fields`, or by
casting fields to text if that matches today's MVT output — it must not
change attribute types for individual points).

Notes:

- `{min}`, `n` and cell size come from admin config (integers/floats), not
  request input; they can be formatted into the SQL like `simplify_tolerance`
  is today, after sanitizing (clamp, non-finite fallback).
- Per-field wrapping needs field names individually, not the joined string
  from `convert_fields`; the builder decides how (new helper or reuse).
- `point_count` is emitted as an integer.
- Both `sql_mode` variants (CTE / subquery) may share one clustered
  template; the clustered query is inherently CTE-based.

## Performance

Target sizes: thousands to hundreds of thousands of points (the user's
case); MVT Server is open source, so larger tables must degrade gracefully
rather than fail. The user asked for whatever optimizations make sense; all
items here are my calls:

- `GROUP BY` aggregation instead of window functions over full rows.
- Attributes are carried through a single table scan rather than a two-stage
  query: the source may be a view, and PostgreSQL views have no `ctid` to
  re-fetch rows by in a second stage.
- The spatial index is still used (`&&` on the source geometry, in its own
  SRID).
- Tiles are cached like any other tile, so the cost is paid once per tile
  per cache lifetime.
- Docs (tutorial) recommend, for multi-million-point tables, using the
  layer's existing `zmin` and/or publishing a pre-aggregated view or
  materialized view as the layer source. No precomputation is built into
  the server in this change.
- Integration test or manual check with ~100k points at z0–z4 to record a
  baseline latency in the plan's verification step.

## Interactions

- **`max_records`**: not applied while clustering is active, since random
  sampling would make counts wrong. Still applied at zooms where clustering
  is inactive.
- **Query-string filters and Lua plugin filters**: applied in `pts`, before
  grouping, so counts reflect the filtered set.
- **`label_layer`**: unaffected (it only applies to polygons/lines).
- **`zoom_simplify`**: irrelevant for points; no interaction.
- **Endpoints**: all three tile handlers (single layer, composite, category)
  go through `builder::get_tile` → `query_database`, so one change covers
  them all.
- **Cache**: tiles are cached as today. Editing the layer already
  invalidates its cache.
- **Multi-instance sync**: the catalog snapshot is serde-serialized; new
  `Option` fields need no code changes there.
- **Non-point layers with the flag set**: the server ignores the flag.
  The admin form only shows the clustering controls when geometry is
  `points` (builder's call on exact UI behavior).

## Surface to update

- `Layer` struct, getters, `info_html()` rows, consts for defaults
  (`src/models/catalog.rs`, `src/config/consts.rs`).
- SQLite read/insert/update (`src/config/layers.rs`) + migration.
- Tile SQL (`src/services/tiles/builder.rs`).
- JSON admin API create/update (`src/api/catalog.rs`).
- HTML admin create/edit handlers and templates
  (`src/html/admin/catalog.rs`, `templates/admin/catalog/layers/{new,edit}.html`).
- Fluent keys in all `locales/*.ftl`.
- All `Layer { .. }` literals (no `Default` impl) across the codebase.
- TileJSON: when clustering is enabled, add `point_count: "Number"` to the
  layer's `vector_layers[].fields` (my call: keeps the document truthful).
- Docs: `TUTORIAL.md` and `TUTORIAL.es.md`, including a MapLibre style
  snippet with `["has", "point_count"]` for circles + count labels and the
  inverse filter for single points.

## Testing

Strict TDD (project convention). At minimum:

- Unit tests for the grid math (cells per side, cell size, clamping,
  radius edge cases such as 0, very large, > 512).
- Unit tests on the rendered SQL: clustered template chosen only when the
  flag is on, geometry is points and zoom is under the cap; `max_records`
  absent when clustered; unchanged SQL for layers without the flag.
- Config round-trip test for the four fields (like
  `create_layer_round_trips_zoom_simplify_fields`).
- Builder's call whether to add a PostGIS integration test in
  `tests/integration/` checking counts across two adjacent tiles sum to the
  total.

## Left to the builder

- Exact SQL text, how typed NULL field columns are generated, and whether
  the expanded envelope is computed in SQL or passed as binds.
- Admin form layout and show/hide behavior for non-point layers.
- Validation details in the JSON API (reject vs. clamp out-of-range values),
  as long as bad admin input never reaches Postgres as invalid SQL.
