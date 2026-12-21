//! Deciding when a weapon held in one hand moves to the other.
//!
//! Design source: GTAVXR (ideas and tuning numbers only, no code; it has no licence to reuse code under). Gates and
//! timings follow its weapon-transfer design.
//!
//! The hand-off is a small gated state machine driven entirely by values the
//! tracking layer already produces: both hands' grip strength, the donor's
//! trigger, the distance between the hands and the frame time.
//!
//! * [`HandoffPhase::None`]: idle. An attempt starts when the donor is still
//!   holding the weapon (grip up, trigger released), the receiver is gripping
//!   it too, and the hands are close together.
//! * [`HandoffPhase::Attempt`]: the receiver keeps its hold while the donor
//!   lets go. The donor must release inside a short window measured from the
//!   receiver taking hold; releasing either too early or too late rejects the
//!   attempt. The attempt is abandoned if the hands drift apart or the
//!   receiver loses its hold, and times out after
//!   [`HandoffGates::attempt_window_s`].
//! * [`HandoffPhase::Confirmed`]: the donor released cleanly and the hands
//!   closed to the completion distance. The weapon belongs to the receiver.
//! * [`HandoffPhase::TimedOut`]: reported for exactly one frame, then the
//!   machine clears itself back to [`HandoffPhase::None`].
//!
//! Time starts at zero on the frame an attempt begins, so the donor-release
//! window is measured from the receiver first taking hold. A receiver grip
//! that falls below [`HandoffGates::receiver_hold_min`] at any point breaks
//! the hold and abandons the attempt, which is what makes the hold
//! "continuous". Non-finite input is treated as failing every gate: a tracking
//! glitch can never start, advance or confirm a hand-off.

/// The phase of a weapon hand-off.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HandoffPhase {
    /// No hand-off in progress.
    #[default]
    None,
    /// The receiver is holding on while waiting for the donor to let go.
    Attempt,
    /// The transfer completed; the receiver owns the weapon.
    Confirmed,
    /// The attempt ran past its window; the next frame clears back to `None`.
    TimedOut,
}

/// The thresholds a hand-off is judged against.
///
/// The defaults are the published interaction numbers: donor grip at least
/// 0.70 with its trigger below 0.2, receiver grip at least 0.70 and a
/// sustained hold at least 0.45, hands within 16 cm to start and 11 cm to
/// finish, a 1.2 s attempt window and a donor release between 120 and 1200 ms
/// after the receiver takes hold, dropping below 0.25.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandoffGates {
    /// Minimum donor grip for an attempt to start.
    pub donor_grip_min: f32,
    /// Maximum donor trigger for an attempt to start.
    pub donor_trigger_max: f32,
    /// Minimum receiver grip for an attempt to start.
    pub receiver_grip_min: f32,
    /// Minimum receiver grip that counts as still holding on.
    pub receiver_hold_min: f32,
    /// Longest an attempt may run before it times out, in seconds.
    pub attempt_window_s: f32,
    /// Largest hand separation that starts an attempt, in metres.
    pub distance_attempt_m: f32,
    /// Largest hand separation that completes a transfer, in metres.
    pub distance_complete_m: f32,
    /// Donor grip below which the donor counts as having let go.
    pub donor_release_max: f32,
    /// Earliest acceptable donor release after the hold, in seconds.
    pub donor_release_min_s: f32,
    /// Latest acceptable donor release after the hold, in seconds.
    pub donor_release_max_s: f32,
}

impl HandoffGates {
    /// The default gates.
    pub const DEFAULT: Self = Self {
        donor_grip_min: 0.70,
        donor_trigger_max: 0.2,
        receiver_grip_min: 0.70,
        receiver_hold_min: 0.45,
        attempt_window_s: 1.2,
        distance_attempt_m: 0.16,
        distance_complete_m: 0.11,
        donor_release_max: 0.25,
        donor_release_min_s: 0.120,
        donor_release_max_s: 1.200,
    };
}

impl Default for HandoffGates {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The running hand-off state for one pair of hands.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HandoffState {
    phase: HandoffPhase,
    elapsed_s: f32,
    donor_release_elapsed_s: Option<f32>,
}

impl HandoffState {
    /// A fresh state, [`HandoffPhase::None`] with no history.
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop all progress and return to [`HandoffPhase::None`].
    pub fn reset(&mut self) {
        self.phase = HandoffPhase::None;
        self.elapsed_s = 0.0;
        self.donor_release_elapsed_s = None;
    }

    /// The current phase.
    pub fn phase(&self) -> HandoffPhase {
        self.phase
    }

    /// Seconds since the current attempt started (zero outside one).
    pub fn elapsed_s(&self) -> f32 {
        self.elapsed_s
    }

    /// Seconds from the receiver taking hold to the donor letting go, once
    /// that release has been recorded.
    pub fn donor_release_elapsed_s(&self) -> Option<f32> {
        self.donor_release_elapsed_s
    }

    /// Advance one frame with the current tracking values and return the
    /// resulting phase.
    ///
    /// * `donor_grip` / `receiver_grip` are grip strengths in `0..=1`.
    /// * `donor_trigger` is the donor's trigger in `0..=1`.
    /// * `hand_distance_m` is the distance between the two hands in metres.
    /// * `dt_s` is the frame time in seconds; non-finite or non-positive
    ///   values advance no time.
    ///
    /// A non-finite value in any of the four sensor inputs fails every gate
    /// for that frame: an attempt is abandoned, an idle state stays idle, and
    /// a confirmed transfer remains confirmed.
    pub fn update(
        &mut self,
        donor_grip: f32,
        donor_trigger: f32,
        receiver_grip: f32,
        hand_distance_m: f32,
        dt_s: f32,
        gates: HandoffGates,
    ) -> HandoffPhase {
        // A timeout is reported for one frame and cleared on the next call,
        // which also gives the caller a frame to react before a retry.
        if self.phase == HandoffPhase::TimedOut {
            self.reset();
            return self.phase;
        }

        let inputs_finite = donor_grip.is_finite()
            && donor_trigger.is_finite()
            && receiver_grip.is_finite()
            && hand_distance_m.is_finite();
        if !inputs_finite {
            if self.phase != HandoffPhase::Confirmed {
                self.reset();
            }
            return self.phase;
        }

        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s
        } else {
            0.0
        };

        match self.phase {
            HandoffPhase::None => {
                let ready = donor_grip >= gates.donor_grip_min
                    && donor_trigger < gates.donor_trigger_max
                    && receiver_grip >= gates.receiver_grip_min
                    && receiver_grip >= gates.receiver_hold_min
                    && hand_distance_m <= gates.distance_attempt_m;
                if ready {
                    self.phase = HandoffPhase::Attempt;
                    self.elapsed_s = 0.0;
                    self.donor_release_elapsed_s = None;
                }
            }
            HandoffPhase::Attempt => {
                self.elapsed_s += dt;

                // The receiver has to keep holding on and the hands have to
                // stay inside the attempt range until the transfer completes.
                if receiver_grip < gates.receiver_hold_min
                    || hand_distance_m > gates.distance_attempt_m
                {
                    self.reset();
                    return self.phase;
                }

                // The donor letting go is what opens the completion window.
                // Releasing before the receiver has a secure hold, or so late
                // that the attempt should already have timed out, is rejected.
                if self.donor_release_elapsed_s.is_none() && donor_grip < gates.donor_release_max {
                    let release_s = self.elapsed_s;
                    if release_s < gates.donor_release_min_s
                        || release_s > gates.donor_release_max_s
                    {
                        self.reset();
                        return self.phase;
                    }
                    self.donor_release_elapsed_s = Some(release_s);
                }

                if self.donor_release_elapsed_s.is_some()
                    && hand_distance_m <= gates.distance_complete_m
                {
                    self.phase = HandoffPhase::Confirmed;
                    return self.phase;
                }

                if self.elapsed_s > gates.attempt_window_s {
                    self.phase = HandoffPhase::TimedOut;
                    self.donor_release_elapsed_s = None;
                }
            }
            // Terminal until the owner resets it, or the one-frame timeout
            // notice handled above.
            HandoffPhase::Confirmed | HandoffPhase::TimedOut => {}
        }

        self.phase
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-4
    }

    fn gates() -> HandoffGates {
        HandoffGates::DEFAULT
    }

    /// A value that starts an attempt.
    fn entry(state: &mut HandoffState, gates: HandoffGates) -> HandoffPhase {
        state.update(0.9, 0.0, 0.8, 0.14, 1.0 / 90.0, gates)
    }

    #[test]
    fn default_gates_match_the_published_numbers() {
        let g = HandoffGates::DEFAULT;
        assert!(close(g.donor_grip_min, 0.70));
        assert!(close(g.donor_trigger_max, 0.2));
        assert!(close(g.receiver_grip_min, 0.70));
        assert!(close(g.receiver_hold_min, 0.45));
        assert!(close(g.attempt_window_s, 1.2));
        assert!(close(g.distance_attempt_m, 0.16));
        assert!(close(g.distance_complete_m, 0.11));
        assert!(close(g.donor_release_max, 0.25));
        assert!(close(g.donor_release_min_s, 0.120));
        assert!(close(g.donor_release_max_s, 1.200));
        assert_eq!(HandoffGates::default(), g);
    }

    #[test]
    fn fresh_state_is_idle() {
        let s = HandoffState::new();
        assert_eq!(s.phase(), HandoffPhase::None);
        assert_eq!(s.elapsed_s(), 0.0);
        assert_eq!(s.donor_release_elapsed_s(), None);
        assert_eq!(s, HandoffState::default());
    }

    #[test]
    fn full_gates_start_an_attempt() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        assert_eq!(s.phase(), HandoffPhase::Attempt);
        assert_eq!(s.elapsed_s(), 0.0);
        assert_eq!(s.donor_release_elapsed_s(), None);
    }

    #[test]
    fn happy_path_confirms_and_stays_confirmed() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);

        // The receiver keeps holding on for 0.4 s with the donor still up.
        let mut t = 0.0;
        while t < 0.4 - 1e-3 {
            assert_eq!(
                s.update(0.85, 0.05, 0.8, 0.13, 0.1, g),
                HandoffPhase::Attempt
            );
            t += 0.1;
        }

        // The donor lets go at 0.5 s, still 12 cm apart.
        assert_eq!(
            s.update(0.10, 0.0, 0.7, 0.12, 0.1, g),
            HandoffPhase::Attempt
        );
        assert!(
            close(s.donor_release_elapsed_s().unwrap(), 0.5),
            "{:?}",
            s.donor_release_elapsed_s()
        );

        // The hands close to the completion distance: the transfer is done.
        assert_eq!(
            s.update(0.10, 0.0, 0.7, 0.09, 0.1, g),
            HandoffPhase::Confirmed
        );
        assert_eq!(s.phase(), HandoffPhase::Confirmed);
        // Confirmed is terminal until an explicit reset.
        assert_eq!(
            s.update(0.0, 0.0, 0.0, 1.0, 0.1, g),
            HandoffPhase::Confirmed
        );
        s.reset();
        assert_eq!(s.phase(), HandoffPhase::None);
    }

    #[test]
    fn donor_grip_gate_keeps_it_idle() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(s.update(0.69, 0.0, 0.8, 0.14, 0.1, g), HandoffPhase::None);
        assert_eq!(s.phase(), HandoffPhase::None);
    }

    #[test]
    fn donor_trigger_gate_keeps_it_idle() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(s.update(0.9, 0.2, 0.8, 0.14, 0.1, g), HandoffPhase::None);
        assert_eq!(s.phase(), HandoffPhase::None);
        // Just below the limit starts the attempt.
        assert_eq!(
            s.update(0.9, 0.19, 0.8, 0.14, 0.1, g),
            HandoffPhase::Attempt
        );
    }

    #[test]
    fn receiver_grip_gate_keeps_it_idle() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(s.update(0.9, 0.0, 0.69, 0.14, 0.1, g), HandoffPhase::None);
        assert_eq!(s.phase(), HandoffPhase::None);
    }

    #[test]
    fn distance_gate_keeps_it_idle() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(s.update(0.9, 0.0, 0.8, 0.17, 0.1, g), HandoffPhase::None);
        assert_eq!(s.phase(), HandoffPhase::None);
        // Exactly at the attempt distance is still inside it.
        assert_eq!(s.update(0.9, 0.0, 0.8, 0.16, 0.1, g), HandoffPhase::Attempt);
    }

    #[test]
    fn losing_the_receiver_hold_abandons_the_attempt() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        assert_eq!(s.update(0.9, 0.0, 0.44, 0.14, 0.1, g), HandoffPhase::None);
        assert_eq!(s.phase(), HandoffPhase::None);
        assert_eq!(s.elapsed_s(), 0.0);
    }

    #[test]
    fn hands_drifting_apart_abandons_the_attempt() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        assert_eq!(s.update(0.9, 0.0, 0.8, 0.161, 0.1, g), HandoffPhase::None);
        assert_eq!(s.phase(), HandoffPhase::None);
    }

    #[test]
    fn attempt_window_times_out_then_clears() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        // One second in: still inside the 1.2 s window.
        assert_eq!(s.update(0.9, 0.0, 0.8, 0.14, 1.0, g), HandoffPhase::Attempt);
        // Past the window without a release: timed out.
        assert_eq!(
            s.update(0.9, 0.0, 0.8, 0.14, 1.0, g),
            HandoffPhase::TimedOut
        );
        // The timeout is reported once, then the machine is idle again.
        assert_eq!(s.update(0.9, 0.0, 0.8, 0.14, 0.1, g), HandoffPhase::None);
        assert_eq!(s.elapsed_s(), 0.0);
        // A fresh attempt can start on the following frame.
        assert_eq!(s.update(0.9, 0.0, 0.8, 0.14, 0.1, g), HandoffPhase::Attempt);
    }

    #[test]
    fn donor_release_too_early_is_rejected() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        // 100 ms after the hold: below the 120 ms floor.
        assert_eq!(
            s.update(0.9, 0.0, 0.8, 0.14, 0.05, g),
            HandoffPhase::Attempt
        );
        assert_eq!(s.update(0.1, 0.0, 0.8, 0.14, 0.05, g), HandoffPhase::None);
        assert_eq!(s.donor_release_elapsed_s(), None);
    }

    #[test]
    fn donor_release_too_late_is_rejected() {
        let g = HandoffGates {
            attempt_window_s: 5.0,
            ..HandoffGates::DEFAULT
        };
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        for _ in 0..30 {
            assert_eq!(
                s.update(0.9, 0.0, 0.8, 0.14, 0.05, g),
                HandoffPhase::Attempt
            );
        }
        // 1.5 s after the hold, past the 1200 ms ceiling.
        assert_eq!(s.update(0.1, 0.0, 0.8, 0.14, 0.05, g), HandoffPhase::None);
        assert_eq!(s.donor_release_elapsed_s(), None);
    }

    #[test]
    fn release_in_window_waits_for_the_completion_distance() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        assert_eq!(s.update(0.1, 0.0, 0.8, 0.15, 0.5, g), HandoffPhase::Attempt);
        assert!(s.donor_release_elapsed_s().is_some());
        // Released, but 15 cm apart is still wider than the 11 cm finish.
        assert_eq!(s.update(0.1, 0.0, 0.8, 0.14, 0.1, g), HandoffPhase::Attempt);
        assert_eq!(s.update(0.1, 0.0, 0.8, 0.12, 0.1, g), HandoffPhase::Attempt);
        // Exactly at the completion distance confirms.
        assert_eq!(
            s.update(0.1, 0.0, 0.8, 0.11, 0.1, g),
            HandoffPhase::Confirmed
        );
    }

    #[test]
    fn release_without_completion_times_out() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        assert_eq!(s.update(0.1, 0.0, 0.8, 0.14, 0.5, g), HandoffPhase::Attempt);
        assert!(s.donor_release_elapsed_s().is_some());
        // The hands never close: the attempt still runs out of time.
        assert_eq!(
            s.update(0.1, 0.0, 0.8, 0.14, 1.0, g),
            HandoffPhase::TimedOut
        );
    }

    #[test]
    fn nan_inputs_never_start_an_attempt() {
        let g = gates();
        for (donor, trigger, receiver, distance) in [
            (f32::NAN, 0.0, 0.8, 0.14),
            (0.9, f32::NAN, 0.8, 0.14),
            (0.9, 0.0, f32::NAN, 0.14),
            (0.9, 0.0, 0.8, f32::NAN),
            (f32::INFINITY, 0.0, 0.8, 0.14),
            (0.9, f32::INFINITY, 0.8, 0.14),
            (0.9, 0.0, f32::INFINITY, 0.14),
            (0.9, 0.0, 0.8, f32::INFINITY),
            (f32::NEG_INFINITY, 0.0, 0.8, 0.14),
        ] {
            let mut s = HandoffState::new();
            assert_eq!(
                s.update(donor, trigger, receiver, distance, 0.1, g),
                HandoffPhase::None,
                "({donor}, {trigger}, {receiver}, {distance})"
            );
        }
    }

    #[test]
    fn nan_input_during_an_attempt_abandons_it() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        assert_eq!(
            s.update(0.9, 0.0, 0.8, f32::NAN, 0.1, g),
            HandoffPhase::None
        );
        assert_eq!(s.phase(), HandoffPhase::None);
    }

    #[test]
    fn non_finite_dt_advances_no_time() {
        let g = gates();
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5, 0.0] {
            assert_eq!(s.update(0.9, 0.0, 0.8, 0.14, dt, g), HandoffPhase::Attempt);
        }
        assert_eq!(s.elapsed_s(), 0.0);
    }

    #[test]
    fn custom_gates_change_the_windows() {
        let g = HandoffGates {
            attempt_window_s: 0.05,
            donor_release_min_s: 0.0,
            donor_release_max_s: 0.05,
            donor_release_max: 0.3,
            distance_attempt_m: 0.25,
            distance_complete_m: 0.2,
            ..HandoffGates::DEFAULT
        };
        let mut s = HandoffState::new();
        assert_eq!(entry(&mut s, g), HandoffPhase::Attempt);
        // Release and finish in the same frame at 20 cm.
        assert_eq!(
            s.update(0.29, 0.0, 0.8, 0.2, 0.05, g),
            HandoffPhase::Confirmed
        );
        assert_eq!(s.donor_release_elapsed_s(), Some(0.05));
    }
}
