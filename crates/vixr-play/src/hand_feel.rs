//! Hand-interaction haptic strengths: `[vr] hand_haptics`.
//!
//! Routes hand-interaction pulses (magazine grab/insert, holster events, steering wheel grab, empty-hand swings)
//! through `vixr_core::interact::feel`'s calibrated strength/duration table and `pengvin_xr::input::pulse`.

use std::time::Duration;

use pengvin_xr::input;
use vixr_core::interact::feel::{self, Pulse};

/// Interaction event mapped onto `vixr_core::interact::feel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cue {
    Hover,
    Lock,
    Pull,
    Grab,
    Contact,
}

#[derive(Default)]
pub(crate) struct HandFeel {
    last_contact: [Option<f32>; 2],
}

impl HandFeel {
    /// Resolves `(amplitude, duration_ms)` for `cue` on `side` (0 = left, 1 = right).
    pub(crate) fn pulse_for(
        &mut self,
        side: usize,
        cue: Cue,
        mass: f32,
        speed: f32,
        now: f32,
    ) -> Option<Pulse> {
        match cue {
            Cue::Hover => Some(feel::HOVER),
            Cue::Lock => Some(feel::LOCK),
            Cue::Pull => Some(feel::PULL),
            Cue::Grab => Some(feel::grab(mass)),
            Cue::Contact => {
                let slot = self.last_contact.get_mut(side)?;
                let since = slot.map_or(f32::INFINITY, |at| (now - at).max(0.0));
                let pulse = feel::contact(speed, mass, since)?;
                *slot = Some(now);
                Some(pulse)
            }
        }
    }

    /// Sends the table's pulse when `enabled` is true; returns whether a pulse was sent.
    pub(crate) fn send(
        &mut self,
        enabled: bool,
        side: usize,
        cue: Cue,
        mass: f32,
        speed: f32,
        hz: f32,
        now: f32,
    ) -> bool {
        if !enabled {
            return false;
        }
        let Some((amp, ms)) = self.pulse_for(side, cue, mass, speed, now) else {
            return false;
        };
        tracing::info!(side, ?cue, amp, ms, "vr.feel: hand pulse");
        input::pulse(side, amp, hz, Duration::from_millis(u64::from(ms)));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_match_the_core_feel_table() {
        let mut h = HandFeel::default();
        assert_eq!(h.pulse_for(0, Cue::Hover, 0.0, 0.0, 1.0), Some(feel::HOVER));
        assert_eq!(h.pulse_for(0, Cue::Lock, 0.0, 0.0, 1.0), Some(feel::LOCK));
        assert_eq!(h.pulse_for(1, Cue::Pull, 0.0, 0.0, 1.0), Some(feel::PULL));
        assert_eq!(h.pulse_for(0, Cue::Grab, 0.3, 0.0, 1.0), Some(feel::grab(0.3)));
    }

    #[test]
    fn contact_respects_speed_threshold_and_per_hand_cooldown() {
        let mut h = HandFeel::default();
        // Below minimum speed: silent.
        assert_eq!(h.pulse_for(0, Cue::Contact, 0.0, 0.1, 1.0), None);
        // First hit on left hand fires.
        let first = h.pulse_for(0, Cue::Contact, 0.0, 2.0, 1.0).unwrap();
        assert_eq!(first.1, 10);
        assert!((first.0 - 0.2).abs() < 1e-6);
        // Within CONTACT_GAP_S (0.2 s) on the same hand: suppressed.
        assert_eq!(h.pulse_for(0, Cue::Contact, 0.0, 2.0, 1.1), None);
        // Right hand is independent and fires immediately.
        assert!(h.pulse_for(1, Cue::Contact, 0.0, 2.0, 1.1).is_some());
        // After CONTACT_GAP_S on left hand: fires again.
        assert!(h.pulse_for(0, Cue::Contact, 0.0, 2.0, 1.25).is_some());
    }

    #[test]
    fn disabled_sends_nothing() {
        let mut h = HandFeel::default();
        assert!(!h.send(false, 0, Cue::Lock, 0.0, 0.0, 0.0, 1.0));
    }
}
