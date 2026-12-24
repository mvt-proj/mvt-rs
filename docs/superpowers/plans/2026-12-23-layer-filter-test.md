# Layer Filter Test Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Test a layer's SQL filter from its form without saving, and reject broken filters when a layer is saved.

**Architecture:** A new `src/db/filter_check.rs` plans the filter with `EXPLAIN` and optionally counts rows, returning a typed outcome. An admin endpoint renders that outcome as an HTML fragment for the form. The form and API save handlers run the same check before taking any lock.

**Tech Stack:** Rust, Salvo, SQLx (PostgreSQL), Askama, Fluent, plain JavaScript.

**Spec:** `docs/superpowers/specs/2026-12-23-layer-filter-test-design.md`

## Global Constraints

- Do not run `git commit` or `git push`: the user commits. Each task ends with its tests passing.
- The user runs `cargo watch` on port 5887: never stop it; use another port for manual tests.
- Check: `validate_filter`, then `EXPLAIN SELECT 1 FROM schema.table WHERE (filter)`, built with `and_clauses`. An empty or blank filter is valid and runs no query.
- Invalid means `validate_filter` rejects it, or SQLSTATE class 22 or 42. Any other failure means "not checked", which allows saving.
- Every query runs in a read-only transaction with a 5 second `statement_timeout`.
- API: invalid answers 400 with the PostgreSQL message; not checked saves and adds `X-Filter-Check: skipped`.
- New texts go in the 6 files of `locales/`. Code, comments and identifiers in English.
- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` stay clean.

## Review Focus

- A filter with a top-level `OR`: checked and counted as one parenthesized clause (Task 1).
- Table or schema names with capitals or quotes: escaped, not reported as missing (Task 1).
- A rejected save must not leave a pending "Saved" toast for the next page (Task 3).
- Editing the filter while a check is running: the late answer must not be shown for the new text (Task 3).
- PostgreSQL messages that contain `<` or quotes: shown as text, never as HTML (Task 2).

---

### Task 1: Filter check and count

**Files:**
- Create: `src/db/filter_check.rs` (with a `tests` module)
- Modify: `src/db/mod.rs` (add `pub mod filter_check;`), `src/db/metadata.rs` (make `escape_identifier` `pub(crate)` if it is private)

**Interfaces:**
- Produces:

```rust
pub enum FilterCheck { Valid, Invalid(String), Unchecked(String) }
pub enum FilterCount { Counted { matching: i64, total: i64, millis: u64 }, TimedOut }
pub struct FilterTarget<'a> { pub database_id: &'a str, pub schema: &'a str, pub table: &'a str, pub filter: &'a str }
pub async fn check_filter(target: &FilterTarget<'_>) -> FilterCheck;
/// `Err` carries `Invalid` or `Unchecked`.
pub async fn count_matching(target: &FilterTarget<'_>) -> Result<FilterCount, FilterCheck>;
```

- [ ] **Step 1: Write the failing unit tests**, against the private helpers `check_sql(&FilterTarget) -> String`, `count_sql(&FilterTarget) -> String` and `classify(sqlstate: Option<&str>, message: String) -> FilterCheck`:
  - `check_sql_wraps_an_or_filter`: filter `a = 1 OR b = 2` gives `EXPLAIN SELECT 1 FROM "public"."pts" WHERE (a = 1 OR b = 2)`.
  - `count_sql_counts_total_and_matching`: the SQL contains `count(*) FILTER (WHERE (a = 1 OR b = 2))` and has no other `WHERE`. For a blank filter it is a plain `count(*)` twice.
  - `identifiers_are_quoted`: schema `My"S` and table `Pts` give `"My""S"."Pts"`.
  - `sqlstates_are_classified`: `42703`, `42601`, `42P01`, `22P02` give `Invalid`; `57014`, `08006`, `53300`, `None` give `Unchecked`.
  - `blank_filter_is_valid_without_a_database` and `rejected_filter_is_invalid_without_a_database` (async, unregistered database): `"  "` is `Valid`; `1=1` is `Invalid`.
- [ ] **Step 2: Run** `cargo test filter_check`. Expected: does not compile.
- [ ] **Step 3: Implement.** Begin with `pool.begin_with("BEGIN READ ONLY; SET LOCAL statement_timeout = 5000")`, the same mechanism as `run_layer_query` in `src/services/tiles/builder.rs`, and roll back at the end. Use `sqlx::Error::as_database_error` for the SQLSTATE and message. In the count, `57014` gives `TimedOut`. An unknown database gives `Unchecked`. Wrap each whole operation, including getting a connection, in a 6 second `tokio::time::timeout` that gives `Unchecked`: with the database down, a save must not wait for the pool's own, longer limit.
- [ ] **Step 4: Run** `cargo test filter_check`. Expected: PASS.

### Task 2: Endpoint and result fragment

**Files:**
- Create: `templates/admin/database/filter_test.html`
- Modify: `src/html/admin/database.rs`, `src/routes.rs` (`build_admin_database_routes`), `locales/*.ftl`

**Interfaces:**
- Consumes: Task 1.
- Produces: `POST /admin/database/filter_test`, form fields `database_id`, `schema`, `table`, `filter`, `category` (id), `name`, `count` (`true` for the button, absent on save). Always answers 200 with a fragment whose root is `<div data-filter-outcome="valid|invalid|unchecked">`.

Texts (English; translate for the other five):

| Key | Text |
|---|---|
| `filter-test` | Test filter |
| `filter-testing` | Testing… |
| `filter-valid` | Valid filter |
| `filter-records-match` | matching records out of |
| `filter-no-matches` | The filter is valid, but no record matches it |
| `filter-count-timeout` | Valid filter, but counting took more than 5 seconds |
| `filter-invalid` | Invalid filter |
| `filter-unchecked` | The filter could not be checked |
| `filter-plugin-notice` | An active Lua plugin also filters this layer; it is not part of this test |
| `toast-saved-filter-unchecked` | Saved, but the filter could not be checked |

- [ ] **Step 1: Write the failing tests.** In `database.rs`, for each of the 6 locales, rendering the template:
  - each outcome sets its `data-filter-outcome`, and all have non-empty text;
  - 0 of 300 renders `is-warning`, while 0 of 0 does not;
  - message `<b>"x"</b>` is rendered escaped;
  - the plugin notice appears only when the flag is set.

  In `routes.rs`, add `/admin/database/filter_test` to `state_changing_admin_routes_answer_post_and_not_get`, which also proves it is admin only.
- [ ] **Step 2: Run** `cargo test`. Expected: the new tests fail.
- [ ] **Step 3: Implement** the handler `filter_test`. Counts go in `<span data-count>`. The plugin flag is `get_plugin_registry().has_plugin("{category}_{normalized name}", category)`; an unknown category or invalid name means no notice.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.

### Task 3: Button and submit check in the form

**Files:**
- Create: `static/js/filter-test.js`, `templates/admin/catalog/layers/_filter_test.html` (button and result container)
- Modify: `templates/admin/catalog/layers/new.html`, `templates/admin/catalog/layers/edit.html` (include the partial under the textarea and load the script), `templates/admin/layout_admin.html` (`TOAST_MESSAGES['saved-filter-unchecked']`)

**Interfaces:**
- Consumes: the endpoint of Task 2.

Behavior of `filter-test.js`:
- Button: posts with `count=true`, shows `filter-testing` while waiting, then the fragment. Formats `[data-count]` with `toLocaleString()`.
- Input in the filter, or a change of table, schema or database, clears the result and discards any answer still on its way (request counter).
- Submit listener **on the form element**: with a blank filter it does nothing. Otherwise `preventDefault()` and `stopPropagation()`, so the document listener that stores the toast does not run; then post without `count`:
  - `invalid`: show the fragment, focus the filter, stay on the page.
  - `unchecked`: set `form.dataset.toast = 'saved-filter-unchecked'` and submit.
  - `valid`, or the request failed: submit.
  - Submitting means setting a "checked" flag and calling `form.requestSubmit()`. A second click while checking does nothing.

- [ ] **Step 1: Write the browser script** in the scratchpad with Chromium, a temporary PostGIS and a server on another port. Assertions, for new, edit and clone:
  - button with `name = 'p1'` on 300 rows shows 1 of 300; `nmae = 'p1'` shows the PostgreSQL message;
  - submitting `nmae = 'p1'` stays on the page, keeps every typed value and leaves `sessionStorage['mvt-toast-pending']` unset;
  - submitting a valid filter saves and shows the "Saved" toast;
  - with a delayed answer, editing the filter leaves the result empty.
- [ ] **Step 2: Run it.** Expected: fails, there is no button.
- [ ] **Step 3: Implement** the partial, the script and the includes.
- [ ] **Step 4: Run it again.** Expected: all assertions pass, with no console errors.

### Task 4: Reject on save

**Files:**
- Modify: `src/db/filter_check.rs`, `src/html/admin/catalog.rs` (`create_layer`, `update_layer`), `src/api/catalog.rs` (`create_layer`, `update_layer`), `TUTORIAL.md`, `TUTORIAL.es.md`

**Interfaces:**
- Consumes: `check_filter`, `FilterTarget`.
- Produces: `pub async fn ensure_filter_can_be_saved(target: &FilterTarget<'_>, res: &mut Response) -> AppResult<()>`: `Invalid(m)` returns `AppError::InvalidInput(m)`; `Unchecked` logs a warning and sets `X-Filter-Check: skipped`.

- [ ] **Step 1: Write the failing tests** in `filter_check.rs` (async, unregistered database): filter `1=1` returns `InvalidInput`; filter `a = 1` returns `Ok` and sets the header; a blank filter returns `Ok` without the header.
- [ ] **Step 2: Run** `cargo test filter_check`. Expected: does not compile.
- [ ] **Step 3: Implement**, and call it as the first statement of the four handlers, before `get_auth()` or `get_catalog()` is locked.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Document** in both tutorials, under "Admin-defined `filter`": the button, the rejection on save (form and API), and `X-Filter-Check`.
- [ ] **Step 6: Verify against the temporary PostGIS**, through the API:
  - create and update with an unknown column: 400 with the message, and the stored layer is unchanged;
  - `name::int > 5` on text values: the save is accepted and the button reports it invalid;
  - PostGIS stopped: the save is accepted with `X-Filter-Check: skipped`, and `/health` and cached tiles keep answering meanwhile;
  - a count over a table slow enough to pass 5 seconds shows `filter-count-timeout`.
- [ ] **Step 7: Final checks:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. Stop only the processes started for the tests.
