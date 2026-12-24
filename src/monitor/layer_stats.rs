//! Time and size of the tiles generated from the database, per layer and
//! zoom, kept in memory since the server started (or the last reset).

use std::{
    collections::{BTreeMap, HashMap},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use time::OffsetDateTime;

/// A zoom is flagged when its slow tiles take longer than this...
const SLOW_LIMIT_MS: f64 = 1000.0;
/// ...or when one of its tiles is bigger than this, uncompressed.
const BIG_LIMIT_BYTES: usize = 500_000;

/// Each bucket ends 25% later than the previous one, from about 1 ms to about
/// 70 s. One ends exactly at `SLOW_LIMIT_MS`, so that limit is exact.
const BUCKET_GROWTH: f64 = 1.25;
const BUCKETS: usize = 51;
const SLOW_LIMIT_BUCKET: i32 = 31;

fn bucket_of(ms: f64) -> usize {
    let steps = (ms / SLOW_LIMIT_MS).ln() / BUCKET_GROWTH.ln();
    // The cast saturates, which also takes care of 0 ms (minus infinity).
    (steps.ceil() as i32)
        .saturating_add(SLOW_LIMIT_BUCKET)
        .clamp(0, BUCKETS as i32 - 1) as usize
}

fn bucket_end(bucket: usize) -> f64 {
    SLOW_LIMIT_MS * BUCKET_GROWTH.powi(bucket as i32 - SLOW_LIMIT_BUCKET)
}

struct ZoomStats {
    buckets: [u32; BUCKETS],
    tiles: u64,
    timed_out: u64,
    longest_ms: f64,
    largest_bytes: usize,
}

impl Default for ZoomStats {
    fn default() -> Self {
        Self {
            buckets: [0; BUCKETS],
            tiles: 0,
            timed_out: 0,
            longest_ms: 0.0,
            largest_bytes: 0,
        }
    }
}

impl ZoomStats {
    fn record(&mut self, elapsed: Duration, bytes: usize) {
        let ms = elapsed.as_secs_f64() * 1000.0;
        let bucket = &mut self.buckets[bucket_of(ms)];
        *bucket = bucket.saturating_add(1);
        self.tiles += 1;
        self.longest_ms = self.longest_ms.max(ms);
        self.largest_bytes = self.largest_bytes.max(bytes);
    }

    /// Time that `share` of the tiles don't exceed.
    fn percentile(&self, share: f64) -> f64 {
        let rank = (self.tiles as f64 * share).ceil() as u64;
        let mut seen = 0;
        for (bucket, count) in self.buckets.iter().enumerate() {
            seen += u64::from(*count);
            // The last bucket has no end: it also holds anything longer.
            if seen >= rank && bucket < BUCKETS - 1 {
                return bucket_end(bucket).min(self.longest_ms);
            }
        }
        self.longest_ms
    }

    fn summary(&self, zoom: u32) -> ZoomSummary {
        // Rounded up so that anything over a limit also reads as over it.
        let round = |ms: f64| ms.ceil() as u64;
        ZoomSummary {
            zoom,
            tiles: self.tiles,
            timed_out: self.timed_out,
            typical_ms: round(self.percentile(0.5)),
            slow_ms: round(self.percentile(0.95)),
            longest_ms: round(self.longest_ms),
            largest_bytes: self.largest_bytes,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZoomSummary {
    pub zoom: u32,
    pub tiles: u64,
    pub timed_out: u64,
    /// Median, approximate.
    pub typical_ms: u64,
    /// 95th percentile, approximate.
    pub slow_ms: u64,
    pub longest_ms: u64,
    pub largest_bytes: usize,
}

impl ZoomSummary {
    pub fn is_too_slow(&self) -> bool {
        self.timed_out > 0 || self.slow_ms as f64 > SLOW_LIMIT_MS
    }

    pub fn is_too_big(&self) -> bool {
        self.largest_bytes > BIG_LIMIT_BYTES
    }

    pub fn is_flagged(&self) -> bool {
        self.is_too_slow() || self.is_too_big()
    }
}

struct LayerEntry {
    since: OffsetDateTime,
    zooms: BTreeMap<u32, ZoomStats>,
}

struct Inner {
    since: OffsetDateTime,
    layers: HashMap<String, LayerEntry>,
}

/// Keyed by layer id, which survives renames.
pub struct LayerStats(Mutex<Inner>);

pub fn layer_stats() -> &'static LayerStats {
    static STATS: LazyLock<LayerStats> = LazyLock::new(LayerStats::new);
    &STATS
}

impl LayerStats {
    pub fn new() -> Self {
        Self(Mutex::new(Inner {
            since: OffsetDateTime::now_utc(),
            layers: HashMap::new(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, layer_id: &str, zoom: u32, change: impl FnOnce(&mut ZoomStats)) {
        let mut inner = self.lock();
        if !inner.layers.contains_key(layer_id) {
            let since = inner.since;
            inner.layers.insert(
                layer_id.to_string(),
                LayerEntry {
                    since,
                    zooms: BTreeMap::new(),
                },
            );
        }
        if let Some(layer) = inner.layers.get_mut(layer_id) {
            change(layer.zooms.entry(zoom).or_default());
        }
    }

    pub fn record_tile(&self, layer_id: &str, zoom: u32, elapsed: Duration, bytes: usize) {
        self.update(layer_id, zoom, |stats| stats.record(elapsed, bytes));
    }

    /// A tile that reached the tile time limit.
    pub fn record_timeout(&self, layer_id: &str, zoom: u32, elapsed: Duration) {
        self.update(layer_id, zoom, |stats| {
            stats.record(elapsed, 0);
            stats.timed_out += 1;
        });
    }

    /// Every zoom with tiles, in order.
    pub fn zooms(&self, layer_id: &str) -> Vec<ZoomSummary> {
        self.lock()
            .layers
            .get(layer_id)
            .map(|layer| layer.zooms.iter().map(|(z, s)| s.summary(*z)).collect())
            .unwrap_or_default()
    }

    /// The worst zoom of each layer, worst layer first.
    pub fn worst(&self) -> Vec<(String, ZoomSummary)> {
        let severity = |zoom: &ZoomSummary| (zoom.is_flagged(), zoom.slow_ms);
        let mut worst: Vec<_> = self
            .lock()
            .layers
            .iter()
            .filter_map(|(id, layer)| {
                layer
                    .zooms
                    .iter()
                    .map(|(z, s)| s.summary(*z))
                    .max_by_key(severity)
                    .map(|zoom| (id.clone(), zoom))
            })
            .collect();
        worst.sort_by(|(id_a, a), (id_b, b)| {
            severity(b).cmp(&severity(a)).then_with(|| id_a.cmp(id_b))
        });
        worst
    }

    /// Forgets one layer, or all of them.
    pub fn reset(&self, layer_id: Option<&str>) {
        let since = OffsetDateTime::now_utc();
        let mut inner = self.lock();
        match layer_id {
            Some(id) => {
                inner.layers.insert(
                    id.to_string(),
                    LayerEntry {
                        since,
                        zooms: BTreeMap::new(),
                    },
                );
            }
            None => {
                inner.since = since;
                inner.layers.clear();
            }
        }
    }

    /// When the recorded data starts, for one layer or in general.
    pub fn since(&self, layer_id: Option<&str>) -> OffsetDateTime {
        let inner = self.lock();
        layer_id
            .and_then(|id| inner.layers.get(id))
            .map_or(inner.since, |layer| layer.since)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYER: &str = "layer-1";

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn only_zoom(stats: &LayerStats) -> ZoomSummary {
        let zooms = stats.zooms(LAYER);
        assert_eq!(zooms.len(), 1);
        zooms[0].clone()
    }

    #[test]
    fn percentiles_are_close_and_extremes_are_exact() {
        let stats = LayerStats::new();
        for i in 1..=100 {
            stats.record_tile(LAYER, 8, ms(i), i as usize * 10);
        }
        let zoom = only_zoom(&stats);
        assert_eq!((zoom.zoom, zoom.tiles, zoom.timed_out), (8, 100, 0));
        assert!((50..=63).contains(&zoom.typical_ms), "{zoom:?}");
        assert!((95..=100).contains(&zoom.slow_ms), "{zoom:?}");
        assert_eq!((zoom.longest_ms, zoom.largest_bytes), (100, 1000));
        assert!(!zoom.is_flagged());
    }

    #[test]
    fn a_percentile_never_exceeds_the_longest_time() {
        let stats = LayerStats::new();
        stats.record_tile(LAYER, 8, ms(10), 1);
        let zoom = only_zoom(&stats);
        assert_eq!((zoom.typical_ms, zoom.slow_ms), (10, 10));
    }

    #[test]
    fn limits_are_exact() {
        let summary = |millis, bytes| {
            let stats = LayerStats::new();
            stats.record_tile(LAYER, 8, ms(millis), bytes);
            only_zoom(&stats)
        };
        assert!(!summary(1000, 500_000).is_flagged());
        assert!(summary(1001, 0).is_too_slow() && !summary(1001, 0).is_too_big());
        assert!(summary(1, 500_001).is_too_big() && !summary(1, 500_001).is_too_slow());

        // One slow tile above 1 s doesn't lift tiles just below it.
        let stats = LayerStats::new();
        for _ in 0..99 {
            stats.record_tile(LAYER, 8, ms(990), 0);
        }
        stats.record_tile(LAYER, 8, ms(5000), 0);
        assert!(!only_zoom(&stats).is_flagged());
    }

    #[test]
    fn very_short_and_very_long_times_are_kept() {
        let stats = LayerStats::new();
        stats.record_tile(LAYER, 8, Duration::ZERO, 0);
        stats.record_tile(LAYER, 9, ms(500_000), 0);
        let zooms = stats.zooms(LAYER);
        assert_eq!(zooms[0].longest_ms, 0);
        assert_eq!((zooms[1].slow_ms, zooms[1].longest_ms), (500_000, 500_000));
    }

    #[test]
    fn a_timeout_always_flags_the_zoom() {
        let stats = LayerStats::new();
        for _ in 0..1000 {
            stats.record_tile(LAYER, 8, ms(1), 1);
        }
        stats.record_timeout(LAYER, 8, ms(30));
        let zoom = only_zoom(&stats);
        assert_eq!((zoom.tiles, zoom.timed_out), (1001, 1));
        assert!(zoom.is_flagged());
    }

    #[test]
    fn worst_lists_each_layer_once_with_flagged_ones_first() {
        let stats = LayerStats::new();
        stats.record_tile("fast", 3, ms(5), 1);
        stats.record_tile("slowish", 3, ms(900), 1);
        stats.record_tile("big", 5, ms(800), 1);
        stats.record_tile("big", 9, ms(20), 600_000);
        let worst: Vec<_> = stats
            .worst()
            .into_iter()
            .map(|(id, zoom)| (id, zoom.zoom))
            .collect();
        assert_eq!(
            worst,
            [
                ("big".to_string(), 9),
                ("slowish".to_string(), 3),
                ("fast".to_string(), 3)
            ]
        );
    }

    #[test]
    fn reset_clears_one_layer_or_all() {
        let stats = LayerStats::new();
        let start = stats.since(None);
        stats.record_tile("a", 3, ms(5), 1);
        stats.record_tile("b", 3, ms(5), 1);

        stats.reset(Some("a"));
        assert!(stats.zooms("a").is_empty());
        assert_eq!(stats.worst().len(), 1);
        assert!(stats.since(Some("a")) > start);
        assert_eq!(stats.since(Some("b")), start);

        stats.reset(None);
        assert!(stats.worst().is_empty());
        assert!(stats.since(Some("b")) > start);
    }

    #[test]
    fn concurrent_recording_loses_nothing() {
        let stats = LayerStats::new();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..1000 {
                        stats.record_tile(LAYER, 8, ms(2), 1);
                    }
                });
            }
        });
        assert_eq!(only_zoom(&stats).tiles, 8000);
    }
}
