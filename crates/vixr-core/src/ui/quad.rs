//! live-diag2: placement of the world-locked flat-screen quad (the title's menu / loading picture before
//! any eye images exist, `larp-gpu` `vr::xr::place_quad`).
//!
//! OpenXR `XrCompositionLayerQuad`: the quad lies in its pose's XY plane with its FRONT face normal on
//! +Z, and "only the front face of the quad surface is visible; the back face is not visible and must
//! not be drawn by the runtime" (OpenXR 1.1 spec, XrCompositionLayerQuad). A quad placed `dist` m ahead
//! of a head with yaw `y` (OpenXR LOCAL: y up, -z forward, yaw positive to the left) must therefore be
//! oriented with the head's own yaw (its +Z points back at the head), NOT `y + PI` (which shows the
//! runtime the back face: SteamVR draws nothing, the menu is black).
//! Pure math, no clock, no I/O.

/// Quaternion `[x, y, z, w]` about +y by `yaw` radians.
pub fn yaw_quat(yaw: f32) -> [f32; 4] {
    let (s, c) = (yaw * 0.5).sin_cos();
    [0.0, s, 0.0, c]
}

/// Rotate `v` by the unit quaternion `q` (`[x, y, z, w]`, Hamilton).
pub fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = q;
    let u = [x, y, z];
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let t = cross(u, v).map(|c| 2.0 * c);
    let ut = cross(u, t);
    std::array::from_fn(|i| v[i] + w * t[i] + ut[i])
}

/// Yaw (radians, positive left) of the head's flattened forward (-z).
pub fn yaw_of(q: [f32; 4]) -> f32 {
    let f = rotate(q, [0.0, 0.0, -1.0]);
    (-f[0]).atan2(-f[2])
}

/// The quad's pose `dist` m ahead of `head` (at the head's height), its front (+Z) facing the head.
pub fn facing_pose(
    head_orientation: [f32; 4],
    head_position: [f32; 3],
    dist: f32,
) -> ([f32; 4], [f32; 3]) {
    let yaw = yaw_of(head_orientation);
    let forward = [-yaw.sin(), 0.0, -yaw.cos()];
    let position = [
        head_position[0] + forward[0] * dist,
        head_position[1],
        head_position[2] + forward[2] * dist,
    ];
    (yaw_quat(yaw), position)
}

/// Signed yaw difference `head - placed` in degrees, wrapped to [-180, 180).
pub fn yaw_delta_deg(head_yaw: f32, placed_yaw: f32) -> f32 {
    ((head_yaw - placed_yaw).to_degrees() + 180.0).rem_euclid(360.0) - 180.0
}

/// Whether the quad should be re-anchored in front of the head: the head turned more than `max_deg` away
/// from where it was placed, or moved more than `max_dist` m from the anchor.
pub fn needs_replace(yaw_delta_deg: f32, dist_m: f32, max_deg: f32, max_dist: f32) -> bool {
    yaw_delta_deg.abs() >= max_deg || dist_m > max_dist
}

/// Re-anchor threshold (deg) while only the flat quad is shown (menu / loading): live session 13
/// (2026-12-12 14:12:40) logged yaw_delta -47/-53 deg with the old 60 deg rule keeping the quad there.
pub const REPLACE_DEG: f32 = 35.0;

/// The dot of the quad's front normal (+Z) with the direction from the quad to the eye: > 0 means
/// the runtime sees the front face (drawn), <= 0 the back face (not drawn: black).
pub fn front_facing_dot(quad_orientation: [f32; 4], quad_position: [f32; 3], eye: [f32; 3]) -> f32 {
    let n = rotate(quad_orientation, [0.0, 0.0, 1.0]);
    let d = [
        eye[0] - quad_position[0],
        eye[1] - quad_position[1],
        eye[2] - quad_position[2],
    ];
    let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
    (n[0] * d[0] + n[1] * d[1] + n[2] * d[2]) / l
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(yaw_deg: f32, pitch_deg: f32) -> [f32; 4] {
        // yaw about +y then pitch about the turned x
        let (sy, cy) = (yaw_deg.to_radians() * 0.5).sin_cos();
        let (sp, cp) = (pitch_deg.to_radians() * 0.5).sin_cos();
        [cy * sp, sy * cp, -sy * sp, cy * cp]
    }

    #[test]
    fn quad_front_faces_the_head_at_any_yaw() {
        for yaw in [-170.0f32, -90.0, -47.0, 0.0, 33.0, 90.0, 179.0] {
            for pitch in [-30.0f32, 0.0, 25.0] {
                let h = head(yaw, pitch);
                let p = [0.3, 1.6, -0.2];
                let (q, at) = facing_pose(h, p, 2.5);
                let dot = front_facing_dot(q, at, p);
                assert!(dot > 0.99, "yaw {yaw} pitch {pitch}: front dot {dot}");
                // and it lies ahead of the head
                let f = rotate(h, [0.0, 0.0, -1.0]);
                let to = [at[0] - p[0], at[1] - p[1], at[2] - p[2]];
                assert!(f[0] * to[0] + f[2] * to[2] > 0.0);
            }
        }
    }

    #[test]
    fn the_old_plus_pi_orientation_shows_the_back_face() {
        // The pre-live-diag2 `yaw_quat(head_yaw + PI)`: the runtime sees the back face (not drawn).
        let h = head(-47.0, 0.0);
        let (_, at) = facing_pose(h, [0.0, 1.6, 0.0], 2.5);
        let old = yaw_quat(yaw_of(h) + std::f32::consts::PI);
        assert!(front_facing_dot(old, at, [0.0, 1.6, 0.0]) < -0.99);
    }

    #[test]
    fn identity_head_locked_quad_is_front_facing() {
        // `Xr::end`'s head-locked fallback: identity at (0, 0, -dist) in VIEW space (always visible).
        assert!(front_facing_dot([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, -2.5], [0.0; 3]) > 0.99);
    }

    #[test]
    fn replace_rule_matches_session_13_deltas() {
        // live session 13 yaw_delta_deg -47/-7/-53/-34/-31 at 2.5 m: re-anchor on the 47 and 53.
        let want = [
            (-47.0, true),
            (-7.0, false),
            (-53.0, true),
            (-34.0, false),
            (-31.0, false),
        ];
        for (d, r) in want {
            assert_eq!(needs_replace(d, 2.5, REPLACE_DEG, 4.0), r, "delta {d}");
        }
        assert!(needs_replace(0.0, 4.5, REPLACE_DEG, 4.0));
        // wraps: 170 deg vs -170 deg is 20 deg apart, not 340
        assert!((yaw_delta_deg(170f32.to_radians(), (-170f32).to_radians()) + 20.0).abs() < 1e-3);
    }

    #[test]
    fn yaw_round_trip() {
        for y in [-3.0f32, -1.0, 0.0, 0.5, 3.0] {
            assert!((yaw_of(yaw_quat(y)) - y).abs() < 1e-5);
        }
    }
}
