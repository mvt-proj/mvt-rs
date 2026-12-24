//! Applications that read group-restricted layers with their own token.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::collections::HashMap;
use thiserror::Error;
use time::{Date, Month, OffsetDateTime, Time, format_description::well_known::Rfc3339};

use super::models::{Auth, Group};
use crate::config::applications as storage;
use crate::error::{AppError, AppResult};

/// Tells an application token apart from a JWT.
pub const TOKEN_PREFIX: &str = "mvt_";
/// Characters of the token kept in clear, to recognize it in the list.
const HINT_LENGTH: usize = TOKEN_PREFIX.len() + 4;

/// Serialized only in the cluster snapshot: it carries the token's hash.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Application {
    pub id: String,
    pub name: String,
    pub description: String,
    pub token_hash: String,
    pub token_hint: String,
    pub groups: Vec<Group>,
    pub created_at: i64,
    /// First second, in unix time, at which the token no longer works.
    pub expires_at: Option<i64>,
}

/// What administrators see of an application: never the token nor its hash.
#[derive(Serialize, Debug)]
pub struct ApplicationView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub token_hint: String,
    pub groups: Vec<Group>,
    /// RFC 3339, like `last_used_at`.
    pub created_at: Option<String>,
    pub expires_on: Option<String>,
    pub expired: bool,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ApplicationInput {
    pub name: String,
    pub description: String,
    /// Group names.
    pub groups: Vec<String>,
    /// Last valid day (UTC), as `YYYY-MM-DD`. Empty means it never expires.
    pub expires_on: Option<String>,
}

#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidApplication {
    #[error("The name is required")]
    BlankName,
    #[error("Another application already has that name")]
    DuplicateName,
    #[error("Choose at least one group")]
    NoGroups,
    #[error("A group does not exist or cannot be given to an application")]
    UnknownGroup,
    #[error("The expiry date must be a valid YYYY-MM-DD date")]
    InvalidDate,
    #[error("The expiry date has already passed")]
    PastDate,
}

impl From<InvalidApplication> for AppError {
    fn from(error: InvalidApplication) -> Self {
        match error {
            InvalidApplication::DuplicateName => AppError::Conflict(error.to_string()),
            _ => AppError::InvalidInput(error.to_string()),
        }
    }
}

/// `ApplicationInput` once checked.
#[derive(Debug)]
pub struct CheckedApplication {
    name: String,
    groups: Vec<Group>,
    expires_at: Option<i64>,
}

pub fn generate_token() -> AppResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| AppError::InternalServerError(e.to_string()))?;
    Ok(format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
}

/// SHA-256 in lowercase hex. The token is random, so it needs no slow password
/// hash, which would run on every tile.
pub fn hash_token(token: &str) -> String {
    Sha256::digest(token)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A leaked token must never carry administrator permissions.
pub fn is_selectable(group: &Group) -> bool {
    group.name != "admin" && group.name != "admin_metadata"
}

/// Start of the day after `date`, so the token works through the end of it.
fn parse_expiry(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || (year.len(), month.len(), day.len()) != (4, 2, 2) {
        return None;
    }
    let month = Month::try_from(month.parse::<u8>().ok()?).ok()?;
    let date = Date::from_calendar_date(year.parse().ok()?, month, day.parse().ok()?).ok()?;
    let expiry = date.next_day()?.with_time(Time::MIDNIGHT).assume_utc();
    Some(expiry.unix_timestamp())
}

/// Another instance may have taken the name after our last sync.
fn storage_error(error: sqlx::Error) -> AppError {
    match error {
        sqlx::Error::Database(e) if e.is_unique_violation() => {
            InvalidApplication::DuplicateName.into()
        }
        e => e.into(),
    }
}

fn rfc3339(unix: i64) -> Option<String> {
    OffsetDateTime::from_unix_timestamp(unix)
        .ok()?
        .format(&Rfc3339)
        .ok()
}

/// Views of all the applications, by name. `last_uses` is in unix time by id.
pub fn application_views(auth: &Auth, last_uses: &HashMap<String, i64>) -> Vec<ApplicationView> {
    let mut views: Vec<_> = auth
        .applications
        .iter()
        .map(|application| application.view(last_uses.get(&application.id).copied()))
        .collect();
    views.sort_by_cached_key(|view| view.name.to_lowercase());
    views
}

impl Application {
    pub fn view(&self, last_used_at: Option<i64>) -> ApplicationView {
        ApplicationView {
            token_hint: self.token_hint.clone(),
            id: self.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            groups: self.groups.clone(),
            created_at: rfc3339(self.created_at),
            expires_on: self.expires_on(),
            expired: self.is_expired(OffsetDateTime::now_utc().unix_timestamp()),
            last_used_at: last_used_at.and_then(rfc3339),
        }
    }

    pub fn is_expired(&self, now: i64) -> bool {
        self.expires_at.is_some_and(|expiry| now >= expiry)
    }

    /// Name shown to Lua plugins. The prefix keeps an application from passing
    /// for a user with the same name.
    pub fn requester_name(&self) -> String {
        format!("app:{}", self.name)
    }

    pub fn group_names(&self) -> Vec<String> {
        self.groups.iter().map(|group| group.name.clone()).collect()
    }

    /// Last valid day (UTC), as `YYYY-MM-DD`.
    pub fn expires_on(&self) -> Option<String> {
        OffsetDateTime::from_unix_timestamp(self.expires_at? - 1)
            .ok()
            .map(|last| last.date().to_string())
    }
}

impl Auth {
    pub fn application_by_id(&self, id: &str) -> AppResult<&Application> {
        self.applications
            .iter()
            .find(|application| application.id == id)
            .ok_or_else(|| AppError::NotFound(format!("Application {id} not found")))
    }

    /// The application `token` belongs to, unless it expired.
    pub fn application_by_token(&self, token: &str, now: i64) -> Option<&Application> {
        let hash = hash_token(token);
        self.applications
            .iter()
            .find(|application| application.token_hash == hash)
            .filter(|application| !application.is_expired(now))
    }

    /// `id` is the application being edited, if any.
    pub fn check_application(
        &self,
        id: Option<&str>,
        input: &ApplicationInput,
    ) -> Result<CheckedApplication, InvalidApplication> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(InvalidApplication::BlankName);
        }
        let lowercase = name.to_lowercase();
        let mut others = self
            .applications
            .iter()
            .filter(|application| Some(application.id.as_str()) != id);
        if others.any(|application| application.name.to_lowercase() == lowercase) {
            return Err(InvalidApplication::DuplicateName);
        }

        if input.groups.is_empty() {
            return Err(InvalidApplication::NoGroups);
        }
        let mut groups: Vec<Group> = Vec::new();
        for name in &input.groups {
            let group = self
                .find_group_by_name(name)
                .filter(|group| is_selectable(group))
                .ok_or(InvalidApplication::UnknownGroup)?;
            if !groups.iter().any(|added| added.id == group.id) {
                groups.push(group.clone());
            }
        }

        let expires_at = match input.expires_on.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(date) => Some(parse_expiry(date).ok_or(InvalidApplication::InvalidDate)?),
        };
        let current = self
            .applications
            .iter()
            .find(|application| Some(application.id.as_str()) == id)
            .and_then(|application| application.expires_at);
        if expires_at != current
            && expires_at.is_some_and(|expiry| expiry <= OffsetDateTime::now_utc().unix_timestamp())
        {
            return Err(InvalidApplication::PastDate);
        }

        Ok(CheckedApplication {
            name: name.to_string(),
            groups,
            expires_at,
        })
    }

    /// Returns the application and its token, which cannot be recovered later.
    pub async fn create_application(
        &mut self,
        input: ApplicationInput,
        pool: Option<&SqlitePool>,
    ) -> AppResult<(Application, String)> {
        let checked = self.check_application(None, &input)?;
        let token = generate_token()?;
        let application = Application {
            id: uuid::Uuid::new_v4().to_string(),
            name: checked.name,
            description: input.description.trim().to_string(),
            token_hash: hash_token(&token),
            token_hint: token[..HINT_LENGTH].to_string(),
            groups: checked.groups,
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            expires_at: checked.expires_at,
        };
        storage::create_application(&application, pool)
            .await
            .map_err(storage_error)?;
        self.applications.push(application.clone());
        Ok((application, token))
    }

    /// Replaces everything except the token.
    pub async fn update_application(
        &mut self,
        id: &str,
        input: ApplicationInput,
        pool: Option<&SqlitePool>,
    ) -> AppResult<Application> {
        let current = self.application_by_id(id)?;
        let checked = self.check_application(Some(id), &input)?;
        let updated = Application {
            name: checked.name,
            description: input.description.trim().to_string(),
            groups: checked.groups,
            expires_at: checked.expires_at,
            ..current.clone()
        };
        storage::update_application(&updated, pool)
            .await
            .map_err(storage_error)?;
        for application in &mut self.applications {
            if application.id == id {
                *application = updated.clone();
            }
        }
        Ok(updated)
    }

    pub async fn revoke_application(
        &mut self,
        id: &str,
        pool: Option<&SqlitePool>,
    ) -> AppResult<()> {
        self.application_by_id(id)?;
        storage::delete_application(id, pool).await?;
        self.applications.retain(|application| application.id != id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{applications::get_applications, test_support::in_memory_pool};

    const DAY: i64 = 24 * 60 * 60;

    fn group(name: &str) -> Group {
        Group {
            id: format!("{name}-id"),
            name: name.to_string(),
            description: String::new(),
        }
    }

    /// `Auth` and SQLite with the groups `parcels`, `works` and the two
    /// administrator groups.
    async fn setup() -> (Auth, SqlitePool) {
        let pool = in_memory_pool().await;
        for name in ["parcels", "works", "admin_metadata"] {
            crate::config::groups::create_group(&group(name), Some(&pool))
                .await
                .unwrap();
        }
        (Auth::new("", &pool).await.unwrap(), pool)
    }

    fn input(name: &str, groups: &[&str], expires_on: Option<&str>) -> ApplicationInput {
        ApplicationInput {
            name: name.to_string(),
            description: "Public viewer".to_string(),
            groups: groups.iter().map(|g| g.to_string()).collect(),
            expires_on: expires_on.map(str::to_string),
        }
    }

    fn date(unix: i64) -> String {
        OffsetDateTime::from_unix_timestamp(unix)
            .unwrap()
            .date()
            .to_string()
    }

    #[test]
    fn tokens_are_random_and_have_the_expected_format() {
        let (a, b) = (generate_token().unwrap(), generate_token().unwrap());
        assert_ne!(a, b);
        let bytes = URL_SAFE_NO_PAD.decode(a.strip_prefix("mvt_").unwrap());
        assert_eq!(bytes.unwrap().len(), 32);
    }

    #[test]
    fn token_hash_is_sha256_in_hex() {
        assert_eq!(
            hash_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[tokio::test]
    async fn only_the_hash_of_the_token_is_stored() {
        let (mut auth, pool) = setup().await;
        let (app, token) = auth
            .create_application(input(" Visor Catastro ", &["parcels"], None), Some(&pool))
            .await
            .unwrap();

        assert_eq!(app.name, "Visor Catastro");
        assert_eq!(app.token_hash, hash_token(&token));
        assert!(token.starts_with(&app.token_hint) && app.token_hint.len() < 10);
        assert_eq!(app.requester_name(), "app:Visor Catastro");

        let stored = get_applications(Some(&pool)).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].token_hash, app.token_hash);
        assert_eq!(stored[0].groups[0].name, "parcels");
        assert!(!format!("{stored:?}").contains(&token));
    }

    #[tokio::test]
    async fn a_token_works_until_it_expires_or_is_revoked() {
        let (mut auth, pool) = setup().await;
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let today = date(now);
        let (app, token) = auth
            .create_application(input("Viewer", &["parcels"], Some(&today)), Some(&pool))
            .await
            .unwrap();

        // Valid through the end of the chosen day.
        let end = app.expires_at.unwrap();
        assert_eq!(date(end - 1), today);
        assert_eq!(date(end), date(now + DAY));
        assert!(auth.application_by_token(&token, end - 1).is_some());
        assert!(auth.application_by_token(&token, end).is_none());
        assert!(auth.application_by_token("mvt_unknown", now).is_none());

        auth.revoke_application(&app.id, Some(&pool)).await.unwrap();
        assert!(auth.application_by_token(&token, now).is_none());
        assert!(get_applications(Some(&pool)).await.unwrap().is_empty());
        assert!(matches!(
            auth.revoke_application(&app.id, Some(&pool)).await,
            Err(AppError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn updating_keeps_the_token() {
        let (mut auth, pool) = setup().await;
        let (app, token) = auth
            .create_application(input("Viewer", &["parcels"], None), Some(&pool))
            .await
            .unwrap();
        auth.update_application(
            &app.id,
            input("viewer", &["works"], Some("2999-12-31")),
            Some(&pool),
        )
        .await
        .unwrap();

        let updated = auth.application_by_token(&token, 0).unwrap();
        assert_eq!(updated.name, "viewer");
        assert_eq!(updated.groups[0].name, "works");
        let stored = &get_applications(Some(&pool)).await.unwrap()[0];
        assert_eq!(stored.token_hash, app.token_hash);
        assert_eq!(stored.expires_at, updated.expires_at);
        assert!(stored.expires_at.is_some());
    }

    #[tokio::test]
    async fn an_expired_application_can_be_edited_without_changing_its_date() {
        let (mut auth, pool) = setup().await;
        let (app, _) = auth
            .create_application(input("Viewer", &["parcels"], None), Some(&pool))
            .await
            .unwrap();
        // 2020-01-02T00:00:00Z: valid through 2020-01-01.
        auth.applications[0].expires_at = Some(1_577_923_200);

        for (expires_on, accepted) in [("2020-01-01", true), ("2020-01-02", false)] {
            let result = auth
                .update_application(
                    &app.id,
                    input("Viewer", &["works"], Some(expires_on)),
                    Some(&pool),
                )
                .await;
            assert_eq!(result.is_ok(), accepted, "{expires_on}");
        }
    }

    #[tokio::test]
    async fn invalid_applications_are_rejected() {
        let (mut auth, pool) = setup().await;
        auth.create_application(input("Visor Ñandú", &["parcels"], None), Some(&pool))
            .await
            .unwrap();

        use InvalidApplication::*;
        for (case, expected) in [
            (input("   ", &["parcels"], None), BlankName),
            (input("VISOR ÑANDÚ", &["parcels"], None), DuplicateName),
            (input("x", &[], None), NoGroups),
            (input("x", &["missing"], None), UnknownGroup),
            (input("x", &["parcels", "admin"], None), UnknownGroup),
            (input("x", &["admin_metadata"], None), UnknownGroup),
            (input("x", &["parcels"], Some("31/12/2030")), InvalidDate),
            (input("x", &["parcels"], Some("2030-02-30")), InvalidDate),
            (input("x", &["parcels"], Some("9999-12-31")), InvalidDate),
            (input("x", &["parcels"], Some("2020-01-01")), PastDate),
        ] {
            let description = format!("{case:?}");
            assert_eq!(
                auth.check_application(None, &case).unwrap_err(),
                expected,
                "{description}"
            );
            assert!(
                auth.create_application(case, Some(&pool)).await.is_err(),
                "{description}"
            );
        }
        assert_eq!(get_applications(Some(&pool)).await.unwrap().len(), 1);
        assert_eq!(auth.applications.len(), 1);
    }

    #[test]
    fn the_view_hides_the_hash() {
        let app = Application {
            id: "a".to_string(),
            name: "Viewer".to_string(),
            description: String::new(),
            token_hash: "secret-hash".to_string(),
            token_hint: "mvt_abcd".to_string(),
            groups: vec![group("parcels")],
            created_at: 5,
            expires_at: Some(1_577_923_200),
        };
        let json = serde_json::to_value(app.view(Some(7))).unwrap();
        assert!(!json.to_string().contains("secret-hash"));
        assert_eq!(json["token_hint"], "mvt_abcd");
        assert_eq!(json["expires_on"], "2020-01-01");
        assert_eq!(json["expired"], true);
        assert_eq!(json["last_used_at"], "1970-01-01T00:00:07Z");
    }

    #[tokio::test]
    async fn an_empty_date_means_no_expiry() {
        let (mut auth, pool) = setup().await;
        let (app, _) = auth
            .create_application(input("Viewer", &["parcels"], Some("")), Some(&pool))
            .await
            .unwrap();
        assert_eq!(app.expires_at, None);
        assert_eq!(app.expires_on(), None);
    }

    // Another instance may have saved the name after our last sync.
    #[tokio::test]
    async fn a_name_taken_only_in_the_database_changes_nothing_in_memory() {
        let (mut auth, pool) = setup().await;
        auth.create_application(input("Viewer", &["parcels"], None), Some(&pool))
            .await
            .unwrap();
        auth.applications.clear();
        let result = auth
            .create_application(input("viewer", &["parcels"], None), Some(&pool))
            .await;
        assert!(matches!(result, Err(AppError::Conflict(_))));
        assert!(auth.applications.is_empty());
    }

    // An owner running the previous version doesn't send the field.
    #[test]
    fn auth_without_applications_still_loads() {
        let auth: Auth =
            serde_json::from_str(r#"{"groups":[],"users":[],"config_dir":""}"#).unwrap();
        assert!(auth.applications.is_empty());
    }
}
