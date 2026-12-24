# Layer filter test: design

Date: 2026-12-23. Status: approved 2026-12-23.

## Intent

A layer's SQL filter is stored without any check. A broken one is only
noticed when its tiles start failing for the people using the map. Whoever
configures the layer should find out while editing it.

## Goals

- A "Test filter" button in the layer form, for new, edited and cloned
  layers. It tests what is typed, without saving.
- Saving a layer with a broken filter is rejected, in the form and in the
  JSON API (create and update).
- A rejected save never loses what the user typed.

## Non-goals

- Lua plugin filters: they depend on zoom and user. The result says so when
  the layer or its category has an active plugin.
- The publish switch in the catalog does not check the filter.
- Index usage and tile timings: they belong to the later per-layer
  diagnostics.
- A separate API endpoint for testing: the API already gets the rejection.

## Approaches

1. **Check and count (chosen by the user).** PostgreSQL plans the query
   without running it; the button also counts rows. Saving stays fast. Errors
   that depend on the data (`code::int > 5` with a non-numeric row) are only
   found by the button, and only if the count finishes.
2. Generate a real tile: closest to the map, but one tile may miss the bad
   rows, gives no count, and can fail for reasons unrelated to the filter.
3. Always count, also on save: finds more, but each save of a large table can
   take up to 5 seconds.

## Behavior

Decided with the user: reject broken filters on save; if the database cannot
be reached, save with a notice. The rest are proposals.

**Check** (button and save). An empty filter is valid and runs no query.
Otherwise `validate_filter`, then `EXPLAIN SELECT 1 FROM schema.table WHERE
(filter)`, built with `and_clauses` as tiles do. Outcomes:

| Outcome | When | Save |
|---|---|---|
| Valid | the plan succeeds | allowed |
| Invalid | `validate_filter` rejects it, or SQLSTATE class 22 or 42 | rejected with the PostgreSQL message |
| Not checked | any other failure: connection, pool, timeout | allowed, with a notice and a log warning |

**Count** (button only, after a valid check). One query returns the total and
the matching rows: `SELECT count(*), count(*) FILTER (WHERE (filter))`. A
class 22 or 42 error here also means "invalid".

Both run in a read-only transaction with a 5 second `statement_timeout`.

**What the button shows**, under the textarea:

- `Valid: 12,430 of 48,210 records match (180 ms)`
- Warning when no records match a table that has some.
- `Valid, but counting took more than 5 seconds`
- `Invalid filter: column "estdo" does not exist`
- `The filter could not be checked: <reason>`
- An extra line when an active Lua plugin also filters the layer.

Editing the filter, table or database clears the old result.

**Save in the form.** Submitting runs the check first. If invalid, the error
appears under the textarea, the field gets focus and the form is not sent.
If the check request itself fails, the form is sent and the server decides.
If the session has expired, the form is not sent and a message says so:
submitting would lose what was typed.

**Save on the server.** The check runs before taking the catalog write lock,
so a slow database never blocks tiles. The API answers 400 with the message.
When the filter was not checked, the API saves and adds the response header
`X-Filter-Check: skipped`.

A layer stored earlier with a broken filter cannot be saved again until the
filter is fixed or emptied.

## Parts

- `src/db/`: the check and the count, returning a typed outcome.
- `src/html/admin/database.rs` and `routes.rs`:
  `POST /admin/database/filter_test`, admins only like the rest of that group.
- `src/html/admin/catalog.rs`, `src/api/catalog.rs`: the check on create and
  update, through one shared function.
- `templates/admin/catalog/layers/edit.html`: button, result, submit check.
- `locales/`: new texts in the 6 languages.
- `TUTORIAL.md` and `TUTORIAL.es.md`: a short note on the button and on the
  rejection.

## Testing

- Unit tests: outcome per SQLSTATE, generated SQL (parentheses around an `OR`
  filter), empty filter, admin-only route.
- Against a temporary PostGIS: valid, unknown column, wrong type, zero
  matches, data-dependent cast error, count over the limit, database down.
- In Chromium: button, rejected save keeps the typed values, clone and new
  layer.

## Left to the builder

Names, exact wording and styling, following the form's existing patterns.
