// Adapted from egaliTechnology/larp-vr crates/larp-hle/src/arm_ik.rs at 9ead949 (GPL-3.0), itself adapted from
// kestrel-next (GPL-3.0-or-later). Quaternion helper `qfrom_columns` follows kestrel-next
// crates/kn-hle/src/arms.rs via arm_ik.rs:236-272. Wrist tilt, grip offset validity and the tracking gate are
// egaliTechnology/larp-vr crates/larp-gpu/src/vr/mod.rs at 9ead949 (GPL-3.0) lines 5518-5566.
// VI-XR changes: the title world-space packed coordinates (`world()` in arm_ik.rs:48-54) and the OpenXR pose
// sampling stay with the host; callers pass plain vectors and an already-built camera/player basis. Arithmetic is
// upstream's, operation for operation.
//! From a controller grip sample to the arm IK's target: where the wrist is and which way the hand points, in the
//! player's model space.
//!
//! Upstream works in the title's world space: the grip offset and pointing axes come in the unrolled camera basis
//! (+x right, +y up, -z ahead) and are mapped into the player actor's local axes, with the hand's aim axis as the
//! rotation's local +x. A camera that has pulled back from the body (third-person: takedowns, climbs, cover) is
//! rejected so the arms fall back to the animation.

use super::aim::normalize;
use super::qmath::{cross3, dot3, quat_mul, quat_norm, quat_rotate_vec};

pub type V3 = [f32; 3];
pub type Q = [f32; 4];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn length(a: V3) -> f32 {
    dot3(&a, &a).sqrt()
}

/// A controller grip sample in the camera's unrolled basis (OpenXR grip pose minus the head roll).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GripPose {
    /// Wrist offset from the head, metres.
    pub offset: V3,
    /// Controller pointing direction (OpenXR -z of the grip pose).
    pub forward: V3,
    /// Controller up direction (OpenXR +y of the grip pose).
    pub up: V3,
}

/// Where the arm IK should put the wrist, and the hand's orientation in model space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WristTarget {
    pub wrist: V3,
    /// Hand rotation; local +x is the barrel/pointing axis.
    pub rotation: Q,
}

/// `arm_ik.rs:56-59` (`basis`): a camera or actor basis whose rows are near unit length and right-handed.
pub fn camera_basis(rows: &[V3; 3]) -> Option<[V3; 3]> {
    let a = *rows;
    (a.iter().all(|&v| (0.94..1.06).contains(&length(v)))
        && dot3(&cross3(&a[0], &a[1]), &a[2]) > 0.90)
        .then_some(a)
}

/// `arm_ik.rs:68-73` (the first-person test inside `convert`): the camera sits over the actor's body (within
/// 2.75 m and 0.85 m horizontally); third-person pullbacks fall outside.
pub fn first_person_origin(origin: V3) -> bool {
    (0.0..2.75).contains(&length(origin)) && origin[0].hypot(origin[1]) <= 0.85
}

/// The turn whose matrix has columns `x y z` (orthonormal). `arm_ik.rs:236-272` (`qfrom_columns`).
pub(super) fn qfrom_columns(x: &V3, y: &V3, z: &V3) -> Q {
    let (m00, m11, m22) = (x[0], y[1], z[2]);
    let trace = m00 + m11 + m22;
    let mut q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (y[2] - z[1]) / s,
            (z[0] - x[2]) / s,
            (x[1] - y[0]) / s,
            0.25 * s,
        ]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [
            0.25 * s,
            (y[0] + x[1]) / s,
            (z[0] + x[2]) / s,
            (y[2] - z[1]) / s,
        ]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [
            (y[0] + x[1]) / s,
            0.25 * s,
            (z[1] + y[2]) / s,
            (z[0] - x[2]) / s,
        ]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [
            (z[0] + x[2]) / s,
            (z[1] + y[2]) / s,
            0.25 * s,
            (x[1] - y[0]) / s,
        ]
    };
    quat_norm(&mut q);
    q
}

/// `arm_ik.rs:61-79` (`convert`): camera basis rows `[right, forward, up]`, the actor's `[right, forward, up]` axes,
/// camera and actor origins in one world space, and one grip sample. None when a basis is not a rotation, the camera
/// is not over the body, the grip axes are degenerate, or the wrist would land 3 m or more from the actor origin.
pub fn grip_target(
    camera: &[V3; 3],
    player: &[V3; 3],
    camera_origin: V3,
    player_origin: V3,
    grip: &GripPose,
) -> Option<WristTarget> {
    let [r, f, u] = camera_basis(camera)?;
    let axes = camera_basis(player)?;
    let origin = sub(camera_origin, player_origin);
    if !first_person_origin(origin) {
        return None;
    }
    let local = |v: V3| -> V3 { [dot3(&axes[0], &v), dot3(&axes[1], &v), dot3(&axes[2], &v)] };
    // Camera basis (+x right, +y up, -z ahead) to world.
    let game = |v: V3| add(scale(r, v[0]), sub(scale(u, v[1]), scale(f, v[2])));
    let ahead = normalize(local(game(grip.forward)))?;
    let right = normalize(cross3(&ahead, &local(game(grip.up))))?;
    let up = cross3(&right, &ahead);
    let rotation = qfrom_columns(&ahead, &up, &right);
    // The wrist sits 7 cm behind the OpenXR grip point along the aim axis.
    let wrist = sub(local(add(origin, game(grip.offset))), scale(ahead, 0.07));
    (length(wrist) < 3.0).then_some(WristTarget { wrist, rotation })
}

/// `vr/mod.rs:5551-5552` (`update_grips`): grip samples are only used with live tracking, arms enabled, on foot
/// (not in a vehicle, not third person).
pub fn grip_tracking_active(
    tracking_live: bool,
    arms_enabled: bool,
    in_vehicle: bool,
    third_person: bool,
) -> bool {
    tracking_live && arms_enabled && !in_vehicle && !third_person
}

/// `vr/mod.rs:5563-5566`: a grip offset is used when its squared length is in `0.0001..2.56` (1 cm to 1.6 m).
/// Upstream also drops samples older than 100 ms (`vr/mod.rs:5588`); the clock is the host's.
pub fn grip_offset_valid(offset: V3) -> bool {
    let distance = offset.iter().map(|x| x * x).sum::<f32>();
    (0.0001..2.56).contains(&distance)
}

/// `vr/mod.rs:5520` (`set_wrist_pitch_deg`): the Wrist Pitch option is clamped to +-90 degrees.
pub fn clamp_wrist_pitch(deg: i32) -> i32 {
    deg.clamp(-90, 90)
}

/// `vr/mod.rs:5533-5544` (`wrist_tilt`): the user's Wrist Pitch trim about the grip's x axis; the right hand also
/// gets a -10 degree yaw so its weapon bone points along the controller aim axis.
pub fn wrist_tilt(pitch_deg: f32, right_hand: bool) -> Q {
    let half_p = 0.5 * pitch_deg.to_radians();
    let qp = [half_p.sin(), 0.0, 0.0, half_p.cos()];
    if right_hand {
        let half_y = 0.5 * (-10.0_f32).to_radians();
        let qy = [0.0, half_y.sin(), 0.0, half_y.cos()];
        let mut q = quat_mul(&qy, &qp);
        quat_norm(&mut q);
        q
    } else {
        qp
    }
}

/// The pointing direction a wrist rotation gives (local +x), for tests and hosts.
pub fn pointing_dir(rotation: Q) -> V3 {
    quat_rotate_vec(&rotation, &[1.0, 0.0, 0.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: [V3; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    fn close(a: V3, b: V3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4)
    }

    fn grip() -> GripPose {
        GripPose {
            offset: [0.2, -0.3, -0.4],
            forward: [0.0, 0.0, -1.0],
            up: [0.0, 1.0, 0.0],
        }
    }

    /// `arm_ik.rs:1152-1169`: the upstream camera/player test, with its packed offsets already unpacked
    /// (camera world `[16.1, 2.0, 1.6]`, player `[16.0, 2.0, 0.0]`, so origin `[0.1, 0.0, 1.6]`).
    #[test]
    fn camera_and_player_axes_give_the_wrist_and_rotation() {
        let cam_origin = [16.1, 2.0, 1.6];
        let pl_origin = [16.0, 2.0, 0.0];
        let t = grip_target(&ID, &ID, cam_origin, pl_origin, &grip()).unwrap();
        assert!(close(t.wrist, [0.3, 0.33, 1.3]), "{:?}", t.wrist);
        assert!(close(pointing_dir(t.rotation), [0.0, 1.0, 0.0]));
        assert!(close(
            quat_rotate_vec(&t.rotation, &[0.0, 1.0, 0.0]),
            [0.0, 0.0, 1.0]
        ));
        // Camera turned 90 degrees: the target follows its basis.
        let cam = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let t = grip_target(&cam, &ID, cam_origin, pl_origin, &grip()).unwrap();
        assert!(close(t.wrist, [-0.23, 0.2, 1.3]), "{:?}", t.wrist);
    }

    #[test]
    fn third_person_and_far_origins_are_refused() {
        let g = grip();
        // Camera 100 m away.
        assert!(grip_target(&ID, &ID, [100.0, 2.0, 1.6], [0.0, 0.0, 0.0], &g).is_none());
        // Takedown-style pullback: 1.5 m behind, total distance under 2.75 m.
        assert!(grip_target(&ID, &ID, [-1.5, 0.5, 1.6], [0.0, 0.0, 0.0], &g).is_none());
        // Camera well past the 2.75 m limit.
        assert!(grip_target(&ID, &ID, [3.0, 0.0, 1.6], [0.0, 0.0, 0.0], &g).is_none());
        // Upstream's gate is a half-open range `0.0..2.75`: a camera exactly on the actor origin passes it.
        assert!(grip_target(&ID, &ID, [0.0, 0.0, 0.0], [0.0; 3], &g).is_some());
        // Skewed basis row.
        let bad = [[1.5, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        assert!(grip_target(&bad, &ID, [0.1, 0.0, 1.6], [0.0; 3], &g).is_none());
        // Left-handed basis.
        let mirror = [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        assert!(grip_target(&mirror, &ID, [0.1, 0.0, 1.6], [0.0; 3], &g).is_none());
    }

    #[test]
    fn degenerate_grip_axes_are_refused() {
        let mut g = grip();
        g.forward = [0.0; 3];
        assert!(grip_target(&ID, &ID, [0.1, 0.0, 1.6], [0.0; 3], &g).is_none());
        let mut g = grip();
        g.up = [0.0, 0.0, -1.0]; // parallel to forward: no right axis
        assert!(grip_target(&ID, &ID, [0.1, 0.0, 1.6], [0.0; 3], &g).is_none());
        let mut g = grip();
        g.offset = [f32::NAN, 0.0, 0.0];
        assert!(grip_target(&ID, &ID, [0.1, 0.0, 1.6], [0.0; 3], &g).is_none());
    }

    #[test]
    fn tracking_gate_and_offset_validity() {
        assert!(grip_tracking_active(true, true, false, false));
        assert!(!grip_tracking_active(true, true, true, false), "vehicle");
        assert!(
            !grip_tracking_active(true, true, false, true),
            "third person"
        );
        assert!(!grip_tracking_active(false, true, false, false));
        assert!(!grip_tracking_active(true, false, false, false));
        assert!(grip_offset_valid([0.2, -0.3, -0.4]));
        assert!(!grip_offset_valid([0.0, 0.0, 0.0]), "too close");
        assert!(!grip_offset_valid([0.0, 1.7, 0.0]), "too far");
        assert!(!grip_offset_valid([f32::NAN, 0.0, 0.0]));
    }

    #[test]
    fn wrist_pitch_clamp_and_tilt() {
        assert_eq!(clamp_wrist_pitch(-120), -90);
        assert_eq!(clamp_wrist_pitch(200), 90);
        assert_eq!(clamp_wrist_pitch(-15), -15);
        // Positive pitch tilts the pointing axis (-z) upward (README: positive = upward).
        let q = wrist_tilt(30.0, false);
        let fwd = quat_rotate_vec(&q, &[0.0, 0.0, -1.0]);
        assert!(
            (fwd[1] - 30.0_f32.to_radians().sin()).abs() < 1e-5,
            "{fwd:?}"
        );
        assert!(fwd[2] < 0.0);
        // Negative pitch tilts it downward.
        let q = wrist_tilt(-30.0, false);
        assert!(quat_rotate_vec(&q, &[0.0, 0.0, -1.0])[1] < 0.0);
        // The right hand adds a -10 degree yaw; the left does not.
        let l = wrist_tilt(0.0, false);
        assert!(close(
            quat_rotate_vec(&l, &[0.0, 0.0, -1.0]),
            [0.0, 0.0, -1.0]
        ));
        let r = wrist_tilt(0.0, true);
        let fwd = quat_rotate_vec(&r, &[0.0, 0.0, -1.0]);
        assert!(
            (fwd[0] - 10.0_f32.to_radians().sin()).abs() < 1e-4,
            "{fwd:?}"
        );
        assert!((fwd[2] + 10.0_f32.to_radians().cos()).abs() < 1e-4);
        // A zero pitch, left hand is the identity.
        assert_eq!(wrist_tilt(0.0, false), [0.0, 0.0, 0.0, 1.0]);
    }
}
