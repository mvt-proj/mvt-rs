# Layer diagnostics: design

Date: 2026-12-24. Status: approved 2026-12-24.

## Intent

When a map feels slow, the only clue is a log line for queries over 3 seconds.
It shows SQL with placeholders: no layer, no zoom, no coordinates, no size.
Administrators need to see which layers are heavy, at which zoom, and what to
change.

## Goals

- A page listing layers from worst to best, using the tiles people really
  requested, with the detail per zoom.
- Hints that follow from the layer's own configuration.
- A log line that identifies each slow tile.

## Non-goals

- Generating sample tiles on demand. It can be added later on the same page.
- History across restarts, and totals across instances.
- Changing the Prometheus metrics.

## Approaches

1. **In memory (chosen by the user).** A fixed-size summary per layer and
   zoom. No disk writes. Lost on restart; each instance shows its own.
2. A zoom label on the existing Prometheus metric: gives history, but
   multiplies the series and needs Prometheus running.
3. The SQLite configuration database: survives restarts, but writes
   constantly next to layers and users, and needs a retention policy.

## Behavior

**What is recorded.** Each tile generated from the database, per layer id and
zoom, also when it is part of a composite or category tile. Not recorded:
tiles from the cache, and failures other than reaching the tile time limit,
which say nothing about the layer. Reaching the limit counts as a tile that
took that long, and also as "timed out".

A tile whose client disconnects first (a moved map cancels its requests)
counts only if it had already taken over 1 second, with the time so far.

The time covers the database step, including the wait for a free connection:
it is what the person looking at the map waits. One very heavy layer can
therefore raise the times of others.

**Summary per layer and zoom:** tiles, timed out, median ("typical"), 95th
percentile ("slow"), longest time and largest size. Percentiles come from
time buckets that grow by 25% each, so they are approximate; longest and
largest are exact. Around 250 bytes per layer and zoom.

**Flagged** when the 95th percentile exceeds 1 second, the largest tile
exceeds 500 KB (before compression), or any tile timed out.

**List page**, `/admin/monitor/layers`, admins only, linked from the metrics
dashboard:

```
Layer performance          This server, since 24/12 09:10      [Reset]

Layer                Worst zoom  Tiles  Typical   Slow     Largest
catastro:parcelas        8          42  2,900 ms  6,100 ms  4.8 MB   heavy
vial:calles             12         310    180 ms    420 ms  600 KB   heavy
censo:radios            10         980     12 ms     30 ms   40 KB
```

One row per layer, for its worst zoom: flagged zooms first, then the highest
95th percentile. Layers with no recorded tiles are not listed; with none at
all, the page says that data appears as maps are used.

**Detail page**, `/admin/monitor/layers/{id}`: the same columns for every
zoom, a link to the layer form, a reset for that layer, and the hints that
apply:

| Hint | When |
|---|---|
| Create the spatial index | the layer is flagged and its geometry has no index (the existing check, run when the page opens) |
| Set a minimum zoom | a flagged zoom below 12, and the layer has none |
| Simplify geometries | a line or polygon layer with a zoom flagged by size where simplification is off |
| Group points | a point layer with a zoom flagged by size where clustering is off |

If the database does not answer, the page shows the rest without the index
hint.

**Reset** (POST) clears all layers or one, to compare before and after a
change. Deleted layers are not shown.

**Log.** One warning per tile over 1 second, with layer, zoom, x, y,
milliseconds and bytes. The 3 second query warning stays: it also covers
queries that are not tiles.

## Parts

- `src/monitor/layer_stats.rs`: record, summarize, reset. A short lock around
  plain arithmetic, never held across a query.
- `src/services/tiles/builder.rs`: records and logs in `get_tile`.
- `src/html/admin/layer_stats.rs`, two templates, routes, and the dashboard
  link.
- `locales/`: texts in the 6 languages.
- `TUTORIAL.md` and `TUTORIAL.es.md`: a section under monitoring.
  `docs/clustering.md`: the numbers are per instance.

## Testing

- Unit tests: percentiles against known samples, flag limits, worst zoom
  choice, each hint on and off, reset, deleted layer, concurrent recording.
- Routes: admins only; reset answers POST and not GET.
- Against a temporary PostGIS: a slow layer, a heavy one, a timeout, a cached
  tile that must not count, a category tile, and the log line.
- In Chromium: list, detail, reset, empty state.

## Left to the builder

Names, wording and styling, following the existing admin pages.
