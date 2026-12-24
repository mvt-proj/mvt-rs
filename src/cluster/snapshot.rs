use serde::{Deserialize, Serialize, Serializer, ser::Error};
use sqlx::SqlitePool;

use crate::auth::Auth;
use crate::config::categories::get_categories as get_cf_categories;
use crate::config::styles::get_styles;
use crate::error::AppResult;
use crate::models::{catalog::Catalog, category::Category, styles::Style};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSnapshot {
    pub catalog: Catalog,
    pub categories: Vec<Category>,
    #[serde(serialize_with = "auth_with_passwords")]
    pub auth: Auth,
    pub styles: Vec<Style>,
}

/// `User` never serializes its password hash, so that no API leaks it, but a
/// client instance needs it to verify Basic credentials.
fn auth_with_passwords<S: Serializer>(auth: &Auth, serializer: S) -> Result<S::Ok, S::Error> {
    let mut value = serde_json::to_value(auth).map_err(S::Error::custom)?;
    for (user, json) in auth
        .users
        .iter()
        .zip(value["users"].as_array_mut().into_iter().flatten())
    {
        json["password"] = user.password.as_str().into();
    }
    value.serialize(serializer)
}

/// Builds a full config snapshot from the SQLite config DB.
pub async fn build_snapshot(config_dir: &str, pool: &SqlitePool) -> AppResult<ConfigSnapshot> {
    Ok(ConfigSnapshot {
        catalog: Catalog::new(pool).await?,
        categories: get_cf_categories(Some(pool)).await?,
        auth: Auth::new(config_dir, pool).await?,
        styles: get_styles(Some(pool)).await?,
    })
}

/// Swaps the four in-memory states under their RwLocks. `config_dir` is the
/// local instance's value and overrides whatever the snapshot's Auth carried,
/// so a client does not inherit the owner's paths.
pub async fn apply_snapshot(snapshot: ConfigSnapshot, config_dir: &str) {
    let ConfigSnapshot {
        catalog,
        categories,
        mut auth,
        styles,
    } = snapshot;
    auth.config_dir = config_dir.to_string();

    *crate::get_catalog().await.write().await = catalog;
    *crate::get_categories().await.write().await = categories;
    *crate::get_auth().await.write().await = auth;
    *crate::get_styles_cache().await.write().await = styles;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_support::in_memory_pool;

    #[tokio::test]
    async fn snapshot_round_trips_through_json() {
        let pool = in_memory_pool().await;
        let snap = build_snapshot("config", &pool).await.unwrap();
        let json = serde_json::to_string(&snap).unwrap();
        let back: ConfigSnapshot = serde_json::from_str(&json).unwrap();
        let json2 = serde_json::to_string(&back).unwrap();
        assert_eq!(json, json2);
    }

    #[tokio::test]
    async fn snapshot_keeps_the_password_hash_of_users() {
        let pool = in_memory_pool().await;
        let user = crate::auth::User {
            id: "u1".to_string(),
            username: "ana".to_string(),
            email: "ana@test.com".to_string(),
            first_name: None,
            last_name: None,
            password: "stored-hash".to_string(),
            groups: vec![],
        };
        crate::config::users::create_user(&user, Some(&pool))
            .await
            .unwrap();

        let snap = build_snapshot("config", &pool).await.unwrap();
        let json = serde_json::to_string(&snap).unwrap();
        let back: ConfigSnapshot = serde_json::from_str(&json).unwrap();
        let received = back.auth.get_user_by_id("u1").unwrap();
        assert_eq!(received.password, "stored-hash");
        // Everywhere else the hash stays hidden.
        assert!(
            !serde_json::to_string(&user)
                .unwrap()
                .contains("stored-hash")
        );
    }
}
