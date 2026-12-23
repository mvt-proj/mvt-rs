use clap::Parser;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Parser, Debug)]
#[command(author, version, about)]
pub struct CliArgs {
    #[arg(short, long)]
    pub config: Option<String>,
    #[arg(long)]
    pub host: Option<String>,
    #[arg(long)]
    pub port: Option<u16>,
    #[arg(long)]
    pub no_cache: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct ServerConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Public base URL used in absolute URLs (TileJSON `tiles` array),
    /// e.g. "https://tiles.example.com". When unset, the URL is derived
    /// from the request (X-Forwarded-Proto / X-Forwarded-Host / Host).
    pub public_url: Option<String>,
    /// Compress responses in the server itself. Off by default: normally the
    /// reverse proxy in front does it.
    #[serde(default)]
    pub compression: bool,
}

fn default_host() -> String {
    "0.0.0.0".to_string()
}
fn default_port() -> u16 {
    5887
}

#[derive(Debug, Deserialize, Default)]
pub struct ClusterConfig {
    #[serde(default = "default_cluster_mode")]
    pub mode: String,
    #[serde(default = "default_config_watch_interval")]
    pub config_watch_interval_secs: u64,
    /// Extra seconds added to `config_watch_interval_secs` before the owner
    /// invalidates the shared cache after a layer edit, giving every peer time
    /// to reload the new config first so a lagging instance cannot repopulate
    /// the cache with a stale tile. See cluster cache-invalidation timing.
    #[serde(default = "default_cache_invalidation_extra_delay")]
    pub cache_invalidation_extra_delay_secs: u64,
    pub owner_url: Option<String>,
    pub shared_secret: Option<String>,
}

fn default_cluster_mode() -> String {
    "standalone".to_string()
}
fn default_config_watch_interval() -> u64 {
    10
}
fn default_cache_invalidation_extra_delay() -> u64 {
    5
}

#[derive(Debug, Deserialize, Default)]
pub struct DatabaseConfig {
    #[serde(default = "default_sqlite")]
    pub sqlite_path: String,
    pub redis_url: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct PostgresDatabasesConfig {
    #[serde(default = "default_pool_min")]
    pub pool_min: u32,
    #[serde(default = "default_pool_max")]
    pub pool_max: u32,
    #[serde(default = "default_max_distinct_values")]
    pub max_distinct_values: u32,
    /// Seconds a tile query may run before Postgres cancels it; 0 = no limit.
    #[serde(default = "default_tile_timeout")]
    pub tile_timeout_secs: u64,
    #[serde(flatten)]
    pub connections: HashMap<String, String>,
}

fn default_sqlite() -> String {
    "mvtrs.db".to_string()
}
fn default_pool_min() -> u32 {
    5
}
fn default_pool_max() -> u32 {
    20
}
fn default_tile_timeout() -> u64 {
    30
}
fn default_max_distinct_values() -> u32 {
    100
}

fn default_session_duration() -> u64 {
    20
}

#[derive(Debug, Deserialize, Default)]
pub struct SecurityConfig {
    #[serde(default)]
    pub jwt_secret: String,
    #[serde(default)]
    pub session_secret: String,
    #[serde(default = "default_session_duration")]
    pub session_duration_minutes: u64,
}

#[derive(Debug, Deserialize, Default)]
pub struct PathConfig {
    #[serde(default = "default_config_path")]
    pub config: String,
    #[serde(default = "default_cache_path")]
    pub cache: String,
    #[serde(default = "default_assets_path")]
    pub assets: String,
    #[serde(default = "default_plugins_path")]
    pub plugins: String,
}

fn default_config_path() -> String {
    "config".to_string()
}
fn default_cache_path() -> String {
    "cache".to_string()
}
fn default_assets_path() -> String {
    "map_assets".to_string()
}
fn default_plugins_path() -> String {
    "plugins".to_string()
}

#[derive(Debug, Deserialize, Default)]
pub struct Settings {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub database: DatabaseConfig,
    #[serde(default)]
    pub postgres_databases: PostgresDatabasesConfig,
    #[serde(default)]
    pub security: SecurityConfig,
    #[serde(default)]
    pub paths: PathConfig,
    #[serde(default)]
    pub cluster: ClusterConfig,
    #[serde(skip)]
    pub no_cache: bool,
}

impl Settings {
    pub fn new() -> Result<Self, config::ConfigError> {
        let args = CliArgs::parse();
        let no_cache = args.no_cache;
        let config_path = args
            .config
            .unwrap_or_else(|| "config/config.yaml".to_string());

        let mut builder = config::Config::builder()
            .set_default("server.host", "0.0.0.0")?
            .set_default("server.port", 5887)?
            .set_default("database.sqlite_path", "mvtrs.db")?
            .set_default("postgres_databases.pool_min", 5)?
            .set_default("postgres_databases.pool_max", 20)?
            .set_default("postgres_databases.max_distinct_values", 100)?
            .set_default("postgres_databases.tile_timeout_secs", 30)?
            .set_default("paths.config", "config")?
            .set_default("paths.cache", "cache")?
            .set_default("paths.assets", "map_assets")?
            .set_default("paths.plugins", "plugins")?
            .set_default("cluster.mode", "standalone")?
            .set_default("cluster.config_watch_interval_secs", 10)?
            .set_default("cluster.cache_invalidation_extra_delay_secs", 5)?
            .add_source(config::File::new(&config_path, config::FileFormat::Yaml).required(false))
            .add_source(
                config::Environment::with_prefix("MVT")
                    .prefix_separator("_")
                    .separator("__")
                    .try_parsing(true),
            );

        // CLI overrides — máxima prioridad
        if let Some(host) = args.host {
            builder = builder.set_override("server.host", host)?;
        }
        if let Some(port) = args.port {
            builder = builder.set_override("server.port", port)?;
        }

        let s = builder.build().map_err(|e| {
            tracing::error!("Error loading configuration: {}", e);
            e
        })?;

        let mut settings: Settings = s.try_deserialize().map_err(|e| {
            tracing::error!("Error deserializing configuration: {}", e);
            e
        })?;
        settings.no_cache = no_cache;

        tracing::debug!("Loaded settings: {:?}", settings);

        Ok(settings)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.postgres_databases.connections.contains_key("default") {
            return Err(
                "Configuration error: 'postgres_databases' must contain a 'default' entry. \
                Add it to config.yaml under 'postgres_databases.default' or set \
                MVT_POSTGRES_DATABASES__DEFAULT env var."
                    .to_string(),
            );
        }

        if self.security.jwt_secret.len() < 32 {
            return Err(format!(
                "Configuration error: 'security.jwt_secret' must be at least 32 characters \
                (current: {}). Set it in config.yaml or via MVT_SECURITY__JWT_SECRET.",
                self.security.jwt_secret.len()
            ));
        }

        if self.server.port == 0 {
            return Err(
                "Configuration error: 'server.port' must be between 1 and 65535.".to_string(),
            );
        }

        if self
            .database
            .redis_url
            .as_deref()
            .is_some_and(|url| url.is_empty())
        {
            return Err(
                "Configuration error: 'database.redis_url' is set but empty. \
                Either provide a valid Redis URL or remove the key entirely."
                    .to_string(),
            );
        }

        match self.cluster.mode.as_str() {
            "standalone" | "shared" => {}
            "owner" => {
                if self
                    .cluster
                    .shared_secret
                    .as_deref()
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err("Configuration error: cluster.mode = owner requires \
                        cluster.shared_secret"
                        .to_string());
                }
            }
            "client" => {
                if self.cluster.owner_url.as_deref().unwrap_or("").is_empty() {
                    return Err("Configuration error: cluster.mode = client requires \
                        cluster.owner_url"
                        .to_string());
                }
                if self
                    .cluster
                    .shared_secret
                    .as_deref()
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err("Configuration error: cluster.mode = client requires \
                        cluster.shared_secret"
                        .to_string());
                }
            }
            other => {
                return Err(format!(
                    "Configuration error: invalid cluster.mode '{other}' \
                     (expected standalone | shared | owner | client)"
                ));
            }
        }

        // Every clustered instance must share one Redis cache. With a per-host
        // disk cache, a config change on one node cannot invalidate the cached
        // tiles of the others, so peers keep serving stale tiles forever.
        if self.cluster.mode != "standalone"
            && self.database.redis_url.as_deref().unwrap_or("").is_empty()
        {
            return Err(format!(
                "Configuration error: cluster.mode = {} requires a shared Redis cache \
                 (set database.redis_url)",
                self.cluster.mode
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_settings() -> Settings {
        let mut connections = std::collections::HashMap::new();
        connections.insert(
            "default".to_string(),
            "postgres://user:pass@localhost/db".to_string(),
        );
        Settings {
            server: ServerConfig {
                host: "0.0.0.0".to_string(),
                port: 5887,
                public_url: None,
                compression: false,
            },
            database: DatabaseConfig {
                sqlite_path: "mvtrs.db".to_string(),
                redis_url: None,
            },
            postgres_databases: PostgresDatabasesConfig {
                pool_min: 2,
                pool_max: 5,
                max_distinct_values: 100,
                tile_timeout_secs: 30,
                connections,
            },
            security: SecurityConfig {
                jwt_secret: "a-secret-that-is-at-least-32-chars-long-here".to_string(),
                session_secret: "a-session-secret-at-least-32-chars-long-here".to_string(),
                session_duration_minutes: 20,
            },
            paths: PathConfig {
                config: "config".to_string(),
                cache: "cache".to_string(),
                assets: "map_assets".to_string(),
                plugins: "plugins".to_string(),
            },
            cluster: ClusterConfig {
                mode: "standalone".to_string(),
                config_watch_interval_secs: 10,
                cache_invalidation_extra_delay_secs: 5,
                owner_url: None,
                shared_secret: None,
            },
            no_cache: false,
        }
    }

    #[test]
    fn valid_settings_passes() {
        assert!(valid_settings().validate().is_ok());
    }

    #[test]
    fn public_url_defaults_to_none() {
        let s = valid_settings();
        assert!(s.server.public_url.is_none());
        assert!(s.validate().is_ok());
    }

    #[test]
    fn missing_default_db_fails() {
        let mut s = valid_settings();
        s.postgres_databases.connections.clear();
        let err = s.validate().unwrap_err();
        assert!(err.contains("default"));
    }

    #[test]
    fn short_jwt_secret_fails() {
        let mut s = valid_settings();
        s.security.jwt_secret = "short".to_string();
        let err = s.validate().unwrap_err();
        assert!(err.contains("jwt_secret"));
    }

    #[test]
    fn zero_port_fails() {
        let mut s = valid_settings();
        s.server.port = 0;
        assert!(s.validate().is_err());
    }

    #[test]
    fn empty_redis_url_fails() {
        let mut s = valid_settings();
        s.database.redis_url = Some("".to_string());
        let err = s.validate().unwrap_err();
        assert!(err.contains("redis_url"));
    }

    #[test]
    fn cluster_mode_default_is_standalone() {
        assert_eq!(default_cluster_mode(), "standalone");
    }

    #[test]
    fn config_watch_interval_default_is_ten() {
        assert_eq!(default_config_watch_interval(), 10);
    }

    #[test]
    fn invalid_cluster_mode_fails() {
        let mut s = valid_settings();
        s.cluster.mode = "bogus".to_string();
        assert!(s.validate().is_err());
    }

    #[test]
    fn client_requires_owner_url_and_secret() {
        let mut s = valid_settings();
        s.database.redis_url = Some("redis://localhost:6379".to_string());
        s.cluster.mode = "client".to_string();
        assert!(s.validate().is_err());
        s.cluster.owner_url = Some("https://owner:5887".to_string());
        // owner_url set but shared_secret still missing → should fail
        assert!(s.validate().is_err());
        s.cluster.shared_secret = Some("a-cluster-secret-value".to_string());
        assert!(s.validate().is_ok());
    }

    #[test]
    fn owner_requires_secret() {
        let mut s = valid_settings();
        s.database.redis_url = Some("redis://localhost:6379".to_string());
        s.cluster.mode = "owner".to_string();
        assert!(s.validate().is_err());
        s.cluster.shared_secret = Some("a-cluster-secret-value".to_string());
        assert!(s.validate().is_ok());
    }

    #[test]
    fn cache_invalidation_extra_delay_default_is_five() {
        assert_eq!(default_cache_invalidation_extra_delay(), 5);
    }

    #[test]
    fn cluster_requires_redis() {
        // owner/client/shared all need a shared Redis cache; without redis_url
        // validation must fail even when the mode-specific fields are present.
        for mode in ["owner", "client", "shared"] {
            let mut s = valid_settings();
            s.cluster.mode = mode.to_string();
            s.cluster.owner_url = Some("https://owner:5887".to_string());
            s.cluster.shared_secret = Some("a-cluster-secret-value".to_string());
            let err = s.validate().unwrap_err();
            assert!(
                err.contains("Redis"),
                "mode {mode} should require Redis: {err}"
            );
        }
    }

    #[test]
    fn standalone_does_not_require_redis() {
        let s = valid_settings();
        assert_eq!(s.cluster.mode, "standalone");
        assert!(s.validate().is_ok());
    }

    #[test]
    fn no_cache_flag_defaults_to_false() {
        let args = CliArgs::parse_from(["mvt-rs"]);
        assert!(!args.no_cache);
    }

    #[test]
    fn no_cache_flag_parses_true() {
        let args = CliArgs::parse_from(["mvt-rs", "--no-cache"]);
        assert!(args.no_cache);
    }

    #[test]
    fn default_max_distinct_values_is_100() {
        assert_eq!(default_max_distinct_values(), 100);
    }

    #[test]
    fn response_compression_is_off_unless_configured() {
        let parse = |yaml: &str| {
            config::Config::builder()
                .add_source(config::File::from_str(yaml, config::FileFormat::Yaml))
                .build()
                .unwrap()
                .try_deserialize::<Settings>()
                .unwrap()
                .server
                .compression
        };
        assert!(!parse("server: {port: 5887}"));
        assert!(parse("server: {compression: true}"));
    }

    #[test]
    fn tile_timeout_defaults_to_30_seconds_and_is_not_taken_for_a_database() {
        let parse = |yaml: &str| {
            config::Config::builder()
                .add_source(config::File::from_str(yaml, config::FileFormat::Yaml))
                .build()
                .unwrap()
                .try_deserialize::<Settings>()
                .unwrap()
                .postgres_databases
        };
        let default = parse("postgres_databases: {default: 'postgres://h/db'}");
        assert_eq!(default.tile_timeout_secs, 30);
        let custom =
            parse("postgres_databases: {default: 'postgres://h/db', tile_timeout_secs: 5}");
        assert_eq!(custom.tile_timeout_secs, 5);
        assert_eq!(custom.connections.len(), 1);
    }
}
