# API Tokens per Application Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let administrators create, edit and revoke one read-only API token per application, limited to the layers of chosen groups.

**Architecture:** Applications are stored in SQLite and kept in memory inside `Auth`, so they reach cluster clients in the existing snapshot. The two access functions in `src/services/utils.rs` accept a user or an application. Last use is buffered in memory and written once a minute.

**Tech Stack:** Rust 2024, Salvo, SQLx (SQLite), Askama, Fluent, `sha2`, `base64`, `getrandom` 0.4 (already in `Cargo.lock`, becomes a direct dependency).

**Spec:** `docs/superpowers/specs/2026-12-24-application-api-tokens-design.md`

## Global Constraints

- Token: `mvt_` + 32 random bytes in URL-safe base64 without padding. Only its SHA-256 is stored.
- The token appears only in the creation response. Neither it nor its hash is ever listed or logged.
- Header only: `Authorization: Bearer <token>`. No `?token=`.
- Groups `admin` and `admin_metadata` cannot be chosen; at least one group is required; an application is never an administrator.
- Unknown, expired and revoked tokens are anonymous.
- Texts in `en-US`, `es-AR`, `es-ES`, `fr-FR`, `it-IT`, `pt-BR`; in JavaScript use `|json`.
- Do not touch `templates/admin/monitor/dashboard.html`.
- The user commits: leave every change uncommitted. No commit steps below.

## Review Focus

- An owner that already runs the previous version sends a snapshot without `applications`: the client must load it (Task 2).
- A name with only spaces, or one that differs only in case from another: rejected (Task 2).
- An expiry date is valid through the end of that day, UTC; a past date is rejected (Task 2).
- A request with an application token that lacks the group, plus a valid session: the session still opens the layer (Task 3).
- Two instances recording last use for the same application: the latest time wins (Task 4).

---

### Task 1: Snapshot keeps password hashes

`User.password` is `skip_serializing`, but the client needs it to deserialize, so
no snapshot with a user can be read by a `client` instance.

**Files:** Modify and test `src/cluster/snapshot.rs`.

**Interfaces:** Produces: `ConfigSnapshot` JSON whose `auth.users[*].password` holds the hash. `User` itself keeps `skip_serializing`, so the admin API still hides it.

- [ ] Test `snapshot_keeps_the_password_hash_of_users`: insert a user with `config::users::create_user`, build, round-trip through JSON, assert the password is equal. It must fail with ``missing field `password` ``.
- [ ] Add `#[serde(serialize_with = "auth_with_passwords")]` to `ConfigSnapshot.auth`: serialize `Auth` to a `serde_json::Value` and insert each user's `password`.
- [ ] `cargo test cluster` passes.

### Task 2: Application model and storage

**Files:** Create `migrations/20261224120000_applications.sql`, `src/config/applications.rs`, `src/auth/applications.rs`. Modify `src/config/mod.rs`, `src/auth/mod.rs`, `src/auth/models.rs`, `src/auth/tests.rs`, `src/auth/test_support.rs`, `Cargo.toml`.

**Interfaces:** Produces:

```rust
// src/auth/applications.rs
pub struct Application { pub id: String, pub name: String, pub description: String,
    pub token_hash: String, pub token_hint: String, pub groups: Vec<Group>,
    pub created_at: i64, pub expires_at: Option<i64> } // Serialize + Deserialize: snapshot only
pub struct ApplicationInput { pub name: String, pub description: String,
    pub groups: Vec<String> /* names */, pub expires_on: Option<String> /* YYYY-MM-DD */ }
pub fn generate_token() -> AppResult<String>;
pub fn hash_token(token: &str) -> String;               // lowercase hex
pub fn is_selectable(group: &Group) -> bool;            // not admin / admin_metadata
impl Application { pub fn is_expired(&self, now: i64) -> bool; pub fn requester_name(&self) -> String /* app:<name> */ }
impl Auth {
    pub fn application_by_token(&self, token: &str, now: i64) -> Option<&Application>;
    pub async fn create_application(&mut self, input: ApplicationInput, pool: Option<&SqlitePool>) -> AppResult<(Application, String)>;
    pub async fn update_application(&mut self, id: &str, input: ApplicationInput, pool: Option<&SqlitePool>) -> AppResult<Application>;
    pub async fn revoke_application(&mut self, id: &str, pool: Option<&SqlitePool>) -> AppResult<()>;
}
// src/config/applications.rs: get_applications, create_application, update_application, delete_application (same shape as groups.rs, each write bumps the config version)
```

`Auth` gains `#[serde(default)] pub applications: Vec<Application>`.
Table `applications`: `name TEXT NOT NULL UNIQUE COLLATE NOCASE`, `token_hash TEXT NOT NULL UNIQUE`, times as unix seconds, plus `last_used_at INTEGER`.
`expires_at` is the start of the day after `expires_on`, UTC. SQLite is written before memory changes.

- [ ] Tests: token format and uniqueness; only the hash is stored; lookup for valid, unknown, expired and revoked; update keeps the hash; editing an application whose expiry already passed accepts its unchanged date; blank name, duplicate name in other case, no groups, unknown group, `admin`, `admin_metadata`, malformed date and past date are errors; `Auth` JSON without `applications` deserializes.
- [ ] See them fail, implement, see them pass.
- [ ] `count_group_references` returns `(users, layers, applications)` and `refresh_group_references` takes `&mut [Application]`; extend their tests and the "in use" message.

### Task 3: Access

**Files:** Modify and test `src/services/utils.rs`; test `src/auth/handlers.rs`.

**Interfaces:** Consumes Task 2 lookup. `get_request_user` and `validate_user_groups` keep their signatures.

- [ ] Tests with a token: its group's layer is allowed, another group's is not, a public one is; an unknown token is anonymous; `ctx.user` is `app:<name>` and groups are its names; a token without the group plus an admin session is allowed; `/api/admin` rejects the token.
- [ ] Replace `user_from_authorization` with a function returning `Option<Requester>` (`User(&User)` or `Application(&Application)`); tokens starting with `mvt_` never reach the JWT decoder.

### Task 4: Last use

**Files:** Create `src/auth/last_use.rs`. Modify `src/services/utils.rs`, `src/config/applications.rs`, `src/main.rs`.

**Interfaces:** Produces `last_use::record(id: &str, now: i64)`, `last_use::flush(pool: &SqlitePool) -> Result<(), sqlx::Error>`, `last_use::start(pool: &'static SqlitePool)` (every 60 s), and `config::applications::get_last_uses(pool) -> HashMap<String, i64>`.

- [ ] Tests: flush stores the time; an older time never replaces a newer one; the config version does not change; a failed flush keeps the pending uses.
- [ ] Record on a valid token. Start the task only where there is a SQLite database, and flush once more on shutdown.

### Task 5: JSON API

**Files:** Create `src/api/applications.rs`. Modify `src/api/mod.rs`, `src/routes.rs`.

**Interfaces:** `/api/admin/applications` GET, POST; `/{id}` PUT, DELETE. Responses use an `ApplicationView` without `token_hash`; POST adds `token` and `Cache-Control: no-store`.

- [ ] Tests: the view never contains the hash; the routes require an admin JWT.
- [ ] Implement, following `src/api/groups.rs`.

### Task 6: Admin pages

**Files:** Create `src/html/admin/applications.rs`, `templates/admin/applications/{applications,new,edit,created}.html`. Modify `src/html/admin/mod.rs`, `src/routes.rs`, `templates/layout.html`, `locales/*.ftl`.

- [ ] Tests: all four pages render in every language; the list does not contain the hash; names with quotes and `<` are escaped; a non-admin is redirected; the created page contains the token and is `no-store`.
- [ ] Implement, following the group pages. Creating renders the token page directly, with a copy button that works without HTTPS. An invalid form shows the error and keeps what was typed. Revoking uses the existing delete modal with its own text. In cluster mode the list explains which uses are not recorded.

### Task 7: Documentation and full check

**Files:** Modify `TUTORIAL.md`, `TUTORIAL.es.md`, `docs/clustering.md`, `docs/plugins.md`, `CLAUDE.md`.

- [ ] Document creation, `curl`, MapLibre `transformRequest`, QGIS, and the spec's "Limits to document". Check the QGIS steps against its documentation.
- [ ] `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`.
- [ ] Run the server on a temporary config, port and database. Create an application, read a restricted layer with and without the token, revoke it, read again. Review the pages in a browser.
