🌐 **English** | [Español](TUTORIAL.es.md)

# MVT Server Tutorial

MVT Server is not just a vector tile server.

It is an open source platform designed to publish vector maps directly from PostGIS. Through a web administration interface you can publish layers, organize them into catalogs and categories, manage users and permissions, configure MapLibre styles, serve legends, sprites and glyphs, monitor the platform and expose production-ready vector tile services without relying on complex configuration files.

## Typical Workflow
![MVT-Server](docs/mvt-server.svg)

> New to MVT Server? [docs/concepts.md](docs/concepts.md) walks through the five core ideas (Database, Layer, Style, Map, Client) in under two minutes.

## Table of Contents
1. [Requirements](#requirements)
2. [Installation](#installation)
3. [Configuration](#configuration)
4. [First Run & Login](#first-run--login)
5. [The Admin Panel](#the-admin-panel)
6. [Publishing Your First Layer](#publishing-your-first-layer)
7. [Consuming Tiles](#consuming-tiles)
   - [Tile Sources](#tile-sources)
   - [TileJSON (Service Discovery)](#tilejson-service-discovery)
   - [QGIS](#qgis)
   - [Application Tokens](#application-tokens)
   - [Web Clients](#web-clients)
8. [Metadata & Discovery (OGC API - Records)](#metadata--discovery-ogc-api---records)
9. [Styling](#styling)
   - [Serving Styles](#serving-styles)
   - [Sprites](#sprites)
   - [Glyphs](#glyphs)
   - [Legends](#legends)
10. [Advanced Filtering](#advanced-filtering)
11. [Caching](#caching)
    - [Disabling the Cache (Testing Only)](#disabling-the-cache-testing-only)
12. [Production Deployment](#production-deployment)
13. [Monitoring and Metrics](#monitoring-and-metrics)
---

## Requirements

- An operating system supported by Rust: Linux, FreeBSD, macOS or Windows.
- Access to a PostgreSQL server with PostGIS 3.0.0 or higher, local or remote. The geographic layers you publish will be read from here.
- A free port for the server (default: `5887`).

## Installation

**Download a prebuilt binary** for Linux, macOS, Windows or FreeBSD from the [latest release](https://github.com/mvt-proj/mvt-rs/releases/latest):

```sh
curl -LO https://github.com/mvt-proj/mvt-rs/releases/latest/download/mvt-server-linux-gnu-x86_64.zip
unzip mvt-server-linux-gnu-x86_64.zip
```

Replace the filename with `mvt-server-darwin-x86_64.zip`, `mvt-server-windows-x86_64.zip` or `mvt-server-freebsd-x86_64.zip` for other platforms.

**Or build from source**, if you'd rather compile it yourself. Make sure [Rust is installed](https://www.rust-lang.org/tools/install) on your system.

```sh
# Clone the repository
git clone https://github.com/mvt-proj/mvt-rs.git
cd mvt-rs

# Compile for production
cargo build --release
```

Either way, you end up with an `mvt-server` binary. You can move it anywhere you like — just make sure it can find its configuration file (next section).

> **Prefer containers?** The repository ships a complete Docker setup (MVT Server + PostGIS + Redis) in [`docker-example/`](docker-example/DOCKER_README.md).

## Configuration

MVT Server reads its settings from a single `config.yaml` file. A fully commented reference is available at [`config.example.yaml`](config.example.yaml); copy it to `config/config.yaml` and adjust the values.

A complete configuration looks like this (optional settings commented out):

```yaml
server:
  host: "0.0.0.0"
  port: 5887
  # Public base URL used to build absolute URLs (e.g. in TileJSON responses).
  # Set it when running behind a proxy or load balancer.
  # public_url: "https://tiles.example.com"
  # compression: true   # off by default: the reverse proxy normally compresses

# At least one entry named "default" is required.
postgres_databases:
  pool_min: 5
  pool_max: 20
  max_distinct_values: 100
  tile_timeout_secs: 30
  default: "postgres://user:password@host:5432/database"
  # foo: "postgres://user:password@host:5432/database_foo"

database:
  sqlite_path: "mvtrs.db"
  # redis_url: "redis://localhost:6379"   # omit to use the disk cache

# Both secrets must be at least 32 characters long.
security:
  jwt_secret: "change-me-to-a-random-secret-at-least-32-chars-long"
  session_secret: "change-me-to-another-random-secret-at-least-32-chars"
  session_duration_minutes: 20   # session TTL (default: 20)

paths:
  config: "config"
  cache: "cache"
  assets: "map_assets"
  plugins: "plugins"   # directory scanned for Lua plugin files at startup

# Multi-instance setups only. A single server runs as "standalone" (default);
# the other modes (shared | owner | client) are covered in docs/clustering.md.
cluster:
  mode: "standalone"
  # config_watch_interval_secs: 10
  # cache_invalidation_extra_delay_secs: 5
  # owner_url: "https://owner-host:5887"   # required when mode = client
  # shared_secret: "change-me"             # required when mode = owner or client
```

Some notes:

- `postgres_databases` can hold several named connections; each layer chooses which one it reads from. The `default` entry is mandatory.
- `pool_min`/`pool_max` size the connection pool per named database. A composite or category tile queries every underlying layer in parallel, so `pool_max` needs headroom for several concurrent pans, not just one query at a time. In cluster mode, each instance opens its own pool — keep `instances × pool_max` comfortably under Postgres' `max_connections`.
- `max_distinct_values` caps how many distinct values the layer "distinct" admin endpoint will return, and (at 3x this value) the estimated cardinality beyond which it rejects a field as too high-cardinality instead of running the full query.
- `tile_timeout_secs` cancels a tile query that runs longer than that many seconds (default 30, `0` disables it) and answers 504, so a heavy layer can't hold every connection of the pool.
- `database.sqlite_path` is the internal SQLite file where MVT Server stores its own configuration (users, groups, catalog, styles). The path is relative to `paths.config` and the file is created automatically on first run.
- `database.redis_url` switches the tile cache from disk to Redis — see [Caching](#caching).
- `paths.plugins` points to the Lua plugins directory — see [docs/plugins.md](docs/plugins.md).
- `cluster` only matters when running several instances behind a load balancer — see [docs/clustering.md](docs/clustering.md). Any non-standalone mode requires a shared Redis cache.
- Every setting can also be provided as an environment variable with the `MVT_` prefix and `__` as sub-key separator, e.g. `MVT_SERVER__PORT=5887`.
- When running behind a proxy or load balancer, set `server.public_url` so absolute URLs (e.g. in TileJSON responses) use your public domain.
- Response compression is left to the reverse proxy. If the server is exposed directly, set `server.compression: true` (env `MVT_SERVER__COMPRESSION`) to compress tiles and JSON with zstd, gzip or brotli.

### Loading priority

The server looks for its configuration file in this order (highest to lowest):

1. Command line argument: `--config /path/to/config.yaml`
2. Default path: `config/config.yaml` (relative to the working directory)

Individual values are resolved as: CLI args > `MVT_*` environment variables > YAML file > defaults.

> **Upgrading from a version older than 0.18.0?** The `.env` file is no longer supported. Move its values into `config.yaml` using the structure above.

## First Run & Login

Start the server:

```sh
./target/release/mvt-server --config config/config.yaml
```

On the first run, MVT Server initializes everything it needs: it creates its internal SQLite database and an initial administrator account with the following credentials:

- Email: **admin@example.com**
- Password: **admin**

Open `http://localhost:5887` in your browser (or the corresponding domain if the server is hosted remotely) and log in.

![Login](docs/login.png)

> **Important:** change the default password immediately after your first login. Leaving it as `admin` exposes your server and data to unauthorized access.

After logging in you land on the home page, from which the administration panel is reached:

![Home](docs/home.png)

## The Admin Panel

The administration panel is where the whole platform is managed. It is organized in these main sections:

### Groups (User Roles)

Groups define roles with different levels of access. Create groups and assign them permissions to control who can perform administrative tasks, publish layers, or create styles. Layers can also be restricted so that only members of certain groups can consume them, whether they use the web interface, a token or Basic Auth. Members of the "admin" group can see every layer.

### Users

Create and manage user accounts, and assign each user to one or more groups. Only users belonging to the "admin" group can perform administrative tasks such as managing users, groups, categories, the catalog, and styles.

### Applications

Give each program that reads restricted layers its own token, with its own groups and expiry date — covered in [Application Tokens](#application-tokens).

### Categories

Categories act as namespaces that organize layers and styles logically. They also form part of every tile URL (`category:layer_name`), and they are especially useful when working with a large number of layers.

### Catalog (Layer Publishing)

The central section of the panel: here you declare the geographic layers to publish as vector tiles — their data source, fields, zoom range, cache policy and access permissions. The next section walks through it.

![Catalog](docs/catalog.png)

To create a layer similar to an existing one, use **Clone** in its row menu: it opens the layer form prefilled with the same settings and a suggested name, and nothing is saved until you submit it. Styles offer the same action.

### Styles

Define and manage rendering styles following the [MapLibre Style Specification](https://maplibre.org/maplibre-style-spec/): colors, symbols, labels, color scales. Published styles can be consumed by clients such as QGIS and MapLibre — covered in [Styling](#styling).

### Metadata

For every published layer, the **Metadata** section (`/admin/metadata`) manages a single ISO 19115-inspired metadata record: language, topic category, keywords, purpose, lineage, scale, spatial resolution, status, creation/publication/revision dates, temporal extent, external service links (WMS/WFS/WCS/generic URL), and a repeatable list of responsible-party contacts (individual/organisation/position/email/phone/role).

A layer must be **published** before a metadata record can be created or edited for it. Title, abstract and bounding box are never entered by hand — they are derived automatically from the layer itself (alias, description, computed extent), so they can't drift from the catalog; the same applies to **Projection**, which is read-only and derived from the layer's SRID.

These records are what the OGC API - Records discovery endpoint serves — see [Metadata & Discovery (OGC API - Records)](#metadata--discovery-ogc-api---records).

## Publishing Your First Layer

1. Go to the **Catalog** menu
2. Click **Add Layer**
3. Fill out the form

![Publish Layer](docs/publish_layer.png)

The **Name** field must contain a single word, preferably lowercase. **Alias** accepts a more descriptive label.

The form lists the schemas available in the PostgreSQL database. After selecting a schema, its tables (geographic layers) are displayed; once a table is selected, its fields are shown. It is recommended to publish only the fields you actually need.

It is also advisable to configure **ZMin** and **ZMax** properly to improve performance — setting ZMin = 0 for a small locality layer is unnecessary, for example. After adding the layer, you can use the map view to find appropriate zoom values.

Most of the remaining fields can keep their default values.

When setting up the cache, consider how frequently the layer's data changes:

- **Cache** is expressed in seconds; each layer manages its own expiration independently.
- For layers that change infrequently, set **Cache = 0**: cached tiles never expire.
- A layer's cache can be cleared at any time with the corresponding button — more on this in [Caching](#caching).

### Testing the Layer

Use the **Map** button to check that the parameters entered in the form are correct and the layer is being served.

![Testing Layer](docs/testing_layer.png)

### Label Layers (Avoiding Duplicate Labels)

When a polygon or line feature crosses several tiles, a naive `symbol-placement: "point"` style label repeats once per tile fragment. The **Label layer** option (available for `polygons` and `lines` geometries, not `points`) avoids this without requiring a database view: when enabled, the server automatically publishes a second MVT sub-layer named `{layer_name}_labels`, containing one point per feature (`ST_PointOnSurface`) instead of the full geometry.

To use it:

1. Enable **Label layer** when creating or editing the layer.
2. In your style, add a `symbol` layer whose `source-layer` is `{layer_name}_labels` (e.g. `parcels_labels`), and set `text-field` to the attribute you want to display.
3. Keep your existing `fill`/`line` styling layers pointed at the original `source-layer` (`{layer_name}`) — the two sub-layers coexist in the same tile.

The label point is computed once per feature (not per tile), so a large polygon that spans many tiles is only labeled in the single tile that contains its `ST_PointOnSurface` point — it does not follow the map as you pan across the feature.

**Label layer** is a convenience alternative to creating a dedicated database view with just the point geometry and the label field(s). A hand-made view will generally perform better, since it carries only what the label needs (the point and the label field), while **Label layer** reuses the base layer's query and therefore injects every field published on the base layer into the `_labels` sub-layer too. Prefer **Label layer** when you want a quick setup without touching the database; prefer a view when the base layer publishes many fields and you want to minimize the size of the label tile payload.

Editing a layer's configuration (including toggling **Label layer**) automatically invalidates its server-side tile cache, so the next request regenerates tiles with the new sub-layer. If a client (QGIS, a browser-based style editor, etc.) still doesn't show the labels after that, check the client's own network cache first — it may be reusing a previously fetched tile or TileJSON response.

### Simplifying Heavy Geometries at Low Zoom

A layer with vertex-heavy geometries — administrative boundaries, a province-wide (or state-wide) cadastral parcel layer, coastlines, anything dissolved or imported from OpenStreetMap — pays a real cost at zoomed-out levels: every vertex still has to be transformed, clipped and encoded into the tile even though most of that detail collapses into a handful of pixels once rendered. Two fields, available when creating or editing a layer, let you trade that detail for smaller, cheaper tiles at low zoom:

- **Simplify below zoom** (`zoom_simplify`): the zoom level below which the server simplifies the geometry before building the tile. `0` (the default) disables simplification entirely — every existing layer keeps behaving exactly as before until you opt in.
- **Simplify tolerance (m)** (`simplify_tolerance`): how aggressively to simplify, in meters. The server reprojects the geometry to EPSG:3857 first, so this value means the same thing regardless of the layer's source SRID. The default is `10`.

For example, a layer covering every cadastral parcel in a province or state is fine to browse at `z0`-`z9` as a dense overview — nobody is reading individual parcel boundaries at that zoom, they're looking at the shape of the whole territory. Setting **Simplify below zoom** to `10` and **Simplify tolerance (m)** to `20` means: below zoom 10, collapse any geometry detail finer than ~20 meters before encoding the tile; at zoom 10 and above (where someone actually zooms in to inspect a parcel) tiles are built from the full, unsimplified geometry as always. The heavier and more detailed the source geometry, the bigger the win — a simple layer with few vertices per feature will see little to no difference either way, so there's no harm in leaving it enabled with a sensible default even if you're not sure it's needed.

Internally the server uses `ST_SimplifyPreserveTopology` (not plain `ST_Simplify`), which avoids producing self-intersecting or otherwise invalid polygons — important for layers built from dissolved unions or OSM data, which often contain small topology defects to begin with.

**Why EPSG:3857, and why it isn't configurable:** every tile the server emits is reprojected to EPSG:3857 (Web Mercator) before encoding, regardless of the layer's source SRID, and this isn't a per-layer setting. It's not a PostGIS limitation — `ST_TileEnvelope` can compute a tile grid in any projection if you give it custom bounds — it's that the `{z}/{x}/{y}` tile addresses in every URL this server hands out *are* coordinates in the standard Web Mercator tile pyramid, the same one MapLibre GL, Mapbox GL JS, Leaflet and QGIS's XYZ tile layers all assume without being told. Serving a different projection's tile grid under those same `{z}/{x}/{y}` addresses would silently mismatch what every one of those clients computes on its own when panning and zooming, since none of them negotiate an alternate tile matrix (that's a WMTS/OGC API – Tiles concept, not something a plain XYZ vector tile source supports). Reprojecting to 3857 itself is cheap — 4326→3857 is a closed-form formula, no datum grids or iteration involved, cost scales linearly with vertex count — so there's no performance reason to avoid it either. If you ever need tiles in a different, non-Mercator grid (for example, data near the poles, where Web Mercator stops being usable past roughly ±85° latitude), that's a different protocol (WMTS with a custom TileMatrixSet) and a separate feature, not a setting on this one.

This is unrelated to **Zoom threshold for new Buffer/Extent** (covered next): that setting controls *precision* (how exactly a feature's boundary is drawn, for example so the "identify" tool doesn't pick a neighboring parcel by mistake when you click near an edge), while **Simplify below zoom** controls *vertex count* for rendering/transfer cost at overview zooms. They operate on different, independent zoom ranges and can be tuned together without conflict.

As with every other layer setting, saving a change to either field automatically invalidates that layer's server-side tile cache.

### Clustering Dense Points

A `points` layer with many thousands of features turns into an unreadable blob of overlapping dots at low zoom, and every one of those points still has to be encoded into the tile. **Point clustering** makes the server merge nearby points into a single cluster point, so the tile stays small and the map stays legible. It is only available for `points` layers, and it is off by default. Four fields control it:

- **Cluster points** (`point_clustering`): `yes` or `no` (the default). Nothing else below has any effect while this is `no`.
- **Cluster radius (px)** (`point_cluster_radius`): the size of a clustering cell in screen pixels. The default is `50`.
- **Minimum points per cluster** (`point_cluster_min_points`): how many points a cell needs before it becomes a cluster. The default is `2`; any value below `2` is treated as `2`.
- **Stop clustering at zoom** (`point_cluster_max_zoom`, optional): from this zoom level on, points are never clustered. Leave it empty to cluster at every zoom where the density calls for it.

![Points Cluster](docs/points_cluster.png)

How it works: each tile is divided into a grid aligned to the tile borders, with `round(512 / radius)` cells per side (a radius of `50` gives a 10x10 grid). A cell holding at least **Minimum points per cluster** points is replaced by one point at the centroid of its members, carrying a single attribute, `point_count`. Points in cells below the minimum are emitted unchanged, with all their configured attributes. Note that the zoom level does not decide anything by itself: it is the *density per cell* that does. A sparse area stays as individual points even at low zoom, and a dense one is clustered until you reach **Stop clustering at zoom**.

A few details worth knowing:

- Clusters near a tile border are drawn in both neighboring tiles (the tile buffer makes sure of it), but their counts are never split or doubled — the same cluster shows the same `point_count` on either side.
- `max_records` is ignored while clustering is active, since clustering is what keeps the tile small. Query-string filters and Lua plugin filters are applied *before* the points are grouped, so a filtered map clusters only the points that match.
- When clustering is enabled, the layer's TileJSON lists `point_count` (a Number) among its fields.
- A source column literally named `point_count` is dropped from clustered tiles, so it can't be confused with the cluster count.
- A MultiPoint feature counts as a single feature (its representative point).
- Clustering requires PostgreSQL 12 or later, since the clustered query uses `MATERIALIZED` CTEs.
- When updating a layer through the admin API (`PUT /api/catalog/layer/{id}`), send the full layer: the update replaces every field, so omitting the clustering fields turns clustering off and resets the other three to their defaults. This is how every optional layer field behaves, not something specific to clustering.

To style the result, use three MapLibre layers on the same `source-layer`: one for the cluster circles, one for the count labels, and one for the points that were not clustered. Replace `my-source` and `my_points` with your source name and layer name:

```json
[
  {
    "id": "points-clusters",
    "type": "circle",
    "source": "my-source",
    "source-layer": "my_points",
    "filter": ["has", "point_count"],
    "paint": {
      "circle-color": "#2a7de1",
      "circle-opacity": 0.8,
      "circle-radius": ["step", ["get", "point_count"], 14, 10, 20, 100, 28]
    }
  },
  {
    "id": "points-cluster-count",
    "type": "symbol",
    "source": "my-source",
    "source-layer": "my_points",
    "filter": ["has", "point_count"],
    "layout": {
      "text-field": ["get", "point_count"],
      "text-size": 12
    },
    "paint": {
      "text-color": "#ffffff"
    }
  },
  {
    "id": "points-single",
    "type": "circle",
    "source": "my-source",
    "source-layer": "my_points",
    "filter": ["!", ["has", "point_count"]],
    "paint": {
      "circle-color": "#e1572a",
      "circle-radius": 5
    }
  }
]
```

If your style uses `text-field` with a font, remember to configure glyphs as described in the [Glyphs](#glyphs) section.

For tables with millions of points, clustering still has to read every point inside the tile's extent, so help the server out: set a minimum zoom (`zmin`) on the layer so the heaviest overview tiles are never requested, or publish a (materialized) view that already pre-filters or thins the table. Tiles are cached like any other, so the cost is paid once per tile. As with every other layer setting, saving a change to any of these fields invalidates that layer's server-side tile cache.

## Consuming Tiles

Your layer is published — now let's consume it from clients. MVT Server exposes *vector tiles* through three types of *sources*, plus a TileJSON document per layer so clients can configure themselves automatically.

### Tile Sources

1. Single-layer source
2. Multi-layer source
3. Category-based source

#### 1. Retrieving Tiles from a Single Layer

To get *vector tiles* from a single layer, use the following route:

**Source:**
```
http://127.0.0.1:5887/services/tiles/category:layer_name/{z}/{x}/{y}.pbf
```

---

#### 2. Retrieving Tiles from Multiple Layers

To combine multiple layers into a single *tile*, use this route:

**Source:**
```
http://127.0.0.1:5887/services/tiles/multi/category_1:layer_name_1,category_2:layer_name_2/{z}/{x}/{y}.pbf
```

🔹 *This endpoint returns a composite tile containing both `"layer_name_1"` and `"layer_name_2"` layers.*

**Notes:**
- Multiple layers can be specified using commas (`,`).
- Useful for displaying combined data in the client.

---

#### 3. Retrieving Tiles by Category

To fetch all layers that belong to a specific category, use the following route:

**Source:**
```
http://127.0.0.1:5887/services/tiles/category/category_1/{z}/{x}/{y}.pbf
```

🔹 *This endpoint returns a tile containing all layers in the `"category_1"` category.*

---

#### Summary

| Source Type | Base Route | Example |
|------------|-----------|---------|
| **Single layer** | `/services/tiles/{layer}/{z}/{x}/{y}.pbf` | `/services/tiles/rivers/12/2345/3210.pbf` |
| **Multiple layers** | `/services/tiles/multi/{layers}/{z}/{x}/{y}.pbf` | `/services/tiles/multi/rivers,roads/12/2345/3210.pbf` |
| **By category** | `/services/tiles/category/{category}/{z}/{x}/{y}.pbf` | `/services/tiles/category/hydrography/12/2345/3210.pbf` |

Notes:

- Each layer within a composite tile follows its own rules regarding visibility, publishing and caching.
- Composition is performed at the server level (leveraging the built-in cache) rather than in the database.

### TileJSON (Service Discovery)

Every published layer also exposes a [TileJSON 3.0.0](https://github.com/mapbox/tilejson-spec/tree/master/3.0.0) document, so clients (MapLibre, QGIS, OpenLayers) can discover the tile URL, zoom range, bounds, and field schema without manual configuration.

**Index of available layers:**
```
http://127.0.0.1:5887/services/tilejson
```
Returns a JSON array with `id`, `name`, `description`, and `tilejson_url` for every published layer visible to the requesting user.

**Per-layer document:**
```
http://127.0.0.1:5887/services/tilejson/category:layer_name.json
```
Returns the TileJSON document for that layer:

```json
{
  "tilejson": "3.0.0",
  "tiles": ["http://127.0.0.1:5887/services/tiles/category:layer_name/{z}/{x}/{y}.pbf"],
  "vector_layers": [
    {
      "id": "layer_name",
      "minzoom": 0,
      "maxzoom": 22,
      "fields": { "id": "int4", "name": "Column comment or type name" }
    }
  ],
  "name": "Layer alias",
  "scheme": "xyz",
  "minzoom": 0,
  "maxzoom": 22,
  "bounds": [-63.08, -31.44, -63.01, -31.39],
  "center": [-63.05, -31.42, 11.0]
}
```

**Notes:**
- `name` comes from the layer's alias (falling back to its name); `description` from the layer's description.
- Each entry in `fields` is described by its PostgreSQL column comment when one is set (`COMMENT ON COLUMN ...`), otherwise by its type name.
- Access control mirrors the tile endpoint: only published layers are served, and group-restricted layers require a user in one of their groups (404 / 403 otherwise).
- Behind a proxy or load balancer, set `server.public_url` (see [Configuration](#configuration)) so the URLs in the document use your public domain.

---

### QGIS

1. In the Browser panel, right-click **Vector Tiles** and choose **New Generic Connection**
2. Give the connection a name
3. **URL**: paste the tile URL of the published layer, e.g. `http://127.0.0.1:5887/services/tiles/category:layer_name/{z}/{x}/{y}.pbf`
4. Set **Min. Zoom Level** and **Max. Zoom Level** to match the layer
5. **Style URL** can be left empty for now — styles are covered in [Styling](#styling)

> **Note:** QGIS's built-in generic connection only accepts the XYZ tile
> template (`.../{z}/{x}/{y}.pbf`), not a TileJSON URL. The layer's TileJSON
> document (`http://.../services/tilejson/category:layer_name.json`) is still
> useful here: it gives you the exact tile URL to paste, plus the Min/Max Zoom
> values for the connection dialog and the layer's field schema. Plugins such
> as the MapTiler plugin can consume TileJSON URLs directly.

![QGis Connetion](docs/qgis_connection.png)

![QGIS Render](docs/qgis_render.png)

### Application Tokens

A program that reads layers restricted to groups — a web viewer, QGIS, a script — can use its own token instead of a user's password. In **Applications** (`/admin/applications`), create one entry per program: you choose its name, the groups whose layers it can read and, optionally, the last day it works (UTC).

The token is shown **once**, right after creating it; the server only keeps its hash. If you lose it, create another application and revoke the old one. Editing an application never changes its token.

Send it in the `Authorization` header of tile, TileJSON and metadata requests:

```bash
curl -H "Authorization: Bearer mvt_..." \
  "http://127.0.0.1:5887/services/tiles/category:layer_name/12/1382/2468.pbf" -o tile.pbf
```

In MapLibre GL JS, add the header only to requests for your own server:

```js
const map = new maplibregl.Map({
  // ...
  transformRequest: (url) =>
    url.startsWith("https://tiles.example.com/services/")
      ? { url, headers: { Authorization: "Bearer mvt_..." } }
      : { url }
});
```

In QGIS, open the **Authentication** section of the vector tiles connection, create a configuration of type **API Header**, and add a header named `Authorization` with the value `Bearer mvt_...`. Older versions of QGIS may not offer that type.

What to keep in mind:

- A token only reads. It never opens the admin panel or `/api/admin`, and the `admin` and `admin_metadata` groups cannot be chosen.
- An unknown, expired or revoked token counts as an anonymous request: public layers still work and restricted ones answer 403.
- A token inside a web page is visible to whoever opens the page. There it limits what can be read and lets you cut it off, but it is not a secret. Always serve it over HTTPS.
- After revoking a token, browsers keep the tiles they already have until the layer's `max_cache_age` (1 hour by default). In a cluster, the other instances accept it until their next sync.

The same operations are available to administrators in the JSON API: `GET` and `POST /api/admin/applications`, `PUT` and `DELETE /api/admin/applications/{id}`. The body has `name`, `description`, `groups` (names) and `expires_on` (`YYYY-MM-DD`); a `PUT` replaces all of them, so leaving out `expires_on` removes the expiry date.

---

### Web Clients

This section provides examples of how to consume vector tiles from the **MVT Server** using different mapping libraries: **MapLibre GL JS**, **OpenLayers**, and **Leaflet**.

#### MapLibre GL JS
[View Example](examples/maplibre.html)

This example demonstrates how to integrate vector tiles into a **MapLibre GL JS** map. The best approach is to use **MapLibre styles**, which allow for better layer management and styling flexibility. The example loads three separate sources for polygons, lines, and points:
- **Polygons:** `public:polygons_example`
- **Lines:** `public:lines_example`
- **Points:** `public:points_example`

Alternatively, a single source can be used to load all three layers at once from:
```
http://127.0.0.1:5887/services/tiles/category/public/{z}/{x}/{y}.pbf
```

A source can also be defined from the layer's TileJSON document instead of writing the `tiles` array by hand — MapLibre picks up the tile URL, zoom range, and bounds automatically:
```js
map.addSource("polygons", {
  type: "vector",
  url: "http://127.0.0.1:5887/services/tilejson/public:polygons_example.json"
});
```

#### OpenLayers
[View Example](examples/openlayers.html)

This example illustrates how to render vector tiles using **OpenLayers**. It loads the same three sources for polygons, lines, and points while also supporting the combined source for improved efficiency.

#### Leaflet
[View Example](examples/leaflet.html)

This example showcases how to use **Leaflet** with vector tiles. Since Leaflet does not natively support vector tiles, it utilizes plugins to correctly render the data from the MVT Server.

Each example is configured to fetch tiles from:
```
http://127.0.0.1:5887/services/tiles/public:{layer}/{z}/{x}/{y}.pbf
```
where `{layer}` can be:
- `polygons_example`
- `lines_example`
- `points_example`

or use the combined source:
```
http://127.0.0.1:5887/services/tiles/category/public/{z}/{x}/{y}.pbf
```
for all three layers.

These examples provide a starting point for integrating vector tiles into your web mapping applications.

## Metadata & Discovery (OGC API - Records)

Every published layer with a metadata record (see [Metadata](#metadata) in the Admin Panel) is exposed for discovery through [OGC API - Records](https://ogcapi.ogc.org/records/), a JSON-based standard for searching catalogs of geospatial resources. This is **not** an ISO 19139 XML or CSW service — the catalog content is ISO 19115-aligned, but the wire format is JSON only.

**Endpoints**, all mounted under `/services/records`:

| Endpoint | Description |
|----------|-------------|
| `GET /services/records` | Landing page, with links to conformance and collections. |
| `GET /services/records/conformance` | Declared OGC API - Records conformance classes. |
| `GET /services/records/collections` | List of collections (a single `layers` collection). |
| `GET /services/records/collections/layers` | Description of the `layers` collection. |
| `GET /services/records/collections/layers/items` | Search records — supports `q`, `bbox`, `datetime`, `limit`, `offset`, with `self`/`next`/`prev` pagination links. |
| `GET /services/records/collections/layers/items/{id}` | A single record, where `{id}` is `{category}:{layer}`. |

> `/openapi` and `/queryables` are not implemented.

Only published layers with a metadata record, visible to the requesting user, are returned — the same group-based visibility rules that gate tiles and TileJSON apply here too.

**Example — searching records:**
```sh
curl "http://127.0.0.1:5887/services/records/collections/layers/items?q=parcels&limit=10"
```

**Example — a single record:**
```sh
curl "http://127.0.0.1:5887/services/records/collections/layers/items/mycategory:mylayer"
```

### Connecting from QGIS (MetaSearch)

1. Enable the **MetaSearch** plugin (Plugins → Manage and Install Plugins).
2. Open **Web → MetaSearch → MetaSearch**, then create a **New** connection.
3. Set the connection URL to the landing page: `http://127.0.0.1:5887/services/records`.
4. Use **Search** to browse and filter published layers by keyword or bounding box.

> **Note:** QGIS MetaSearch's one-click **Load** action expects a WMS/WFS/WMTS service link on the record, and MVT Server only advertises a generic vector-tile link — so **Load** will not work for these records. Add the layer manually instead, as a **Vector Tile Layer**, using the tile URL from the record (or from its [TileJSON](#tilejson-service-discovery) document); see [QGIS](#qgis).

## Styling

So far the map shows raw geometry. This section covers everything related to how it looks: styles, the sprites and glyphs styles reference, and legends generated from them.

### Serving Styles

MVT Server serves styles that define how vector tiles are rendered. They can be consumed in two ways:

1. **In QGIS:** styles are applied at the layer level, specifying colors, labels, symbols and color scales.
2. **In MapLibre:** styles define a complete "project", including sources, layers, metadata, sprites, glyphs, zoom levels and map center. See the [MapLibre Style Specification](https://maplibre.org/maplibre-style-spec/).

Styles are created and published from the **Styles** section of the admin panel.

![Styles](docs/styles.png)
![New Layer Style](docs/new_layer_style.png)

### Sprites

Sprites bundle the icons a style uses into a single image plus a JSON index. Your assets should be organized as follows under `paths.assets`:

#### Directory Structure

```
map_assets
├── glyphs
└── sprites
    ├── fa-brand
    │   ├── sprite.json
    │   └── sprite.png
    ├── fa-regular
    │   ├── sprite.json
    │   ├── sprite.png
    │   ├── sprite@2x.json
    │   └── sprite@2x.png
    ├── fa-solid
    │   ├── sprite.json
    │   └── sprite.png
    ├── maplibre
    │   ├── sprite.json
    │   ├── sprite.png
    │   ├── sprite@2x.json
    │   └── sprite@2x.png
    └── maptiler
        ├── sprite.json
        ├── sprite.png
        ├── sprite@2x.json
        └── sprite@2x.png
```

#### Serving Sprites

Sprites are served dynamically by MVT Server. Each sprite set is accessible via a URL like this:

`http://127.0.0.1:5887/services/map_assets/sprites/{sprite_name}/sprite`

For example, to use the maplibre sprite set:

`http://127.0.0.1:5887/services/map_assets/sprites/maplibre/sprite`

To configure this in your MapLibre style JSON:
```
{
  "version": 8,
  "sprite": "http://127.0.0.1:5887/services/map_assets/sprites/maplibre/sprite",
  "sources": { ... },
  "layers": [ ... ]
}
```

This tells MapLibre to fetch the sprite JSON and images from your MVT Server.

#### Creating Custom Sprites with Spreet

To create your own sprite sets, you can use [Spreet](https://github.com/flother/spreet), a simple tool for generating sprite sheets and metadata from individual images.

### Glyphs

This tutorial will guide you through the process of generating glyphs for the **MVT Server** using **fontnik**. Glyphs allow the map server to render text labels properly.

#### 1. Setting Up the Project

Create a new project directory and install `fontnik`:

```sh
$ mkdir glyphs-project
$ cd glyphs-project
$ npm install fontnik
# or using pnpm
$ pnpm install fontnik
```

#### 2. Downloading a Font

Download a font of your choice. In this example, we will use **EmblemaOne** from Google Fonts:

[Google Fonts - Emblema One](https://fonts.google.com/specimen/Emblema+One)

Extract the downloaded ZIP file and move `EmblemaOne-Regular.ttf` into the `glyphs-project` directory.

#### 3. Generating Glyphs

Create a directory to store the glyphs:

```sh
$ mkdir -p glyphs/EmblemaOne-Regular
```

Run the following commands to generate glyph files for different Unicode ranges:

```sh
$ node -e "require('fontnik').range({font: require('fs').readFileSync('EmblemaOne-Regular.ttf'), start: 0, end: 255}, (err, data) => require('fs').writeFileSync('glyphs/EmblemaOne-Regular/0-255.pbf', data))"

$ node -e "require('fontnik').range({font: require('fs').readFileSync('EmblemaOne-Regular.ttf'), start: 256, end: 511}, (err, data) => require('fs').writeFileSync('glyphs/EmblemaOne-Regular/256-511.pbf', data))"

$ node -e "require('fontnik').range({font: require('fs').readFileSync('EmblemaOne-Regular.ttf'), start: 512, end: 767}, (err, data) => require('fs').writeFileSync('glyphs/EmblemaOne-Regular/512-767.pbf', data))"
```

##### Resulting Directory Structure

After running these commands, your `glyphs` directory should have the following structure:

```
glyphs/
└── EmblemaOne-Regular/
    ├── 0-255.pbf
    ├── 256-511.pbf
    └── 512-767.pbf
```

#### 4. Deploying Glyphs to MVT Server

Move or copy the `EmblemaOne-Regular` directory into your **MVT Server's** glyphs directory:

```sh
$ mv glyphs/EmblemaOne-Regular /path/to/map_assets/glyphs/
```

MVT Server will now be able to serve the glyphs.

#### 5. Configuring MapLibre to Use the Glyphs

In your **MapLibre** style JSON, add the glyphs path in the root:

```json
{
  "glyphs": "http://127.0.0.1:5887/services/map_assets/glyphs/{fontstack}/{range}.pbf"
}
```

In the **layout** section, specify the font name where needed:

```json
"text-font": ["EmblemaOne-Regular"]
```

##### Important Note
The current version of the MVT Server supports only one font in the array. This is because the server ensures the font's existence beforehand through the administration panel.

The glyphs available on the server can be viewed from the Glyphs menu.

### Legends

MVT Server can serve legends generated from published styles in SVG format, using the [maplibre-legend](https://github.com/mvt-proj/maplibre-legend) library.

**Endpoint:**
`GET /services/legends/{category}:{style_name}`

#### Parameters

| Parameter | Type | Location | Description |
|-----------|------|----------|-------------|
| `category:style_name` | String | Path | The category and name of the style (e.g., `public:modern`). |
| `layer_id` | String | Query | Filter by a specific layer ID within the style. If omitted, all layers are rendered. |
| `width` | u32 | Query | Default width for each legend item (default: `250`). |
| `height` | u32 | Query | Default height for each legend item (default: `40`). |
| `has_label` | bool | Query | Include text labels in the legend (default: `false`). |
| `include_raster` | bool | Query | Include raster layers in the legend (default: `false`). |
| `reverse` | bool | Query | Reverse the order of layers (default: `false`). |

#### Examples

**Full Legend for a Style:**
```
http://127.0.0.1:5887/services/legends/public:my_style?has_label=true
```

**Individual Layer Legend:**
```
http://127.0.0.1:5887/services/legends/public:my_style?layer_id=roads&has_label=true
```

<!-- screenshot: legends output, individual and combined -->


## Advanced Filtering

Beyond serving whole layers, MVT Server supports filtering directly from the source URL using query parameters. Filters are translated into SQL `WHERE` clauses dynamically, which makes it possible to display different subsets of data depending on the user query — without modifying the backend or exposing database logic.

---

### Filter Syntax

The filter format supports three logical modes and several SQL-like operators.

#### Operators

| Suffix        | SQL Equivalent |
|---------------|----------------|
| `__eq` (default) | `=`          |
| `__ne`         | `<>`           |
| `__gt`         | `>`            |
| `__gte`        | `>=`           |
| `__lt`         | `<`            |
| `__lte`        | `<=`           |
| `__like`       | `LIKE`         |
| `__ilike`       | `ILIKE`         |
| `__in`         | `IN` (comma-separated values) |

#### Logical Modes

| Prefix        | Logic |
|---------------|-------|
| *(none)*      | `AND` |
| `or__`        | `OR`  |
| `not__`       | `NOT` |

---

### Example URLs

```text
/services/tiles/public:states/{z}/{x}/{y}.pbf?or__name__in='FOO','BAR'&or__id__in=6,9,22,24
/services/tiles/public:vtr2024/{z}/{x}/{y}.pbf?or__vur_foo__gte=9000&or__vur_bar__gte=11160000
```

These generate WHERE clauses like:

```sql
WHERE (name = ANY(ARRAY['FOO','BAR']) OR id = ANY(ARRAY[6,9,22,24]))
```

and

```sql
WHERE (vur_foo >= $1 OR vur_bar >= $2)
```

---

### Admin-defined `filter` (static filter)

In the layer configuration panel, administrators can define a **fixed SQL filter** in the `filter` field. This filter always applies: dynamic query parameters can narrow its result, never widen it.

Use **Test filter**, below the field, to check it before saving: it shows PostgreSQL's error message, or how many records match. A filter that PostgreSQL rejects can't be saved, neither from the form nor through the API, which answers `400` with the reason. If the database can't be reached, the layer is saved anyway: the panel shows a notice and the API adds the header `X-Filter-Check: skipped`.

The check doesn't read the data when saving, so an error that depends on it (such as `code::int > 5` when some row holds text) only shows up with the button. Filters from Lua plugins are not part of the test.

For example, if the admin defined:

```sql
status = 'public'
```

and the user sends:

```
?or__category__eq='roads'
```

the final SQL will be:

```sql
WHERE (("category" = $1)) AND (status = 'public')
```

---

### Query Parameter Freedom

In the current version, users are free to specify **any field** in the query string. There's no restriction on which columns can be queried. This makes the system very flexible, but it also means:

> **You should control data exposure at the layer level**, not via filters.

It might be desirable in future versions to restrict which fields are allowed in filters, but this is not currently planned or guaranteed.

---

### Summary

- Combine static (`filter`) and dynamic (query params) filters.
- Express logical conditions using the default AND, `or__`, and `not__`.
- Safely binds user input to prevent SQL injection (except `IN` currently uses inline literals).
- Compatible with QGIS, MapLibre, and web clients.

### Programmable filtering (plugins)

Beyond query parameters, MVT Server supports Lua plugins that can inspect each tile request (user, groups, zoom, query string) and inject additional SQL filters — useful for access control and row-level security. See [docs/plugins.md](docs/plugins.md).

## Caching

Generating a tile costs a database query, so MVT Server caches every tile it serves. Two backends are available:

- **Disk cache** (default): tiles are stored under the directory set in `paths.cache`. No extra services required — ideal for a single-instance setup.
- **Redis**: enabled by setting `database.redis_url` in `config.yaml`. Required when several instances run behind a load balancer, so all of them share the same cache and invalidations reach every node (see [Production Deployment](#production-deployment)).

```yaml
database:
  sqlite_path: "mvtrs.db"
  redis_url: "redis://localhost:6379"   # omit to use the disk cache
```

How long tiles live is decided per layer, with two fields of the layer form:

- **Cache** (in seconds): how long a tile is served from the cache before being regenerated. `0` means cached tiles never expire — recommended for layers that rarely change.
- **Delete cache on start**: clears the layer's cache every time the server starts.

Editing a layer automatically invalidates its cached tiles, and each layer's cache can also be cleared manually from the Catalog with its purge button.

### Disabling the Cache (Testing Only)

The `--no-cache` CLI flag disables tile caching entirely: every request regenerates the tile from the database, and nothing is read from or written to Redis/disk.

```sh
cargo run -- --no-cache
```

This is meant for local development and tests where you need to observe fresh tile generation on every request. **Never use `--no-cache` in production** — it turns every tile request into a full database query, which will overwhelm your database under real traffic.

## Production Deployment

For production use, run MVT Server behind a reverse proxy such as Nginx: it can terminate TLS and compress tiles before they leave your network.

### Nginx reverse proxy

Example configuration (`/etc/nginx/sites-available/application.conf`):

```nginx
server {
    listen 80;
    server_name yourdomain.com;

    # Enable gzip compression for vector tiles and API responses.
    # .pbf tiles compress 60-80% on average, significantly reducing bandwidth.
    gzip on;
    gzip_types application/x-protobuf application/octet-stream application/json;
    gzip_min_length 256;
    gzip_proxied any;
    gzip_vary on;

    # Prometheus metrics have no built-in authentication in the app — never
    # route this path to the public internet. Block it here and scrape it
    # from inside your network instead (Prometheus on the same host or on a
    # private network segment, hitting the app directly or through an
    # internal-only nginx server block).
    location /api/monitor/metrics {
        deny all;
        return 403;
    }

    # The admin monitoring dashboard streams live updates over Server-Sent
    # Events (SSE). Without these directives, Nginx buffers the response and
    # the dashboard charts freeze or update in bursts instead of every 5s.
    location /admin/monitor/ssemetrics {
        proxy_pass http://localhost:5887;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_buffering off;
        proxy_cache off;
        chunked_transfer_encoding off;
        proxy_read_timeout 1h;
    }

    location / {
        proxy_pass http://localhost:5887;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
    }
}
```

Remember to set `server.public_url` in `config.yaml` so absolute URLs (e.g. in TileJSON responses) use your public domain.

### Scaling out

To distribute traffic across several MVT Server instances — load balancing, shared Redis cache, configuration synchronization between nodes — see [docs/clustering.md](docs/clustering.md). For a containerized setup with PostGIS and Redis included, see [docker-example/](docker-example/DOCKER_README.md).

## Monitoring and Metrics

MVT Server includes a built-in monitoring dashboard with real-time metrics visualization. The server exposes both a web dashboard and Prometheus-compatible metrics endpoint.

### Accessing the Dashboard

Navigate to `/admin/monitor/dashboard` to view real-time server metrics including:

- **CPU Usage**: Process CPU utilization percentage (supports FreeBSD jails via getrusage fallback)
- **Memory**: Resident memory usage in GB
- **RPS (Requests Per Second)**: Real-time request throughput
- **Latency**: Last request and average response times in milliseconds
- **Cache Performance**: Cache hits and misses per second

![Dashboard](docs/dashboard.png)

The dashboard updates every 5 seconds via Server-Sent Events (SSE) and displays historical data in interactive charts.

### Finding Heavy Layers

Navigate to `/admin/monitor/layers` (linked from the dashboard) to see which layers are slow or heavy, worst first, based on the tiles people really requested. Open a layer to see every zoom and what you can change in its configuration.

- Only tiles generated from the database count. Tiles served from the cache don't.
- **Typical** is the median and **Slow** is the 95th percentile; both are approximate. The longest time and the largest size are exact.
- When a map is moved before a tile arrives, the tile counts only if it had already taken over 1 second, with the time waited until then.
- Times include waiting for a free database connection, so one very heavy layer can raise the times of others.
- A layer is marked **Heavy** when its slow tiles take over 1 second, a tile exceeds 500 KB uncompressed, or a tile reached the time limit (`postgres_databases.tile_timeout_secs`).
- The numbers are kept in memory: they start over when the server restarts, or with **Reset**, which is useful to compare before and after a change.

Each tile that takes over 1 second is also logged as `Slow tile`, with its layer, zoom, coordinates, time and size (no size if it reached the time limit or the client stopped waiting):

```
WARN mvt_server::services::tiles::builder: Slow tile layer=cadastre_parcels z=8 x=86 y=152 ms=2900 bytes=4800000
```

### Prometheus Metrics

All metrics are available in Prometheus format at `/api/monitor/metrics`:

```
mvt_server_process_cpu_percent
mvt_server_process_memory_bytes
mvt_server_requests_total
mvt_server_cache_hits_total
mvt_server_cache_misses_total
mvt_server_last_request_latency_seconds
mvt_server_avg_request_latency_seconds
mvt_server_tile_request_duration_seconds_bucket{layer="...",via="cache|database"}
mvt_server_tile_request_duration_seconds_sum{layer="...",via="cache|database"}
mvt_server_tile_request_duration_seconds_count{layer="...",via="cache|database"}
```

`tile_request_duration_seconds` is a histogram broken down per layer and per path (`via="cache"` or `via="database"`), unlike the single running average above — use `histogram_quantile()` in Prometheus/Grafana to get real p50/p95/p99 latency per layer and to see how much of it is spent hitting the database versus served from cache.

These can be scraped by Prometheus or any compatible monitoring system for long-term storage and alerting.

**Security note**: this endpoint has no built-in authentication — anyone who can reach it can read your server's internal metrics. Never expose `/api/monitor/metrics` on the public internet; block it at the reverse proxy (see [Nginx reverse proxy](#nginx-reverse-proxy)) and scrape it only from inside your network.

**Note**: In restricted environments like FreeBSD jails, CPU metrics automatically fall back to `getrusage()` when `sysinfo` is unavailable.
