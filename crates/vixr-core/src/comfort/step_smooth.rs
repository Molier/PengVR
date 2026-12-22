// The rule and its numbers are Half-Life: Alyx's behaviour as noted in alyx-vr-devkit, PORTING.md part B, section 14
// ("Continuous movement"): heights up to 0.457 m (stairs, kerbs) reach the eye at 0.76 to 2.5 m/s. Own code; how the
// rate is chosen between the two is ours.
//! Stairs and kerbs lift the camera's base at a limited rate. Only the base: never the head's own movement.

#![forbid(unsafe_code)]

/// Height differences up to this are followed slowly; more is a jump, a fall or a teleport and is taken at once.
pub const STEP_MAX_M: f32 = 0.457;
pub const RATE_MIN_MPS: f32 = 0.76;
pub const RATE_MAX_MPS: f32 = 2.5;

#[derive(Clone, Copy, Debug, Default)]
pub struct StepSmooth {
    at: Option<f32>,
}

impl StepSmooth {
    /// `height`: the base's height this frame. `smooth`: on foot and on the ground. Gives the height to draw from.
    /// The rate grows with what is left to go, from the slower to the faster of the two.
    pub fn step(&mut self, height: f32, smooth: bool, dt: f32) -> f32 {
        if !height.is_finite() {
            self.at = None;
            return height;
        }
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        let next = match self.at.filter(|at| smooth && (height - at).abs() <= STEP_MAX_M) {
            None => height,
            Some(at) => {
                let left = height - at;
                let rate = RATE_MIN_MPS + (RATE_MAX_MPS - RATE_MIN_MPS) * left.abs() / STEP_MAX_M;
                at + left.clamp(-rate * dt, rate * dt)
            }
        };
        self.at = Some(next);
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 90.0;

    #[test]
    fn a_kerb_is_climbed_at_a_limited_rate_and_ends() {
        let mut s = StepSmooth::default();
        assert_eq!(s.step(10.0, true, DT), 10.0);
        let first = s.step(10.2, true, DT) - 10.0;
        assert!(first >= RATE_MIN_MPS * DT && first <= RATE_MAX_MPS * DT, "{first}");
        let mut y = 0.0;
        for _ in 0..30 {
            y = s.step(10.2, true, DT);
        }
        assert_eq!(y, 10.2);
        assert!(s.step(10.0, true, DT) > 10.17);
    }

    #[test]
    fn a_fall_a_vehicle_and_a_bad_height_are_not_smoothed() {
        let mut s = StepSmooth::default();
        s.step(10.0, true, DT);
        assert_eq!(s.step(8.0, true, DT), 8.0);
        assert_eq!(s.step(8.3, false, DT), 8.3);
        assert!(s.step(f32::NAN, true, DT).is_nan());
        assert_eq!(s.step(5.0, true, DT), 5.0);
    }
}
