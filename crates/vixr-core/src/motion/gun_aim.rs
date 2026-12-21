// Adapted from egaliTechnology/larp-vr at 9ead949 (GPL-3.0):
// * crates/larp-gpu/src/vr/mod.rs: `look_target` (:295-301), the closed-loop aim correction (:3713-3763), the
//   head/aim decouple anchor (:3765-3771), the gun-aim gate (:3689-3695) and the aiming-eye shift (:4577-4605);
// * crates/larp-hle/src/vrcam.rs: `rot_z` (:81-88), the decoupled camera basis (:411-429), the reticle projection
//   (:438-447) and the move-yaw offset (:436).
// VI-XR changes: lifted out of the render loop and the title camera hook; angle wrap uses our `aim_check::wrap`.
//! Decoupled gun aiming: the head view follows the head while the title's aim camera follows the gun, plus the
//! red dot that shows where the title's aim ray is inside the head view.
//!
//! Upstream's rule: while a weapon is out (or LT is held) on foot, the drawn head view stops following the game
//! camera. The game camera is steered by a closed loop that compares the hand's look target with the sampled aim
//! reticle and applies half the error per game sample (clamped), while the drawn view is the entry basis rotated by
//! the user's real head delta. The title's aim ray is then projected into that view's tangent space as the red dot.

use super::aim_check::wrap;

pub type V3 = [f32; 3];

/// Settle time after gun aim starts before corrections are applied, milliseconds (`vr/mod.rs:3720-3722`).
pub const AIM_SETTLE_MS: u64 = 100;
/// Look distance used to build the hand's target point, metres (`vr/mod.rs:3737`).
pub const AIM_DIST_M: f32 = 12.0;
/// Dead zone on the aim error, radians (`vr/mod.rs:3756-3761`).
pub const AIM_ERROR_DEADZONE_RAD: f32 = 0.0015;
/// Fraction of the error applied per game sample (`vr/mod.rs:3756`).
pub const AIM_LOOP_GAIN: f32 = 0.5;
/// Bound on one correction, radians (`vr/mod.rs:3758-3761`).
pub const AIM_CORRECTION_MAX_RAD: f32 = 0.25;
/// Head pitch delta bound while decoupled, radians (`vr/mod.rs:3766`).
pub const DECOUPLE_PITCH_MAX_RAD: f32 = 1.35;
/// Reticle tangent coordinates are bounded to +-2 (`vrcam.rs:442-443`).
pub const RETICLE_MAX_TANGENT: f32 = 2.0;
/// Reticle drawn only when the aim ray is at least this aligned with the head forward (`vrcam.rs:441`).
pub const RETICLE_MIN_AZ: f32 = 0.15;
/// Left trigger level that counts as holding LT for gun aim (`vr/mod.rs:3694`).
pub const LT_AIM_THRESHOLD: f32 = 0.15;

fn dot(a: &V3, b: &V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `vr/mod.rs:295-301` (`look_target`): where the title camera should look, as `(right, up)` tangents. With a live
/// model attachment axis `[r, f, u]` (barrel in model space) it is `atan(r/f), atan(u/f)` when the barrel points
/// forward (`f > 0.15`); without it, the raw controller aim direction in the head frame when pointing ahead
/// (`raw.z < -0.5`).
pub fn look_target(axis: Option<V3>, raw: V3) -> Option<(f32, f32)> {
    match axis {
        Some([r, f, u]) => (f > RETICLE_MIN_AZ).then(|| ((r / f).atan(), (u / f).atan())),
        None => (raw[2] < -0.5).then(|| ((raw[0] / -raw[2]).atan(), (raw[1] / -raw[2]).atan())),
    }
}

/// `vr/mod.rs:3746-3763`: one sample of the closed loop. `want` is the hand's look target, `have` the title aim
/// sample, both `(right, up)` tangents. Returns the camera correction `(yaw, pitch)`: half the error, bounded,
/// zero inside the dead zone; the yaw sign is inverted because the title's camera yaw turns the other way.
pub fn aim_correction(want: (f32, f32), have: (f32, f32)) -> (f32, f32) {
    let err_r = want.0 - have.0;
    let err_u = want.1 - have.1;
    let (mut d_aim_y, mut d_aim_p) = (0.0f32, 0.0f32);
    if err_r.abs() > AIM_ERROR_DEADZONE_RAD {
        d_aim_y = (-err_r * AIM_LOOP_GAIN).clamp(-AIM_CORRECTION_MAX_RAD, AIM_CORRECTION_MAX_RAD);
    }
    if err_u.abs() > AIM_ERROR_DEADZONE_RAD {
        d_aim_p = (err_u * AIM_LOOP_GAIN).clamp(-AIM_CORRECTION_MAX_RAD, AIM_CORRECTION_MAX_RAD);
    }
    (d_aim_y, d_aim_p)
}

/// `vr/mod.rs:3689-3695`: whether motion gun aim runs this frame. `right_aim_valid` is the controller aim pose,
/// `weapon_out` a first-person weapon attachment (upstream requires both a weapon or a held LT).
pub fn gun_aim_active(
    in_vehicle: bool,
    motion_controls: bool,
    external_arms: bool,
    right_aim_valid: bool,
    weapon_out: bool,
    left_trigger: f32,
) -> bool {
    !in_vehicle
        && motion_controls
        && !external_arms
        && right_aim_valid
        && (weapon_out || left_trigger > LT_AIM_THRESHOLD)
}

/// `vr/mod.rs:3765-3771`: the head view's anchor while decoupled. On entry the current head `(yaw, pitch)` is
/// latched; each frame returns the head's offset from that anchor: yaw wrapped, pitch clamped to +-1.35 rad.
#[derive(Clone, Copy, Debug, Default)]
pub struct Decouple {
    anchor: Option<(f32, f32)>,
}

impl Decouple {
    pub fn new() -> Self {
        Self::default()
    }

    /// The offset `(dyaw, dpitch)` to apply to the latched camera basis; zero before the first frame.
    pub fn step(&mut self, head_yaw: f32, head_pitch: f32) -> (f32, f32) {
        let (hy0, hp0) = *self.anchor.get_or_insert((head_yaw, head_pitch));
        let rel_hy = wrap(head_yaw - hy0);
        let rel_hp = (head_pitch - hp0).clamp(-DECOUPLE_PITCH_MAX_RAD, DECOUPLE_PITCH_MAX_RAD);
        (rel_hy, rel_hp)
    }

    /// Forget the anchor (aim stopped; the next step re-latches).
    pub fn reset(&mut self) {
        self.anchor = None;
    }

    pub fn anchored(&self) -> bool {
        self.anchor.is_some()
    }
}

/// `vrcam.rs:81-88` (`rot_z`): rotate a vector's horizontal components about world +Z.
fn rot_z(v: V3, cos_y: f32, sin_y: f32) -> V3 {
    [
        v[0] * cos_y - v[1] * sin_y,
        v[0] * sin_y + v[1] * cos_y,
        v[2],
    ]
}

/// `vrcam.rs:411-429`: the decoupled head view from the latched anchor basis `[right, forward, up]`: pitch the
/// forward/up rows about the anchor right axis by `dpitch`, then turn all rows about world Z by `dyaw`.
pub fn decoupled_look(anchor: [V3; 3], dyaw: f32, dpitch: f32) -> [V3; 3] {
    let [right, fwd, up] = anchor;
    let (sp, cp) = dpitch.sin_cos();
    let fwd1 = [
        fwd[0] * cp + up[0] * sp,
        fwd[1] * cp + up[1] * sp,
        fwd[2] * cp + up[2] * sp,
    ];
    let up1 = [
        up[0] * cp - fwd[0] * sp,
        up[1] * cp - fwd[1] * sp,
        up[2] * cp - fwd[2] * sp,
    ];
    let (sy, cy) = dyaw.sin_cos();
    [
        rot_z(right, cy, sy),
        rot_z(fwd1, cy, sy),
        rot_z(up1, cy, sy),
    ]
}

/// `vrcam.rs:438-447`: the red dot. Project the title's aim forward vector into the head view's `[right, forward,
/// up]` tangent space; None when the aim ray is not ahead of the viewer (`az <= 0.15`). Coordinates are clamped to
/// +-2.
pub fn reticle_from_ray(
    aim_fwd: V3,
    head_right: V3,
    head_fwd: V3,
    head_up: V3,
) -> Option<(f32, f32)> {
    let ax = dot(&aim_fwd, &head_right);
    let ay = dot(&aim_fwd, &head_up);
    let az = dot(&aim_fwd, &head_fwd);
    if az > RETICLE_MIN_AZ {
        let tx = (ax / az).clamp(-RETICLE_MAX_TANGENT, RETICLE_MAX_TANGENT);
        let ty = (ay / az).clamp(-RETICLE_MAX_TANGENT, RETICLE_MAX_TANGENT);
        Some((tx, ty))
    } else {
        None
    }
}

/// `vrcam.rs:436`: keep left-stick movement head-oriented while the gun aims: the yaw from the title's aim
/// direction to the head direction, wrapped.
pub fn move_yaw_offset(head_yaw: f32, aim_yaw: f32) -> f32 {
    wrap(head_yaw - aim_yaw)
}

/// `vr/mod.rs:4586-4596`: the aiming eye's disparity target: right eye `+0.5`, left eye `-0.5`, off `0.0`.
pub fn aim_eye_target(aim_eye: u32) -> f32 {
    match aim_eye {
        1 => 0.5,
        2 => -0.5,
        _ => 0.0,
    }
}

/// `vr/mod.rs:4601-4605`: ease the aiming-eye disparity shift toward `target`, at half a unit per 120 ms, with the
/// frame delta capped at 100 ms.
pub fn eye_shift_step(current: f32, target: f32, dt_ms: f32) -> f32 {
    let dt = dt_ms.clamp(0.0, 100.0);
    let step = dt / 120.0 * 0.5;
    let diff = target - current;
    current + diff.clamp(-step, step)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// `vr/mod.rs:298-323` (`visible_model_overrides_high_right_controller`), with our correction in the loop.
    #[test]
    fn model_axis_overrides_the_controller_and_the_loop_settles() {
        let raw = [6.0, 5.0, -10.0];
        let normal = look_target(None, raw).unwrap();
        assert!(normal.0 > 0.5 && normal.1 > 0.4);
        assert_eq!(look_target(Some([0.0, 1.0, 0.0]), raw), Some((0.0, 0.0)));
        let goal = look_target(Some([-0.2, 0.8, -0.1]), raw).unwrap();
        assert!(close(goal.0, (-0.25f32).atan()) && close(goal.1, (-0.125f32).atan()));
        // The camera integrates the corrections toward the goal; the error falls every step.
        let mut camera = normal;
        for _ in 0..20 {
            let (dy, dp) = aim_correction(goal, camera);
            camera.0 -= dy; // upstream's yaw correction is sign-inverted for the camera
            camera.1 += dp;
        }
        // Upstream's test tolerance (0.001) without the dead zone; with the 1.5 mrad dead zone the settled
        // tangents stay within ~0.002 of the goal.
        assert!((camera.0.tan() + 0.25).abs() < 0.002, "{:?}", camera.0);
        assert!((camera.1.tan() + 0.125).abs() < 0.002, "{:?}", camera.1);
        assert!(look_target(Some([0.0, -1.0, 0.0]), raw).is_none());
        assert!(look_target(None, [0.0, 0.0, 0.2]).is_none());
        // Degenerate/NaN axis still returns None for a non-forward barrel and never NaN for a forward one.
        assert!(look_target(Some([0.0, f32::NAN, 0.0]), raw).is_none());
    }

    #[test]
    fn correction_has_a_dead_zone_gain_and_clamp() {
        // Half the error, yaw negated, pitch not.
        assert_eq!(aim_correction((0.10, 0.04), (0.0, 0.0)), (-0.05, 0.02));
        // Inside the dead zone (1.5 mrad): no move.
        assert_eq!(aim_correction((0.001, -0.001), (0.0, 0.0)), (0.0, 0.0));
        // Large error: clamped to 0.25 rad per sample.
        assert_eq!(aim_correction((2.0, -2.0), (0.0, 0.0)), (-0.25, -0.25));
        assert_eq!(aim_correction((0.0, 0.0), (1.0, 1.0)), (0.25, -0.25));
        // NaN error is left at zero (no sample applied).
        let (y, p) = aim_correction((f32::NAN, 0.0), (0.0, 0.0));
        assert!(y.is_finite() && p == 0.0);
    }

    #[test]
    fn gun_aim_gate_matches_upstream_terms() {
        assert!(
            gun_aim_active(false, true, false, true, true, 0.0),
            "weapon out"
        );
        assert!(
            gun_aim_active(false, true, false, true, false, 0.2),
            "LT held"
        );
        assert!(
            !gun_aim_active(false, true, false, true, false, 0.15),
            "LT at threshold"
        );
        assert!(
            !gun_aim_active(true, true, false, true, true, 1.0),
            "vehicle"
        );
        assert!(
            !gun_aim_active(false, false, false, true, true, 1.0),
            "motion off"
        );
        assert!(
            !gun_aim_active(false, true, true, true, true, 1.0),
            "external mod"
        );
        assert!(
            !gun_aim_active(false, true, false, false, true, 1.0),
            "no aim pose"
        );
    }

    #[test]
    fn decouple_anchor_and_reset() {
        let mut d = Decouple::new();
        assert_eq!(d.step(1.0, 0.2), (0.0, 0.0));
        assert!(d.anchored());
        assert!(close(d.step(1.5, 0.5).0, 0.5));
        assert!(close(d.step(1.5, 0.5).1, 0.3));
        // Pitch delta is bounded to +-1.35 rad; yaw wraps past pi.
        let (y, p) = d.step(1.0 + 3.0, 0.2 + 2.0);
        assert!(close(y, wrap(3.0)) && y.abs() <= core::f32::consts::PI);
        assert!(close(p, 1.35));
        d.reset();
        assert!(!d.anchored());
        // Re-anchors on the new pose.
        assert_eq!(d.step(-0.5, -0.2), (0.0, 0.0));
    }

    #[test]
    fn decoupled_look_pitches_then_yaws_the_anchor() {
        let anchor = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let look = decoupled_look(anchor, 0.0, 0.0);
        assert_eq!(look, anchor);
        // Pitch +90 about right: forward becomes up.
        let look = decoupled_look(anchor, 0.0, core::f32::consts::FRAC_PI_2);
        assert!(close(look[1][2], 1.0) && close(look[2][2], 0.0));
        // Yaw +90 about world Z: forward +Y becomes -X.
        let look = decoupled_look(anchor, core::f32::consts::FRAC_PI_2, 0.0);
        assert!(close(look[1][0], -1.0) && close(look[0][1], 1.0));
        // Any yaw/pitch stays orthonormal and finite.
        for dy in [-3.0f32, -1.0, 0.0, 0.7, 3.0] {
            for dp in [-1.35f32, 0.0, 0.5, 1.35] {
                let l = decoupled_look(anchor, dy, dp);
                for i in 0..3 {
                    assert!((dot(&l[i], &l[i]) - 1.0).abs() < 1e-5);
                    assert!(dot(&l[i], &l[(i + 1) % 3]).abs() < 1e-5);
                    assert!(l[i].iter().all(|v| v.is_finite()));
                }
            }
        }
    }

    #[test]
    fn reticle_projection_and_move_yaw_offset() {
        let r = [1.0, 0.0, 0.0];
        let f = [0.0, 1.0, 0.0];
        let u = [0.0, 0.0, 1.0];
        // Dead ahead: centre dot.
        assert_eq!(reticle_from_ray([0.0, 1.0, 0.0], r, f, u), Some((0.0, 0.0)));
        // 0.2 right, 0.8 forward, -0.1 up (model-axis test values).
        let (tx, ty) = reticle_from_ray([-0.2, 0.8, -0.1], r, f, u).unwrap();
        assert!(close(tx, -0.25) && close(ty, -0.125));
        // Behind / too far off-axis: no dot.
        assert!(reticle_from_ray([0.0, -1.0, 0.0], r, f, u).is_none());
        assert!(reticle_from_ray([1.0, 0.1, 0.0], r, f, u).is_none());
        // Extreme off-axis clamps to +-2.
        let (tx, ty) = reticle_from_ray([10.0, 0.2, -10.0], r, f, u).unwrap();
        assert_eq!((tx, ty), (2.0, -2.0));
        // Move yaw offset wraps.
        assert!(close(move_yaw_offset(0.2, -0.3), 0.5));
        assert!(close(move_yaw_offset(3.0, -3.0), wrap(6.0)));
    }

    #[test]
    fn eye_shift_targets_and_easing() {
        assert_eq!(aim_eye_target(0), 0.0);
        assert_eq!(aim_eye_target(1), 0.5);
        assert_eq!(aim_eye_target(2), -0.5);
        assert_eq!(aim_eye_target(9), 0.0);
        // The frame delta is capped at 100 ms: 100 ms moves 0.5 * 100 / 120; 12 ms moves 0.05.
        assert!(close(eye_shift_step(0.0, 0.5, 100.0), 0.5 * 100.0 / 120.0));
        assert!(close(eye_shift_step(0.0, 0.5, 12.0), 0.05));
        // Longer frames are capped at the 100 ms step.
        assert!(close(eye_shift_step(0.0, 0.5, 1e9), 0.5 * 100.0 / 120.0));
        // Zero or negative dt does not move.
        assert_eq!(eye_shift_step(0.1, -0.5, 0.0), 0.1);
        assert_eq!(eye_shift_step(0.1, -0.5, -5.0), 0.1);
        // Converges without overshoot.
        let mut s = 0.0;
        for _ in 0..50 {
            s = eye_shift_step(s, 0.5, 16.0);
            assert!(s <= 0.5 + 1e-6);
        }
        assert!((s - 0.5).abs() < 1e-4);
    }
}
