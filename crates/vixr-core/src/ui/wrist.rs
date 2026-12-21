//! Wrist/watch UI panel placement and item layout math.
//!
//! Design source: GTAVXR (ideas and tuning numbers only, no code; it has no licence to reuse code under).
//!
//! Pure math for a watch/phone-style panel mounted on the wrist:
//! [`WristCalibration::apply`] turns a wrist pose into a panel pose,
//! [`grid_layout`] and [`radial_layout`] place items, and
//! [`nearest_item_grid`] / [`nearest_item_radial`] hit-test a pointer against
//! them. No clock, no I/O, no unsafe.
//!
//! The layout functions return `Vec`s: `vixr-core` has no dependencies and
//! `std` is already available, so allocating is allowed here and keeps the API
//! straightforward (the same choice as `interact::sector`). The module stays
//! pure and host-testable.

#![forbid(unsafe_code)]

use crate::interact::vec3::{add, cross, dot, normalize, scale as mul, sub};

/// World up, used to keep the panel's up near vertical.
const WORLD_UP: [f32; 3] = [0.0, 1.0, 0.0];

/// Forward returned for a degenerate or identity pose (right-handed, `-Z`
/// looking forward).
pub const IDENTITY_FORWARD: [f32; 3] = [0.0, 0.0, -1.0];

/// Where a HUD/menu panel is anchored.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PanelAnchor {
    /// Fixed in world space.
    World,
    /// Attached to the head/HDM pose.
    Head,
    /// Attached to a wrist pose (watch/phone panel).
    Wrist,
    /// Attached to a vehicle pose.
    Vehicle,
}

/// Grip-local calibration for a wrist panel: an offset in the wrist frame
/// (`x` right, `y` up, `z` forward) and a uniform scale on that offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WristCalibration {
    /// Offset from the wrist origin, in metres, in wrist-local axes.
    pub offset_local: [f32; 3],
    /// Uniform scale applied to [`Self::offset_local`].
    pub scale: f32,
}

impl WristCalibration {
    /// Default offset: a few centimetres above the wrist.
    pub const DEFAULT_OFFSET_LOCAL: [f32; 3] = [0.0, 0.03, 0.0];
    /// Default scale.
    pub const DEFAULT_SCALE: f32 = 1.0;

    /// Places the panel from a wrist pose.
    ///
    /// `wrist_pos`, `wrist_forward` and `wrist_up` are world-space wrist
    /// values; the result is `(panel_pos, panel_forward)`.
    ///
    /// The exact algorithm:
    /// 1. Any non-finite wrist input returns the identity pose: position
    ///    `[0, 0, 0]` and forward [`IDENTITY_FORWARD`]. Non-finite calibration
    ///    fields are sanitized instead: offset components become `0.0`, and a
    ///    non-finite or non-positive `scale` becomes `1.0`.
    /// 2. The wrist frame is `f = normalize(wrist_forward)` (falling back to
    ///    [`IDENTITY_FORWARD`]), `u = normalize(wrist_up - f * (wrist_up . f))`
    ///    (falling back to world up projected onto `f`, then to any vector
    ///    perpendicular to `f`), and `r = f x u`.
    /// 3. The panel position is `wrist_pos + scale * (r * offset.x +
    ///    u * offset.y + f * offset.z)`.
    /// 4. To keep the panel upright, the up reference is the world-Y-biased up
    ///    `up_ref = normalize(world_up + u)` (world up if that degenerates).
    ///    The facing direction is `wrist_forward` projected onto the plane
    ///    perpendicular to `up_ref` and normalized, i.e. the part of the
    ///    facing direction that can be paired with an up near world Y. If the
    ///    projection degenerates (facing parallel to `up_ref`),
    ///    [`IDENTITY_FORWARD`] is projected instead, then any perpendicular.
    #[must_use]
    pub fn apply(
        &self,
        wrist_pos: [f32; 3],
        wrist_forward: [f32; 3],
        wrist_up: [f32; 3],
    ) -> ([f32; 3], [f32; 3]) {
        if !is_finite3(wrist_pos) || !is_finite3(wrist_forward) || !is_finite3(wrist_up) {
            return ([0.0; 3], IDENTITY_FORWARD);
        }
        let offset = sanitize_offset(self.offset_local);
        let scale = if self.scale.is_finite() && self.scale > 0.0 {
            self.scale
        } else {
            Self::DEFAULT_SCALE
        };

        let f = normalize(wrist_forward).unwrap_or(IDENTITY_FORWARD);
        let u = project_perp(wrist_up, f)
            .or_else(|| project_perp(WORLD_UP, f))
            .unwrap_or_else(|| perpendicular(f));
        let r = cross(f, u);

        let mut pos = wrist_pos;
        for (axis, component) in [(r, offset[0]), (u, offset[1]), (f, offset[2])] {
            pos = add(pos, mul(axis, scale * component));
        }

        let up_ref = normalize(add(WORLD_UP, u)).unwrap_or(WORLD_UP);
        let forward = project_perp(f, up_ref)
            .or_else(|| project_perp(IDENTITY_FORWARD, up_ref))
            .unwrap_or_else(|| perpendicular(up_ref));

        (pos, forward)
    }
}

impl Default for WristCalibration {
    fn default() -> Self {
        Self {
            offset_local: Self::DEFAULT_OFFSET_LOCAL,
            scale: Self::DEFAULT_SCALE,
        }
    }
}

/// Grid item centers (row-major) measured from the panel's top-left corner.
///
/// Item `i` sits in row `i / cols`, column `i % cols`; each center is half a
/// cell in from that cell's top-left edge. `cols == 0` is treated as `1`.
/// Negative cell sizes or gaps clamp to `0.0`. A zero item count or a
/// non-finite cell size/gap returns an empty layout.
#[must_use]
pub fn grid_layout(
    item_count: u32,
    cols: u32,
    cell_size: [f32; 2],
    gap: [f32; 2],
) -> Vec<[f32; 2]> {
    if item_count == 0
        || !cell_size.iter().all(|c| c.is_finite())
        || !gap.iter().all(|c| c.is_finite())
    {
        return Vec::new();
    }
    let cols = cols.max(1);
    let cell = [cell_size[0].max(0.0), cell_size[1].max(0.0)];
    let gap = [gap[0].max(0.0), gap[1].max(0.0)];
    let stride = [cell[0] + gap[0], cell[1] + gap[1]];

    let mut out = Vec::with_capacity(item_count as usize);
    for i in 0..item_count {
        let row = (i / cols) as f32;
        let col = (i % cols) as f32;
        out.push([
            col * stride[0] + cell[0] * 0.5,
            row * stride[1] + cell[1] * 0.5,
        ]);
    }
    out
}

/// Radial item placements `(angle_deg, radius)`, evenly spaced over 360 degrees.
///
/// Item `i` is at `start_angle_deg + i * 360 / item_count`, wrapped into
/// `[0, 360)`. `item_count == 0` returns empty; a non-finite radius or start
/// angle returns empty, and a negative radius clamps to `0.0`.
#[must_use]
pub fn radial_layout(item_count: u32, radius: f32, start_angle_deg: f32) -> Vec<(f32, f32)> {
    if item_count == 0 || !radius.is_finite() || !start_angle_deg.is_finite() {
        return Vec::new();
    }
    let radius = radius.max(0.0);
    let step = 360.0 / item_count as f32;
    (0..item_count)
        .map(|i| {
            (
                (start_angle_deg + i as f32 * step).rem_euclid(360.0),
                radius,
            )
        })
        .collect()
}

/// Nearest grid item to a 2D point, or `None` for an empty layout or a
/// non-finite point.
///
/// Ties (a point exactly between two cell centers) go to the lower index.
#[must_use]
pub fn nearest_item_grid(
    point: [f32; 2],
    item_count: u32,
    cols: u32,
    cell_size: [f32; 2],
    gap: [f32; 2],
) -> Option<u32> {
    if item_count == 0 || !point.iter().all(|c| c.is_finite()) {
        return None;
    }
    let layout = grid_layout(item_count, cols, cell_size, gap);
    let mut best = 0u32;
    let mut best_dist = f32::INFINITY;
    for (i, center) in layout.iter().enumerate() {
        let dx = point[0] - center[0];
        let dy = point[1] - center[1];
        let dist = dx * dx + dy * dy;
        if dist < best_dist {
            best_dist = dist;
            best = i as u32;
        }
    }
    if best_dist.is_finite() {
        Some(best)
    } else {
        None
    }
}

/// Nearest radial item to `angle_deg`, or `None` for zero items or a
/// non-finite angle.
///
/// Sectors are centered on `start_angle_deg + i * 360 / item_count`, the
/// same centres [`radial_layout`] produces for that start angle. Exact sector boundaries round to the higher index, wrapping back to
/// `0` at 360 degrees.
#[must_use]
pub fn nearest_item_radial(angle_deg: f32, item_count: u32, start_angle_deg: f32) -> Option<u32> {
    if item_count == 0 || !angle_deg.is_finite() || !start_angle_deg.is_finite() {
        return None;
    }
    let step = 360.0 / item_count as f32;
    let wrapped = (angle_deg - start_angle_deg).rem_euclid(360.0);
    let index = (wrapped / step).round() as i64;
    Some(index.rem_euclid(item_count as i64) as u32)
}

fn is_finite3(v: [f32; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn sanitize_offset(offset: [f32; 3]) -> [f32; 3] {
    [
        if offset[0].is_finite() {
            offset[0]
        } else {
            0.0
        },
        if offset[1].is_finite() {
            offset[1]
        } else {
            0.0
        },
        if offset[2].is_finite() {
            offset[2]
        } else {
            0.0
        },
    ]
}

/// Component of `v` perpendicular to `axis`, normalized.
fn project_perp(v: [f32; 3], axis: [f32; 3]) -> Option<[f32; 3]> {
    let axis = normalize(axis)?;
    normalize(sub(v, mul(axis, dot(v, axis))))
}

/// Any unit vector perpendicular to `v`.
fn perpendicular(v: [f32; 3]) -> [f32; 3] {
    let axis = if v[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    normalize(cross(v, axis)).unwrap_or([0.0, 0.0, 1.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-5
    }

    fn close2(a: [f32; 2], b: [f32; 2]) -> bool {
        close(a[0], b[0]) && close(a[1], b[1])
    }

    fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
        close(a[0], b[0]) && close(a[1], b[1]) && close(a[2], b[2])
    }

    fn length3(v: [f32; 3]) -> f32 {
        crate::interact::vec3::length(v)
    }

    #[test]
    fn default_calibration_is_sane() {
        let cal = WristCalibration::default();
        assert!(cal.offset_local.iter().all(|v| v.is_finite()));
        assert!(cal.offset_local[1] > 0.0, "offset sits above the wrist");
        assert!(close(cal.scale, 1.0));
    }

    #[test]
    fn apply_places_panel_in_the_wrist_frame() {
        let cal = WristCalibration {
            offset_local: [0.1, 0.2, 0.3],
            scale: 2.0,
        };
        // Facing -Z with up +Y: right = +X, up = +Y, forward = -Z.
        let (pos, forward) = cal.apply([1.0, 2.0, 3.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
        assert!(close3(pos, [1.2, 2.4, 2.4]), "pos {pos:?}");
        assert!(close3(forward, [0.0, 0.0, -1.0]), "forward {forward:?}");
    }

    #[test]
    fn apply_scale_multiplies_the_offset() {
        let wrist = [0.5, -0.25, 1.5];
        let one = WristCalibration {
            offset_local: [0.02, 0.04, -0.01],
            scale: 1.0,
        };
        let two = WristCalibration { scale: 2.0, ..one };
        let (p1, _) = one.apply(wrist, [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
        let (p2, _) = two.apply(wrist, [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
        for axis in 0..3 {
            assert!(
                close(p2[axis] - wrist[axis], 2.0 * (p1[axis] - wrist[axis])),
                "axis {axis}: {} vs {}",
                p2[axis] - wrist[axis],
                p1[axis] - wrist[axis]
            );
        }
    }

    #[test]
    fn apply_non_finite_wrist_input_is_identity() {
        let cal = WristCalibration::default();
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (pos, forward) = cal.apply([bad, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
            assert_eq!(pos, [0.0; 3]);
            assert_eq!(forward, IDENTITY_FORWARD);

            let (pos, forward) = cal.apply([0.0; 3], [0.0, bad, 0.0], [0.0, 1.0, 0.0]);
            assert_eq!(pos, [0.0; 3]);
            assert_eq!(forward, IDENTITY_FORWARD);

            let (pos, forward) = cal.apply([0.0; 3], [0.0, 0.0, -1.0], [bad, 0.0, 0.0]);
            assert_eq!(pos, [0.0; 3]);
            assert_eq!(forward, IDENTITY_FORWARD);
        }
    }

    #[test]
    fn apply_sanitizes_non_finite_calibration_fields() {
        let cal = WristCalibration {
            offset_local: [f32::NAN, f32::INFINITY, 0.0],
            scale: f32::NAN,
        };
        let (pos, forward) = cal.apply([1.0, 2.0, 3.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
        assert!(
            close3(pos, [1.0, 2.0, 3.0]),
            "zero offset, scale 1: {pos:?}"
        );
        assert!(close3(forward, [0.0, 0.0, -1.0]));

        let zero_scale = WristCalibration {
            offset_local: [0.0, 0.5, 0.0],
            scale: 0.0,
        };
        let (pos, _) = zero_scale.apply([0.0; 3], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
        assert!(
            close3(pos, [0.0, 0.5, 0.0]),
            "zero scale falls back to 1: {pos:?}"
        );
    }

    #[test]
    fn apply_biases_forward_toward_level_for_a_tilted_wrist() {
        let cal = WristCalibration::default();
        let tilt = normalize([0.0, 1.0, -1.0]).unwrap();
        let (_, forward) = cal.apply([0.0; 3], tilt, [0.0, 1.0, 0.0]);
        assert!(
            forward[1].abs() < tilt[1],
            "world-Y up bias reduces the tilt: {forward:?}"
        );
        assert!(forward[2] < 0.0, "still faces -Z: {forward:?}");
        assert!(close(length3(forward), 1.0), "forward {forward:?}");
    }

    #[test]
    fn apply_falls_back_for_degenerate_wrist_axes() {
        let cal = WristCalibration::default();
        // Zero forward falls back to -Z; up remains +Y.
        let (pos, forward) = cal.apply([0.0; 3], [0.0; 3], [0.0, 1.0, 0.0]);
        assert!(close3(pos, [0.0, 0.03, 0.0]), "pos {pos:?}");
        assert!(close3(forward, [0.0, 0.0, -1.0]), "forward {forward:?}");

        // Up parallel to forward: still finite and unit.
        let (pos, forward) = cal.apply([0.0; 3], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0]);
        assert!(pos.iter().all(|v| v.is_finite()), "pos {pos:?}");
        assert!(forward.iter().all(|v| v.is_finite()), "forward {forward:?}");
        assert!(
            close(length3(forward), 1.0),
            "forward not unit: {forward:?}"
        );
    }

    #[test]
    fn apply_forward_is_unit_for_varied_poses() {
        let cal = WristCalibration {
            offset_local: [0.01, 0.02, 0.03],
            scale: 1.5,
        };
        let poses = [
            ([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
            ([1.0, 2.0, 3.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([-1.0, 0.5, 2.0], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0]),
            ([0.0, 0.0, 0.0], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
        ];
        for (pos, forward, up) in poses {
            let (panel, facing) = cal.apply(pos, forward, up);
            assert!(panel.iter().all(|v| v.is_finite()), "panel {panel:?}");
            assert!(facing.iter().all(|v| v.is_finite()), "facing {facing:?}");
            assert!(close(length3(facing), 1.0), "facing not unit: {facing:?}");
        }
    }

    #[test]
    fn panel_anchors_are_distinct() {
        let all = [
            PanelAnchor::World,
            PanelAnchor::Head,
            PanelAnchor::Wrist,
            PanelAnchor::Vehicle,
        ];
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                assert_eq!(i == j, a == b, "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn grid_layout_single_item_is_the_cell_center() {
        let out = grid_layout(1, 1, [0.2, 0.1], [0.05, 0.05]);
        assert_eq!(out.len(), 1);
        assert!(close2(out[0], [0.1, 0.05]), "center {:?}", out[0]);
    }

    #[test]
    fn grid_layout_four_items_two_cols_is_row_major() {
        let out = grid_layout(4, 2, [1.0, 1.0], [0.5, 0.5]);
        let expected = [[0.5, 0.5], [2.0, 0.5], [0.5, 2.0], [2.0, 2.0]];
        assert_eq!(out.len(), 4);
        for (got, want) in out.iter().zip(expected) {
            assert!(close2(*got, want), "got {got:?} want {want:?}");
        }
    }

    #[test]
    fn grid_layout_seven_items_three_cols() {
        let out = grid_layout(7, 3, [1.0, 2.0], [0.0, 0.0]);
        let expected = [
            [0.5, 1.0],
            [1.5, 1.0],
            [2.5, 1.0],
            [0.5, 3.0],
            [1.5, 3.0],
            [2.5, 3.0],
            [0.5, 5.0],
        ];
        assert_eq!(out.len(), 7);
        for (got, want) in out.iter().zip(expected) {
            assert!(close2(*got, want), "got {got:?} want {want:?}");
        }
    }

    #[test]
    fn grid_layout_zero_cols_means_one_column() {
        let out = grid_layout(3, 0, [2.0, 1.0], [0.0, 0.0]);
        let expected = [[1.0, 0.5], [1.0, 1.5], [1.0, 2.5]];
        assert_eq!(out.len(), 3);
        for (got, want) in out.iter().zip(expected) {
            assert!(close2(*got, want), "got {got:?} want {want:?}");
        }
    }

    #[test]
    fn grid_layout_zero_items_is_empty() {
        assert!(grid_layout(0, 3, [1.0, 1.0], [0.2, 0.2]).is_empty());
    }

    #[test]
    fn grid_layout_non_finite_inputs_are_empty() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(grid_layout(4, 2, [bad, 1.0], [0.0, 0.0]).is_empty());
            assert!(grid_layout(4, 2, [1.0, 1.0], [0.0, bad]).is_empty());
        }
    }

    #[test]
    fn grid_layout_negative_cell_and_gap_clamp_to_zero() {
        let out = grid_layout(2, 2, [-1.0, -2.0], [-3.0, -4.0]);
        assert_eq!(out.len(), 2);
        assert!(close2(out[0], [0.0, 0.0]));
        assert!(close2(out[1], [0.0, 0.0]));
    }

    #[test]
    fn radial_layout_three_items_is_even() {
        let out = radial_layout(3, 2.0, 0.0);
        assert_eq!(out.len(), 3);
        for (i, (angle, radius)) in out.iter().enumerate() {
            assert!(close(*angle, i as f32 * 120.0), "angle {angle}");
            assert!(close(*radius, 2.0), "radius {radius}");
        }
    }

    #[test]
    fn radial_layout_single_item_is_the_start() {
        let out = radial_layout(1, 0.5, 45.0);
        assert_eq!(out.len(), 1);
        assert!(close(out[0].0, 45.0));
        assert!(close(out[0].1, 0.5));
    }

    #[test]
    fn radial_layout_eight_items_wrap_around_360() {
        let out = radial_layout(8, 1.0, 350.0);
        assert_eq!(out.len(), 8);
        assert!(close(out[0].0, 350.0));
        assert!(close(out[1].0, 35.0), "350 + 45 wraps: {:?}", out[1]);
        assert!(close(out[7].0, 305.0), "last item {:?}", out[7]);
    }

    #[test]
    fn radial_layout_zero_items_is_empty() {
        assert!(radial_layout(0, 1.0, 0.0).is_empty());
    }

    #[test]
    fn radial_layout_sanitizes_non_finite_and_negative_radius() {
        assert!(radial_layout(3, f32::NAN, 0.0).is_empty());
        assert!(radial_layout(3, 1.0, f32::INFINITY).is_empty());
        let out = radial_layout(2, -1.0, 0.0);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|(_, radius)| *radius == 0.0));
    }

    #[test]
    fn nearest_grid_hits_every_cell_center() {
        let cell = [1.0, 1.0];
        let gap = [0.25, 0.25];
        let layout = grid_layout(4, 2, cell, gap);
        for (i, center) in layout.iter().enumerate() {
            assert_eq!(
                nearest_item_grid(*center, 4, 2, cell, gap),
                Some(i as u32),
                "center {center:?}"
            );
        }
    }

    #[test]
    fn nearest_grid_boundary_ties_go_to_the_lower_index() {
        // Two 1x1 cells side by side: centers at x = 0.5 and 1.5, boundary 1.0.
        assert_eq!(
            nearest_item_grid([1.0, 0.5], 2, 2, [1.0, 1.0], [0.0, 0.0]),
            Some(0)
        );
        // Outside the grid the closest item still wins.
        assert_eq!(
            nearest_item_grid([-10.0, -10.0], 4, 2, [1.0, 1.0], [0.0, 0.0]),
            Some(0)
        );
        assert_eq!(
            nearest_item_grid([10.0, 10.0], 4, 2, [1.0, 1.0], [0.0, 0.0]),
            Some(3)
        );
    }

    #[test]
    fn nearest_grid_none_for_empty_or_non_finite() {
        assert_eq!(
            nearest_item_grid([0.0, 0.0], 0, 2, [1.0, 1.0], [0.0, 0.0]),
            None
        );
        assert_eq!(
            nearest_item_grid([f32::NAN, 0.0], 4, 2, [1.0, 1.0], [0.0, 0.0]),
            None
        );
        assert_eq!(
            nearest_item_grid([0.0, 0.0], 4, 2, [f32::INFINITY, 1.0], [0.0, 0.0]),
            None
        );
    }

    #[test]
    fn nearest_radial_hits_sector_centers() {
        for i in 0..4 {
            assert_eq!(nearest_item_radial(i as f32 * 90.0, 4, 0.0), Some(i));
        }
    }

    #[test]
    fn nearest_radial_wraps_angles() {
        assert_eq!(nearest_item_radial(359.0, 4, 0.0), Some(0));
        assert_eq!(nearest_item_radial(-90.0, 4, 0.0), Some(3));
        assert_eq!(nearest_item_radial(720.0 + 180.0, 4, 0.0), Some(2));
    }

    #[test]
    fn nearest_radial_boundaries_round_up() {
        // 45 deg is exactly between sectors 0 and 1; round() picks the higher.
        assert_eq!(nearest_item_radial(45.0, 4, 0.0), Some(1));
        assert_eq!(
            nearest_item_radial(315.0, 4, 0.0),
            Some(0),
            "315 wraps to sector 0"
        );
    }

    #[test]
    fn nearest_radial_none_for_empty_or_non_finite() {
        assert_eq!(nearest_item_radial(0.0, 0, 0.0), None);
        assert_eq!(nearest_item_radial(f32::NAN, 4, 0.0), None);
        assert_eq!(nearest_item_radial(f32::INFINITY, 4, 0.0), None);
    }

    #[test]
    fn nearest_item_radial_agrees_with_radial_layout_for_any_start() {
        for start in [0.0f32, 45.0, 350.0, -30.0] {
            let layout = radial_layout(6, 1.0, start);
            for (i, (angle, _)) in layout.iter().enumerate() {
                assert_eq!(
                    nearest_item_radial(*angle + 10.0, 6, start),
                    Some(i as u32),
                    "start {start}"
                );
                assert_eq!(
                    nearest_item_radial(*angle - 10.0, 6, start),
                    Some(i as u32),
                    "start {start}"
                );
            }
        }
    }
}
