//! Height / crouch offset and smooth toggle state.
//!
//! The eye offset is a base user height adjustment plus a smoothed crouch
//! drop. The drop is suppressed in vehicles, never exceeds the crouch range,
//! and eases toward its target with a first-order filter so a toggle does not
//! pop. Pure state, no allocation, no unsafe.

#![forbid(unsafe_code)]

/// Lowest base eye offset, in metres.
pub const EYE_OFFSET_MIN_M: f32 = -0.8;
/// Highest base eye offset, in metres.
pub const EYE_OFFSET_MAX_M: f32 = 0.8;
/// Smallest crouch drop, in metres.
pub const CROUCH_OFFSET_MIN_M: f32 = 0.0;
/// Largest crouch drop, in metres.
pub const CROUCH_OFFSET_MAX_M: f32 = 0.8;
/// Crouch drop used when the title/settings do not provide one.
pub const DEFAULT_CROUCH_OFFSET_M: f32 = 0.45;
/// Default smoothing time constant, in seconds.
pub const DEFAULT_SMOOTH_TAU_S: f32 = 0.08;

fn sanitize_clamped(value: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        0.0
    }
}

/// Crouch toggle plus the smoothed height offset it produces.
#[derive(Clone, Copy, Debug)]
pub struct HeightCrouchState {
    crouched: bool,
    current_delta_m: f32,
    tau_s: f32,
}

impl Default for HeightCrouchState {
    fn default() -> Self {
        Self::new()
    }
}

impl HeightCrouchState {
    /// A state with the default smoothing time constant.
    pub fn new() -> Self {
        Self::with_tau(DEFAULT_SMOOTH_TAU_S)
    }

    /// A state with a custom smoothing time constant. Negative or non-finite
    /// values mean an instant step.
    pub fn with_tau(tau_s: f32) -> Self {
        Self {
            crouched: false,
            current_delta_m: 0.0,
            tau_s: if tau_s.is_finite() {
                tau_s.max(0.0)
            } else {
                0.0
            },
        }
    }

    /// Whether crouch is currently toggled on.
    pub fn is_crouched(&self) -> bool {
        self.crouched
    }

    /// Set the crouch toggle directly.
    pub fn set_crouched(&mut self, crouched: bool) {
        self.crouched = crouched;
    }

    /// Flip the crouch toggle and return the new state.
    pub fn toggle(&mut self) -> bool {
        self.crouched = !self.crouched;
        self.crouched
    }

    /// Clear the toggle and the smoothed drop.
    pub fn reset(&mut self) {
        self.crouched = false;
        self.current_delta_m = 0.0;
    }

    /// Advance the smoothed crouch drop and return it (negative metres).
    ///
    /// `crouch_offset_m` is sanitized into
    /// `[CROUCH_OFFSET_MIN_M, CROUCH_OFFSET_MAX_M]` (non-finite becomes `0.0`).
    /// The target is `0.0` while in a vehicle, while standing, or with a zero
    /// offset, otherwise `-crouch_offset_m`. Non-finite or non-positive
    /// `dt_s` holds the current value; a non-positive `tau_s` snaps straight
    /// to the target.
    pub fn crouch_delta_m(
        &mut self,
        crouch_offset_m: f32,
        in_vehicle: bool,
        dt_s: f32,
    ) -> f32 {
        let offset = sanitize_clamped(crouch_offset_m, CROUCH_OFFSET_MIN_M, CROUCH_OFFSET_MAX_M);
        let target = if in_vehicle || !self.crouched || offset <= 0.0 {
            0.0
        } else {
            -offset
        };
        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s
        } else {
            0.0
        };
        if dt == 0.0 {
            return self.current_delta_m;
        }
        if self.tau_s > 0.0 {
            let alpha = 1.0 - (-dt / self.tau_s).exp();
            self.current_delta_m += (target - self.current_delta_m) * alpha;
            if (target - self.current_delta_m).abs() <= 1e-4 {
                self.current_delta_m = target;
            }
        } else {
            self.current_delta_m = target;
        }
        self.current_delta_m
    }

    /// Base eye offset (clamped to the eye range) plus the smoothed crouch
    /// drop.
    pub fn total_eye_offset_m(
        &mut self,
        base_eye_offset_m: f32,
        crouch_offset_m: f32,
        in_vehicle: bool,
        dt_s: f32,
    ) -> f32 {
        let base = sanitize_clamped(base_eye_offset_m, EYE_OFFSET_MIN_M, EYE_OFFSET_MAX_M);
        base + self.crouch_delta_m(crouch_offset_m, in_vehicle, dt_s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn settle(state: &mut HeightCrouchState, offset: f32, in_vehicle: bool) -> f32 {
        let mut delta = 0.0;
        for _ in 0..400 {
            delta = state.crouch_delta_m(offset, in_vehicle, 1.0 / 90.0);
        }
        delta
    }

    #[test]
    fn toggle_flips_and_returns_the_new_state() {
        let mut state = HeightCrouchState::new();
        assert!(!state.is_crouched());
        assert!(state.toggle());
        assert!(state.is_crouched());
        assert!(!state.toggle());
        assert!(!state.is_crouched());
        state.set_crouched(true);
        assert!(state.is_crouched());
    }

    #[test]
    fn crouch_lowers_the_eye_height_smoothly() {
        let mut state = HeightCrouchState::new();
        state.set_crouched(true);
        let first = state.crouch_delta_m(DEFAULT_CROUCH_OFFSET_M, false, 1.0 / 90.0);
        assert!(
            first < 0.0 && first > -DEFAULT_CROUCH_OFFSET_M,
            "first frame {first}"
        );
        let settled = settle(&mut state, DEFAULT_CROUCH_OFFSET_M, false);
        assert!(close(settled, -DEFAULT_CROUCH_OFFSET_M));
    }

    #[test]
    fn standing_returns_to_zero_smoothly() {
        let mut state = HeightCrouchState::new();
        state.set_crouched(true);
        settle(&mut state, DEFAULT_CROUCH_OFFSET_M, false);
        state.set_crouched(false);
        let first = state.crouch_delta_m(DEFAULT_CROUCH_OFFSET_M, false, 1.0 / 90.0);
        assert!(first < 0.0, "still easing back: {first}");
        let settled = settle(&mut state, DEFAULT_CROUCH_OFFSET_M, false);
        assert!(close(settled, 0.0));
    }

    #[test]
    fn vehicle_suppresses_the_drop_but_keeps_the_standing_offset() {
        let mut state = HeightCrouchState::new();
        state.set_crouched(true);
        let mut total = 0.0;
        for _ in 0..400 {
            total = state.total_eye_offset_m(0.2, DEFAULT_CROUCH_OFFSET_M, true, 1.0 / 90.0);
        }
        assert!(close(total, 0.2));
    }

    #[test]
    fn zero_crouch_offset_produces_no_delta() {
        let mut state = HeightCrouchState::new();
        state.set_crouched(true);
        for _ in 0..10 {
            assert_eq!(state.crouch_delta_m(0.0, false, 1.0 / 90.0), 0.0);
        }
    }

    #[test]
    fn bad_inputs_are_clamped_and_never_produce_nan() {
        let mut state = HeightCrouchState::new();
        state.set_crouched(true);
        assert_eq!(settle(&mut state, f32::NAN, false), 0.0);
        assert_eq!(settle(&mut state, f32::INFINITY, false), 0.0);
        assert!(close(settle(&mut state, 5.0, false), -CROUCH_OFFSET_MAX_M));
        let mut state = HeightCrouchState::new();
        assert!(close(
            state.total_eye_offset_m(f32::NAN, 0.0, false, 0.016),
            0.0
        ));
        assert!(close(
            state.total_eye_offset_m(99.0, 0.0, false, 0.016),
            EYE_OFFSET_MAX_M
        ));
        assert!(close(
            state.total_eye_offset_m(-99.0, 0.0, false, 0.016),
            EYE_OFFSET_MIN_M
        ));
    }

    #[test]
    fn zero_tau_steps_instantly() {
        let mut state = HeightCrouchState::with_tau(0.0);
        state.set_crouched(true);
        assert!(close(
            state.crouch_delta_m(0.3, false, 1.0 / 90.0),
            -0.3
        ));
        state.set_crouched(false);
        assert_eq!(state.crouch_delta_m(0.3, false, 1.0 / 90.0), 0.0);
    }

    #[test]
    fn non_positive_or_non_finite_dt_holds_the_current_delta() {
        let mut state = HeightCrouchState::new();
        state.set_crouched(true);
        let delta = state.crouch_delta_m(0.4, false, 0.05);
        for dt in [0.0, -0.1, f32::NAN, f32::INFINITY] {
            assert_eq!(
                state.crouch_delta_m(0.4, false, dt),
                delta,
                "dt {dt}"
            );
        }
    }

    #[test]
    fn reset_clears_crouch_and_delta() {
        let mut state = HeightCrouchState::new();
        state.set_crouched(true);
        settle(&mut state, DEFAULT_CROUCH_OFFSET_M, false);
        state.reset();
        assert!(!state.is_crouched());
        assert_eq!(
            state.crouch_delta_m(DEFAULT_CROUCH_OFFSET_M, false, 0.016),
            0.0
        );
    }
}
