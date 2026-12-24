//! When each application last used its token. Kept in memory and written about
//! once a minute, so that serving a tile never waits for SQLite.
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tracing::warn;

use crate::config::applications::store_last_uses;

const FLUSH_INTERVAL: Duration = Duration::from_secs(60);

static PENDING: LazyLock<LastUses> = LazyLock::new(LastUses::default);

/// Uses not written yet, in unix time by application id.
#[derive(Default)]
struct LastUses(Mutex<HashMap<String, i64>>);

impl LastUses {
    fn pending(&self) -> MutexGuard<'_, HashMap<String, i64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record(&self, id: &str, now: i64) {
        let mut pending = self.pending();
        match pending.get_mut(id) {
            Some(last) => *last = now.max(*last),
            None => {
                pending.insert(id.to_string(), now);
            }
        }
    }

    async fn flush(&self, pool: &SqlitePool) -> Result<(), sqlx::Error> {
        let uses = self.pending().clone();
        if uses.is_empty() {
            return Ok(());
        }
        store_last_uses(&uses, pool).await?;
        // Keep what was used again while writing.
        self.pending()
            .retain(|id, last| uses.get(id).is_none_or(|stored| *last > *stored));
        Ok(())
    }
}

pub fn record(id: &str, now: i64) {
    PENDING.record(id, now);
}

pub async fn flush(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    PENDING.flush(pool).await
}

/// Writes the pending uses every minute. A failure is retried the next time.
pub fn start(pool: &'static SqlitePool) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(FLUSH_INTERVAL).await;
            if let Err(e) = flush(pool).await {
                warn!(error = %e, "Could not store the last use of the applications");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Application;
    use crate::config::applications::{create_application, get_last_uses};
    use crate::config::system_settings::get_config_version;
    use crate::config::test_support::in_memory_pool;

    async fn pool_with_application() -> SqlitePool {
        let pool = in_memory_pool().await;
        let application = Application {
            id: "a".to_string(),
            name: "Viewer".to_string(),
            description: String::new(),
            token_hash: "hash".to_string(),
            token_hint: String::new(),
            groups: vec![],
            created_at: 0,
            expires_at: None,
        };
        create_application(&application, Some(&pool)).await.unwrap();
        pool
    }

    async fn stored(pool: &SqlitePool) -> Option<i64> {
        get_last_uses(Some(pool)).await.unwrap().get("a").copied()
    }

    #[tokio::test]
    async fn flush_stores_the_latest_use_without_bumping_the_version() {
        let pool = pool_with_application().await;
        let version = get_config_version(&pool).await.unwrap();
        assert_eq!(stored(&pool).await, None);

        let uses = LastUses::default();
        for time in [100, 300, 200] {
            uses.record("a", time);
        }
        uses.record("revoked", 100);
        uses.flush(&pool).await.unwrap();

        assert_eq!(stored(&pool).await, Some(300));
        assert!(uses.pending().is_empty());
        assert_eq!(get_config_version(&pool).await.unwrap(), version);
    }

    #[tokio::test]
    async fn the_latest_use_wins_between_instances() {
        let pool = pool_with_application().await;
        let (one, other) = (LastUses::default(), LastUses::default());
        one.record("a", 200);
        other.record("a", 100);
        one.flush(&pool).await.unwrap();
        other.flush(&pool).await.unwrap();
        assert_eq!(stored(&pool).await, Some(200));
    }

    #[tokio::test]
    async fn a_failed_flush_keeps_the_pending_uses() {
        let pool = pool_with_application().await;
        let uses = LastUses::default();
        uses.record("a", 100);
        pool.close().await;
        assert!(uses.flush(&pool).await.is_err());
        assert_eq!(uses.pending().get("a"), Some(&100));
    }
}
