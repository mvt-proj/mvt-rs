# API tokens per application: design

Date: 2026-12-24. Status: approved 2026-12-24.

## Intent

A program that reads a group-restricted layer (a web viewer, QGIS, a script)
must act as a user today: with the user's password (Basic), or with a JWT that
expires after a day and needs the password to renew. The password ends up stored
in the application, and one application cannot be cut off without affecting the
others that share the user.

## Goals

- Administrators create one token per application. They write its name and
  description freely; there is no fixed list of applications or types.
- A token opens only the layers of the groups chosen for it.
- A token can expire, and can be revoked without touching anyone else.
- The list shows when each token was last used.

## Non-goals

- Access to the admin panel or to `/api/admin`, and writing metadata.
- `?token=` in URLs, restriction by domain, and quotas per token.
- Changes to users, sessions, Basic or JWT.

## Approaches

1. **Header only (chosen by the user).**
   `Authorization: Bearer <token>`. The token stays out of URLs, browser
   history and ordinary access logs. Clients that only accept a URL cannot use it.
2. Header and `?token=`. Works in any client, but leaks through logs and shared
   links. Unknown tile parameters are SQL filters today, so it needs an
   exception, and TileJSON would have to repeat the token in its URLs. It can be
   added later without breaking approach 1.

## Design

### Token

- `mvt_` followed by 32 bytes from the operating system's random source,
  encoded as URL-safe base64. The prefix tells it apart from a JWT.
- Shown once, right after creation. A lost token is replaced by a new one.
- Only its SHA-256 is stored. A slow password hash is unnecessary for a random
  256-bit value, and it would run on every tile.
- The first characters are also stored, so the list can identify it.

### Data

New SQLite table: `id`, `name` (unique, free text, trimmed, not empty),
`description`, `token_hash` (unique), `token_hint`, `groups` (comma-separated
group ids, like `users`), `created_at`, `expires_at` (optional),
`last_used_at` (optional).

Tokens live in memory inside `Auth`, so they already travel in the cluster
snapshot. That field needs a serde default, so instances of different versions
can still sync during an upgrade.

### Access

- `validate_user_groups` and `get_request_user` (`src/services/utils.rs`) accept
  a token as well as a user. Tiles, TileJSON and metadata discovery all go
  through them.
- At least one group is required. `admin` and `admin_metadata` cannot be chosen,
  and a token never counts as an administrator.
- An unknown, expired or revoked token is anonymous: public layers keep working
  and restricted ones answer as they do today.
- Lua plugins receive `app:<name>` in `ctx.user`, so an application cannot be
  mistaken for a user with the same name, and the token's groups in `ctx.groups`.
- `/api/admin` needs no change: it only accepts JWTs. A test covers it.

### Administration

- "Applications" pages in the admin panel: list, create, edit and revoke, for
  administrators only. Editing changes the name, description, groups and expiry,
  never the token.
- The same operations under `/api/admin/applications`. Only creation returns
  the token.
- Revoking deletes the row, after a confirmation.
- A group used by a token cannot be deleted, and renaming a group reaches tokens
  too, as with users and layers.
- Texts in the six languages.

### Last use

Kept in memory and written to SQLite about once a minute, without increasing the
config version: otherwise every write would make the cluster reload. `client`
instances have no database, so the uses they serve are not recorded; the page
says so in cluster mode.

### Limits to document

- A token inside a web page is visible to whoever opens it. It limits and
  revokes access; it is not a secret there. Always serve it over HTTPS.
- After revoking, other instances accept the token until their next sync, and
  browsers keep the tiles they already have until `max_cache_age` (1 hour by
  default).

## Testing

- Token resolution: valid, unknown, expired, revoked.
- Access: a layer of its group, a layer of another group, a public layer, and
  rejection on `/api/admin`.
- The token appears only in the creation response, never in lists or logs.
- Group deletion and rename, and a snapshot without the new field.
- Recording last use leaves the config version unchanged.

## Left to the builder

Module layout, exact column types, page layout following the existing group
pages, and the documentation wording in `TUTORIAL.md` and `TUTORIAL.es.md`.
