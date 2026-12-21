//! Snap turn, smooth-turn speed and comfort vignette math.
//!
//! Pure parity helpers for the VR comfort layer: no dependencies, no unsafe.
//! The vignette and snap-turn hold mirror the runtime behaviour exactly.

#![forbid(unsafe_code)]

use std::f32::consts::{PI, TAU};

/// Smallest smooth-turn speed multiplier.
pub const TURN_SPEED_MIN: f32 = 0.25;
/// Largest smooth-turn speed multiplier.
pub const TURN_SPEED_MAX: f32 = 2.0;
/// Speed used when the requested one is unusable.
pub const TURN_SPEED_DEFAULT: f32 = 1.0;

/// Sanitizes a turn speed to `[TURN_SPEED_MIN, TURN_SPEED_MAX]` (`1.0` when unusable).
#[must_use]
pub fn clamp_turn_speed(speed: f32) -> f32 {
    if !speed.is_finite() || speed <= 0.0 {
        return TURN_SPEED_DEFAULT;
    }
    speed.clamp(TURN_SPEED_MIN, TURN_SPEED_MAX)
}

/// Scales a raw stick x by the turn speed, sanitizing and clamping to `[-1, 1]`.
#[must_use]
pub fn smooth_turn_axis(raw_x: f32, speed: f32) -> f32 {
    let x = if raw_x.is_finite() { raw_x } else { 0.0 };
    (x * clamp_turn_speed(speed)).clamp(-1.0, 1.0)
}

/// The comfort vignette amount (`0..1`).
///
/// Parity with the runtime: none while snapping, none for a disabled/non-finite
/// setting, otherwise `setting * saturate((rate - 30) / 120)`.
#[must_use]
pub fn vignette_amount(setting: f32, turn_rate_deg_s: f32, snapping: bool) -> f32 {
    if snapping || !setting.is_finite() || setting <= 0.0 || !turn_rate_deg_s.is_finite() {
        return 0.0;
    }
    setting.clamp(0.0, 1.0) * ((turn_rate_deg_s - 30.0) / 120.0).clamp(0.0, 1.0)
}

fn wrap_pi(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

/// Snap-turn state machine: a stick flick starts a turn, the view is held until
/// the title has turned far enough (or timed out), then the stick must re-arm.
#[derive(Clone, Copy, Debug)]
pub struct SnapTurnState {
    /// +1 right, -1 left, 0 idle.
    dir: f32,
    /// The stick returned near the middle since the last flick.
    armed: bool,
    /// The title's forward yaw at the first frame of the snap.
    start_yaw: Option<f32>,
    elapsed_s: f32,
}

impl SnapTurnState {
    /// Stick magnitude that starts a flick.
    pub const FLICK_ON: f32 = 0.7;
    /// Stick magnitude below which the next flick re-arms.
    pub const REARM_BELOW: f32 = 0.3;
    /// A snap turn is abandoned after this long.
    pub const TIMEOUT_S: f32 = 0.6;
    /// How close to the target angle counts as done.
    pub const DONE_TOL_DEG: f32 = 2.0;

    #[must_use]
    pub fn new() -> Self {
        Self {
            dir: 0.0,
            armed: true,
            start_yaw: None,
            elapsed_s: 0.0,
        }
    }

    /// Whether a snap turn is in progress.
    #[must_use]
    pub fn is_snapping(&self) -> bool {
        self.dir != 0.0
    }

    /// Consumes the stick x and returns the x the title should see.
    ///
    /// `snap_deg <= 0` (or non-finite) means smooth turning: the state is cleared
    /// and the stick passes through untouched.
    pub fn step_stick(&mut self, stick_x: f32, snap_deg: f32) -> f32 {
        if !(snap_deg > 0.0 && snap_deg.is_finite()) {
            self.dir = 0.0;
            self.armed = true;
            self.start_yaw = None;
            self.elapsed_s = 0.0;
            return if stick_x.is_finite() { stick_x } else { 0.0 };
        }
        let x = if stick_x.is_finite() { stick_x } else { 0.0 };
        if x.abs() < Self::REARM_BELOW {
            self.armed = true;
        }
        if self.dir == 0.0 && self.armed && x.abs() > Self::FLICK_ON {
            self.dir = x.signum();
            self.armed = false;
            self.start_yaw = None;
            self.elapsed_s = 0.0;
        }
        self.dir
    }

    /// Advances the snap turn with the title's forward now.
    ///
    /// Returns `(hold_yaw_rad, finished_this_frame)`: the yaw the view holds back by
    /// (radians, + left), and whether this frame completed the turn.
    pub fn step_frame(&mut self, forward_xy: [f32; 2], snap_deg: f32, dt_s: f32) -> (f32, bool) {
        if self.dir == 0.0 {
            return (0.0, false);
        }
        let fx = if forward_xy[0].is_finite() {
            forward_xy[0]
        } else {
            0.0
        };
        let fy = if forward_xy[1].is_finite() {
            forward_xy[1]
        } else {
            0.0
        };
        let yaw = fy.atan2(fx);
        let yaw0 = *self.start_yaw.get_or_insert(yaw);
        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s
        } else {
            0.0
        };
        self.elapsed_s += dt;

        // Turned to the right (yaw about +z decreases), in the asked direction.
        let turned = -wrap_pi(yaw - yaw0) * self.dir;
        let target = if snap_deg.is_finite() {
            snap_deg.max(0.0).to_radians()
        } else {
            0.0
        };
        if turned >= target - Self::DONE_TOL_DEG.to_radians() || self.elapsed_s > Self::TIMEOUT_S {
            self.dir = 0.0;
            self.start_yaw = None;
            self.elapsed_s = 0.0;
            return (0.0, true);
        }
        (-wrap_pi(yaw - yaw0), false)
    }
}

impl Default for SnapTurnState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fwd(deg: f32) -> [f32; 2] {
        let r = deg.to_radians();
        [r.cos(), r.sin()]
    }

    #[test]
    fn turn_speed_clamps_and_sanitizes() {
        assert_eq!(clamp_turn_speed(0.0), 1.0);
        assert_eq!(clamp_turn_speed(-1.0), 1.0);
        assert_eq!(clamp_turn_speed(f32::NAN), 1.0);
        assert_eq!(clamp_turn_speed(f32::INFINITY), 1.0);
        assert_eq!(clamp_turn_speed(0.1), TURN_SPEED_MIN);
        assert_eq!(clamp_turn_speed(5.0), TURN_SPEED_MAX);
        assert_eq!(clamp_turn_speed(1.5), 1.5);
    }

    #[test]
    fn smooth_turn_axis_scales_and_clamps() {
        assert_eq!(smooth_turn_axis(0.5, 1.0), 0.5);
        assert_eq!(smooth_turn_axis(2.0, 1.0), 1.0);
        assert_eq!(smooth_turn_axis(-2.0, 1.0), -1.0);
        assert_eq!(smooth_turn_axis(0.5, 2.0), 1.0);
        assert_eq!(smooth_turn_axis(0.5, TURN_SPEED_MIN), 0.125);
        assert_eq!(smooth_turn_axis(f32::NAN, 1.0), 0.0);
        assert_eq!(smooth_turn_axis(0.5, f32::NAN), 0.5);
    }

    #[test]
    fn vignette_ramps_between_30_and_150_deg_s() {
        assert_eq!(vignette_amount(1.0, 30.0, false), 0.0);
        assert!((vignette_amount(1.0, 90.0, false) - 0.5).abs() < 1e-6);
        assert_eq!(vignette_amount(1.0, 150.0, false), 1.0);
        assert_eq!(vignette_amount(1.0, 1000.0, false), 1.0);
        assert!((vignette_amount(0.5, 90.0, false) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn vignette_is_zero_while_snapping_or_disabled() {
        assert_eq!(vignette_amount(1.0, 90.0, true), 0.0);
        assert_eq!(vignette_amount(0.0, 90.0, false), 0.0);
        assert_eq!(vignette_amount(-1.0, 90.0, false), 0.0);
        assert_eq!(vignette_amount(f32::NAN, 90.0, false), 0.0);
        assert_eq!(vignette_amount(1.0, f32::NAN, false), 0.0);
    }

    #[test]
    fn snap_flick_then_hold_tracks_the_title() {
        let mut st = SnapTurnState::new();
        assert_eq!(st.step_stick(0.8, 45.0), 1.0);
        assert!(st.is_snapping());
        let (hold, done) = st.step_frame(fwd(0.0), 45.0, 0.016);
        assert!(!done);
        assert!(hold.abs() < 1e-6, "first frame holds at the start");
        let (hold, done) = st.step_frame(fwd(-20.0), 45.0, 0.016);
        assert!(!done);
        assert!(
            (hold - 20f32.to_radians()).abs() < 1e-4,
            "holds back what the title turned: {hold}"
        );
    }

    #[test]
    fn snap_completes_at_target_angle() {
        let mut st = SnapTurnState::new();
        assert_eq!(st.step_stick(-0.9, 45.0), -1.0);
        assert_eq!(st.step_frame(fwd(0.0), 45.0, 0.016), (0.0, false));
        let (hold, done) = st.step_frame(fwd(45.0), 45.0, 0.016);
        assert!(done, "45 deg turn reached the target (minus tolerance)");
        assert_eq!(hold, 0.0);
        assert!(!st.is_snapping());
    }

    #[test]
    fn snap_requires_rearm_before_second_flick() {
        let mut st = SnapTurnState::new();
        assert_eq!(st.step_stick(0.8, 45.0), 1.0);
        st.step_frame(fwd(0.0), 45.0, 0.016);
        assert!(st.step_frame(fwd(-45.0), 45.0, 0.016).1);
        assert_eq!(st.step_stick(0.8, 45.0), 0.0, "still held: no re-arm");
        assert_eq!(
            st.step_stick(0.1, 45.0),
            0.0,
            "released: armed, no flick yet"
        );
        assert_eq!(st.step_stick(0.8, 45.0), 1.0, "second flick fires");
    }

    #[test]
    fn snap_times_out_cleanly() {
        let mut st = SnapTurnState::new();
        assert_eq!(st.step_stick(0.9, 45.0), 1.0);
        st.step_frame(fwd(0.0), 45.0, 0.016);
        let (hold, done) = st.step_frame(fwd(0.0), 45.0, 0.7);
        assert!(done, "no progress past the timeout");
        assert_eq!(hold, 0.0);
        assert!(!st.is_snapping());
    }

    #[test]
    fn snap_yaw_wraps_across_pi() {
        let mut st = SnapTurnState::new();
        assert_eq!(st.step_stick(-0.8, 45.0), -1.0);
        assert_eq!(st.step_frame(fwd(170.0), 45.0, 0.016), (0.0, false));
        let (hold, done) = st.step_frame(fwd(-170.0), 45.0, 0.016);
        assert!(!done);
        // Crossing +180 from 170 to -170 is a 20 deg left turn: hold -20 deg.
        assert!((hold - (-20f32).to_radians()).abs() < 1e-3, "hold {hold}");
    }

    #[test]
    fn smooth_mode_passes_stick_through() {
        let mut st = SnapTurnState::new();
        assert_eq!(st.step_stick(0.9, 0.0), 0.9);
        assert!(!st.is_snapping());
        assert_eq!(st.step_frame(fwd(0.0), 0.0, 0.016), (0.0, false));
        assert_eq!(st.step_stick(0.9, f32::NAN), 0.9);
        assert_eq!(st.step_stick(f32::NAN, 0.0), 0.0);
    }
}
