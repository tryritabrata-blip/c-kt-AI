//! Schematic point keys (shared by editor and document export).

use super::disjoint_set::PointKey;

/// Quantization step for electrical coincidence (world units; grid is 40).
///
/// KiCad-style invariant: connection points (pins, wire endpoints, junctions)
/// always land on the schematic grid, so electrically-coincident points are
/// *identical* up to float rounding. One world unit of quantization absorbs
/// f32↔f64 drift while staying 40× finer than the grid — two distinct legal
/// grid points can never collapse into the same key.
pub const POINT_QUANTUM: f64 = 1.0;

#[inline]
pub fn point_key_xy(x: f64, y: f64) -> PointKey {
    (
        (x / POINT_QUANTUM).round() as i64,
        (y / POINT_QUANTUM).round() as i64,
    )
}

#[inline]
pub fn point_key_f32(x: f32, y: f32) -> PointKey {
    point_key_xy(x as f64, y as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearby_points_snap_together() {
        assert_eq!(point_key_f32(40.0004, 80.0002), point_key_f32(40.0, 80.0));
        // Float drift from transforms must not split a net.
        assert_eq!(point_key_f32(40.49, 79.51), point_key_f32(40.0, 80.0));
    }

    #[test]
    fn adjacent_grid_points_stay_distinct() {
        assert_ne!(point_key_f32(40.0, 0.0), point_key_f32(80.0, 0.0));
        assert_ne!(point_key_f32(40.0, 0.0), point_key_f32(41.0, 0.0));
    }
}
