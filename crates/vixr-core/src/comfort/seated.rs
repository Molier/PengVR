//! Seated-mode origin, calibration ignore, and stick-crouch policy.
//!
//! Seated play keeps the recentred origin at the head's current height and
//! ignores standing-calibration offsets. The right stick's click (R3) can
//! either pass through, be mapped onto a VR crouch toggle, or be stripped from
//! the title. A short R3 tap toggles crouch; holding both sticks (the title's
//! recentre gesture) cancels the tap. Pure state, no allocation, no unsafe.

#![forbid(unsafe_code)]

/// How seated play is configured from the menu.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SeatedMode {
    /// Standing behaviour.
    #[default]
    Off = 0,
    /// Seated, with R3 mapped to a VR crouch toggle.
    OnCrouchMapped = 1,
    /// Seated, with the title's stick crouch / R3 disabled.
    OnStickCrouchDisabled = 2,
}

impl SeatedMode {
    /// Parse the persisted menu choice; unknown values fall back to
    /// [`SeatedMode::Off`].
    pub fn from_choice(choice: usize) -> Self {
        match choice {
            1 => Self::OnCrouchMapped,
            2 => Self::OnStickCrouchDisabled,
            _ => Self::Off,
        }
    }

    /// Whether any seated mode is active.
    pub fn is_seated(self) -> bool {
        self != Self::Off
    }

    /// Whether standing calibration should be ignored (true when seated).
    pub fn ignore_standing_calibration(self) -> bool {
        self.is_seated()
    }

    /// What to do with the title's stick crouch / R3 click.
    pub fn stick_crouch_policy(self) -> StickCrouchPolicy {
        match self {
            Self::Off => StickCrouchPolicy::PassThrough,
            Self::OnCrouchMapped => StickCrouchPolicy::MapToVrCrouch,
            Self::OnStickCrouchDisabled => StickCrouchPolicy::Disable,
        }
    }
}

/// Policy for the title's right-stick click while seated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StickCrouchPolicy {
    /// Leave the title's stick crouch untouched.
    PassThrough,
    /// Map a short R3 tap to the VR crouch toggle.
    MapToVrCrouch,
    /// Strip stick crouch / R3 from the title.
    Disable,
}

/// Recentred reference origin for the given head position.
///
/// Non-finite components sanitize to `0.0`. Seated returns the head position
/// directly (the origin sits at head height, ignoring `height_test_m` and
/// standing offsets); standing adds a finite `height_test_m` to the head
/// height.
pub fn reference_origin(head_pos: [f32; 3], mode: SeatedMode, height_test_m: f32) -> [f32; 3] {
    let mut origin = [0.0; 3];
    for axis in 0..3 {
        if head_pos[axis].is_finite() {
            origin[axis] = head_pos[axis];
        }
    }
    if mode.is_seated() {
        return origin;
    }
    if height_test_m.is_finite() {
        origin[1] += height_test_m;
    }
    origin
}

/// Vertical recentre time constant. Seated keeps the eye height anchored to
/// the recentred seated origin, so the settle is disabled (`0.0`).
pub fn vertical_settle_tau(base_tau_v: f32, mode: SeatedMode) -> f32 {
    if mode.is_seated() {
        return 0.0;
    }
    if base_tau_v.is_finite() {
        base_tau_v.max(0.0)
    } else {
        0.0
    }
}

/// One frame of stick-crouch handling.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StickCrouchStep {
    /// Whether this frame toggled the VR crouch.
    pub toggle_crouch: bool,
    /// Whether the title's R3 click should be swallowed.
    pub suppress_right_stick_click: bool,
}

/// Tap/hold tracker for the right stick.
#[derive(Clone, Copy, Debug)]
pub struct StickCrouchTracker {
    held_s: f32,
    held: bool,
    cancelled: bool,
}

impl Default for StickCrouchTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl StickCrouchTracker {
    /// Longest press still treated as a tap, in seconds.
    pub const TAP_MAX_S: f32 = 0.45;

    /// A fresh tracker.
    pub fn new() -> Self {
        Self {
            held_s: 0.0,
            held: false,
            cancelled: false,
        }
    }

    /// Clear the tap/hold state.
    pub fn reset(&mut self) {
        self.held_s = 0.0;
        self.held = false;
        self.cancelled = false;
    }

    /// Advance one frame and return the stick-crouch action.
    ///
    /// `PassThrough` and `Disable` reset the tracker. In `MapToVrCrouch` a
    /// rising R3 edge starts a tap, holding accumulates time, and a release
    /// within [`Self::TAP_MAX_S`] toggles crouch unless L3 was held at any
    /// point (the both-sticks recentre gesture). The title's R3 click is
    /// suppressed whenever R3 is down.
    pub fn update(
        &mut self,
        policy: StickCrouchPolicy,
        right_stick_down: bool,
        left_stick_down: bool,
        dt_s: f32,
    ) -> StickCrouchStep {
        match policy {
            StickCrouchPolicy::PassThrough => {
                self.reset();
                StickCrouchStep::default()
            }
            StickCrouchPolicy::Disable => {
                self.reset();
                StickCrouchStep {
                    toggle_crouch: false,
                    suppress_right_stick_click: right_stick_down,
                }
            }
            StickCrouchPolicy::MapToVrCrouch => {
                let dt = if dt_s.is_finite() && dt_s > 0.0 {
                    dt_s
                } else {
                    0.0
                };
                let mut toggle_crouch = false;
                if right_stick_down {
                    if left_stick_down {
                        self.cancelled = true;
                    }
                    if self.held {
                        self.held_s += dt;
                    } else if !left_stick_down {
                        self.held = true;
                        self.held_s = 0.0;
                        self.cancelled = false;
                    }
                } else if self.held {
                    toggle_crouch = !self.cancelled && self.held_s <= Self::TAP_MAX_S;
                    self.reset();
                }
                StickCrouchStep {
                    toggle_crouch,
                    suppress_right_stick_click: right_stick_down,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn choice_parsing_defaults_to_off() {
        assert_eq!(SeatedMode::from_choice(0), SeatedMode::Off);
        assert_eq!(SeatedMode::from_choice(1), SeatedMode::OnCrouchMapped);
        assert_eq!(
            SeatedMode::from_choice(2),
            SeatedMode::OnStickCrouchDisabled
        );
        assert_eq!(SeatedMode::from_choice(9), SeatedMode::Off);
        assert_eq!(SeatedMode::default(), SeatedMode::Off);
    }

    #[test]
    fn seated_modes_ignore_standing_calibration() {
        assert!(!SeatedMode::Off.is_seated());
        assert!(SeatedMode::OnCrouchMapped.is_seated());
        assert!(SeatedMode::OnStickCrouchDisabled.is_seated());
        assert!(!SeatedMode::Off.ignore_standing_calibration());
        assert!(SeatedMode::OnCrouchMapped.ignore_standing_calibration());
        assert!(SeatedMode::OnStickCrouchDisabled.ignore_standing_calibration());
    }

    #[test]
    fn seated_origin_is_head_height_and_ignores_height_test() {
        let head = [0.1, 1.2, -0.3];
        assert_eq!(
            reference_origin(head, SeatedMode::OnCrouchMapped, 0.5),
            head
        );
        let standing = reference_origin(head, SeatedMode::Off, 0.5);
        assert!(close(standing[0], 0.1));
        assert!(close(standing[1], 1.7));
        assert!(close(standing[2], -0.3));
    }

    #[test]
    fn reference_origin_sanitizes_non_finite() {
        let origin = reference_origin([f32::NAN, f32::INFINITY, 2.0], SeatedMode::Off, f32::NAN);
        assert_eq!(origin, [0.0, 0.0, 2.0]);
        let origin = reference_origin(
            [f32::NAN, 1.0, f32::NEG_INFINITY],
            SeatedMode::OnStickCrouchDisabled,
            99.0,
        );
        assert_eq!(origin, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn vertical_settle_is_disabled_when_seated() {
        assert_eq!(vertical_settle_tau(0.2, SeatedMode::OnCrouchMapped), 0.0);
        assert_eq!(
            vertical_settle_tau(0.2, SeatedMode::OnStickCrouchDisabled),
            0.0
        );
        assert!(close(vertical_settle_tau(0.2, SeatedMode::Off), 0.2));
        assert_eq!(vertical_settle_tau(-1.0, SeatedMode::Off), 0.0);
        assert_eq!(vertical_settle_tau(f32::NAN, SeatedMode::Off), 0.0);
    }

    #[test]
    fn stick_crouch_policy_maps_each_mode() {
        assert_eq!(
            SeatedMode::Off.stick_crouch_policy(),
            StickCrouchPolicy::PassThrough
        );
        assert_eq!(
            SeatedMode::OnCrouchMapped.stick_crouch_policy(),
            StickCrouchPolicy::MapToVrCrouch
        );
        assert_eq!(
            SeatedMode::OnStickCrouchDisabled.stick_crouch_policy(),
            StickCrouchPolicy::Disable
        );
    }

    #[test]
    fn short_r3_tap_toggles_crouch() {
        let mut tracker = StickCrouchTracker::new();
        let policy = StickCrouchPolicy::MapToVrCrouch;
        assert_eq!(
            tracker.update(policy, true, false, 0.016),
            StickCrouchStep {
                toggle_crouch: false,
                suppress_right_stick_click: true
            }
        );
        assert_eq!(
            tracker.update(policy, true, false, 0.1),
            StickCrouchStep {
                toggle_crouch: false,
                suppress_right_stick_click: true
            }
        );
        assert_eq!(
            tracker.update(policy, false, false, 0.016),
            StickCrouchStep {
                toggle_crouch: true,
                suppress_right_stick_click: false
            }
        );
    }

    #[test]
    fn long_r3_hold_does_not_toggle() {
        let mut tracker = StickCrouchTracker::new();
        let policy = StickCrouchPolicy::MapToVrCrouch;
        tracker.update(policy, true, false, 0.016);
        let mut last = StickCrouchStep::default();
        for _ in 0..10 {
            last = tracker.update(policy, true, false, 0.1);
        }
        assert!(!last.toggle_crouch);
        let release = tracker.update(policy, false, false, 0.016);
        assert!(!release.toggle_crouch);
        assert!(!release.suppress_right_stick_click);
    }

    #[test]
    fn simultaneous_l3_r3_recentre_cancels_the_tap() {
        let mut tracker = StickCrouchTracker::new();
        let policy = StickCrouchPolicy::MapToVrCrouch;
        tracker.update(policy, true, false, 0.016);
        let both = tracker.update(policy, true, true, 0.1);
        assert!(both.suppress_right_stick_click);
        assert!(!both.toggle_crouch);
        let release = tracker.update(policy, false, true, 0.016);
        assert!(!release.toggle_crouch);
    }

    #[test]
    fn pressing_both_sticks_at_once_never_starts_a_tap() {
        let mut tracker = StickCrouchTracker::new();
        let policy = StickCrouchPolicy::MapToVrCrouch;
        tracker.update(policy, true, true, 0.1);
        let release = tracker.update(policy, false, false, 0.016);
        assert!(!release.toggle_crouch);
    }

    #[test]
    fn disable_strips_r3_without_toggling() {
        let mut tracker = StickCrouchTracker::new();
        let policy = StickCrouchPolicy::Disable;
        assert_eq!(
            tracker.update(policy, true, false, 0.016),
            StickCrouchStep {
                toggle_crouch: false,
                suppress_right_stick_click: true
            }
        );
        assert_eq!(
            tracker.update(policy, false, false, 0.016),
            StickCrouchStep {
                toggle_crouch: false,
                suppress_right_stick_click: false
            }
        );
    }

    #[test]
    fn pass_through_leaves_both_sticks_untouched() {
        let mut tracker = StickCrouchTracker::new();
        let policy = StickCrouchPolicy::PassThrough;
        assert_eq!(
            tracker.update(policy, true, true, 0.1),
            StickCrouchStep::default()
        );
        assert_eq!(
            tracker.update(policy, false, false, 0.1),
            StickCrouchStep::default()
        );
    }
}
