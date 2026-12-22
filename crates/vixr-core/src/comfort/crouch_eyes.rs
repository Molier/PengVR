// Ported from Amusingdock25's larp-roomscale-vr (https://github.com/Amusingdock25/larp-roomscale-vr, commit e5931b8,
// GPL-3.0), `crates/larp-gpu/src/vr/crouch.rs` (`note_eye_rel`): the correction, its limits and time constants. No
// statics, clock or environment here; the caller says the character's stance.
//! The eyes' place against the shoulders while the character crouches. Its head pitches forward and sinks to its
//! shoulders there, so arms posed from them to the controllers run past the eyes and fill the view.
//!
//! The crouch's closed loop (kneel, press, the camera's drop taken back) is [`crate::interact::gesture::Crouch`];
//! this is what it lacks.

#![forbid(unsafe_code)]

/// The most the eyes are lifted and pulled back, metres.
pub const LIFT_MAX_M: f32 = 0.5;
pub const PULL_MAX_M: f32 = 0.5;
const LEARN_TAU_S: f32 = 2.0;
const MOVE_TAU_S: f32 = 0.25;

#[derive(Clone, Copy, Debug, Default)]
pub struct CrouchEyes {
    /// Standing: the eyes against the mid-shoulders, (forward, up).
    standing: Option<[f32; 2]>,
    /// (up, forward) now.
    now: [f32; 2],
}

impl CrouchEyes {
    /// `eyes`: the character's eyes against its mid-shoulders (forward, up, its model's axes, metres) with this
    /// correction taken out. `crouched`: its stance, `None` when unknown. `on_foot`: in play, not in a vehicle.
    /// Gives `(up, forward)` to move the eyes and the hands with them by; forward is zero or less.
    pub fn step(&mut self, eyes: Option<[f32; 2]>, crouched: Option<bool>, on_foot: bool, dt: f32) -> (f32, f32) {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        let mut target = [0.0; 2];
        if let Some([fwd, up]) = eyes.filter(|e| on_foot && e.iter().all(|v| v.is_finite())) {
            if crouched == Some(false) {
                let k = 1.0 - (-dt / LEARN_TAU_S).exp();
                let s = self.standing.get_or_insert([fwd, up]);
                *s = [s[0] + k * (fwd - s[0]), s[1] + k * (up - s[1])];
            }
            if let (Some(s), Some(true)) = (self.standing, crouched) {
                target = [(s[1] - up).clamp(0.0, LIFT_MAX_M), (s[0] - fwd).clamp(-PULL_MAX_M, 0.0)];
            }
        }
        let k = 1.0 - (-dt / MOVE_TAU_S).exp();
        for (now, target) in self.now.iter_mut().zip(target) {
            *now += k * (target - *now);
        }
        (self.now[0], self.now[1])
    }

    /// Another character: learn its standing eyes again.
    pub fn forget(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(c: &mut CrouchEyes, eyes: [f32; 2], crouched: bool, seconds: f32) -> (f32, f32) {
        let mut out = (0.0, 0.0);
        for _ in 0..(seconds * 90.0) as u32 {
            out = c.step(Some(eyes), Some(crouched), true, 1.0 / 90.0);
        }
        out
    }

    #[test]
    fn the_eyes_stand_against_the_shoulders_as_when_standing() {
        let mut c = CrouchEyes::default();
        assert_eq!(run(&mut c, [0.05, 0.22], false, 5.0), (0.0, 0.0));
        let (up, fwd) = run(&mut c, [0.20, 0.02], true, 3.0);
        assert!((up - 0.20).abs() < 1e-3 && (fwd + 0.15).abs() < 1e-3, "{up} {fwd}");
        // Limits, and never down or forward.
        let (up, fwd) = run(&mut c, [0.90, -0.90], true, 3.0);
        assert!((up - 0.5).abs() < 1e-3 && (fwd + 0.5).abs() < 1e-3);
        let (up, fwd) = run(&mut c, [-0.10, 0.40], true, 3.0);
        assert!(up.abs() < 1e-3 && fwd.abs() < 1e-3);
        let (up, fwd) = run(&mut c, [0.05, 0.22], false, 3.0);
        assert!(up.abs() < 1e-3 && fwd.abs() < 1e-3);
    }

    #[test]
    fn nothing_without_a_learnt_stance_or_in_a_vehicle() {
        let mut c = CrouchEyes::default();
        assert_eq!(run(&mut c, [0.20, 0.02], true, 1.0), (0.0, 0.0));
        run(&mut c, [0.05, 0.22], false, 1.0);
        assert_eq!(c.step(Some([0.2, 0.0]), Some(true), false, 0.1), (0.0, 0.0));
        assert_eq!(c.step(Some([f32::NAN, 0.0]), Some(true), true, f32::NAN), (0.0, 0.0));
    }
}
