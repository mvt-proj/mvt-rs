# Home Metrics and About Page Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Show live counts on the home page, a "Needs review" block for administrators, and move the feature cards to `/about`.

**Architecture:** Counts come from the in-memory catalog, categories and styles through a pure function. The review block is a separate admin-only fragment loaded by htmx; it runs one query per database, concurrently, each with a time limit.

**Tech Stack:** Rust, Salvo, SQLx (PostgreSQL), Askama, htmx, Fluent, Tailwind 4.

**Spec:** `docs/superpowers/specs/2026-12-23-home-metrics-and-about-design.md`

## Global Constraints

- Schema, table and database names never reach non-admins.
- One failing or slow database never hides the results of the others. Limit: 5 seconds per database.
- Every new string exists in all six files in `locales/`. A missing key panics at render time.
- Code, comments and docs in English. No new dependencies.
- Do not commit: the user commits. Each task ends with `cargo test` and `cargo clippy --all-targets` clean.

## Review Focus

1. A layer pointing to a database no longer in the config: listed as a failed database, no panic (Task 2).
2. A layer whose table was dropped or renamed: listed as "table not found", not as healthy (Task 2).
3. Views and foreign tables: counted as not verifiable, never as missing an index (Task 2).
4. Layer names containing HTML: escaped in the fragment (Task 3).
5. The htmx request fails: the block shows an error instead of loading forever (Task 3).

---

### Task 1: Counts on the home page and the About page

**Files:**
- Modify: `src/html/pages.rs` (counts, `about` handler, tests), `src/routes.rs` (`build_public_routes`), `templates/index.html`, `templates/layout.html`, `locales/*.ftl`
- Create: `templates/about.html`

**Interfaces:**
- Produces: `struct HomeCounts { layers: usize, unpublished: usize, categories: usize, styles: usize }` and `fn home_counts(layers: &[Layer], categories: &[Category], styles: &[Style], is_admin: bool) -> HomeCounts`, both private to `pages.rs`.

- [ ] **Step 1: Write failing tests** in `pages.rs`:
  - `home_counts_for_visitors_only_includes_visible_content`: categories A (one published layer), B (one unpublished layer), C (one style), D (empty); `is_admin = false` gives `layers 1, unpublished 0, categories 2, styles 1`.
  - `home_counts_for_admins_includes_everything`: same data, `is_admin = true` gives `layers 2, unpublished 1, categories 4, styles 1`.
  - `home_hides_admin_data_from_visitors`: rendered index with `is_admin: false` contains neither `/admin/health/layers` nor the `home-unpublished` text; with `is_admin: true` and `unpublished: 1` it contains both.
  - `home_and_about_render_in_every_locale`: render both templates, as admin, for `en-US, es-AR, es-ES, fr-FR, it-IT, pt-BR`.
  - `about_keeps_the_six_features`: the en-US render contains the values of `feature-1` to `feature-6` and the version.
- [ ] **Step 2:** `cargo test html::pages` fails to compile (`home_counts` missing).
- [ ] **Step 3: Implement.** Move the `home-capabilities` block unchanged from `index.html` to `about.html`, and add the version plus GitHub and tutorial links there. `index.html` shows three tiles, with the unpublished count under layers when `is_admin` and it is above zero. Release each `RwLock` read guard before rendering. Route `about` goes in `build_public_routes`; the sidebar link goes after the tutorial link, icon `fa-info-circle`, `data-sidebar-path="/about"`.
  New keys: `about`, `about-subtitle`, `about-version`, `home-layers`, `home-categories`, `home-styles`, `home-unpublished` (label only, the number is rendered next to it: Fluent arguments are not supported by `get_all_translations`).
- [ ] **Step 4:** `cargo test html::pages` passes.

### Task 2: Spatial index check for all layers

**Files:**
- Create: `src/services/layer_health.rs` (with unit tests)
- Modify: `src/services/mod.rs`, `src/db/metadata.rs`

**Interfaces:**
- Produces, in `db::metadata`:
  - `enum GeometryIndexStatus { Indexed, Missing, Unverifiable, NotFound }` (`Debug, Clone, Copy, PartialEq, Eq`)
  - `async fn query_spatial_index_statuses(pool: &PgPool, targets: &[(String, String, String)]) -> AppResult<Vec<GeometryIndexStatus>>`; targets are (schema, table, geometry), results in the same order.
- Produces, in `services::layer_health`:
  - `struct LayerRef { id: String, category: String, name: String, location: String }`; `location` is `schema.table.geom`
  - `#[derive(Default)] struct LayerHealth { missing_index: Vec<LayerRef>, not_found: Vec<LayerRef>, unverifiable: usize, failed_databases: Vec<String> }` with `fn is_healthy(&self) -> bool` (all empty except `unverifiable`, which is informative)
  - `async fn check_layers(layers: &[Layer], registry: &DbRegistry) -> LayerHealth`

- [ ] **Step 1: Write failing tests** for a pure `fn summarize(results: Vec<(String, Option<Vec<(LayerRef, GeometryIndexStatus)>>)>) -> LayerHealth`, where `None` means the database failed:
  - `summarize_sorts_layers_by_status`: one layer of each status lands in its field; `Indexed` appears nowhere.
  - `summarize_keeps_results_when_another_database_fails`: `("a", None)` and `("b", one Missing)` give `failed_databases == ["a"]` and one `missing_index`.
  - `unverifiable_layers_alone_are_healthy`.
- [ ] **Step 2:** `cargo test layer_health` fails to compile.
- [ ] **Step 3: Implement.** The query uses `unnest($1::text[], $2::text[], $3::text[]) WITH ORDINALITY`, left-joined to `pg_namespace`, `pg_class` and `pg_attribute`, ordered by ordinality, with the same index test as `query_has_spatial_index` (`gist`, `spgist`, `brin`). Relation or column absent is `NotFound`; relkind `v` or `f` is `Unverifiable`. `check_layers` groups by `database_id`, runs the groups with `futures::future::join_all`, and wraps each in `tokio::time::timeout(Duration::from_secs(5), ..)`. An unknown database, an error or a timeout gives `None` and a `tracing::warn!`. Output lists are sorted by category and name.
- [ ] **Step 4:** `cargo test layer_health` passes.
- [ ] **Step 5: Check the SQL** against a throwaway PostGIS container, stopped and removed afterwards: indexed table, table without index, materialized view with an index, view, foreign table, missing table and missing column give `Indexed, Missing, Indexed, Unverifiable, Unverifiable, NotFound, NotFound`.

### Task 3: "Needs review" block

**Files:**
- Create: `src/html/admin/health.rs`, `templates/admin/health/layers.html`
- Modify: `src/html/admin/mod.rs`, `src/routes.rs`, `templates/index.html`, `locales/*.ftl`, `static/css/tailwind.css` (generated)

**Interfaces:**
- Consumes: `check_layers`, `LayerHealth`, `LayerRef` from Task 2.
- Produces: `GET /admin/health/layers`, an HTML fragment, behind `auth::require_user_admin`.

- [ ] **Step 1: Write failing tests** in `health.rs`, rendering the fragment:
  - `fragment_links_missing_index_layers_to_their_form`: contains `/admin/catalog/layers/edit/layer-1` and `public.parcels.geom`.
  - `fragment_escapes_layer_names`: a layer named `<script>x</script>` never appears unescaped.
  - `fragment_reports_healthy_state`: a default `LayerHealth` shows `health-ok`; one with a failed database does not.
  - `fragment_renders_in_every_locale`: all four fields populated, six locales.
- [ ] **Step 2:** `cargo test html::admin::health` fails to compile.
- [ ] **Step 3: Implement.** The handler clones the layers and releases the catalog lock before querying. The home block, admins only, uses `hx-get="/admin/health/layers" hx-trigger="load"` with a loading text, and replaces it with `health-error` on `htmx:responseError` and `htmx:sendError`.
  New keys: `health-title`, `health-loading`, `health-error`, `health-ok`, `health-missing-index`, `health-not-found`, `health-unverifiable`, `health-database-failed`; reuse the existing edit label.
- [ ] **Step 4:** `cargo test` passes, `cargo clippy --all-targets` and `cargo fmt --check` are clean.
- [ ] **Step 5:** `pnpm css`, then confirm the diff of `tailwind.css` only adds or removes utility classes.
- [ ] **Step 6: Check in the running server** with a temporary config and the throwaway PostGIS: `/` and `/about` return 200 without a session; `/` without a session has no table names; `/admin/health/layers` without an admin session does not return the fragment; as admin, a layer without an index is listed, and disappears after creating the index and reloading; with one database stopped, the other's results still appear.
