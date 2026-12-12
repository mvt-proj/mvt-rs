//! Tile-aligned grid math for server-side point clustering.
//!
//! Pure and DB-free: given a tile (z/x/y) and the layer's clustering config it
//! produces the grid cell size and the (expanded) range of cell keys that the
//! clustered SQL must emit.

use crate::config::consts::DEFAULT_EXTENT;
use crate::models::catalog::Layer;

/// Half the width of the Web Mercator (EPSG:3857) world, in meters.
pub const WORLD: f64 = 20037508.342789244;

/// Pixel size of a tile used to convert the radius into cells per tile side.
const TILE_PX: f64 = 512.0;

/// Whether clustering applies to `layer` at zoom `z`.
pub fn clustering_active(layer: &Layer, z: u32) -> bool {
    layer.point_clustering
        && layer.geometry == "points"
        && layer.point_cluster_max_zoom.is_none_or(|max| z < max)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClusterGrid {
    /// Cell size in meters.
    pub cell: f64,
    /// xmin, ymin, xmax, ymax (EPSG:3857), tile bounds expanded by the buffer
    /// rounded out to whole cells, clamped to [-WORLD, WORLD].
    pub envelope: [f64; 4],
    /// Inclusive cell-key range along x.
    pub cx_range: (i64, i64),
    /// Inclusive cell-key range along y.
    pub cy_range: (i64, i64),
}

impl ClusterGrid {
    pub fn new(z: u32, x: u32, y: u32, radius_px: u32, buffer: u32, extent: u32) -> Self {
        let extent = if extent == 0 { DEFAULT_EXTENT } else { extent };
        let radius = radius_px.clamp(1, 512);
        let n = ((TILE_PX / radius as f64).round() as i64).max(1);

        let tiles = 2f64.powi(z as i32);
        let w = 2.0 * WORLD / tiles;
        let cell = w / n as f64;

        let buffer_cells = if buffer == 0 {
            0
        } else {
            ((buffer as f64 / extent as f64 * w) / cell).ceil() as i64
        };

        // `z` is only bounded by the admin zmax; capping the shift avoids an
        // overflow panic. u32 tile coordinates cannot address more than 2^32
        // tiles per axis anyway, and 2^32 * 512 cells still fits in i64.
        let tiles_i = 1i64 << z.min(32);
        let (x, y) = (x as i64, y as i64);
        let cx_range = (x * n - buffer_cells, (x + 1) * n - 1 + buffer_cells);
        let cy_range = (
            (tiles_i - 1 - y) * n - buffer_cells,
            (tiles_i - y) * n - 1 + buffer_cells,
        );

        let xmin = -WORLD + x as f64 * w;
        let ymax = WORLD - y as f64 * w;
        let pad = buffer_cells as f64 * cell;
        // Clamp to the Web Mercator world: PROJ wraps longitudes past ±WORLD
        // when the box is transformed to a geographic SRID, which would make
        // the `&&` prefilter miss points. ±WORLD is a cell edge, so the key
        // ranges above stay the exact cut.
        let clamp = |v: f64| v.clamp(-WORLD, WORLD);
        let envelope = [
            clamp(xmin - pad),
            clamp(ymax - w - pad),
            clamp(xmin + w + pad),
            clamp(ymax + pad),
        ];

        Self {
            cell,
            envelope,
            cx_range,
            cy_range,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::catalog::tests::test_layer;

    fn points_layer() -> Layer {
        let mut l = test_layer();
        l.geometry = "points".to_string();
        l.point_clustering = true;
        l
    }

    #[test]
    fn n_defaults_to_ten_cells_for_radius_50() {
        let g = ClusterGrid::new(0, 0, 0, 50, 0, 4096);
        assert_eq!(g.cell, 2.0 * WORLD / 10.0);
    }

    #[test]
    fn radius_is_clamped() {
        let low = ClusterGrid::new(0, 0, 0, 0, 0, 4096);
        assert_eq!(low.cell, 2.0 * WORLD / 512.0);
        let high = ClusterGrid::new(3, 0, 0, 10000, 0, 4096);
        assert_eq!(high.cell, 2.0 * WORLD / 8.0);
    }

    #[test]
    fn tile_edges_are_cell_edges() {
        let g = ClusterGrid::new(5, 7, 11, 50, 0, 4096);
        for v in [g.envelope[0], g.envelope[2]] {
            let k = (v + WORLD) / g.cell;
            assert!((k - k.round()).abs() < 1e-6, "{k}");
        }
        for v in [g.envelope[1], g.envelope[3]] {
            let k = (v + WORLD) / g.cell;
            assert!((k - k.round()).abs() < 1e-6, "{k}");
        }
    }

    #[test]
    fn buffer_expands_to_whole_cells() {
        let g = ClusterGrid::new(3, 2, 2, 50, 256, 4096);
        assert_eq!(g.cx_range.1 - g.cx_range.0 + 1, 12);
        assert_eq!(g.cy_range.1 - g.cy_range.0 + 1, 12);
        assert_eq!(g.cx_range, (19, 30));
        let k = (g.envelope[0] + WORLD) / g.cell;
        assert!((k - 19.0).abs() < 1e-6);
        let k = (g.envelope[2] + WORLD) / g.cell;
        assert!((k - 31.0).abs() < 1e-6);
        assert_eq!(g.cy_range, (49, 60));
        let k = (g.envelope[1] + WORLD) / g.cell;
        assert!((k - 49.0).abs() < 1e-6, "{k}");
        let k = (g.envelope[3] + WORLD) / g.cell;
        assert!((k - 61.0).abs() < 1e-6, "{k}");
    }

    #[test]
    fn envelope_is_clamped_to_the_world() {
        let tiles = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (1, 0, 1), (1, 1, 1)];
        for (z, x, y) in tiles {
            let g = ClusterGrid::new(z, x, y, 50, 256, 4096);
            for v in g.envelope {
                assert!(
                    (-WORLD..=WORLD).contains(&v),
                    "z{z}/{x}/{y}: {v} outside world: {:?}",
                    g.envelope
                );
            }
        }
    }

    #[test]
    fn interior_envelope_is_not_clamped() {
        let g = ClusterGrid::new(3, 2, 2, 50, 256, 4096);
        let w = 2.0 * WORLD / 8.0;
        let pad = g.cell;
        let xmin = -WORLD + 2.0 * w;
        let ymax = WORLD - 2.0 * w;
        assert_eq!(
            g.envelope,
            [xmin - pad, ymax - w - pad, xmin + w + pad, ymax + pad]
        );
    }

    #[test]
    fn huge_zoom_does_not_panic() {
        let g = ClusterGrid::new(64, 0, 0, 50, 256, 4096);
        assert!(g.cell.is_finite());
    }

    #[test]
    fn y_keys_grow_northward() {
        let g = ClusterGrid::new(1, 0, 0, 50, 0, 4096);
        assert_eq!(g.cy_range, (10, 19));
        let g = ClusterGrid::new(1, 0, 1, 50, 0, 4096);
        assert_eq!(g.cy_range, (0, 9));
    }

    #[test]
    fn zero_extent_does_not_divide_by_zero() {
        let a = ClusterGrid::new(3, 2, 2, 50, 256, 0);
        let b = ClusterGrid::new(3, 2, 2, 50, 256, DEFAULT_EXTENT);
        assert_eq!(a, b);
    }

    #[test]
    fn clustering_active_false_when_flag_off() {
        let mut l = points_layer();
        l.point_clustering = false;
        assert!(!clustering_active(&l, 3));
    }

    #[test]
    fn clustering_active_false_for_polygons() {
        let mut l = points_layer();
        l.geometry = "polygons".to_string();
        assert!(!clustering_active(&l, 3));
    }

    #[test]
    fn clustering_active_true_without_max_zoom() {
        assert!(clustering_active(&points_layer(), 20));
    }

    #[test]
    fn clustering_active_respects_max_zoom() {
        let mut l = points_layer();
        l.point_cluster_max_zoom = Some(10);
        assert!(!clustering_active(&l, 10));
        assert!(clustering_active(&l, 9));
    }
}
