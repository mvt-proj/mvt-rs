# Layer Diagnostics Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Show administrators which layers are slow or heavy, at which zoom, and what to change, from real traffic.

**Architecture:** `src/monitor/layer_stats.rs` keeps a fixed-size summary per layer id and zoom in memory. `get_tile` records into it. Two admin pages read it, and hints are computed from the layer's configuration.

**Tech Stack:** Rust, Salvo, Askama, Fluent.

**Spec:** `docs/superpowers/specs/2026-12-24-layer-diagnostics-design.md`

## Global Constraints

- No `git commit` or `git push`: the user commits. Never stop the user's `cargo watch` (port 5887).
- Flagged: 95th percentile over 1 second, largest tile over 500 KB (500,000 bytes), or any timeout.
- Buckets grow by 25%. Longest time and largest size are exact.
- Never record cache hits, nor failures other than SQLSTATE 57014.
- Admin only; resets answer POST and not GET. Texts in the 6 locales.

## Review Focus

- A percentile never exceeds the longest recorded time (one tile of 10 ms shows 10 ms, not its bucket's limit) (Task 1).
- A layer renamed since: found by id, shown with its new name (Task 2).
- Layer names and SQL shown as text, never as HTML (Task 2).
- Database down while opening a detail page: the page still answers, without the index hint (Task 2).
- `zoom_simplify` equal to the flagged zoom: simplification is off there, so the hint applies (Task 2).

### Task 1: Statistics and recording

**Files:** create `src/monitor/layer_stats.rs`; modify `src/monitor/mod.rs`, `src/services/tiles/builder.rs`

**Produces:**

```rust
pub struct ZoomSummary { pub zoom: u32, pub tiles: u64, pub timed_out: u64, pub typical_ms: u64, pub slow_ms: u64, pub longest_ms: u64, pub largest_bytes: usize }
impl ZoomSummary { pub fn is_too_slow(&self) -> bool; pub fn is_too_big(&self) -> bool; pub fn is_flagged(&self) -> bool }
pub struct LayerStats; // new(), record_tile(id, zoom, Duration, bytes), record_timeout(id, zoom, Duration), zooms(id) -> Vec<ZoomSummary> by zoom, worst() -> Vec<(String, ZoomSummary)> worst first, reset(Option<&str>), since() -> OffsetDateTime
pub fn layer_stats() -> &'static LayerStats;
```

- [ ] Failing tests: percentiles of 1..=100 ms within 25%; a single tile; flag limits (1000 ms and 500,000 bytes are not flagged, one more is); a timeout flags; worst zoom prefers a flagged one over a slower-looking unflagged one; reset of one and of all; 8 threads recording 1,000 tiles each lose none.
- [ ] Implement, then record in `get_tile` around `query_database` and log tiles over 1 second.
- [ ] `cargo test layer_stats` passes.

### Task 2: Pages and hints

**Files:** create `src/html/admin/layer_stats.rs`, `templates/admin/monitor/layers.html`, `templates/admin/monitor/layer.html`; modify `src/html/admin/mod.rs`, `src/routes.rs`, `templates/admin/monitor/dashboard.html`, `locales/*.ftl`

**Consumes:** Task 1. **Produces:** `GET /admin/monitor/layers`, `GET /admin/monitor/layers/{id}`, `POST /admin/monitor/reset`, `POST /admin/monitor/layers/{id}/reset`; `fn hints(layer: &Layer, zooms: &[ZoomSummary], missing_index: bool) -> Vec<Hint>` with `Hint::{CreateIndex, MinZoom, Simplify, Cluster}`.

- [ ] Failing tests: each hint on and off, including the zoom boundaries; both pages render in the 6 languages, escaped, with the empty state; routes added to the admin-only and POST-only tests.
- [ ] Implement. The index check has a 5 second limit and runs only for a flagged layer.
- [ ] `cargo test` passes.

### Task 3: Documentation and real check

**Files:** modify `TUTORIAL.md`, `TUTORIAL.es.md`, `docs/clustering.md`

- [ ] Document the pages, the limits and the log line; per-instance note in clustering.
- [ ] Against a temporary PostGIS and Chromium: slow, heavy and timed-out layers, a cached tile that does not count, a category tile that does, the log line, list, detail, resets, empty state, database down.
- [ ] fmt, clippy, all tests. Independent review, then one fix pass.
