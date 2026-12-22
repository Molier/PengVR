//! IPD-correct global world scale (translation only).
//!
//! Convention: `world_scale > 1.0` makes the world appear larger. One real
//! metre maps to `1.0 / world_scale` game-world metres, and game-space IPD is
//! `raw_ipd / world_scale`. Orientation quaternions are NEVER altered: only
//! translations are scaled, so a pose's rotation passes through untouched.
//!
//! Keeping IPD and every head-relative translation on the same factor keeps
//! the ratio between them (and therefore perceived depth, convergence and
//! angular size) invariant.

#![forbid(unsafe_code)]

/// Smallest accepted world scale.
pub const WORLD_SCALE_MIN: f32 = 0.5;
/// Largest accepted world scale.
pub const WORLD_SCALE_MAX: f32 = 2.0;
/// Scale used when the input is unusable.
pub const WORLD_SCALE_DEFAULT: f32 = 1.0;

/// IPD used when the raw value is unusable, in metres.
const FALLBACK_IPD_M: f32 = 0.063;

/// Clamp a world scale into the supported range.
///
/// Non-finite or non-positive input falls back to [`WORLD_SCALE_DEFAULT`].
pub fn clamp_world_scale(scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0.0 {
        WORLD_SCALE_DEFAULT
    } else {
        scale.clamp(WORLD_SCALE_MIN, WORLD_SCALE_MAX)
    }
}

/// Real-metres to game-metres factor, `1.0 / clamp_world_scale(scale)`.
pub fn translation_factor(world_scale: f32) -> f32 {
    1.0 / clamp_world_scale(world_scale)
}

/// Scale a real-world translation into game space.
///
/// Non-finite components become `0.0`.
pub fn scale_offset(offset_m: [f32; 3], world_scale: f32) -> [f32; 3] {
    let factor = translation_factor(world_scale);
    offset_m.map(|component| {
        if component.is_finite() {
            component * factor
        } else {
            0.0
        }
    })
}

/// Inverse of [`scale_offset`]: game-space translation back to real space.
///
/// Non-finite components become `0.0`.
pub fn unscale_offset(game_offset_m: [f32; 3], world_scale: f32) -> [f32; 3] {
    let scale = clamp_world_scale(world_scale);
    game_offset_m.map(|component| {
        if component.is_finite() {
            component * scale
        } else {
            0.0
        }
    })
}

/// Scale `position - origin` into game space, returning the relative
/// position. Non-finite results become `0.0`.
pub fn scale_pose_position(position: [f32; 3], origin: [f32; 3], world_scale: f32) -> [f32; 3] {
    let factor = translation_factor(world_scale);
    let mut out = [0.0; 3];
    for axis in 0..3 {
        let relative = position[axis] - origin[axis];
        if relative.is_finite() {
            out[axis] = relative * factor;
        }
    }
    out
}

/// Game-space IPD for a raw (real) IPD.
///
/// Non-finite or non-positive IPD falls back to `0.063` m before scaling.
pub fn scale_ipd(raw_ipd_m: f32, world_scale: f32) -> f32 {
    let ipd = if raw_ipd_m.is_finite() && raw_ipd_m > 0.0 {
        raw_ipd_m
    } else {
        FALLBACK_IPD_M
    };
    ipd * translation_factor(world_scale)
}

/// Scale a view-space quad `[centre, half_u, half_v]` into game space.
///
/// Every point uses the same translation factor as [`scale_ipd`], so a panel
/// keeps its angular size and physical convergence distance when each eye is
/// placed at `eye_x = dir * scale_ipd(raw_ipd, ws) * 0.5`.
pub fn scale_quad_to_world_view(quad: [[f32; 3]; 3], world_scale: f32) -> [[f32; 3]; 3] {
    quad.map(|point| scale_offset(point, world_scale))
}

/// The player in the title's world: how much the world is scaled, and how far the eyes are above where the title puts
/// them. Places are metres from the recentred origin, `y` up; the title's camera is that origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// As everywhere here: above 1 the world seems larger. 0 and nonsense are 1.
    pub world_scale: f32,
    /// Metres of the title's world.
    pub up_m: f32,
}

impl Fit {
    /// As the settings have it; the height is held to what a person differs by.
    pub fn new(world_scale: f32, up_m: f32) -> Self {
        use super::height::{EYE_OFFSET_MAX_M, EYE_OFFSET_MIN_M};
        let up_m = if up_m.is_finite() { up_m.clamp(EYE_OFFSET_MIN_M, EYE_OFFSET_MAX_M) } else { 0.0 };
        Self { world_scale: clamp_world_scale(world_scale), up_m }
    }

    /// Where a tracked place is in the title's world.
    pub fn into_title(&self, tracked: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = scale_offset(tracked, self.world_scale);
        [x, y + self.up_m, z]
    }

    /// Where a place of the title's world is in the room.
    pub fn into_room(&self, title: [f32; 3]) -> [f32; 3] {
        unscale_offset([title[0], title[1] - self.up_m, title[2]], self.world_scale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_goes_into_the_titles_world_and_back() {
        let fit = Fit::new(2.0, 0.1);
        assert_eq!(fit.into_title([0.4, 1.0, -2.0]), [0.2, 0.6, -1.0]);
        let back = fit.into_room(fit.into_title([0.4, 1.0, -2.0]));
        assert!(back.iter().zip([0.4, 1.0, -2.0]).all(|(a, b)| (a - b).abs() < 1e-6), "{back:?}");
        // Settings nobody made change nothing.
        for unset in [Fit::new(0.0, 0.0), Fit::new(f32::NAN, f32::NAN)] {
            assert_eq!(unset.into_title([0.4, 1.0, -2.0]), [0.4, 1.0, -2.0]);
        }
        assert_eq!(Fit::new(1.0, 9.0).up_m, 0.8);
    }


    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
    }

    fn length(v: [f32; 3]) -> f32 {
        (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
    }

    #[test]
    fn identity_at_one() {
        assert_eq!(clamp_world_scale(1.0), 1.0);
        assert_eq!(translation_factor(1.0), 1.0);
        assert_eq!(scale_offset([1.0, -2.0, 0.5], 1.0), [1.0, -2.0, 0.5]);
        assert_eq!(unscale_offset([1.0, -2.0, 0.5], 1.0), [1.0, -2.0, 0.5]);
        assert_eq!(
            scale_pose_position([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 1.0),
            [0.0, 0.0, 0.0]
        );
        assert_eq!(scale_ipd(0.063, 1.0), 0.063);
        let quad = [[0.0, 0.0, -1.0], [0.5, 0.0, 0.0], [0.0, 0.5, 0.0]];
        assert_eq!(scale_quad_to_world_view(quad, 1.0), quad);
    }

    #[test]
    fn clamps_bounds_and_falls_back_for_bad_values() {
        assert_eq!(clamp_world_scale(0.25), WORLD_SCALE_MIN);
        assert_eq!(clamp_world_scale(4.0), WORLD_SCALE_MAX);
        assert_eq!(clamp_world_scale(0.5), 0.5);
        assert_eq!(clamp_world_scale(2.0), 2.0);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(clamp_world_scale(bad), WORLD_SCALE_DEFAULT, "scale {bad}");
            assert_eq!(translation_factor(bad), 1.0, "scale {bad}");
        }
    }

    #[test]
    fn larger_world_scale_shrinks_translation() {
        // world_scale > 1 makes the world appear larger: one real metre maps
        // to fewer game-world metres.
        assert_eq!(translation_factor(2.0), 0.5);
        assert_eq!(scale_offset([1.0, 0.0, 0.0], 2.0), [0.5, 0.0, 0.0]);
        assert_eq!(translation_factor(0.5), 2.0);
    }

    #[test]
    fn offset_roundtrips() {
        let offset = [0.25, -1.5, 3.0];
        for world_scale in [0.5, 0.75, 1.0, 1.25, 1.7, 2.0] {
            let back = unscale_offset(scale_offset(offset, world_scale), world_scale);
            for axis in 0..3 {
                assert!(
                    close(back[axis], offset[axis]),
                    "axis {axis} at {world_scale}"
                );
            }
        }
    }

    #[test]
    fn head_to_hand_ratio_is_invariant() {
        let head = [0.0, 1.6, 0.0];
        let hand = [0.3, 1.7, -0.2];
        let ipd_real = 0.063;
        let d_real = length([hand[0] - head[0], hand[1] - head[1], hand[2] - head[2]]);
        for world_scale in [0.5, 1.0, 1.5, 2.0] {
            let hand_game = scale_pose_position(hand, head, world_scale);
            let ipd_game = scale_ipd(ipd_real, world_scale);
            let d_game = length(hand_game);
            assert!(
                close(d_game / ipd_game, d_real / ipd_real),
                "world scale {world_scale}"
            );
        }
    }

    #[test]
    fn quad_keeps_convergence_and_angular_size() {
        let ipd = 0.063;
        let quad = [[0.0, 0.0, -1.5], [0.4, 0.0, 0.0], [0.0, 0.25, 0.0]];
        let dist = length(quad[0]);
        for world_scale in [0.5, 1.0, 1.7, 2.0] {
            let scaled = scale_quad_to_world_view(quad, world_scale);
            let ipd_scaled = scale_ipd(ipd, world_scale);
            let dist_scaled = length(scaled[0]);
            assert!(
                close(scaled[0][2] / ipd_scaled, quad[0][2] / ipd),
                "convergence at {world_scale}"
            );
            assert!(
                close(scaled[1][0] / dist_scaled, quad[1][0] / dist),
                "half width at {world_scale}"
            );
            assert!(
                close(scaled[2][1] / dist_scaled, quad[2][1] / dist),
                "half height at {world_scale}"
            );
        }
    }

    #[test]
    fn non_finite_components_become_zero() {
        assert_eq!(
            scale_offset([f32::NAN, 1.0, f32::INFINITY], 1.0),
            [0.0, 1.0, 0.0]
        );
        assert_eq!(
            unscale_offset([f32::NEG_INFINITY, 2.0, f32::NAN], 1.0),
            [0.0, 2.0, 0.0]
        );
        assert_eq!(
            scale_pose_position([f32::NAN, 2.0, 3.0], [0.0, 1.0, 1.0], 1.0),
            [0.0, 1.0, 2.0]
        );
        assert_eq!(
            scale_quad_to_world_view([[f32::NAN; 3]; 3], 1.0),
            [[0.0; 3]; 3]
        );
    }

    #[test]
    fn ipd_falls_back_for_bad_values() {
        assert_eq!(scale_ipd(0.0, 1.0), 0.063);
        assert_eq!(scale_ipd(-1.0, 1.0), 0.063);
        assert_eq!(scale_ipd(f32::NAN, 1.0), 0.063);
        assert_eq!(scale_ipd(f32::INFINITY, 1.0), 0.063);
        assert!(close(scale_ipd(0.063, 2.0), 0.0315));
    }

    #[test]
    fn pose_position_is_scaled_relative_to_the_origin() {
        let relative = scale_pose_position([2.0, 1.0, -1.0], [1.0, 1.0, 1.0], 2.0);
        assert_eq!(relative, [0.5, 0.0, -1.0]);
    }
}
