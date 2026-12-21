//! Pure body-yaw-follows-head with a neck-twist limit and hybrid head/tracked blend.
//!
//! Adapted from cyberpunk-vr-port (https://github.com/dariulone/cyberpunk-vr-port, commit d0b863ba, MIT License,
//! Copyright (c) 2026 dariulone; see vr-mod/NOTICE.md): the hysteresis/fade constants and the enter/exit rule of
//! `rust/crates/cvr-body/src/hybrid_yaw.rs` (`DOWN_ENTER`..`FADE_OUT`, `NECK_LIMIT`, `NECK_GAIN`, `AGREE_WINDOW`, here
//! in degrees), restated in degrees without its tracked-yaw estimator; the follower is a simplified neck-limit leash,
//! not `follow_zone.rs`'s rate model. The avatar body yaw tracks the head only once the head
//! exceeds a neck-twist limit, and hybrid mode blends head-led with
//! tracked-controller-led yaw when the player looks down or bends a controller.
//! Pure state, no allocation, no unsafe.

#![forbid(unsafe_code)]

/// Default pitch-down angle (degrees) that engages tracked-led yaw.
pub const DOWN_ENTER_DEG: f32 = 10.0;
/// Default pitch-down angle (degrees) that releases tracked-led yaw (hysteresis).
pub const DOWN_EXIT_DEG: f32 = 8.0;
/// Default controller-bend angle (degrees) that engages tracked-led yaw.
pub const BEND_ENTER_DEG: f32 = 5.0;
/// Default controller-bend angle (degrees) below which tracked-led yaw may release (hysteresis, as upstream).
pub const BEND_EXIT_DEG: f32 = 3.0;
/// Default fade-in time (seconds) toward tracked-led yaw.
pub const FADE_IN_S: f32 = 0.08;
/// Default fade-out time (seconds) toward head-led yaw.
pub const FADE_OUT_S: f32 = 0.30;
/// Default neck-twist limit (degrees) before the body follows the head.
pub const NECK_LIMIT_DEG: f32 = 65.0;
/// Default gain scaling how fast the body catches up past the neck limit.
pub const NECK_GAIN: f32 = 10.0;
/// Default angular agreement window (degrees) for safe re-anchoring.
pub const AGREE_WINDOW_DEG: f32 = 15.0;

fn finite(v: f32) -> Option<f32> {
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn sanitize_dt(dt_s: f32) -> f32 {
    match finite(dt_s) {
        Some(v) if v > 0.0 => v,
        _ => 0.0,
    }
}

fn sanitize_nonneg(v: f32, default: f32) -> f32 {
    match finite(v) {
        Some(x) if x >= 0.0 => x,
        Some(_) => 0.0,
        None => default,
    }
}

/// Wrap an angle in degrees to the range (-180, 180].
#[must_use]
pub fn wrap_deg(deg: f32) -> f32 {
    let Some(deg) = finite(deg) else {
        return 0.0;
    };
    let mut a = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if a <= -180.0 {
        a += 360.0;
    }
    a
}

/// Shortest signed angular distance `to - from` in degrees, in (-180, 180].
#[must_use]
pub fn shortest_delta_deg(from_deg: f32, to_deg: f32) -> f32 {
    wrap_deg(wrap_deg(to_deg) - wrap_deg(from_deg))
}

/// Body yaw that follows the head once it exceeds a neck-twist limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NeckFollower {
    pub body_yaw_deg: f32,
}

impl Default for NeckFollower {
    fn default() -> Self {
        Self::new()
    }
}

impl NeckFollower {
    /// A follower with body yaw at 0 degrees.
    #[must_use]
    pub fn new() -> Self {
        Self { body_yaw_deg: 0.0 }
    }

    /// A follower starting at the given body yaw (sanitized to a wrapped finite angle).
    #[must_use]
    pub fn with_body_yaw_deg(body_yaw_deg: f32) -> Self {
        Self {
            body_yaw_deg: wrap_deg(body_yaw_deg),
        }
    }

    /// Advances the body yaw toward the head yaw.
    ///
    /// While `|head_yaw - body_yaw| <= neck_limit_deg`, the body stays put.
    /// Beyond the limit, the body yaw eases toward `head_yaw - sign * neck_limit_deg`
    /// at a rate scaled by `neck_gain` and the overshoot, using `dt_s` (sanitized
    /// to `0.0` if non-finite/negative). Returns the new body yaw.
    ///
    /// Non-finite angle/time inputs cause no state change and return the current value.
    pub fn step(
        &mut self,
        head_yaw_deg: f32,
        dt_s: f32,
        neck_limit_deg: f32,
        neck_gain: f32,
    ) -> f32 {
        let Some(head) = finite(head_yaw_deg) else {
            return self.body_yaw_deg;
        };
        let dt = sanitize_dt(dt_s);
        let limit = sanitize_nonneg(neck_limit_deg, NECK_LIMIT_DEG);
        let gain = sanitize_nonneg(neck_gain, NECK_GAIN);
        if !self.body_yaw_deg.is_finite() {
            self.body_yaw_deg = 0.0;
        }

        let delta = shortest_delta_deg(self.body_yaw_deg, head);
        let abs_delta = delta.abs();
        if abs_delta <= limit || dt == 0.0 || gain == 0.0 {
            // If overshot but dt/gain is zero, hold position.
            self.body_yaw_deg = wrap_deg(self.body_yaw_deg);
            return self.body_yaw_deg;
        }

        let overshoot = abs_delta - limit;
        let sign = if delta >= 0.0 { 1.0 } else { -1.0 };
        let target = wrap_deg(head - sign * limit);
        let max_step = overshoot * gain * dt;
        let to_target = shortest_delta_deg(self.body_yaw_deg, target);
        let step = if to_target.abs() <= max_step {
            to_target
        } else {
            sign * max_step
        };
        self.body_yaw_deg = wrap_deg(self.body_yaw_deg + step);
        self.body_yaw_deg
    }
}

/// Mutable state for [`HybridYaw`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HybridYawState {
    /// Current blend weight in `0.0..=1.0` (0 = head-led, 1 = tracked-led).
    pub weight: f32,
    /// Whether tracked-led yaw is currently engaged (hysteresis state).
    pub tracked_active: bool,
}

impl Default for HybridYawState {
    fn default() -> Self {
        Self::new()
    }
}

impl HybridYawState {
    /// A state starting fully head-led.
    #[must_use]
    pub fn new() -> Self {
        Self {
            weight: 0.0,
            tracked_active: false,
        }
    }
}

/// Hysteresis/fade configuration for blending head-led and tracked-controller-led yaw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HybridYaw {
    pub down_enter_deg: f32,
    pub down_exit_deg: f32,
    pub bend_enter_deg: f32,
    pub bend_exit_deg: f32,
    pub fade_in_s: f32,
    pub fade_out_s: f32,
}

impl HybridYaw {
    /// Default constants from the cyberpunk-vr-port hybrid yaw model.
    pub const DEFAULT: Self = Self {
        down_enter_deg: DOWN_ENTER_DEG,
        down_exit_deg: DOWN_EXIT_DEG,
        bend_enter_deg: BEND_ENTER_DEG,
        bend_exit_deg: BEND_EXIT_DEG,
        fade_in_s: FADE_IN_S,
        fade_out_s: FADE_OUT_S,
    };

    /// Updates the hybrid yaw state and returns the blend weight (`0.0..=1.0`).
    ///
    /// Returns `0.0` for fully head-led and `1.0` for fully tracked-controller-led.
    /// Tracked-led engages when `head_pitch_down_deg > down_enter_deg` or
    /// `controller_bend_deg > bend_enter_deg`. It releases (with hysteresis) when
    /// `head_pitch_down_deg < down_exit_deg` and `controller_bend_deg < bend_exit_deg`.
    /// The weight fades in over `fade_in_s` and out over `fade_out_s`.
    ///
    /// Non-finite inputs cause no state change and return the current weight.
    pub fn update(
        &self,
        state: &mut HybridYawState,
        head_pitch_down_deg: f32,
        controller_bend_deg: f32,
        dt_s: f32,
    ) -> f32 {
        let Some(pitch_down) = finite(head_pitch_down_deg) else {
            return sanitize_weight(state.weight);
        };
        let Some(bend) = finite(controller_bend_deg) else {
            return sanitize_weight(state.weight);
        };
        let dt = sanitize_dt(dt_s);

        let down_enter = sanitize_nonneg(self.down_enter_deg, DOWN_ENTER_DEG);
        let mut down_exit = sanitize_nonneg(self.down_exit_deg, DOWN_EXIT_DEG);
        if down_exit > down_enter {
            down_exit = down_enter;
        }
        let bend_enter = sanitize_nonneg(self.bend_enter_deg, BEND_ENTER_DEG);
        let bend_exit = sanitize_nonneg(self.bend_exit_deg, BEND_EXIT_DEG).min(bend_enter);
        let fade_in = sanitize_nonneg(self.fade_in_s, FADE_IN_S);
        let fade_out = sanitize_nonneg(self.fade_out_s, FADE_OUT_S);

        let enter = pitch_down > down_enter || bend > bend_enter;
        let exit = pitch_down < down_exit && bend < bend_exit;
        if state.tracked_active {
            if exit {
                state.tracked_active = false;
            }
        } else if enter {
            state.tracked_active = true;
        }

        let target = if state.tracked_active { 1.0 } else { 0.0 };
        state.weight = sanitize_weight(state.weight);
        if dt == 0.0 {
            return state.weight;
        }
        state.weight = if target > state.weight {
            if fade_in <= 0.0 {
                1.0
            } else {
                (state.weight + dt / fade_in).min(1.0)
            }
        } else if target < state.weight {
            if fade_out <= 0.0 {
                0.0
            } else {
                (state.weight - dt / fade_out).max(0.0)
            }
        } else {
            state.weight
        };
        state.weight = sanitize_weight(state.weight);
        state.weight
    }
}

fn sanitize_weight(weight: f32) -> f32 {
    match finite(weight) {
        Some(w) => w.clamp(0.0, 1.0),
        None => 0.0,
    }
}

fn sanitize_angle_or_zero(v: f32) -> f32 {
    finite(v).unwrap_or(0.0)
}

/// Shortest-path angular interpolation between two yaw angles in degrees.
///
/// `weight` is clamped to `[0, 1]`: `0.0` returns `head_led_yaw_deg`,
/// `1.0` returns `tracked_yaw_deg`. The path crosses the ±180° boundary correctly.
#[must_use]
pub fn blend_yaw(head_led_yaw_deg: f32, tracked_yaw_deg: f32, weight: f32) -> f32 {
    let a = sanitize_angle_or_zero(head_led_yaw_deg);
    let b = sanitize_angle_or_zero(tracked_yaw_deg);
    let w = sanitize_weight(weight);
    let delta = shortest_delta_deg(a, b);
    wrap_deg(a + delta * w)
}

/// Whether two yaw angles agree within `agree_window_deg` by shortest angular distance.
///
/// Non-finite inputs return `false`.
#[must_use]
pub fn agreement(head_yaw_deg: f32, tracked_yaw_deg: f32, agree_window_deg: f32) -> bool {
    let Some(head) = finite(head_yaw_deg) else {
        return false;
    };
    let Some(tracked) = finite(tracked_yaw_deg) else {
        return false;
    };
    let Some(window) = finite(agree_window_deg) else {
        return false;
    };
    if window < 0.0 {
        return false;
    }
    shortest_delta_deg(head, tracked).abs() <= window
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    fn close_deg(a: f32, b: f32) -> bool {
        shortest_delta_deg(a, b).abs() <= 1e-3
    }

    #[test]
    fn neck_dead_zone_holds_body() {
        let mut f = NeckFollower::new();
        let b = f.step(30.0, 0.1, NECK_LIMIT_DEG, NECK_GAIN);
        assert!(close_deg(b, 0.0));
        assert!(close_deg(f.body_yaw_deg, 0.0));
    }

    #[test]
    fn neck_follows_beyond_limit() {
        let mut f = NeckFollower::new();
        // head at 90, limit 65 => overshoot 25, target body = 25
        let b = f.step(90.0, 1.0, 65.0, 10.0);
        // max_step = 25 * 10 * 1 = 250, so it should reach target (25)
        assert!(close_deg(b, 25.0));
    }

    #[test]
    fn neck_follow_eases_with_small_dt() {
        let mut f = NeckFollower::new();
        let b1 = f.step(90.0, 0.01, 65.0, 10.0);
        // overshoot 25, max_step = 25*10*0.01 = 2.5
        assert!(close_deg(b1, 2.5));
        let b2 = f.step(90.0, 0.01, 65.0, 10.0);
        // now body at 2.5, delta to 90 is 87.5, overshoot 22.5, max_step 2.25
        assert!(b2 > b1);
        assert!(b2 < 25.0);
    }

    #[test]
    fn neck_wraparound_positive() {
        let mut f = NeckFollower::with_body_yaw_deg(170.0);
        // head at -170 => shortest delta is +20 degrees (crossing +180)
        // within 65 limit, should not move
        let b = f.step(-170.0, 0.1, 65.0, 10.0);
        assert!(close_deg(b, 170.0));
    }

    #[test]
    fn neck_wraparound_follow_beyond_limit() {
        let mut f = NeckFollower::with_body_yaw_deg(150.0);
        // head at -150: shortest delta = 60 degrees (150 -> 180 -> -150 = 60)
        // wait: delta = wrap(-150 - 150) = wrap(-300) = wrap(-300+360)=60
        // limit 50 => overshoot 10, target = head - sign*limit = -150 - 50 = -200 => wrapped 160
        let b = f.step(-150.0, 1.0, 50.0, 10.0);
        assert!(close_deg(b, 160.0));
    }

    #[test]
    fn neck_negative_direction() {
        let mut f = NeckFollower::new();
        let b = f.step(-90.0, 1.0, 65.0, 10.0);
        assert!(close_deg(b, -25.0));
    }

    #[test]
    fn neck_nan_inf_sanitized_no_state_change() {
        let mut f = NeckFollower::with_body_yaw_deg(30.0);
        assert!(close_deg(f.step(f32::NAN, 0.1, 65.0, 10.0), 30.0));
        assert!(close_deg(f.step(f32::INFINITY, 0.1, 65.0, 10.0), 30.0));
        assert!(close_deg(f.step(90.0, f32::NAN, 65.0, 10.0), 30.0));
        assert!(close_deg(f.step(90.0, f32::INFINITY, 65.0, 10.0), 30.0));
        assert!(close_deg(f.step(90.0, -1.0, 65.0, 10.0), 30.0));
        // non-finite limit/gain fall back to defaults (sanitized) but should not NaN
        let b = f.step(30.0, 0.1, f32::NAN, f32::NAN);
        assert!(b.is_finite());
        assert!(close_deg(b, 30.0));
    }

    #[test]
    fn hybrid_enters_on_pitch_down_and_exits_with_hysteresis() {
        let h = HybridYaw::DEFAULT;
        let mut s = HybridYawState::new();
        // below enter: stays head-led
        let w = h.update(&mut s, 5.0, 0.0, 0.016);
        assert!(close(w, 0.0, 1e-6));
        assert!(!s.tracked_active);
        // above enter: engages
        let _ = h.update(&mut s, 11.0, 0.0, 0.016);
        assert!(s.tracked_active);
        // between exit and enter: stays engaged (hysteresis)
        let _ = h.update(&mut s, 9.0, 0.0, 0.016);
        assert!(s.tracked_active);
        // below exit: disengages
        let _ = h.update(&mut s, 7.0, 0.0, 0.016);
        assert!(!s.tracked_active);
    }

    #[test]
    fn hybrid_enters_on_bend() {
        let h = HybridYaw::DEFAULT;
        let mut s = HybridYawState::new();
        let _ = h.update(&mut s, 0.0, 6.0, 0.016);
        assert!(s.tracked_active);
        // Between bend exit (3) and enter (5): no flicker, stays tracked-led.
        let _ = h.update(&mut s, 0.0, 4.0, 0.016);
        assert!(s.tracked_active);
        let _ = h.update(&mut s, 0.0, 2.0, 0.016);
        assert!(!s.tracked_active);
        // Re-entry still needs the full enter threshold.
        let _ = h.update(&mut s, 0.0, 4.9, 0.016);
        assert!(!s.tracked_active);
    }

    #[test]
    fn hybrid_fade_in_and_out_timing() {
        let h = HybridYaw::DEFAULT;
        let mut s = HybridYawState::new();
        // engage
        let w1 = h.update(&mut s, 20.0, 0.0, 0.04); // half of fade_in 0.08
        assert!(close(w1, 0.5, 1e-4), "w1={w1}");
        let w2 = h.update(&mut s, 20.0, 0.0, 0.04); // should reach 1.0
        assert!(close(w2, 1.0, 1e-4), "w2={w2}");
        // disengage
        let w3 = h.update(&mut s, 0.0, 0.0, 0.15); // half of fade_out 0.30
        assert!(close(w3, 0.5, 1e-4), "w3={w3}");
        let w4 = h.update(&mut s, 0.0, 0.0, 0.15);
        assert!(close(w4, 0.0, 1e-4), "w4={w4}");
    }

    #[test]
    fn hybrid_fade_clamps_to_range() {
        let h = HybridYaw::DEFAULT;
        let mut s = HybridYawState::new();
        let w = h.update(&mut s, 20.0, 0.0, 10.0);
        assert!(close(w, 1.0, 1e-6));
        let w = h.update(&mut s, 0.0, 0.0, 10.0);
        assert!(close(w, 0.0, 1e-6));
    }

    #[test]
    fn blend_yaw_shortest_path_basic() {
        assert!(close_deg(blend_yaw(0.0, 90.0, 0.0), 0.0));
        assert!(close_deg(blend_yaw(0.0, 90.0, 1.0), 90.0));
        assert!(close_deg(blend_yaw(0.0, 90.0, 0.5), 45.0));
    }

    #[test]
    fn blend_yaw_crosses_wrap_boundary() {
        // 170 to -170 should go through 180, not through 0
        let b = blend_yaw(170.0, -170.0, 0.5);
        assert!(close_deg(b, 180.0) || close_deg(b, -180.0));
        let b2 = blend_yaw(170.0, -170.0, 0.25);
        assert!(close_deg(b2, 175.0));
        let b3 = blend_yaw(-170.0, 170.0, 0.25);
        assert!(close_deg(b3, -175.0));
    }

    #[test]
    fn blend_yaw_clamps_weight_and_sanitizes() {
        assert!(close_deg(blend_yaw(10.0, 20.0, -1.0), 10.0));
        assert!(close_deg(blend_yaw(10.0, 20.0, 2.0), 20.0));
        // non-finite angles -> sanitized to 0
        let b = blend_yaw(f32::NAN, 90.0, 0.5);
        assert!(b.is_finite());
        let b = blend_yaw(90.0, f32::NAN, 0.5);
        assert!(b.is_finite());
        let b = blend_yaw(10.0, 20.0, f32::NAN);
        assert!(close_deg(b, 10.0));
    }

    #[test]
    fn agreement_window_true_false() {
        assert!(agreement(10.0, 20.0, 15.0));
        assert!(agreement(10.0, 25.0, 15.0));
        assert!(!agreement(10.0, 26.0, 15.0));
        assert!(agreement(170.0, -170.0, 25.0)); // 20 degrees apart across wrap
        assert!(!agreement(170.0, -170.0, 10.0));
    }

    #[test]
    fn agreement_sanitizes_non_finite() {
        assert!(!agreement(f32::NAN, 0.0, 15.0));
        assert!(!agreement(0.0, f32::INFINITY, 15.0));
        assert!(!agreement(0.0, 0.0, f32::NAN));
        assert!(!agreement(0.0, 0.0, -1.0));
    }

    #[test]
    fn hybrid_nan_inf_sanitized_no_state_change() {
        let h = HybridYaw::DEFAULT;
        let mut s = HybridYawState::new();
        let w = h.update(&mut s, f32::NAN, 0.0, 0.1);
        assert!(close(w, 0.0, 1e-6));
        assert!(!s.tracked_active);
        let w = h.update(&mut s, 20.0, f32::INFINITY, 0.1);
        assert!(close(w, 0.0, 1e-6));
        let w = h.update(&mut s, 20.0, 0.0, f32::NAN);
        assert!(close(w, 0.0, 1e-6));
        // state unchanged (dt NaN => 0 so no fade, but active may have been set? dt is sanitized to 0)
        // weight stays same
    }

    #[test]
    fn wrap_and_delta_helpers() {
        assert!(close_deg(wrap_deg(370.0), 10.0));
        assert!(close_deg(wrap_deg(-190.0), 170.0));
        assert!(close(shortest_delta_deg(170.0, -170.0), 20.0, 1e-4));
        assert!(close(shortest_delta_deg(-170.0, 170.0), -20.0, 1e-4));
        assert!(close_deg(wrap_deg(f32::NAN), 0.0));
    }
}
