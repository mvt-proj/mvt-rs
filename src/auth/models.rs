use argon2::{Argon2, PasswordHash, PasswordVerifier, password_hash::PasswordHasher};
use jsonwebtoken::EncodingKey;
use salvo::prelude::*;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use time::{Duration, OffsetDateTime};
use tracing::warn;

use crate::config::applications::get_applications;
use crate::config::groups::{create_group, delete_group, get_groups, update_group};
use crate::config::users::{create_user, delete_user, get_users, update_user};
use crate::error::{AppError, AppResult};
use crate::models::catalog::Layer;
use crate::{get_auth, get_catalog, get_jwt_secret};

use super::applications::Application;
use super::utils::{decode_basic_auth, recently_verified, remember_verified};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JwtClaims {
    pub id: String,
    pub username: String,
    pub email: String,
    #[serde(default)]
    pub groups: Vec<String>,
    pub exp: i64,
}

impl JwtClaims {
    pub fn is_admin(&self) -> bool {
        self.groups.iter().any(|g| g == "admin")
    }

    /// Metadata write access: members of `admin` (full admin) OR
    /// `admin_metadata` (metadata-scoped admin) may write metadata records.
    // Called from `require_api_metadata_admin` via a closure argument to
    // `Option::is_some_and`; rustc's dead-code liveness analysis does not
    // reliably trace calls made inside that closure shape back to this
    // method (unlike the sibling `User::is_metadata_admin`, called directly,
    // which is correctly detected as live). Covered end-to-end by
    // `require_api_metadata_admin_allows_admin_metadata_group` in
    // `auth::handlers::tests`.
    #[allow(dead_code)]
    pub fn is_metadata_admin(&self) -> bool {
        self.groups
            .iter()
            .any(|g| g == "admin" || g == "admin_metadata")
    }
}

#[derive(Debug, Serialize)]
pub struct AuthorizeState {
    pub message: String,
    pub status_code: u16,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub description: String,
}

impl Group {
    pub async fn new(name: String, description: String) -> AppResult<Self> {
        let name = crate::services::utils::normalize_name(&name)?;
        let group = Group {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            description,
        };

        create_group(&group, None).await?;
        let mut auth = get_auth().await.write().await;
        auth.groups.push(group.clone());
        Ok(group)
    }

    pub async fn from_id(id: &str) -> AppResult<Self> {
        let auth = get_auth().await.read().await;
        let group = auth
            .groups
            .iter()
            .find(|group| group.id == id)
            .ok_or_else(|| AppError::NotFound(format!("Group {id} not found")))?;
        Ok(group.clone())
    }

    pub async fn update_group(&self, name: String, description: String) -> AppResult<Self> {
        let name = crate::services::utils::normalize_name(&name)?;
        let group = Group {
            id: self.id.clone(),
            name,
            description,
        };

        update_group(self.id.clone(), &group, None).await?;
        let mut auth = get_auth().await.write().await;

        let position = auth.groups.iter().position(|group| group.id == self.id);

        match position {
            Some(pos) => {
                auth.groups[pos] = group.clone();
            }
            None => {
                auth.groups.push(group.clone());
            }
        }

        let Auth {
            users,
            applications,
            ..
        } = &mut *auth;
        refresh_group_references(&group, users, &mut [], applications);
        drop(auth);

        // Taken only after the auth lock is released, as delete_group does,
        // so the two locks are never held together.
        let mut catalog = get_catalog().await.write().await;
        refresh_group_references(&group, &mut [], &mut catalog.layers, &mut []);

        Ok(group)
    }

    pub async fn delete_group(&self) -> AppResult<()> {
        let catalog = get_catalog().await.read().await;
        let layers = catalog.layers.clone();
        drop(catalog);

        let mut auth = get_auth().await.write().await;
        let (user_count, layer_count, application_count) =
            count_group_references(&self.id, &auth.users, &layers, &auth.applications);

        if user_count > 0 || layer_count > 0 || application_count > 0 {
            return Err(AppError::Conflict(format!(
                "Group '{}' is in use by {user_count} user(s), {layer_count} layer(s) and {application_count} application(s)",
                self.name
            )));
        }

        let position = auth.groups.iter().position(|group| group.id == self.id);

        delete_group(self.id.clone(), None).await?;

        match position {
            Some(pos) => {
                auth.groups.remove(pos);
            }
            None => {
                warn!(group_id = %self.id, "Group not found during deletion");
            }
        }

        Ok(())
    }
}

/// Counts how many users, layers and applications still reference `group_id`. Pure so it
/// can be unit-tested without the global `Auth`/`Catalog` state that
/// `Group::delete_group` reads it from.
pub fn count_group_references(
    group_id: &str,
    users: &[User],
    layers: &[Layer],
    applications: &[Application],
) -> (usize, usize, usize) {
    let user_count = users
        .iter()
        .filter(|user| user.groups.iter().any(|group| group.id == group_id))
        .count();
    let layer_count = layers
        .iter()
        .filter(|layer| {
            layer
                .groups
                .as_ref()
                .is_some_and(|groups| groups.iter().any(|group| group.id == group_id))
        })
        .count();
    let application_count = applications
        .iter()
        .filter(|application| application.groups.iter().any(|group| group.id == group_id))
        .count();
    (user_count, layer_count, application_count)
}

/// Users, layers and applications each hold their own copy of a group, so a rename must
/// reach those copies too, matched by id. Pure, like
/// `count_group_references`, so it can be unit-tested without global state.
pub fn refresh_group_references(
    group: &Group,
    users: &mut [User],
    layers: &mut [Layer],
    applications: &mut [Application],
) {
    let user_groups = users.iter_mut().flat_map(|user| user.groups.iter_mut());
    let layer_groups = layers
        .iter_mut()
        .filter_map(|layer| layer.groups.as_mut())
        .flat_map(|groups| groups.iter_mut());
    let application_groups = applications
        .iter_mut()
        .flat_map(|application| application.groups.iter_mut());
    for copy in user_groups.chain(layer_groups).chain(application_groups) {
        if copy.id == group.id {
            *copy = group.clone();
        }
    }
}

/// Resolves the password hash to persist on a user update. `None` (the
/// password field omitted from the request) keeps the existing hash;
/// `Some(pw)` hashes the new password. Takes `&Auth` (rather than being an
/// `Auth` method) purely so call sites read naturally next to
/// `auth.get_encrypt_psw`; it doesn't touch any `Auth` field, which is what
/// makes it unit-testable with any `Auth` value, no global state needed.
pub fn resolve_updated_password(
    auth: &Auth,
    existing_password: &str,
    new_password: Option<String>,
) -> AppResult<String> {
    match new_password {
        Some(pw) => auth
            .get_encrypt_psw(pw)
            .map_err(AppError::PasswordHashError),
        None => Ok(existing_password.to_string()),
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct User {
    pub id: String,
    pub username: String,
    pub email: String,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    #[serde(skip_serializing)]
    pub password: String,
    pub groups: Vec<Group>,
}

impl User {
    pub fn groups_as_string(&self) -> String {
        self.groups
            .iter()
            .map(|group| group.name.clone())
            .collect::<Vec<String>>()
            .join(" | ")
    }

    pub fn groups_as_vec_string(&self) -> Vec<String> {
        self.groups
            .iter()
            .map(|group| group.name.clone())
            .collect::<Vec<String>>()
    }

    pub fn has_group_id(&self, id: &str) -> bool {
        self.groups.iter().any(|group| group.id == id)
    }

    pub fn is_admin(&self) -> bool {
        self.groups_as_vec_string().contains(&"admin".to_string())
    }

    /// Metadata write access: members of `admin` (full admin) OR
    /// `admin_metadata` (metadata-scoped admin) may write metadata records.
    pub fn is_metadata_admin(&self) -> bool {
        let groups = self.groups_as_vec_string();
        groups.contains(&"admin".to_string()) || groups.contains(&"admin_metadata".to_string())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DataToken {
    pub token: String,
}

#[derive(Serialize, Deserialize, Extractible, Debug)]
#[salvo(extract(default_source(from = "body")))]
pub struct Login {
    pub email: String,
    pub password: String,
}

#[derive(Serialize, Deserialize, Extractible, Debug)]
#[salvo(extract(default_source(from = "body")))]
pub struct ChangePassword {
    pub password: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Auth {
    pub groups: Vec<Group>,
    pub users: Vec<User>,
    /// Missing in snapshots from an owner of an earlier version.
    #[serde(default)]
    pub applications: Vec<Application>,
    pub config_dir: String,
}

impl Auth {
    pub async fn new(config_dir: &str, pool: &SqlitePool) -> AppResult<Self> {
        let groups = get_groups(Some(pool)).await?;
        let users = get_users(Some(pool)).await?;
        let applications = get_applications(Some(pool)).await?;

        Ok(Self {
            groups,
            users,
            applications,
            config_dir: config_dir.to_string(),
        })
    }

    pub fn find_group_by_name<'a>(&'a self, target_name: &'a str) -> Option<&'a Group> {
        self.groups.iter().find(|m| m.name == target_name)
    }

    pub fn resolve_groups_by_name(&self, names: &[String]) -> Vec<Group> {
        names
            .iter()
            .filter_map(|name| self.find_group_by_name(name).cloned())
            .collect()
    }

    /// Like `resolve_groups_by_name`, but an unknown name is an error. Needed
    /// for layers, where losing a group could leave them open to everyone.
    pub fn require_groups_by_name(&self, names: &[String]) -> AppResult<Vec<Group>> {
        names
            .iter()
            .map(|name| {
                self.find_group_by_name(name)
                    .cloned()
                    .ok_or_else(|| AppError::InvalidInput(format!("Group '{name}' does not exist")))
            })
            .collect()
    }

    pub fn get_encrypt_psw(&self, psw: String) -> Result<String, argon2::password_hash::Error> {
        let argon2 = Argon2::default();
        let password_hash = argon2.hash_password(psw.as_bytes())?.to_string();
        Ok(password_hash)
    }

    fn validate_psw(&self, user: User, psw: &str) -> AppResult<bool> {
        let parsed_hash =
            PasswordHash::new(&user.password).map_err(argon2::password_hash::Error::from)?;
        Argon2::default().verify_password(psw.as_bytes(), &parsed_hash)?;
        Ok(true)
    }

    pub fn validate_user(&self, username: &str, psw: &str) -> bool {
        let Some(user) = self.find_user_by_name(username) else {
            warn!(username = %username, "User not found");
            return false;
        };
        if recently_verified(&user.password, psw) {
            return true;
        }
        if !self.validate_psw(user.clone(), psw).unwrap_or(false) {
            warn!(username = %username, "Invalid password attempt");
            return false;
        }
        remember_verified(&user.password, psw);
        true
    }

    pub fn get_user_by_authorization(&self, authorization: &str) -> AppResult<Option<&User>> {
        let user = self.get_current_username_and_password(authorization)?;
        if self.validate_user(&user.0, &user.1) {
            return Ok(self.find_user_by_name(&user.0));
        }
        Ok(None)
    }

    pub async fn create_user(&mut self, user: User) -> AppResult<User> {
        self.users.push(user.clone());
        create_user(&user, None).await?;
        Ok(user)
    }

    pub async fn update_user(&mut self, user: User) -> AppResult<()> {
        let id = user.id.clone();
        update_user(id, &user, None).await?;
        let position = self.users.iter().position(|usr| usr.id == user.id);
        match position {
            Some(index) => self.users[index] = user,
            None => warn!(user_id = %user.id, "User not found during update"),
        }
        Ok(())
    }

    pub async fn delete_user(&mut self, id: String) -> AppResult<()> {
        delete_user(id.clone(), None).await?;
        self.users.retain(|user| user.id != id);
        Ok(())
    }

    pub fn find_user_by_name<'a>(&'a self, target_name: &str) -> Option<&'a User> {
        self.users.iter().find(|usr| usr.username == target_name)
    }

    pub fn get_user_by_id<'a>(&'a self, target_id: &str) -> Option<&'a User> {
        self.users.iter().find(|usr| usr.id == target_id)
    }

    pub fn find_user_position_by_name(&self, target_name: &str) -> Option<usize> {
        self.users
            .iter()
            .position(|usr| usr.username == target_name)
    }

    pub fn get_current_username_and_password(
        &self,
        authorization_str: &str,
    ) -> AppResult<(String, String)> {
        let (current_username, password) = match decode_basic_auth(authorization_str) {
            Ok(username) => username,
            Err(err) => {
                warn!(error = %err, "Failed to decode basic auth");
                return Ok((String::new(), String::new()));
            }
        };
        Ok((current_username, password))
    }

    pub fn login(&mut self, email: &str, psw: &str) -> AppResult<String> {
        let jwt_secret = get_jwt_secret();
        for user in self.users.clone().into_iter() {
            if email == user.email && self.validate_psw(user.clone(), psw)? {
                let exp = OffsetDateTime::now_utc() + Duration::days(1);
                let groups = user.groups_as_vec_string();
                let claim = JwtClaims {
                    id: user.id,
                    username: user.username.to_owned(),
                    email: email.to_owned(),
                    groups,
                    exp: exp.unix_timestamp(),
                };
                let token = jsonwebtoken::encode(
                    &jsonwebtoken::Header::default(),
                    &claim,
                    &EncodingKey::from_secret(jwt_secret.as_bytes())?,
                )?;
                return Ok(token);
            }
        }
        Ok("".to_owned())
    }

    pub fn get_user_by_email_and_password(&self, email: &str, password: &str) -> AppResult<User> {
        self.users
            .iter()
            .find(|user| {
                user.email == email
                    && self
                        .validate_psw((*user).clone(), password)
                        .unwrap_or(false)
            })
            .cloned()
            .ok_or(AppError::InvalidCredentials)
    }
}
