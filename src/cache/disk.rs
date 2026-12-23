use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use crate::{
    Catalog,
    error::{AppError, AppResult},
};
use bytes::Bytes;
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// `DiskCache` is only used in `standalone` mode (any clustering mode requires
/// Redis instead), so a single process always owns a given `cache_dir` — an
/// in-memory version cache is safe here without cross-instance invalidation.
#[derive(Debug, Clone)]
pub struct DiskCache {
    pub cache_dir: PathBuf,
    version_cache: Arc<RwLock<HashMap<String, u64>>>,
}

impl DiskCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        DiskCache {
            cache_dir,
            version_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn delete_cache_dir(&self, catalog: Catalog) {
        for layer in catalog.layers.iter() {
            if layer.delete_cache_on_start.unwrap_or(false) {
                let key = format!("{}_{}", layer.category.name, layer.name);
                self.delete_layer_cache(&key).await;
            }
        }
    }

    pub async fn delete_layer_cache(&self, layer_name: &String) {
        let dir_path = Path::new(&self.cache_dir).join(layer_name);

        match tokio::fs::remove_dir_all(&dir_path).await {
            Ok(()) => tracing::info!("Cache directory {:?} deleted", &dir_path),
            // Nothing cached yet.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => tracing::warn!(
                "Failed to delete the cache directory {:?}: {}",
                &dir_path,
                err
            ),
        }
    }

    pub async fn get_cache(&self, tilepath: PathBuf, max_cache_age: u64) -> AppResult<Bytes> {
        if let Ok(metadata) = fs::metadata(&tilepath).await {
            let cache_modified = match metadata.modified() {
                Ok(modified_time) => modified_time,
                Err(_) => SystemTime::UNIX_EPOCH,
            };
            let cache_age = cache_modified
                .elapsed()
                .unwrap_or_else(|_| Duration::from_secs(0));

            let max_cache_age = Duration::from_secs(max_cache_age);
            if cache_age <= max_cache_age || max_cache_age == Duration::from_secs(0) {
                let mut tile = Vec::new();
                let mut file = File::open(&tilepath).await?;
                file.read_to_end(&mut tile).await?;
                return Ok(tile.into());
            }
            // Expired: treated as a miss without deleting the file here — a
            // per-request delete would block the response on disk I/O. The
            // file is either overwritten once the tile is regenerated and
            // re-cached, or reclaimed later by the periodic disk-cache
            // janitor (see `cleanup_expired`).
        }

        Err(AppError::CacheNotFound(
            "Tile not found in cache or expired".to_string(),
        ))
    }

    pub async fn write_tile_to_file(&self, tilepath: &PathBuf, tile: &[u8]) -> AppResult<()> {
        if let Some(parent) = tilepath.parent()
            && fs::metadata(parent).await.is_err()
        {
            fs::create_dir_all(parent).await?;
        }

        // Written aside and renamed, so a full disk or a concurrent reader
        // never sees half a tile.
        let temp_path = tilepath.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let written = async {
            let mut file = File::create(&temp_path).await?;
            file.write_all(tile).await?;
            file.flush().await?;
            drop(file);
            fs::rename(&temp_path, tilepath).await
        }
        .await;
        if written.is_err() {
            let _ = fs::remove_file(&temp_path).await;
        }

        Ok(written?)
    }

    /// Returns the current version counter for a layer, served from an
    /// in-memory cache after the first read so a version lookup (done on
    /// every tile request for its ETag) doesn't hit disk each time.
    /// Persisted at `{cache_dir}/.versions/{layer_name}` — outside the tile
    /// directory so it survives tile cache deletion.
    pub async fn get_layer_version(&self, layer_name: &str) -> u64 {
        let cached = self.version_cache.read().unwrap().get(layer_name).copied();
        if let Some(v) = cached {
            return v;
        }

        let path = self.cache_dir.join(".versions").join(layer_name);
        let version = match fs::read_to_string(&path).await {
            Ok(s) => s.trim().parse().unwrap_or(0),
            Err(_) => 0,
        };
        self.version_cache
            .write()
            .unwrap()
            .insert(layer_name.to_string(), version);
        version
    }

    /// Increments the version counter for a layer. Updates the in-memory
    /// cache only after the write to disk succeeds, so a failed write never
    /// leaves memory and disk disagreeing about the current version.
    pub async fn increment_layer_version(&self, layer_name: &str) {
        let dir = self.cache_dir.join(".versions");
        if fs::metadata(&dir).await.is_err()
            && let Err(e) = fs::create_dir_all(&dir).await
        {
            tracing::warn!("Failed to create versions dir: {e}");
            return;
        }

        let new_version = self.get_layer_version(layer_name).await + 1;
        let path = dir.join(layer_name);
        if let Err(e) = fs::write(&path, new_version.to_string()).await {
            tracing::warn!("Failed to write version for layer {layer_name}: {e}");
            return;
        }
        self.version_cache
            .write()
            .unwrap()
            .insert(layer_name.to_string(), new_version);
    }

    /// Removes cached tiles older than each layer's `max_cache_age`. Layers with
    /// `max_cache_age == 0` never expire and are skipped. Meant to run
    /// periodically in the background so expired tiles that `get_cache` leaves
    /// in place don't accumulate indefinitely.
    pub async fn cleanup_expired(&self, catalog: &Catalog) {
        for layer in &catalog.layers {
            let max_cache_age = layer.max_cache_age.unwrap_or(0);
            if max_cache_age == 0 {
                continue;
            }
            let layer_dir = self
                .cache_dir
                .join(format!("{}_{}", layer.category.name, layer.name));
            remove_expired_in_dir(&layer_dir, Duration::from_secs(max_cache_age)).await;
        }
    }
}

/// Recursively removes files under `dir` whose modification time is older
/// than `max_cache_age`. Missing directories and unreadable entries are
/// skipped silently — this runs on a best-effort background schedule.
fn remove_expired_in_dir<'a>(
    dir: &'a Path,
    max_cache_age: Duration,
) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
        let mut entries = match fs::read_dir(dir).await {
            Ok(entries) => entries,
            Err(_) => return,
        };

        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let Ok(file_type) = entry.file_type().await else {
                continue;
            };

            if file_type.is_dir() {
                remove_expired_in_dir(&path, max_cache_age).await;
                continue;
            }

            let Ok(metadata) = entry.metadata().await else {
                continue;
            };
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if modified.elapsed().unwrap_or(Duration::ZERO) > max_cache_age
                && let Err(e) = fs::remove_file(&path).await
            {
                tracing::warn!("cache janitor: failed to remove {:?}: {e}", path);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{catalog::Layer, category::Category};

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "mvt-rs-disk-cache-test-{name}-{}",
            std::process::id()
        ))
    }

    fn make_layer(category: &str, name: &str, max_cache_age: Option<u64>) -> Layer {
        Layer {
            id: "id".into(),
            category: Category {
                id: "cat-id".into(),
                name: category.into(),
                description: String::new(),
            },
            geometry: "points".into(),
            name: name.into(),
            alias: name.into(),
            description: String::new(),
            database_id: "default".into(),
            schema: "public".into(),
            table_name: "t".into(),
            fields: vec![],
            filter: None,
            srid: None,
            geom: None,
            label_layer: false,
            sql_mode: None,
            buffer: None,
            extent: None,
            zmin: None,
            zmax: None,
            zoom_full_detail: None,
            zoom_simplify: None,
            simplify_tolerance: None,
            point_clustering: false,
            point_cluster_radius: None,
            point_cluster_min_points: None,
            point_cluster_max_zoom: None,
            buffer_do_not_simplify: None,
            extent_do_not_simplify: None,
            clip_geom: None,
            delete_cache_on_start: None,
            max_cache_age,
            max_records: None,
            published: true,
            url: None,
            groups: None,
        }
    }

    // A full disk fails halfway through; a truncated tile left behind would
    // be served as a cache hit from then on.
    #[tokio::test]
    async fn a_tile_is_replaced_whole_and_a_failed_write_leaves_nothing_behind() {
        let dir = temp_dir("atomic-write");
        let cache = DiskCache::new(dir.clone());
        let tilepath = dir.join("0.pbf");
        cache.write_tile_to_file(&tilepath, b"old").await.unwrap();
        let reader = std::fs::File::open(&tilepath).unwrap();

        cache.write_tile_to_file(&tilepath, b"new").await.unwrap();
        // Whoever was already reading keeps the complete old tile.
        assert_eq!(std::io::read_to_string(reader).unwrap(), "old");
        assert_eq!(std::fs::read(&tilepath).unwrap(), b"new");

        // A directory in the way makes the final step fail.
        let blocked = dir.join("1.pbf");
        std::fs::create_dir_all(blocked.join("x")).unwrap();
        assert!(cache.write_tile_to_file(&blocked, b"new").await.is_err());
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["0.pbf", "1.pbf"]);

        fs::remove_dir_all(&dir).await.ok();
    }

    #[tokio::test]
    async fn startup_clears_flagged_layers_and_renews_their_etag() {
        let dir = temp_dir("delete-on-start");
        let cache = DiskCache::new(dir.clone());
        for layer in ["cat_flagged", "cat_kept"] {
            let tile = dir.join(layer).join("0").join("0").join("0.pbf");
            cache.write_tile_to_file(&tile, b"tile").await.unwrap();
        }
        let mut flagged = make_layer("cat", "flagged", None);
        flagged.delete_cache_on_start = Some(true);
        let catalog = Catalog {
            layers: vec![flagged, make_layer("cat", "kept", None)],
        };

        let wrapper = crate::cache::cachewrapper::CacheWrapper::initialize_cache(
            None,
            dir.clone(),
            catalog,
            false,
        )
        .await
        .unwrap();

        assert!(!dir.join("cat_flagged").exists());
        assert!(dir.join("cat_kept").exists());
        // Otherwise browsers keep getting 304 for the tiles just deleted.
        assert_eq!(wrapper.get_layer_version("cat_flagged").await, 1);
        assert_eq!(wrapper.get_layer_version("cat_kept").await, 0);

        fs::remove_dir_all(&dir).await.ok();
    }

    #[tokio::test]
    async fn get_cache_expired_returns_miss_without_deleting_file() {
        let dir = temp_dir("expired-no-delete");
        let cache = DiskCache::new(dir.clone());
        let tilepath = dir.join("tile.pbf");
        cache.write_tile_to_file(&tilepath, b"stale").await.unwrap();

        tokio::time::sleep(Duration::from_millis(1100)).await;

        let result = cache.get_cache(tilepath.clone(), 1).await;
        assert!(result.is_err());
        assert!(
            tilepath.exists(),
            "expired file must be left in place for the janitor to clean up"
        );

        fs::remove_dir_all(&dir).await.ok();
    }

    #[tokio::test]
    async fn cleanup_expired_removes_only_stale_files_past_layer_ttl() {
        let dir = temp_dir("cleanup-expired");
        let cache = DiskCache::new(dir.clone());

        let stale_path = dir.join("cat_old").join("0").join("0").join("0.pbf");
        let fresh_path = dir.join("cat_new").join("0").join("0").join("0.pbf");
        let forever_path = dir.join("cat_forever").join("0").join("0").join("0.pbf");

        cache
            .write_tile_to_file(&stale_path, b"tile")
            .await
            .unwrap();
        cache
            .write_tile_to_file(&fresh_path, b"tile")
            .await
            .unwrap();
        cache
            .write_tile_to_file(&forever_path, b"tile")
            .await
            .unwrap();

        tokio::time::sleep(Duration::from_millis(1100)).await;

        let catalog = Catalog {
            layers: vec![
                make_layer("cat", "old", Some(1)),
                make_layer("cat", "new", Some(3600)),
                make_layer("cat", "forever", Some(0)),
            ],
        };

        cache.cleanup_expired(&catalog).await;

        assert!(
            !stale_path.exists(),
            "stale tile past its layer TTL should be removed"
        );
        assert!(
            fresh_path.exists(),
            "fresh tile within its layer TTL must survive"
        );
        assert!(
            forever_path.exists(),
            "max_cache_age = 0 means never expire, must survive"
        );

        fs::remove_dir_all(&dir).await.ok();
    }

    #[tokio::test]
    async fn cleanup_expired_ignores_layers_with_no_cache_dir_yet() {
        let dir = temp_dir("cleanup-missing-dir");
        let cache = DiskCache::new(dir.clone());
        let catalog = Catalog {
            layers: vec![make_layer("cat", "nonexistent", Some(60))],
        };

        cache.cleanup_expired(&catalog).await;
    }

    #[tokio::test]
    async fn get_layer_version_serves_from_memory_after_first_read() {
        let dir = temp_dir("version-cache");
        let cache = DiskCache::new(dir.clone());

        cache.increment_layer_version("layer1").await;
        assert_eq!(cache.get_layer_version("layer1").await, 1);

        // Corrupt the on-disk file directly. If get_layer_version still read
        // from disk, this would surface as 0 (parse falls back on error)
        // instead of the cached value.
        let version_path = dir.join(".versions").join("layer1");
        fs::write(&version_path, "not-a-number").await.unwrap();

        assert_eq!(
            cache.get_layer_version("layer1").await,
            1,
            "cached version must be served without re-reading the file"
        );

        fs::remove_dir_all(&dir).await.ok();
    }

    #[tokio::test]
    async fn increment_layer_version_updates_cache_immediately() {
        let dir = temp_dir("version-increment");
        let cache = DiskCache::new(dir.clone());

        assert_eq!(cache.get_layer_version("layer2").await, 0);
        cache.increment_layer_version("layer2").await;
        assert_eq!(cache.get_layer_version("layer2").await, 1);
        cache.increment_layer_version("layer2").await;
        assert_eq!(cache.get_layer_version("layer2").await, 2);

        fs::remove_dir_all(&dir).await.ok();
    }
}
