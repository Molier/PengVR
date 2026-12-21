// Adapted from egaliTechnology/larp-vr crates/larp-gpu/src/vr/center.rs at 9ead949 (GPL-3.0)
//! Level recentre (keep gravity, yaw-only) and LOCAL-space bookkeeping for kept/generated frames.
//!
//! Upstream header: "Capture one LOCAL origin per request. Keep the compositor's gravity axis and
//! the headset's live pitch and roll, even when the user presses F8 tilted." A kept or generated
//! frame can arrive after a LOCAL change even when its submission time is new, so frames are
//! compared with the space (epoch) they were made in via [`current_pose`].
//!
//! Quaternions are `[x, y, z, w]` (OpenXR right-handed Y-up, -Z forward). The quaternion
//! arithmetic reuses `crate::stereo::orient::{qmul, qconj, qrot, qnorm}`; [`quat_to_ypr`],
//! [`wrap_pi`] and [`q_from_z_roll`] are ported from the same upstream crate
//! (`crates/larp-gpu/src/vr/mod.rs:2464-2490`, `:2416-2423`). No host types, no unsafe.

#![forbid(unsafe_code)]

use crate::stereo::orient::{qconj, qmul, qnorm, qrot};

/// Converts a unit quaternion to a column-major 3x3 rotation matrix.
///
/// Upstream `vr/mod.rs:2449-2460` (`q_to_mat3`).
fn q_to_mat3(q: [f32; 4]) -> [f32; 9] {
    let [x, y, z, w] = qnorm(q);
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (wx, wy, wz) = (w * x, w * y, w * z);
    [
        1.0 - 2.0 * (yy + zz),
        2.0 * (xy - wz),
        2.0 * (xz + wy),
        2.0 * (xy + wz),
        1.0 - 2.0 * (xx + zz),
        2.0 * (yz - wx),
        2.0 * (xz - wy),
        2.0 * (yz + wx),
        1.0 - 2.0 * (xx + yy),
    ]
}

/// Extracts `(yaw, pitch, roll)` in radians from an OpenXR orientation quaternion.
/// `yaw > 0` = looking left (+Y), `pitch > 0` = looking up (+X), `roll > 0` = tilting left (+Z).
///
/// Upstream `vr/mod.rs:2462-2475` (`quat_to_ypr`).
pub fn quat_to_ypr(q: [f32; 4]) -> (f32, f32, f32) {
    let m = q_to_mat3(q);
    let fx = -m[2];
    let fy = -m[5];
    let fz = -m[8];
    let yaw = (-fx).atan2(-fz);
    let pitch = fy.clamp(-1.0, 1.0).asin();
    // Right = col0 = (m[0], m[3], m[6]), Up = col1 = (m[1], m[4], m[7]).
    // Tilting head left (+Z) raises right vector (+m[3] > 0).
    let roll = m[3].atan2(m[4]);
    (yaw, pitch, roll)
}

/// Rotation about +Z by `roll` radians.
///
/// Upstream `vr/mod.rs:2487-2490` (`q_from_z_roll`).
fn q_from_z_roll(roll: f32) -> [f32; 4] {
    let h = roll * 0.5;
    [0.0, 0.0, h.sin(), h.cos()]
}

/// The yaw-only quaternion of `q`: projects +Z onto the XZ plane and keeps only the heading.
/// A nearly vertical gaze has no reliable heading and yields `None`.
///
/// Upstream `center.rs:5-23` (`horizontal`).
pub fn horizontal(q: [f32; 4]) -> Option<[f32; 4]> {
    let [x, y, z, w] = q;
    if !(0.99..1.01).contains(&(x * x + y * y + z * z + w * w)) {
        return None;
    }
    // Project +Z onto XZ. A nearly vertical gaze has no reliable heading.
    let dx = 2.0 * (x * z + w * y);
    let dz = w * w + z * z - x * x - y * y;
    if dx * dx + dz * dz < 0.01 {
        return None;
    }
    let (y, w) = (0.5 * dx.atan2(dz)).sin_cos();
    Some([0.0, y, 0.0, w])
}

/// The capturable LOCAL origin: a level heading, captured once per request.
///
/// Upstream `center.rs:25-55` (`Center`, `update` at `:34-54`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Center {
    /// The captured level heading (yaw only).
    pub heading: Option<[f32; 4]>,
    /// A request (or the first capture) is waiting for a usable pose.
    pending: bool,
}

impl Center {
    /// Whether a capture request is still waiting for a valid pose.
    pub const fn pending(&self) -> bool {
        self.pending
    }

    /// Steps the origin capture. `request` is a user recentre (or an initial need); a concurrent
    /// second request stays pending for the next tick. Cached tracking samples are fine for
    /// display, never for a new origin: with `six_dof` a missing `position` refuses the capture,
    /// and a non-finite position refuses it too. Returns `true` on the tick the heading commits.
    ///
    /// Upstream `center.rs:34-54`.
    pub fn update(
        &mut self,
        request: bool,
        orientation: Option<[f32; 4]>,
        position: Option<[f32; 3]>,
        six_dof: bool,
    ) -> bool {
        self.pending |= request || self.heading.is_none();
        if !self.pending || (six_dof && position.is_none()) {
            return false;
        }
        if position.is_some_and(|p| !p.iter().all(|v| v.is_finite())) {
            return false;
        }
        let Some(heading) = orientation.and_then(horizontal) else {
            return false;
        };
        self.heading = Some(heading);
        self.pending = false;
        true
    }
}

/// A kept or generated frame can arrive after a LOCAL change even when its submission time is
/// new. Compare the space (epoch) captured with the frame's original pose: the pose is only valid
/// while its stamp's epoch still equals the current space.
///
/// Upstream `center.rs:57-64` (`current_pose`).
pub fn current_pose(stamp: Option<(u32, [f32; 4])>, space: u32) -> Option<[f32; 4]> {
    stamp.and_then(|(epoch, q)| (epoch == space).then_some(q))
}

/// Rotates a displacement given in LOCAL space by the inverse of the camera's heading basis.
///
/// Matches the axes used by the title camera: level on foot in first person (`level == true`),
/// pitched and rolled in vehicles and third person (`level == false`). The displacement is
/// already in LOCAL space.
///
/// Upstream `center.rs:66-83` (`camera_offset`).
pub fn camera_offset(head: [f32; 4], delta: [f32; 3], level: bool) -> [f32; 3] {
    let basis = if level {
        // The near-vertical cutoff applies only when acquiring an origin. Use
        // the same live yaw as the drawn camera throughout the rest of play.
        let (y, w) = (0.5 * quat_to_ypr(head).0).sin_cos();
        [0.0, y, 0.0, w]
    } else {
        let (_yaw, _pitch, roll) = quat_to_ypr(head);
        qnorm(qmul(head, q_from_z_roll(-roll)))
    };
    qrot(qconj(basis), delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Identity quaternion `[x, y, z, w]`.
    const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    /// Wraps an angle in radians to `[-pi, pi]` (upstream `vr/mod.rs:2477-2485`).
    fn wrap_pi(mut a: f32) -> f32 {
        while a > std::f32::consts::PI {
            a -= std::f32::consts::TAU;
        }
        while a < -std::f32::consts::PI {
            a += std::f32::consts::TAU;
        }
        a
    }

    /// Upstream test helper (`center.rs:90-106`): yaw about +Y, pitch about +X, roll about +Z.
    fn pose(yaw: f32, pitch: f32, roll: f32) -> [f32; 4] {
        let (y, w) = (yaw * 0.5).sin_cos();
        let facing = [0.0, y, 0.0, w];
        let (x, w) = (pitch * 0.5).sin_cos();
        let tilt = [x, 0.0, 0.0, w];
        qmul(qmul(facing, tilt), q_from_z_roll(roll))
    }

    /// Ported from upstream `center.rs:108-116`.
    #[test]
    fn local_change_rejects_old_stamps_and_manual_rebase_keeps_them() {
        let captured = Some((4, pose(1.0, -0.5, 0.3)));
        let mut center = Center::default();
        assert!(center.update(true, Some(IDENTITY), None, false));
        assert!(current_pose(captured, 4).is_some());
        assert!(current_pose(captured, 5).is_none());
        assert!(current_pose(None, 5).is_none());
    }

    /// Ported from upstream `center.rs:118-143`.
    #[test]
    fn tilted_reset_is_level_and_does_not_follow_the_next_frames() {
        for yaw in [-3.12, -1.54, 0.0, 0.4, 3.12] {
            for pitch in [-0.75, 0.0, 0.57] {
                for roll in [-0.45, 0.0, 0.6] {
                    let mut center = Center::default();
                    let head = pose(yaw, pitch, roll);
                    let pos = Some([0.3, 1.65, -2.0]);
                    assert!(center.update(false, Some(head), pos, true));
                    for i in 0..=16 {
                        let amount = i as f32 / 16.0;
                        let next = pose(
                            yaw + amount * 0.25,
                            pitch * (1.0 - amount),
                            roll * (1.0 - amount),
                        );
                        assert!(!center.update(false, Some(next), pos, true));
                        let (y, p, r) = quat_to_ypr(qmul(qconj(center.heading.unwrap()), next));
                        assert!(wrap_pi(y - amount * 0.25).abs() < 1e-5);
                        assert!((p - pitch * (1.0 - amount)).abs() < 1e-5);
                        assert!((r - roll * (1.0 - amount)).abs() < 1e-5);
                    }
                }
            }
        }
    }

    /// Ported from upstream `center.rs:145-160` (`XrQuaternionf::IDENTITY` -> `IDENTITY`,
    /// `XrQuaternionf::default()` -> the zero quaternion).
    #[test]
    fn request_survives_dropouts_and_vertical_gaze_and_commits_once() {
        let mut center = Center::default();
        let valid = Some(pose(1.0, -0.5, 0.3));
        let pos = Some([0.2, 1.6, 0.7]);
        assert!(center.update(false, Some(IDENTITY), pos, true));
        assert!(!center.update(true, None, pos, true));
        assert!(!center.update(false, valid, None, true));
        assert!(!center.update(false, valid, Some([f32::NAN; 3]), true));
        assert!(!center.update(false, Some([0.0; 4]), pos, true));
        assert!(!center.update(false, Some(pose(0.0, 1.57, 0.1)), pos, true));
        assert_eq!(center.heading.unwrap()[3], 1.0);
        assert!(center.update(false, valid, pos, true));
        assert!(!center.update(false, valid, pos, true));
        assert!(center.update(true, valid, None, false));
    }

    /// Ported from upstream `center.rs:162-181`.
    #[test]
    fn on_foot_lateral_and_vertical_lean_do_not_depend_on_head_tilt() {
        let yaw = 1.1;
        let level = pose(yaw, 0.0, 0.0);
        let head = pose(yaw, -0.72, 0.45);
        for delta in [[0.0; 3], [0.2, 0.0, -0.3], [0.0, 0.15, 0.0]] {
            let room = qrot(level, delta);
            for h in [head, pose(yaw, 85f32.to_radians(), 0.2)] {
                let actual = camera_offset(h, room, true);
                for j in 0..3 {
                    assert!((actual[j] - delta[j]).abs() < 1e-5);
                }
            }
            let tilted = qrot(pose(yaw, -0.72, 0.0), delta);
            let vehicle = camera_offset(head, tilted, false);
            for j in 0..3 {
                assert!((vehicle[j] - delta[j]).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn horizontal_keeps_only_level_heading_and_rejects_bad_quaternions() {
        for yaw in [-3.0, -1.0, 0.0, 0.5, 2.5] {
            for pitch in [-0.8, 0.0, 0.6] {
                for roll in [-0.5, 0.0, 0.7] {
                    let q = pose(yaw, pitch, roll);
                    let level = horizontal(q).expect("valid pose has a heading");
                    assert_eq!(level[0], 0.0);
                    assert_eq!(level[2], 0.0);
                    assert!(
                        (level[0] * level[0]
                            + level[1] * level[1]
                            + level[2] * level[2]
                            + level[3] * level[3]
                            - 1.0)
                            .abs()
                            < 1e-5
                    );
                    let (got_yaw, got_pitch, got_roll) = quat_to_ypr(level);
                    assert!(wrap_pi(got_yaw - yaw).abs() < 1e-5, "{yaw} {got_yaw}");
                    assert!(got_pitch.abs() < 1e-5);
                    assert!(got_roll.abs() < 1e-5);
                }
            }
        }
        // Non-unit, zero, NaN and vertical quaternions have no heading.
        assert_eq!(horizontal([0.0; 4]), None);
        assert_eq!(horizontal([1.5, 0.0, 0.0, 0.0]), None);
        assert_eq!(horizontal([f32::NAN, 0.0, 0.0, 1.0]), None);
        assert_eq!(horizontal(pose(0.0, 1.57, 0.0)), None);
        assert_eq!(horizontal(pose(0.0, -1.57, 0.0)), None);
    }

    #[test]
    fn center_default_waits_for_first_pose_and_keeps_pending_on_dropouts() {
        let mut center = Center::default();
        assert!(!center.pending());
        assert_eq!(center.heading, None);
        // No pose yet: stays pending, no commit.
        assert!(!center.update(false, None, None, false));
        assert!(center.pending());
        // First valid orientation commits the initial origin without an explicit request.
        assert!(center.update(false, Some(IDENTITY), None, false));
        assert!(!center.pending());
        assert_eq!(center.heading, Some(IDENTITY));
        // A request that finds no orientation keeps pending until a tick with a valid one.
        assert!(!center.update(true, None, None, false));
        assert!(center.pending());
        assert!(center.update(false, Some(IDENTITY), None, false));
        assert!(!center.pending());
    }

    #[test]
    fn new_origin_is_yaw_only_and_ignores_live_pitch_roll() {
        let mut center = Center::default();
        let head = pose(-0.9, -0.6, 0.4);
        assert!(center.update(true, Some(head), Some([0.0, 1.7, 0.0]), true));
        let heading = center.heading.unwrap();
        assert_eq!(heading[0], 0.0);
        assert_eq!(heading[2], 0.0);
        // The captured heading matches the head's yaw, not its pitch or roll.
        let (yaw, _, _) = quat_to_ypr(head);
        let (hyaw, hpitch, hroll) = quat_to_ypr(heading);
        assert!(wrap_pi(hyaw - yaw).abs() < 1e-5);
        assert!(hpitch.abs() < 1e-5);
        assert!(hroll.abs() < 1e-5);
    }

    #[test]
    fn camera_offset_zero_delta_and_non_finite_inputs_stay_finite() {
        let head = pose(0.7, -0.4, 0.3);
        assert_eq!(camera_offset(head, [0.0; 3], true), [0.0; 3]);
        assert_eq!(camera_offset(head, [0.0; 3], false), [0.0; 3]);
        // A zero (invalid) head quaternion normalises to identity: the delta passes through.
        let out = camera_offset([0.0; 4], [0.2, 0.1, -0.3], true);
        assert!(
            (out[0] - 0.2).abs() < 1e-5
                && (out[1] - 0.1).abs() < 1e-5
                && (out[2] + 0.3).abs() < 1e-5
        );
    }
}
