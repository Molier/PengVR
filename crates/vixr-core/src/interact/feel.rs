//! The pulses of the hands: (amplitude 0..1, milliseconds) for touch, grab, lock and pull.
//!
//! Strengths from HIGGS (adamhynek) at 93bf67b, `include/config.h` (`selectionLocked*`, `grab*`, `collision*`,
//! GPL-3.0; numbers only); the least time between two contact pulses is Half-Life: Alyx's
//! `vr_hand_collision_haptic_time` 0.2 s.

pub type Pulse = (f32, u32);

/// A thing offered under the hand or by the glove.
pub const HOVER: Pulse = (0.1, 20);
pub const LOCK: Pulse = (0.15, 50);
/// `vr_haptic_pulse_medium`: the pull fires, a flying thing arrives, a catch.
pub const PULL: Pulse = (0.40, 50);
pub const CONTACT_MIN_SPEED: f32 = 0.2;
pub const CONTACT_GAP_S: f32 = 0.2;

fn heft(mass: f32) -> f32 {
    if mass.is_finite() {
        mass.max(0.0).powf(0.6)
    } else {
        0.0
    }
}

/// Taking a thing of `mass` kg.
pub fn grab(mass: f32) -> Pulse {
    ((0.25 + 0.06 * heft(mass)).min(1.0), 50)
}

/// The hand or the thing in it met the world at `speed`; `None` for a soft touch or too soon after the last.
pub fn contact(speed: f32, mass: f32, since_last_s: f32) -> Option<Pulse> {
    (speed.is_finite() && speed >= CONTACT_MIN_SPEED && since_last_s >= CONTACT_GAP_S)
        .then(|| ((0.1 + 0.05 * speed + 0.03 * heft(mass)).min(1.0), 10))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heavier_and_faster_is_stronger() {
        assert_eq!(grab(0.0).0, 0.25);
        assert!(grab(10.0).0 > grab(1.0).0);
        assert_eq!(grab(1e9).0, 1.0);
        assert_eq!(contact(0.1, 1.0, 1.0), None);
        assert_eq!(contact(1.0, 1.0, 0.1), None);
        assert!((contact(1.0, 0.0, 0.2).unwrap().0 - 0.15).abs() < 1e-6);
    }
}
