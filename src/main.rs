use config::{categories::get_categories as get_cf_categories, settings::Settings};
use mimalloc::MiMalloc;
use salvo::prelude::*;
use salvo::server::ServerHandle;
use sqlx::SqlitePool;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::signal;
use tokio::sync::{OnceCell, RwLock};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

mod api;
mod auth;
mod cache;
mod cluster;
mod config;
mod db;
mod error;
mod filters;
mod html;
mod i18n;
#[cfg(test)]
mod layer_saving_tests;
mod models;
mod monitor;
mod plugins;
mod routes;
mod services;

use crate::db::connection::DbRegistry;
use crate::error::AppResult;
use auth::Auth;
use cache::cachewrapper::CacheWrapper;
use models::{catalog::Catalog, category::Category, styles::Style};
use monitor::start_system_monitor;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static DB_REGISTRY: OnceLock<DbRegistry> = OnceLock::new();
#[inline]
pub fn get_db_registry() -> &'static DbRegistry {
    DB_REGISTRY.get().unwrap()
}

static SQLITE_CONF: OnceLock<SqlitePool> = OnceLock::new();
#[inline]
pub fn get_cf_pool() -> &'static SqlitePool {
    SQLITE_CONF.get().unwrap()
}

static SQLITE_PATH: OnceLock<String> = OnceLock::new();
#[inline]
pub fn get_sqlite_path() -> &'static str {
    SQLITE_PATH.get().map(|s| s.as_str()).unwrap_or("")
}

static MAP_ASSETS_DIR: OnceLock<String> = OnceLock::new();
#[inline]
pub fn get_map_assets() -> &'static String {
    MAP_ASSETS_DIR.get().unwrap()
}

static JWT_SECRET: OnceLock<String> = OnceLock::new();
#[inline]
pub fn get_jwt_secret() -> &'static String {
    JWT_SECRET.get().unwrap()
}

static CLUSTER_SECRET: OnceLock<String> = OnceLock::new();
#[inline]
pub fn get_cluster_secret() -> &'static str {
    CLUSTER_SECRET.get().map(|s| s.as_str()).unwrap_or("")
}

static CLUSTER_OWNER: OnceLock<bool> = OnceLock::new();
/// Whether other instances (`client`) take their configuration from this one.
#[inline]
pub fn is_cluster_owner() -> bool {
    CLUSTER_OWNER.get().copied().unwrap_or(false)
}

static CONFIG_DIR: OnceLock<String> = OnceLock::new();
#[inline]
pub fn get_config_dir() -> &'static str {
    CONFIG_DIR.get().map(|s| s.as_str()).unwrap_or("")
}

static PUBLIC_URL: OnceLock<Option<String>> = OnceLock::new();
#[inline]
pub fn get_public_url() -> Option<&'static str> {
    PUBLIC_URL.get().and_then(|url| url.as_deref())
}

static MAX_DISTINCT_VALUES: OnceLock<u32> = OnceLock::new();
#[inline]
pub fn get_max_distinct_values() -> u32 {
    MAX_DISTINCT_VALUES.get().copied().unwrap_or(100)
}

static TILE_TIMEOUT_SECS: OnceLock<u64> = OnceLock::new();
#[inline]
pub fn get_tile_timeout_secs() -> u64 {
    TILE_TIMEOUT_SECS.get().copied().unwrap_or(30)
}

/// Delay applied before invalidating the shared cache after a layer edit.
/// `Some` in clustered owner/shared modes (so peers reload the new config
/// before the cache is cleared); `None` means invalidate immediately.
static CACHE_INVALIDATION_DELAY: OnceLock<Option<Duration>> = OnceLock::new();
#[inline]
pub fn get_cache_invalidation_delay() -> Option<Duration> {
    CACHE_INVALIDATION_DELAY.get().copied().flatten()
}

static CACHE_WRAPPER: OnceLock<CacheWrapper> = OnceLock::new();
#[inline]
pub fn get_cache_wrapper() -> &'static CacheWrapper {
    CACHE_WRAPPER.get().unwrap()
}

static PLUGIN_REGISTRY: OnceLock<plugins::LuaPluginRegistry> = OnceLock::new();
#[inline]
pub fn get_plugin_registry() -> &'static plugins::LuaPluginRegistry {
    PLUGIN_REGISTRY.get().unwrap()
}

static CATALOG: OnceCell<RwLock<Catalog>> = OnceCell::const_new();
#[inline]
pub async fn get_catalog() -> &'static RwLock<Catalog> {
    CATALOG.get().unwrap()
}

static CATEGORIES: OnceCell<RwLock<Vec<Category>>> = OnceCell::const_new();
#[inline]
pub async fn get_categories() -> &'static RwLock<Vec<Category>> {
    CATEGORIES.get().unwrap()
}

static AUTH: OnceCell<RwLock<Auth>> = OnceCell::const_new();
#[inline]
pub async fn get_auth() -> &'static RwLock<Auth> {
    AUTH.get().unwrap()
}

static STYLES: OnceCell<RwLock<Vec<Style>>> = OnceCell::const_new();
#[inline]
pub async fn get_styles_cache() -> &'static RwLock<Vec<Style>> {
    STYLES.get().unwrap()
}

pub async fn reload_styles_cache() -> AppResult<()> {
    let styles = config::styles::get_styles(Some(get_cf_pool())).await?;
    *get_styles_cache().await.write().await = styles;
    Ok(())
}

/// Invalidates a layer's tile cache exactly like the manual "clear cache"
/// action: bumps the layer version (so ETags change and clients/QGIS
/// refetch) and removes stale tiles. In clustered owner/shared modes
/// (`get_cache_invalidation_delay()` returns `Some`), the clear is deferred
/// so peers have time to reload the already-bumped config before the
/// shared cache is wiped — otherwise a lagging peer could repopulate it
/// with a stale tile.
pub async fn invalidate_layer_tile_cache(layer_key: &str) -> AppResult<()> {
    let key = layer_key.to_string();
    match get_cache_invalidation_delay() {
        Some(delay) => {
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                if let Err(e) = get_cache_wrapper().delete_layer_cache(&key).await {
                    tracing::warn!("deferred cache invalidation failed for {key}: {e}");
                }
            });
        }
        None => {
            get_cache_wrapper().delete_layer_cache(&key).await?;
        }
    }
    Ok(())
}

async fn initialize_auth(config_dir: &str, pool: &SqlitePool) -> AppResult<Auth> {
    let auth = Auth::new(config_dir, pool).await?;
    Ok(auth)
}

async fn initialize_catalog(pool: &SqlitePool) -> AppResult<Catalog> {
    let catalog = Catalog::new(pool).await?;
    Ok(catalog)
}

async fn listen_shutdown_signal(handle: ServerHandle) {
    // Wait Shutdown Signal
    let ctrl_c = async {
        // Handle Ctrl+C signal
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        // Handle SIGTERM on Unix systems
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(windows)]
    let terminate = async {
        // Handle Ctrl+C on Windows (alternative implementation)
        signal::windows::ctrl_c()
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    // Wait for either signal to be received
    tokio::select! {
        _ = ctrl_c => println!("ctrl_c signal received"),
        _ = terminate => println!("terminate signal received"),
    };

    // Graceful Shutdown Server
    handle.stop_graceful(None);
}

#[tokio::main]
async fn main() -> AppResult<()> {
    // `jsonwebtoken` requires a process-level CryptoProvider before any
    // encode/decode call, auto-selected only if exactly one crypto feature
    // is compiled in. Our direct dependency (rust_crypto only) and salvo's
    // transitive one (aws_lc_rs only, different major version) currently
    // resolve as separate compiled crates, so each auto-selects fine on its
    // own — but that's an accident of the current version split, not a
    // guarantee. If a future dependency bump lets Cargo unify them into one
    // copy with both features again (this has already happened once), every
    // JWT encode/decode — including the very first login — panics with no
    // explicit provider selected. Install one for our copy defensively.
    let _ = jsonwebtoken::crypto::CryptoProvider::install_default(
        &jsonwebtoken::crypto::rust_crypto::DEFAULT_PROVIDER,
    );

    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mvt_server=info,warn".into()),
        )
        .init();

    tokio::spawn(async {
        start_system_monitor().await;
    });

    let settings =
        Settings::new().map_err(|e| crate::error::AppError::ConfigurationError(e.to_string()))?;

    // Strict validation
    if settings.security.session_secret.len() < 32 {
        tracing::error!(
            "CRITICAL: Session secret must be at least 32 bytes. Found: {}",
            settings.security.session_secret.len()
        );
        std::process::exit(1);
    }

    if let Err(e) = settings.validate() {
        tracing::error!("CRITICAL: {}", e);
        std::process::exit(1);
    }

    CONFIG_DIR.set(settings.paths.config.clone()).unwrap();
    PUBLIC_URL.set(settings.server.public_url.clone()).unwrap();
    CLUSTER_OWNER.set(settings.cluster.mode == "owner").unwrap();

    // In clustered owner/shared modes, defer cache invalidation so every peer
    // reloads the edited config (within its watch interval) before the shared
    // cache is cleared; otherwise a lagging peer could repopulate it with a
    // stale tile. Standalone/client clear immediately (client has no admin).
    let cache_invalidation_delay = match settings.cluster.mode.as_str() {
        "owner" | "shared" => Some(Duration::from_secs(
            settings.cluster.config_watch_interval_secs
                + settings.cluster.cache_invalidation_extra_delay_secs,
        )),
        _ => None,
    };
    CACHE_INVALIDATION_DELAY
        .set(cache_invalidation_delay)
        .unwrap();

    if settings.cluster.mode == "client" {
        let owner_url = settings
            .cluster
            .owner_url
            .clone()
            .expect("client requires owner_url");
        let secret = settings
            .cluster
            .shared_secret
            .clone()
            .expect("client requires shared_secret");
        CLUSTER_SECRET.set(secret.clone()).unwrap();

        let snapshot = cluster::bootstrap::bootstrap_from_owner(
            &owner_url,
            &secret,
            Duration::from_secs(settings.cluster.config_watch_interval_secs),
        )
        .await;

        // Initialize globals that do not depend on the config SQLite.
        let db_registry = DbRegistry::new(
            &settings.postgres_databases.connections,
            settings.postgres_databases.pool_min,
            settings.postgres_databases.pool_max,
        )
        .await?;
        let cache_wrapper = CacheWrapper::initialize_cache(
            settings.database.redis_url.clone(),
            settings.paths.cache.clone().into(),
            snapshot.catalog.clone(),
            settings.no_cache,
        )
        .await?;
        let plugin_registry = plugins::LuaPluginRegistry::new(&settings.paths.plugins);

        DB_REGISTRY.set(db_registry).unwrap();
        MAP_ASSETS_DIR.set(settings.paths.assets.clone()).unwrap();
        MAX_DISTINCT_VALUES
            .set(settings.postgres_databases.max_distinct_values)
            .unwrap();
        TILE_TIMEOUT_SECS
            .set(settings.postgres_databases.tile_timeout_secs)
            .unwrap();
        JWT_SECRET
            .set(settings.security.jwt_secret.clone())
            .unwrap();
        CACHE_WRAPPER.set(cache_wrapper).unwrap();
        PLUGIN_REGISTRY.set(plugin_registry).unwrap();

        // Initialize the four in-memory states from the snapshot.
        CATALOG.set(RwLock::new(snapshot.catalog.clone())).unwrap();
        CATEGORIES
            .set(RwLock::new(snapshot.categories.clone()))
            .unwrap();
        STYLES.set(RwLock::new(snapshot.styles.clone())).unwrap();
        {
            let mut auth = snapshot.auth.clone();
            auth.config_dir = settings.paths.config.clone();
            AUTH.set(RwLock::new(auth)).unwrap();
        }

        cluster::watcher::start_config_watcher(
            cluster::backend::SyncBackend::remote(owner_url, secret),
            Duration::from_secs(settings.cluster.config_watch_interval_secs),
            settings.paths.config.clone(),
        );
    } else {
        // Existing standalone/shared/owner init path.
        let config_path = Path::new(&settings.paths.config).join(&settings.database.sqlite_path);
        let db_conn = config_path.to_str().expect("Invalid configuration path");
        SQLITE_PATH.set(db_conn.to_string()).unwrap();
        let cf_pool = config::db::init_sqlite(db_conn).await?;

        let auth = initialize_auth(&settings.paths.config, &cf_pool).await?;
        let catalog = initialize_catalog(&cf_pool).await?;

        let db_registry = DbRegistry::new(
            &settings.postgres_databases.connections,
            settings.postgres_databases.pool_min,
            settings.postgres_databases.pool_max,
        )
        .await?;

        let categories = get_cf_categories(Some(&cf_pool)).await?;
        let styles = config::styles::get_styles(Some(&cf_pool)).await?;
        let cache_wrapper = CacheWrapper::initialize_cache(
            settings.database.redis_url.clone(),
            settings.paths.cache.clone().into(),
            catalog.clone(),
            settings.no_cache,
        )
        .await?;

        let plugin_registry = plugins::LuaPluginRegistry::new(&settings.paths.plugins);
        let plugins_enabled = config::plugins::get_plugins_enabled(Some(&cf_pool)).await?;
        plugin_registry.apply_enabled_state(plugins_enabled);

        DB_REGISTRY.set(db_registry).unwrap();
        SQLITE_CONF.set(cf_pool).unwrap();
        MAP_ASSETS_DIR.set(settings.paths.assets.clone()).unwrap();
        MAX_DISTINCT_VALUES
            .set(settings.postgres_databases.max_distinct_values)
            .unwrap();
        TILE_TIMEOUT_SECS
            .set(settings.postgres_databases.tile_timeout_secs)
            .unwrap();
        JWT_SECRET
            .set(settings.security.jwt_secret.clone())
            .unwrap();
        if let Some(secret) = settings.cluster.shared_secret.clone() {
            CLUSTER_SECRET.set(secret).unwrap();
        }
        CACHE_WRAPPER.set(cache_wrapper).unwrap();
        PLUGIN_REGISTRY.set(plugin_registry).unwrap();
        CATALOG.set(RwLock::new(catalog)).unwrap();
        CATEGORIES.set(RwLock::new(categories)).unwrap();
        AUTH.set(RwLock::new(auth)).unwrap();
        STYLES.set(RwLock::new(styles)).unwrap();

        if settings.cluster.mode == "shared" {
            cluster::watcher::start_config_watcher(
                cluster::backend::SyncBackend::Local {
                    pool: get_cf_pool(),
                },
                Duration::from_secs(settings.cluster.config_watch_interval_secs),
                settings.paths.config.clone(),
            );
        }
    }

    // A `client` instance has no config database to store them in.
    if let Some(pool) = SQLITE_CONF.get() {
        auth::last_use::start(pool);
    }

    // Periodically sweeps expired tiles off disk in the background so a
    // request never blocks on deleting stale files (see `DiskCache::get_cache`).
    // A no-op when the cache backend is Redis or disabled.
    tokio::spawn(async {
        let mut ticker = tokio::time::interval(Duration::from_secs(15 * 60));
        ticker.tick().await; // first tick fires immediately; skip it
        loop {
            ticker.tick().await;
            let catalog = get_catalog().await.read().await.clone();
            get_cache_wrapper()
                .cleanup_expired_disk_cache(&catalog)
                .await;
        }
    });

    let i18n_service = Arc::new(i18n::I18n::new());

    let acceptor = TcpListener::new(format!("{}:{}", settings.server.host, settings.server.port))
        .bind()
        .await;
    let server = Server::new(acceptor);
    let handle = server.handle();

    tokio::spawn(listen_shutdown_signal(handle));

    // Note: routes need to be updated to use Settings instead of AppConfig
    server
        .serve(routes::app_router(&settings, i18n_service))
        .await;

    if let Some(pool) = SQLITE_CONF.get()
        && let Err(e) = auth::last_use::flush(pool).await
    {
        tracing::warn!(error = %e, "Could not store the last use of the applications");
    }

    Ok(())
}
