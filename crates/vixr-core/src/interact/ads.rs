//! Pure ADS/scope sight-type classification and zoom integration.
//!
//! The enter/leave hysteresis table, `IRON_MAX_BEHIND_M` and `RELEASE_HOLD_S` are the constants of cyberpunk-vr-port
//! (https://github.com/dariulone/cyberpunk-vr-port, commit d0b863ba, MIT, Copyright (c) 2026 dariulone;
//! `rust/crates/cvr-ffi/src/mechanics/optics.rs` lines 28-45); its engine-bound code is not taken. The eye choice and
//! the stick zoom are VI-XR's; the scope-camera idea is GTAVXR's (idea only, no code).
//!
//! This sits beside the motion aim modules: it decides *when* a sight is in
//! use from off-hand-to-eye geometry and integrates a zoom factor from a stick
//! axis. No platform APIs, no graphics device, no title-specific logic.

/// The kind of sight being aimed through.
///
/// The thresholds are plain geometry (metres) inspired by published VR-mod reference
/// implementations; no engine code is copied.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SightType {
    /// No sight / not aiming.
    #[default]
    None,
    /// Collimator / red-dot style sight.
    Collimator,
    /// Iron sight (open sights).
    Iron,
}

/// Enter/leave distance thresholds for a sight, in metres.
///
/// `enter_m` is the distance at or below which aiming engages; `leave_m` is
/// the distance at or above which it disengages. `leave_m` must be >=
/// `enter_m` for hysteresis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdsThresholds {
    /// Maximum eye-to-sight distance that engages this sight.
    pub enter_m: f32,
    /// Minimum eye-to-sight distance that disengages this sight.
    pub leave_m: f32,
}

/// Collimator sight thresholds (metres).
pub const COLLIMATOR: AdsThresholds = AdsThresholds {
    enter_m: 0.040,
    leave_m: 0.055,
};

/// Iron sight thresholds (metres).
pub const IRON: AdsThresholds = AdsThresholds {
    enter_m: 0.055,
    leave_m: 0.075,
};

/// Maximum behind-axis distance for an iron sight to engage (metres).
///
/// The eye must not be further behind the iron sight than this along the aim
/// axis when entering. This blocks engagement from the wrong side.
pub const IRON_MAX_BEHIND_M: f32 = 0.90;

/// Grace period after leaving the sight before `active` drops, in seconds.
pub const RELEASE_HOLD_S: f32 = 0.35;

/// Returns the thresholds for a sight type, or `None` for [`SightType::None`].
pub const fn thresholds_for(sight: SightType) -> Option<AdsThresholds> {
    match sight {
        SightType::None => None,
        SightType::Collimator => Some(COLLIMATOR),
        SightType::Iron => Some(IRON),
    }
}

/// Hysteresis state machine for ADS/scope engagement.
///
/// The state is driven entirely by distances and a frame delta; it keeps no
/// platform handles and uses no global state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdsState {
    /// The sight type currently being evaluated / held.
    pub sight: SightType,
    /// Whether ADS is currently considered active (including the release grace).
    pub active: bool,
    /// Remaining release-grace time in seconds. Counts down after leaving the
    /// sight until it reaches zero, at which point `active` clears.
    pub release_hold_s: f32,
}

impl Default for AdsState {
    fn default() -> Self {
        Self::new()
    }
}

impl AdsState {
    /// A fresh inactive state.
    pub const fn new() -> Self {
        Self {
            sight: SightType::None,
            active: false,
            release_hold_s: 0.0,
        }
    }

    /// Update the ADS state from the current frame's geometry.
    ///
    /// - `eye_to_sight_m`: distance from the eye to the sight/support point, in
    ///   metres.
    /// - `behind_axis_m`: distance of the eye behind the sight along the aim
    ///   axis, in metres (only gates iron-sight entry).
    /// - `sight`: the sight type to evaluate this frame.
    /// - `dt_s`: frame delta time in seconds.
    ///
    /// Returns `true` when ADS is active after the update.
    ///
    /// Non-finite `eye_to_sight_m` / `behind_axis_m` are treated as not aiming.
    /// Non-finite or negative `dt_s` is treated as `0.0`.
    pub fn update(
        &mut self,
        eye_to_sight_m: f32,
        behind_axis_m: f32,
        sight: SightType,
        dt_s: f32,
    ) -> bool {
        let dt = sanitize_dt(dt_s);
        let dist = sanitize_distance(eye_to_sight_m);
        let behind = sanitize_distance(behind_axis_m);

        let Some(th) = thresholds_for(sight) else {
            // No sight: cannot enter; if active, drain the grace window.
            self.leave_with_grace(dt);
            return self.active;
        };

        let enter_ok =
            dist <= th.enter_m && (sight != SightType::Iron || behind <= IRON_MAX_BEHIND_M);
        let leave = dist >= th.leave_m;

        if enter_ok {
            self.active = true;
            self.sight = sight;
            self.release_hold_s = 0.0;
        } else if self.active {
            if leave {
                if self.release_hold_s <= 0.0 {
                    self.release_hold_s = RELEASE_HOLD_S;
                }
                self.release_hold_s = (self.release_hold_s - dt).max(0.0);
                if self.release_hold_s <= 0.0 {
                    self.active = false;
                    self.sight = SightType::None;
                    self.release_hold_s = 0.0;
                }
            } else {
                // Hysteresis band: between enter and leave, keep active.
                self.release_hold_s = 0.0;
            }
        }

        self.active
    }

    fn leave_with_grace(&mut self, dt: f32) {
        if !self.active {
            self.sight = SightType::None;
            self.release_hold_s = 0.0;
            return;
        }
        if self.release_hold_s <= 0.0 {
            self.release_hold_s = RELEASE_HOLD_S;
        }
        self.release_hold_s = (self.release_hold_s - dt).max(0.0);
        if self.release_hold_s <= 0.0 {
            self.active = false;
            self.sight = SightType::None;
            self.release_hold_s = 0.0;
        }
    }
}

/// When a gun counts as looked along, by the geometry of CircuitLord's Titanfall 2 VR (closed; numbers only): enter and
/// stay. How far behind the sights the eye is (metres), and within how many degrees of the gun's way the head looks.
const BEHIND_M: [core::ops::RangeInclusive<f32>; 2] = [0.05..=1.25, 0.03..=1.40];
const FACING_DEG: [f32; 2] = [28.0, 38.0];
/// For so long before it counts, seconds; it ends at once.
const HOLDS_S: f32 = 0.040;

/// An eye behind the sights of a held gun: no button.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EyeGate {
    pub active: bool,
    there_s: f32,
    gone_s: f32,
}

impl EyeGate {
    /// `seen`: how far the eye is beside the sights' line and behind them (metres), and between the head's way and the
    /// gun's (degrees). `keeps_s`: how long it lasts after the eye left, for a scope that is up. Beside the line it has
    /// [`IRON`]'s room, a centimetre and a half more than the mod: where a gun's sights are is a guess here.
    pub fn step(&mut self, seen: Option<(f32, f32, f32)>, keeps_s: f32, dt: f32) -> bool {
        let dt = sanitize_dt(dt);
        let stays = usize::from(self.active);
        let there = seen.is_some_and(|(beside, behind, facing)| {
            beside <= [IRON.enter_m, IRON.leave_m][stays] && BEHIND_M[stays].contains(&behind) && facing <= FACING_DEG[stays]
        });
        (self.there_s, self.gone_s) = if there { (self.there_s + dt, 0.0) } else { (0.0, self.gone_s + dt) };
        self.active = if self.active { there || self.gone_s < keeps_s } else { self.there_s >= HOLDS_S };
        self.active
    }
}

/// How far the sights of a held gun are over the line of the controller, metres: a guess for all guns, for want of the
/// drawn one's barrel.
pub const SIGHTS_OVER_M: f32 = 0.06;
/// How far they are over the barrel's line: a pistol's iron ones and its red-dot sight's glass, a long gun's. The iron ones
/// measured on one of each in the title, by the height at which front and rear sight line up; the glass by its middle
/// in the picture.
pub const SIGHTS_OVER_BORE_M: [[f32; 2]; 2] = [[0.013, 0.048], [0.068; 2]];

/// By how much nearer the other eye has to be than the usual one, metres: a gun raised between them is meant for that.
/// In an owner's log 3 of 16 raises went to the other eye, each a step of the picture to the side.
const OTHER_EYE_M: f32 = 0.03;

/// How far the eye that is meant is beside the line of a gun's sights, how far behind the hand along it, and which eye it is
/// (-0.5 the left, 0.5 the right); `None` when the
/// hand is not ahead of the eyes. `head` is the place between the eyes and the way to the right one, `ipd_m` their
/// distance; `sights` is a place on that line and `ahead` its way; `usual` is the eye the wearer aims with.
pub fn eye_to_sights(head: ([f32; 3], [f32; 3]), ipd_m: f32, usual: f32, sights: [f32; 3], ahead: [f32; 3]) -> Option<(f32, f32, f32)> {
    let dot = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    let (between, right) = head;
    [-0.5, 0.5]
        .into_iter()
        .filter_map(|side| {
            let to: [f32; 3] = std::array::from_fn(|i| sights[i] - between[i] - right[i] * side * ipd_m);
            let behind = dot(to, ahead);
            let beside = (dot(to, to) - behind * behind).max(0.0).sqrt();
            (behind > 0.0 && beside.is_finite()).then_some((beside, behind, side))
        })
        .min_by(|a, b| {
            let far = |(beside, _, side): &(f32, f32, f32)| beside + if side * usual < 0.0 { OTHER_EYE_M } else { 0.0 };
            far(a).total_cmp(&far(b))
        })
}

/// How far from the middle of a red-dot sight's glass an eye still sees the dot, metres: the dot stands far away on the
/// sight's line, so an eye sees it where that line, moved to the eye, goes through the glass. Half the glass.
pub const GLASS_M: f32 = 0.011;

/// Which eyes (left, right) are behind the glass whose middle is `glass`, on a gun that points `ahead`; `head` and
/// `ipd_m` as for [`eye_to_sights`].
pub fn behind_glass((between, right): ([f32; 3], [f32; 3]), ipd_m: f32, glass: [f32; 3], ahead: [f32; 3]) -> [bool; 2] {
    let dot = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    [-0.5, 0.5].map(|side| {
        let to: [f32; 3] = std::array::from_fn(|i| glass[i] - between[i] - right[i] * side * ipd_m);
        let behind = dot(to, ahead);
        behind > 0.0 && dot(to, to) - behind * behind < GLASS_M * GLASS_M
    })
}

/// Choose which eye to use for scope rendering.
///
/// Returns `true` for the right eye, `false` for the left eye.
///
/// - `fixed` overrides when `Some`.
/// - Otherwise the nearer eye (smaller distance) is chosen.
/// - Ties favour the right eye.
pub fn eye_choice(left_eye_dist_m: f32, right_eye_dist_m: f32, fixed: Option<bool>) -> bool {
    if let Some(use_right) = fixed {
        return use_right;
    }
    let left = sanitize_distance(left_eye_dist_m);
    let right = sanitize_distance(right_eye_dist_m);
    // Ties favour right: choose right when right <= left.
    right <= left
}

/// Integrate a zoom factor from a stick axis using a logarithmic-rate model.
///
/// - `stick_y`: raw stick axis value (typically `-1.0..=1.0`).
/// - `dead_zone`: absolute axis magnitude at or below which input is ignored.
/// - `full_deflection_time_s`: seconds to sweep from `min_zoom` to `max_zoom`
///   (or back) at full stick deflection. Must be finite and > 0.
/// - `dt_s`: frame delta time in seconds.
/// - `current_zoom`: current zoom factor.
/// - `min_zoom`, `max_zoom`: clamped zoom range.
///
/// The zoom is advanced in log space so constant stick deflection produces a
/// constant multiplicative rate. Non-finite inputs, a non-positive
/// `full_deflection_time_s`, or a degenerate zoom range yield `current_zoom`
/// clamped to the valid range (or `current_zoom` unchanged when the range is
/// unusable).
pub fn zoom_from_stick(
    stick_y: f32,
    dead_zone: f32,
    full_deflection_time_s: f32,
    dt_s: f32,
    current_zoom: f32,
    min_zoom: f32,
    max_zoom: f32,
) -> f32 {
    let Some(range) = sanitize_zoom_range(min_zoom, max_zoom) else {
        // Degenerate range: no safe clamp target beyond current if finite.
        return if current_zoom.is_finite() {
            current_zoom
        } else {
            1.0
        };
    };
    let (min_zoom, max_zoom) = range;

    let current = if current_zoom.is_finite() {
        current_zoom.clamp(min_zoom, max_zoom)
    } else {
        min_zoom
    };

    if !stick_y.is_finite()
        || !dead_zone.is_finite()
        || !full_deflection_time_s.is_finite()
        || !dt_s.is_finite()
        || !current_zoom.is_finite()
    {
        // No change for non-finite input: `current` is already sanitized into the range.
        return current;
    }
    let stick = stick_y;
    let dz = if dead_zone >= 0.0 { dead_zone } else { 0.0 };
    let dt = dt_s;
    if full_deflection_time_s <= 0.0 || dt <= 0.0 {
        return current;
    }

    let effective = if stick.abs() <= dz { 0.0 } else { stick };
    if effective == 0.0 {
        return current;
    }

    // Rate in log-space units per second: ln(max/min) / full_deflection_time.
    let ratio = max_zoom / min_zoom;
    if !ratio.is_finite() || ratio <= 0.0 {
        return current;
    }
    let rate = ratio.ln() / full_deflection_time_s;
    if !rate.is_finite() {
        return current;
    }

    let next = current * (rate * effective * dt).exp();
    if next.is_finite() {
        next.clamp(min_zoom, max_zoom)
    } else {
        current
    }
}

fn sanitize_dt(dt_s: f32) -> f32 {
    if dt_s.is_finite() && dt_s >= 0.0 {
        dt_s
    } else {
        0.0
    }
}

fn sanitize_distance(m: f32) -> f32 {
    if m.is_finite() { m } else { f32::INFINITY }
}

fn sanitize_zoom_range(min_zoom: f32, max_zoom: f32) -> Option<(f32, f32)> {
    if !min_zoom.is_finite() || !max_zoom.is_finite() {
        return None;
    }
    if min_zoom <= 0.0 || max_zoom <= 0.0 {
        return None;
    }
    if min_zoom > max_zoom {
        return None;
    }
    Some((min_zoom, max_zoom))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn a_gun_raised_to_either_eye_is_at_the_sights_and_one_at_the_hip_is_not() {
        let head = ([0.0, 1.6, 0.0], [1.0, 0.0, 0.0]);
        let ahead = [0.0, 0.0, -1.0];
        for x in [-0.032, 0.032] {
            let (beside, behind, side) = eye_to_sights(head, 0.064, x, [x, 1.6, -0.4], ahead).unwrap();
            assert_eq!(side, 0.5f32.copysign(x));
            assert!(beside < 1e-3 && (behind - 0.4).abs() < 1e-4);
            assert!(AdsState::new().update(beside, behind, SightType::Iron, 0.01));
        }
        let (beside, behind, _) = eye_to_sights(head, 0.064, 0.5, [0.2, 1.2, -0.3], ahead).unwrap();
        assert!(!AdsState::new().update(beside, behind, SightType::Iron, 0.01));
        // Held up before the face but pointed away.
        let (s, c) = 30f32.to_radians().sin_cos();
        let (beside, ..) = eye_to_sights(head, 0.064, 0.5, [0.03, 1.6, -0.4], [s, 0.0, -c]).unwrap();
        assert!(beside > IRON.leave_m);
        // Between the eyes, a little to the left: the usual eye's; before the left one it is the left one's.
        let side = |x: f32, usual: f32| eye_to_sights(head, 0.064, usual, [x, 1.6, -0.4], ahead).unwrap().2;
        assert_eq!([side(-0.01, 0.5), side(-0.01, -0.5), side(0.01, -0.5), side(-0.032, 0.5)], [0.5, -0.5, -0.5, -0.5]);
        assert!(eye_to_sights(head, 0.064, 0.5, [0.0, 1.6, 0.3], ahead).is_none(), "behind the head");
    }

    #[test]
    fn a_gate_opens_after_a_moment_and_shuts_at_once_but_for_a_scope() {
        let at = |beside, behind, facing| Some((beside, behind, facing));
        let mut gate = EyeGate::default();
        assert!(!gate.step(at(0.03, 0.4, 5.0), 0.0, 0.022) && gate.step(at(0.03, 0.4, 5.0), 0.0, 0.022));
        assert!(gate.step(at(0.07, 1.3, 35.0), 0.0, 0.022), "it stays longer than it is taken");
        assert!(!gate.step(at(0.08, 0.4, 5.0), 0.0, 0.022));
        for off in [at(0.03, 0.4, 30.0), at(0.03, 1.3, 5.0), at(0.03, 0.04, 5.0), at(0.06, 0.4, 5.0), None] {
            assert!(!(0..9).any(|_| gate.step(off, 0.0, 0.022)));
        }
        (0..3).for_each(|_| assert!(!gate.step(at(0.03, 0.4, 5.0), 0.0, 0.010)));
        assert!(gate.step(at(0.03, 0.4, 5.0), 0.0, 0.011));
        // A scope's picture does not go for an eye that left it for a moment.
        assert!((0..15).all(|_| gate.step(None, RELEASE_HOLD_S, 0.022)) && !gate.step(None, RELEASE_HOLD_S, 0.022));
    }

    #[test]
    fn sight_type_default_is_none() {
        assert_eq!(SightType::default(), SightType::None);
    }

    #[test]
    fn thresholds_match_cited_values() {
        assert_eq!(thresholds_for(SightType::None), None);
        let c = thresholds_for(SightType::Collimator).unwrap();
        assert!(close(c.enter_m, 0.040, 1e-6));
        assert!(close(c.leave_m, 0.055, 1e-6));
        let i = thresholds_for(SightType::Iron).unwrap();
        assert!(close(i.enter_m, 0.055, 1e-6));
        assert!(close(i.leave_m, 0.075, 1e-6));
        assert!(close(IRON_MAX_BEHIND_M, 0.90, 1e-6));
        assert!(close(RELEASE_HOLD_S, 0.35, 1e-6));
    }

    #[test]
    fn collimator_enters_and_leaves_with_hysteresis() {
        let mut s = AdsState::new();
        // Far away: inactive.
        assert!(!s.update(0.10, 0.0, SightType::Collimator, 0.016));
        assert!(!s.active);
        // Cross enter threshold.
        assert!(s.update(0.040, 0.0, SightType::Collimator, 0.016));
        assert!(s.active);
        assert_eq!(s.sight, SightType::Collimator);
        // Between enter and leave: stays active (hysteresis).
        assert!(s.update(0.050, 0.0, SightType::Collimator, 0.016));
        assert!(s.active);
        assert!(close(s.release_hold_s, 0.0, 1e-6));
        // Cross leave threshold: grace starts, still active.
        assert!(s.update(0.055, 0.0, SightType::Collimator, 0.016));
        assert!(s.active);
        assert!(s.release_hold_s > 0.0);
    }

    #[test]
    fn iron_enters_and_leaves_with_hysteresis() {
        let mut s = AdsState::new();
        assert!(!s.update(0.10, 0.0, SightType::Iron, 0.016));
        assert!(s.update(0.055, 0.0, SightType::Iron, 0.016));
        assert!(s.active);
        // Between enter and leave: hysteresis holds.
        assert!(s.update(0.070, 0.0, SightType::Iron, 0.016));
        assert!(s.active);
        // At leave threshold: grace begins.
        assert!(s.update(0.075, 0.0, SightType::Iron, 0.016));
        assert!(s.active);
        assert!(s.release_hold_s > 0.0);
    }

    #[test]
    fn release_hold_grace_keeps_active_then_drops() {
        let mut s = AdsState::new();
        assert!(s.update(0.03, 0.0, SightType::Collimator, 0.016));
        // Leave.
        assert!(s.update(0.10, 0.0, SightType::Collimator, 0.1));
        assert!(s.active, "should still be active during grace");
        assert!(s.release_hold_s > 0.0);
        // Partially through grace.
        assert!(s.update(0.10, 0.0, SightType::Collimator, 0.1));
        assert!(s.active, "still within 0.35s grace");
        // Consume remaining grace.
        assert!(!s.update(0.10, 0.0, SightType::Collimator, 0.2));
        assert!(!s.active);
        assert_eq!(s.sight, SightType::None);
        assert!(close(s.release_hold_s, 0.0, 1e-6));
    }

    #[test]
    fn reentering_during_grace_cancels_it() {
        let mut s = AdsState::new();
        assert!(s.update(0.03, 0.0, SightType::Collimator, 0.016));
        // Leave into grace.
        assert!(s.update(0.10, 0.0, SightType::Collimator, 0.05));
        assert!(s.active);
        assert!(s.release_hold_s > 0.0);
        // Re-enter.
        assert!(s.update(0.03, 0.0, SightType::Collimator, 0.016));
        assert!(s.active);
        assert!(close(s.release_hold_s, 0.0, 1e-6));
    }

    #[test]
    fn iron_sight_behind_axis_gate_blocks_entry() {
        let mut s = AdsState::new();
        // Close enough in distance but too far behind.
        assert!(!s.update(0.04, 0.91, SightType::Iron, 0.016));
        assert!(!s.active);
        // Exactly at limit is allowed.
        assert!(s.update(0.04, 0.90, SightType::Iron, 0.016));
        assert!(s.active);
    }

    #[test]
    fn iron_sight_behind_axis_gate_does_not_apply_to_collimator() {
        let mut s = AdsState::new();
        assert!(s.update(0.03, 5.0, SightType::Collimator, 0.016));
        assert!(s.active);
    }

    #[test]
    fn none_sight_does_not_enter() {
        let mut s = AdsState::new();
        assert!(!s.update(0.0, 0.0, SightType::None, 0.016));
        assert!(!s.active);
    }

    #[test]
    fn non_finite_distance_treated_as_not_aiming() {
        let mut s = AdsState::new();
        assert!(s.update(0.03, 0.0, SightType::Collimator, 0.016));
        assert!(s.active);
        // NaN distance should not keep entering; it should behave as far away.
        assert!(s.update(f32::NAN, 0.0, SightType::Collimator, 0.016));
        // Still active because of grace window.
        assert!(s.active);
        // Exhaust grace.
        assert!(!s.update(f32::INFINITY, 0.0, SightType::Collimator, 1.0));
        assert!(!s.active);
    }

    #[test]
    fn non_finite_dt_is_sanitized() {
        let mut s = AdsState::new();
        assert!(s.update(0.03, 0.0, SightType::Collimator, f32::NAN));
        assert!(s.active);
        // Leave but dt is NaN so grace does not count down.
        assert!(s.update(0.10, 0.0, SightType::Collimator, f32::NAN));
        assert!(s.active);
        assert!(close(s.release_hold_s, RELEASE_HOLD_S, 1e-6));
        // Infinite dt also sanitized to 0.0.
        assert!(s.update(0.10, 0.0, SightType::Collimator, f32::INFINITY));
        assert!(s.active);
        assert!(close(s.release_hold_s, RELEASE_HOLD_S, 1e-6));
    }

    #[test]
    fn eye_choice_fixed_override_wins() {
        assert!(eye_choice(0.01, 1.0, Some(true)));
        assert!(!eye_choice(1.0, 0.01, Some(false)));
    }

    #[test]
    fn eye_choice_picks_nearer_and_ties_favour_right() {
        assert!(!eye_choice(0.1, 0.2, None));
        assert!(eye_choice(0.2, 0.1, None));
        // Tie favours right.
        assert!(eye_choice(0.15, 0.15, None));
    }

    #[test]
    fn eye_choice_nan_treated_as_far() {
        // Left is NaN (treated as far), right is near => pick right.
        assert!(eye_choice(f32::NAN, 0.2, None));
        // Right is NaN (treated as far), left is near => pick left.
        assert!(!eye_choice(0.2, f32::NAN, None));
        // Both NaN => tie on infinity => right.
        assert!(eye_choice(f32::NAN, f32::NAN, None));
    }

    #[test]
    fn zoom_dead_zone_holds_value() {
        let z = zoom_from_stick(0.1, 0.2, 1.25, 0.016, 2.0, 1.0, 8.0);
        assert!(close(z, 2.0, 1e-6));
        let z = zoom_from_stick(-0.2, 0.2, 1.25, 0.016, 2.0, 1.0, 8.0);
        assert!(close(z, 2.0, 1e-6));
    }

    #[test]
    fn zoom_clamps_at_both_ends() {
        // Zoom in hard for long time.
        let mut z = 2.0;
        for _ in 0..1000 {
            z = zoom_from_stick(1.0, 0.2, 1.25, 0.016, z, 1.0, 8.0);
        }
        assert!(close(z, 8.0, 1e-4));
        // Zoom out hard.
        let mut z2 = 2.0;
        for _ in 0..1000 {
            z2 = zoom_from_stick(-1.0, 0.2, 1.25, 0.016, z2, 1.0, 8.0);
        }
        assert!(close(z2, 1.0, 1e-4));
    }

    #[test]
    fn zoom_non_finite_inputs_return_no_change() {
        let z = 3.0;
        assert!(close(
            zoom_from_stick(f32::NAN, 0.2, 1.25, 0.016, z, 1.0, 8.0),
            z,
            1e-6
        ));
        assert!(close(
            zoom_from_stick(1.0, f32::NAN, 1.25, 0.016, z, 1.0, 8.0),
            z,
            1e-6
        ));
        assert!(close(
            zoom_from_stick(1.0, 0.2, f32::NAN, 0.016, z, 1.0, 8.0),
            z,
            1e-6
        ));
        assert!(close(
            zoom_from_stick(1.0, 0.2, 1.25, f32::INFINITY, z, 1.0, 8.0),
            z,
            1e-6
        ));
        assert!(close(
            zoom_from_stick(1.0, 0.2, 1.25, 0.016, f32::NAN, 1.0, 8.0),
            1.0,
            1e-6
        ));
    }

    #[test]
    fn zoom_is_logarithmic_rate() {
        // At full deflection, going from min to max should take full_deflection_time_s.
        let min = 1.0;
        let max = 8.0;
        let total: f32 = 1.25;
        let dt: f32 = 0.01;
        let steps = (total / dt).round() as usize;
        let mut z = min;
        for _ in 0..steps {
            z = zoom_from_stick(1.0, 0.0, total, dt, z, min, max);
        }
        // Should be very close to max after full_deflection_time_s.
        assert!(close(z, max, 1e-2), "z={z}");
    }

    #[test]
    fn zoom_invalid_range_or_time_returns_sanitized_current() {
        // Invalid range returns current unchanged if finite.
        assert!(close(
            zoom_from_stick(1.0, 0.0, 1.0, 0.016, 3.0, 8.0, 1.0),
            3.0,
            1e-6
        ));
        // Zero full_deflection_time returns current clamped.
        assert!(close(
            zoom_from_stick(1.0, 0.0, 0.0, 0.016, 3.0, 1.0, 8.0),
            3.0,
            1e-6
        ));
    }

    #[test]
    fn only_an_eye_behind_the_glass_sees_its_dot() {
        let head = ([0.0; 3], [1.0, 0.0, 0.0]);
        let ahead = [0.0, 0.0, -1.0];
        let at = |x: f32, y: f32| behind_glass(head, 0.064, [x, y, -0.5], ahead);
        assert_eq!((at(0.032, 0.0), at(-0.032, 0.0), at(0.0, 0.0)), ([false, true], [true, false], [false, false]));
        assert_eq!((at(0.032, 0.010), at(0.032, 0.012)), ([false, true], [false, false]));
        assert_eq!(behind_glass(head, 0.064, [0.032, 0.0, 0.5], ahead), [false, false]);
    }
}
