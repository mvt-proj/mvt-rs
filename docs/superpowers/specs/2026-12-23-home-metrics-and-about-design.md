# Home metrics and About page — design

Status: approved 2026-12-23.

## Intent

The home page only shows static feature cards. Show what the server is
actually publishing and, to administrators, what needs attention. Keep the
feature cards, on a new About page.

## Design

- `/` (public): hero, then three counts: layers, categories, styles.
  - Non-admins: published layers only; categories with at least one published
    layer or one style. Styles have no published flag, so all are counted.
  - Admins: all layers, with the unpublished count, and all categories.
- `/` (admins only): a "Needs review" block, loaded through htmx from
  `/admin/health/layers`, which is behind `require_user_admin`:
  - layers whose geometry column has no spatial index, each linking to its
    edit form (which already shows the suggested `CREATE INDEX`);
  - number of layers over views or foreign tables, which cannot be verified;
  - layers whose table was not found;
  - databases that are not configured, failed or did not answer in time.
  - Invalid indexes do not count. A partitioned table is indexed when all its
    partitions are.
- `/about` (public): the six feature cards unchanged, version, GitHub and
  tutorial links. Linked from the sidebar.
- New strings in all six locales.

## Constraints

- One query per database, databases checked concurrently, each with a time
  limit. One failing database never hides the results of the others.
- Schema, table and database names never reach non-admins.

## Approaches

1. **Check on page open, in the background (chosen).** Always current; a slow
   database never delays the home page.
2. Check inside the page render. Simpler, but a slow database delays the page.
3. Periodic job with a stored result. No PostGIS query on open, but a warning
   lingers after the index is created.

## Non-goals

Creating indexes from the UI, historical metrics, JSON API for these figures.
