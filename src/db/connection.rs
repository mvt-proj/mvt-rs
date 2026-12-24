use crate::error::{AppError, AppResult};
use sqlx::ConnectOptions;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Debug)]
pub struct DbRegistry {
    pools: HashMap<String, PgPool>,
}
impl DbRegistry {
    pub async fn new(
        pools: &std::collections::HashMap<String, String>,
        min_connections: u32,
        max_connections: u32,
    ) -> AppResult<Self> {
        let mut db_pools = std::collections::HashMap::new();

        // 1. Load from Settings (YAML/Config)
        for (name, conn_str) in pools {
            let pool = make_db_pool(conn_str, min_connections, max_connections).await?;
            db_pools.insert(name.clone(), pool);
        }

        if db_pools.is_empty() {
            return Err(AppError::DatabaseError(
                "No database connections configured.".to_string(),
            ));
        }

        Ok(Self { pools: db_pools })
    }

    /// Without databases, for tests that never reach PostgreSQL.
    #[cfg(test)]
    pub fn empty() -> Self {
        Self {
            pools: HashMap::new(),
        }
    }

    pub fn get_pool(&self, name: &str) -> Option<&PgPool> {
        self.pools.get(name)
    }

    pub fn get_default_pool(&self) -> AppResult<&PgPool> {
        self.pools.get("default").ok_or_else(|| {
            AppError::ConfigurationError(
                "No 'default' database pool configured. Add a 'default' entry under postgres_databases.".to_string(),
            )
        })
    }

    pub fn list_databases(&self) -> Vec<(String, String)> {
        let mut keys: Vec<(String, String)> = self
            .pools
            .keys()
            .map(|s| {
                let label = {
                    let mut c = s.chars();
                    match c.next() {
                        None => String::new(),
                        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    }
                };
                (s.clone(), label)
            })
            .collect();
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        keys
    }
}

pub async fn make_db_pool(
    db_conn: &str,
    min_connections: u32,
    max_connections: u32,
) -> AppResult<PgPool> {
    let mut opts: PgConnectOptions = db_conn.parse()?;

    opts = opts
        .log_statements(tracing::log::LevelFilter::Off)
        .log_slow_statements(tracing::log::LevelFilter::Warn, Duration::from_secs(3));

    let pool = PgPoolOptions::new()
        .min_connections(min_connections)
        .max_connections(max_connections)
        .connect_with(opts)
        .await?;

    Ok(pool)
}
