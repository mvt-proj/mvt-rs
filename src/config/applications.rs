use crate::auth::Application;
use crate::config::groups::get_groups;
use crate::config::system_settings::bump_config_version;
use crate::get_cf_pool;
use sqlx::{Row, sqlite::SqlitePool};
use std::collections::HashMap;

fn group_ids(application: &Application) -> String {
    application
        .groups
        .iter()
        .map(|group| group.id.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

pub async fn get_applications(pool: Option<&SqlitePool>) -> Result<Vec<Application>, sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());
    let all_groups = get_groups(Some(pool)).await?;

    let rows = sqlx::query(
        "SELECT id, name, description, token_hash, token_hint, groups, created_at, expires_at
         FROM applications",
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let ids: String = row.get("groups");
            Application {
                id: row.get("id"),
                name: row.get("name"),
                description: row.get("description"),
                token_hash: row.get("token_hash"),
                token_hint: row.get("token_hint"),
                groups: all_groups
                    .iter()
                    .filter(|group| ids.split(',').any(|id| id == group.id))
                    .cloned()
                    .collect(),
                created_at: row.get("created_at"),
                expires_at: row.get("expires_at"),
            }
        })
        .collect())
}

pub async fn create_application(
    application: &Application,
    pool: Option<&SqlitePool>,
) -> Result<(), sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    sqlx::query(
        "INSERT INTO applications
         (id, name, description, token_hash, token_hint, groups, created_at, expires_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&application.id)
    .bind(&application.name)
    .bind(&application.description)
    .bind(&application.token_hash)
    .bind(&application.token_hint)
    .bind(group_ids(application))
    .bind(application.created_at)
    .bind(application.expires_at)
    .execute(pool)
    .await?;

    bump_config_version(pool).await?;

    Ok(())
}

/// The token is never changed: a lost one is replaced by a new application.
pub async fn update_application(
    application: &Application,
    pool: Option<&SqlitePool>,
) -> Result<(), sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    sqlx::query(
        "UPDATE applications SET name = ?, description = ?, groups = ?, expires_at = ? WHERE id = ?",
    )
    .bind(&application.name)
    .bind(&application.description)
    .bind(group_ids(application))
    .bind(application.expires_at)
    .bind(&application.id)
    .execute(pool)
    .await?;

    bump_config_version(pool).await?;

    Ok(())
}

pub async fn delete_application(id: &str, pool: Option<&SqlitePool>) -> Result<(), sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    sqlx::query("DELETE FROM applications WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;

    bump_config_version(pool).await?;

    Ok(())
}

/// Last use of each application that was ever used, in unix time by id.
pub async fn get_last_uses(pool: Option<&SqlitePool>) -> Result<HashMap<String, i64>, sqlx::Error> {
    let pool = pool.unwrap_or_else(|| get_cf_pool());

    let rows = sqlx::query_as::<_, (String, i64)>(
        "SELECT id, last_used_at FROM applications WHERE last_used_at IS NOT NULL",
    )
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().collect())
}

/// Doesn't bump the config version: it would make every instance reload its
/// configuration each time. Another instance may have stored a later use.
pub async fn store_last_uses(
    uses: &HashMap<String, i64>,
    pool: &SqlitePool,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    for (id, last_used_at) in uses {
        sqlx::query(
            "UPDATE applications SET last_used_at = MAX(COALESCE(last_used_at, 0), ?) WHERE id = ?",
        )
        .bind(last_used_at)
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await
}
