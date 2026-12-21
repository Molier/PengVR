//! Physical crouch by real headset height and forward bend.
//!
//! VI-XR's own code. The idea (crouch from the real headset height against a calibrated standing height, forward bend
//! as a second trigger) follows cyberpunk-vr-port (https://github.com/dariulone/cyberpunk-vr-port, commit d0b863ba,
//! MIT, Copyright (c) 2026 dariulone; `rust/crates/cvr-body/src/{crouch,bend}.rs`), whose bend-sample geometry is not
//! taken; the light-object skip while crouched is a GTAVXR design idea (no code). This module owns *continuous*
//! auto-crouch driven by the player's actual headset height and forward lean
//! relative to a calibrated standing height. It is deliberately separate from
//! [`crate::comfort::height`], which owns the explicit crouch *toggle* and its
//! smoothed offset; nothing here duplicates that eased offset state.
//!
//! Every input is plain `f32` pose data, every function is pure, and there is
//! no allocation, clock, I/O or unsafe. Non-finite or nonsensical pose values
//! degrade to "standing / no effect" rather than producing NaN downstream.
//!
//! The crouch / prone thresholds use hysteresis: entering a deeper level uses
//! the `*_enter` ratio, leaving it uses the (higher) `*_exit` ratio, so a
//! headset bobbing by a centimetre on a boundary cannot flicker the level.
//! The stateless [`level_from_ratio`] helper has no history, so it classifies
//! against the midpoint of each enter/exit pair; use [`CrouchLevelTracker`]
//! when per-frame hysteresis is needed.

#![forbid(unsafe_code)]

/// Highest ratio of current-to-standing head height that is meaningful.
pub const RATIO_MAX: f32 = 1.5;

/// Default standing head height assumed by [`StandingCalibration`], in metres.
pub const DEFAULT_STANDING_HEAD_Y_M: f32 = 1.65;

/// Default ratio at or below which a descending head enters [`CrouchLevel::Crouching`].
pub const DEFAULT_CROUCH_ENTER_RATIO: f32 = 0.75;
/// Default ratio at or above which a rising head leaves [`CrouchLevel::Crouching`].
pub const DEFAULT_CROUCH_EXIT_RATIO: f32 = 0.80;
/// Default ratio at or below which a descending head enters [`CrouchLevel::Prone`].
pub const DEFAULT_PRONE_ENTER_RATIO: f32 = 0.35;
/// Default ratio at or above which a rising head leaves [`CrouchLevel::Prone`].
pub const DEFAULT_PRONE_EXIT_RATIO: f32 = 0.40;

/// Default degrees of bend contributed per metre of forward head lean.
pub const DEFAULT_LEAN_TO_DEG_SCALE: f32 = 200.0;
/// Upper bound on the combined forward-bend angle, in degrees.
pub const MAX_BEND_FORWARD_DEG: f32 = 180.0;
/// Forward bend above which a lean alone is worth treating as a crouch hint.
pub const DEFAULT_BEND_CROUCH_DEG: f32 = 35.0;

/// Standing head height captured at calibration time.
///
/// A non-finite or non-positive calibration is treated as "no detection": its
/// [`ratio`](Self::ratio) always returns `1.0`, which classifies as standing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StandingCalibration {
    /// Head height while standing, in metres.
    pub standing_head_y_m: f32,
}

impl StandingCalibration {
    /// Calibration from a measured standing head height in metres.
    #[must_use]
    pub fn new(standing_head_y_m: f32) -> Self {
        Self { standing_head_y_m }
    }

    /// Whether this calibration can produce a ratio at all.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.standing_head_y_m.is_finite() && self.standing_head_y_m > 0.0
    }

    /// Current head height as a fraction of the calibrated standing height,
    /// clamped to `[0.0, RATIO_MAX]`.
    ///
    /// A non-finite calibration or a non-finite current height returns `1.0`
    /// (standing / no detection). Finite current heights below zero clamp to
    /// `0.0`, and heights at or above 1.5x standing clamp to [`RATIO_MAX`].
    #[must_use]
    pub fn ratio(&self, current_head_y_m: f32) -> f32 {
        if !self.is_valid() || !current_head_y_m.is_finite() {
            return 1.0;
        }
        (current_head_y_m / self.standing_head_y_m).clamp(0.0, RATIO_MAX)
    }
}

/// How far the player is physically down, derived from head height.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrouchLevel {
    /// At or near calibrated standing height.
    Standing,
    /// Head lowered into the crouch band.
    Crouching,
    /// Head lowered into the prone band.
    Prone,
}

/// Paired enter/exit ratios for the crouch and prone boundaries.
///
/// Both boundaries use the same direction convention:
///
/// * going **down** (head dropping), the deeper level is entered at the lower
///   `*_enter` ratio;
/// * going **up** (head rising), it is left at the higher `*_exit` ratio.
///
/// So `prone_enter < prone_exit < crouch_enter < crouch_exit` in the default
/// set, and the gap between each pair is the hold band that absorbs jitter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrouchThresholds {
    /// Enter crouching at or below this ratio while descending.
    pub crouch_enter: f32,
    /// Leave crouching at or above this ratio while ascending.
    pub crouch_exit: f32,
    /// Enter prone at or below this ratio while descending.
    pub prone_enter: f32,
    /// Leave prone at or above this ratio while ascending.
    pub prone_exit: f32,
}

impl Default for CrouchThresholds {
    fn default() -> Self {
        Self {
            crouch_enter: DEFAULT_CROUCH_ENTER_RATIO,
            crouch_exit: DEFAULT_CROUCH_EXIT_RATIO,
            prone_enter: DEFAULT_PRONE_ENTER_RATIO,
            prone_exit: DEFAULT_PRONE_EXIT_RATIO,
        }
    }
}

impl CrouchThresholds {
    /// Replace non-finite or out-of-range values with defaults, and fall back
    /// to the whole default set if the pairs are not strictly ordered
    /// (`prone_enter < prone_exit < crouch_enter < crouch_exit`).
    #[must_use]
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        let valid = |v: f32| v.is_finite() && (0.0..=RATIO_MAX).contains(&v);
        let t = Self {
            crouch_enter: if valid(self.crouch_enter) {
                self.crouch_enter
            } else {
                d.crouch_enter
            },
            crouch_exit: if valid(self.crouch_exit) {
                self.crouch_exit
            } else {
                d.crouch_exit
            },
            prone_enter: if valid(self.prone_enter) {
                self.prone_enter
            } else {
                d.prone_enter
            },
            prone_exit: if valid(self.prone_exit) {
                self.prone_exit
            } else {
                d.prone_exit
            },
        };
        if t.prone_enter < t.prone_exit
            && t.prone_exit < t.crouch_enter
            && t.crouch_enter < t.crouch_exit
        {
            t
        } else {
            d
        }
    }
}

fn sanitize_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(0.0, RATIO_MAX)
    } else {
        1.0
    }
}

/// Stateless instantaneous crouch level for `ratio`.
///
/// A single sample carries no direction, so the classification boundary is
/// the midpoint of each enter/exit pair:
/// `prone_mid = (prone_enter + prone_exit) / 2` and
/// `crouch_mid = (crouch_enter + crouch_exit) / 2`. Ratios at or below
/// `prone_mid` are [`CrouchLevel::Prone`], at or below `crouch_mid` are
/// [`CrouchLevel::Crouching`], and anything higher is [`CrouchLevel::Standing`].
///
/// Non-finite ratios classify as standing. Invalid threshold sets are replaced
/// by [`CrouchThresholds::default`]. For per-frame hysteresis use
/// [`CrouchLevelTracker`] instead.
#[must_use]
pub fn level_from_ratio(
    ratio: f32,
    crouch_enter: f32,
    crouch_exit: f32,
    prone_enter: f32,
    prone_exit: f32,
) -> CrouchLevel {
    let t = CrouchThresholds {
        crouch_enter,
        crouch_exit,
        prone_enter,
        prone_exit,
    }
    .sanitized();
    let r = sanitize_ratio(ratio);
    let crouch_mid = (t.crouch_enter + t.crouch_exit) * 0.5;
    let prone_mid = (t.prone_enter + t.prone_exit) * 0.5;
    if r <= prone_mid {
        CrouchLevel::Prone
    } else if r <= crouch_mid {
        CrouchLevel::Crouching
    } else {
        CrouchLevel::Standing
    }
}

/// Stateful crouch-level tracker with enter/exit hysteresis.
///
/// Feed it one [`StandingCalibration::ratio`] per frame. Entering a deeper
/// level uses the corresponding `*_enter` threshold; leaving it uses the
/// higher `*_exit` threshold. A non-finite ratio is treated as `1.0`
/// (standing).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrouchLevelTracker {
    level: CrouchLevel,
}

impl Default for CrouchLevelTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl CrouchLevelTracker {
    /// A tracker starting at [`CrouchLevel::Standing`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            level: CrouchLevel::Standing,
        }
    }

    /// A tracker starting at an explicit level (for example after a reload).
    #[must_use]
    pub fn with_level(level: CrouchLevel) -> Self {
        Self { level }
    }

    /// The current level.
    #[must_use]
    pub fn level(&self) -> CrouchLevel {
        self.level
    }

    /// Drop back to [`CrouchLevel::Standing`].
    pub fn reset(&mut self) {
        self.level = CrouchLevel::Standing;
    }

    /// Advance one frame and return the (possibly unchanged) level.
    ///
    /// Thresholds are sanitized with [`CrouchThresholds::sanitized`] before
    /// use.
    pub fn update(&mut self, ratio: f32, thresholds: CrouchThresholds) -> CrouchLevel {
        let t = thresholds.sanitized();
        let r = sanitize_ratio(ratio);
        self.level = match self.level {
            CrouchLevel::Standing => {
                if r <= t.prone_enter {
                    CrouchLevel::Prone
                } else if r <= t.crouch_enter {
                    CrouchLevel::Crouching
                } else {
                    CrouchLevel::Standing
                }
            }
            CrouchLevel::Crouching => {
                if r >= t.crouch_exit {
                    CrouchLevel::Standing
                } else if r <= t.prone_enter {
                    CrouchLevel::Prone
                } else {
                    CrouchLevel::Crouching
                }
            }
            CrouchLevel::Prone => {
                if r >= t.crouch_exit {
                    CrouchLevel::Standing
                } else if r >= t.prone_exit {
                    CrouchLevel::Crouching
                } else {
                    CrouchLevel::Prone
                }
            }
        };
        self.level
    }

    /// Convenience wrapper for [`Self::update`] with the default thresholds.
    pub fn update_default(&mut self, ratio: f32) -> CrouchLevel {
        self.update(ratio, CrouchThresholds::default())
    }
}

/// Combined "looking/leaning down" angle, in degrees.
///
/// `head_pitch_deg` is positive when the chin moves toward the chest (looking
/// down); `head_forward_lean_m` is how far the head has moved forward of the
/// calibrated hips, in metres; `lean_to_deg_scale` converts metres of lean to
/// degrees (default [`DEFAULT_LEAN_TO_DEG_SCALE`]). The formula is
///
/// ```text
/// bend = clamp(pitch + lean * scale, 0, 180)
/// ```
///
/// with each input sanitized first: non-finite pitch or lean becomes `0.0`,
/// a non-finite scale contributes no lean, and negative pitch/lean/scale are
/// clamped to `0.0` because this angle only describes bending *down*.
#[must_use]
pub fn bend_forward_deg(
    head_pitch_deg: f32,
    head_forward_lean_m: f32,
    lean_to_deg_scale: f32,
) -> f32 {
    let pitch = if head_pitch_deg.is_finite() {
        head_pitch_deg.max(0.0)
    } else {
        0.0
    };
    let lean = if head_forward_lean_m.is_finite() {
        head_forward_lean_m.max(0.0)
    } else {
        0.0
    };
    let scale = if lean_to_deg_scale.is_finite() {
        lean_to_deg_scale.max(0.0)
    } else {
        0.0
    };
    (pitch + lean * scale).clamp(0.0, MAX_BEND_FORWARD_DEG)
}

/// Whether a light loose object should be skipped while crouched or prone.
///
/// Ports the idea (from GTAVXR, ideas only) that a light object within reach is
/// ignored by the caller's leg/contact inference while the player is down, so
/// a crouched step does not kick a can or a small prop. `object_weight_class`
/// is ordered lightest-first (`0` is lightest); the object qualifies when its
/// class is at or below `light_weight_max`. Standing never ducks anything.
#[must_use]
pub fn should_duck_object(
    level: CrouchLevel,
    object_weight_class: u8,
    light_weight_max: u8,
) -> bool {
    level != CrouchLevel::Standing && object_weight_class <= light_weight_max
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    fn calib() -> StandingCalibration {
        StandingCalibration::new(1.70)
    }

    // --- ratio / calibration -------------------------------------------------

    #[test]
    fn ratio_is_one_for_invalid_calibration() {
        for standing in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let c = StandingCalibration::new(standing);
            assert!(!c.is_valid(), "calibration {standing}");
            assert_eq!(c.ratio(0.9), 1.0, "calibration {standing}");
        }
    }

    #[test]
    fn ratio_rejects_non_finite_head_height() {
        let c = calib();
        for y in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(c.ratio(y), 1.0, "height {y}");
        }
    }

    #[test]
    fn ratio_clamps_to_the_documented_range() {
        let c = calib();
        assert!(close(c.ratio(1.70 * 1.2), 1.2));
        assert_eq!(c.ratio(1.70 * 4.0), RATIO_MAX);
        assert_eq!(c.ratio(-0.5), 0.0);
        assert_eq!(c.ratio(0.0), 0.0);
        assert_eq!(c.ratio(1.70), 1.0);
    }

    #[test]
    fn ratio_matches_head_height_fraction() {
        let c = calib();
        assert!(close(c.ratio(1.275), 0.75));
        assert!(close(c.ratio(0.68), 0.4));
    }

    // --- stateless level_from_ratio -----------------------------------------

    #[test]
    fn stateless_level_uses_band_midpoints() {
        let d = CrouchThresholds::default();
        let args = (d.crouch_enter, d.crouch_exit, d.prone_enter, d.prone_exit);
        let level = |r| level_from_ratio(r, args.0, args.1, args.2, args.3);
        assert_eq!(level(0.30), CrouchLevel::Prone);
        assert_eq!(level(0.375), CrouchLevel::Prone);
        assert_eq!(level(0.50), CrouchLevel::Crouching);
        assert_eq!(level(0.775), CrouchLevel::Crouching);
        assert_eq!(level(0.90), CrouchLevel::Standing);
        assert_eq!(level(1.0), CrouchLevel::Standing);
    }

    #[test]
    fn stateless_level_sanitizes_bad_input() {
        let d = CrouchThresholds::default();
        for ratio in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                level_from_ratio(
                    ratio,
                    d.crouch_enter,
                    d.crouch_exit,
                    d.prone_enter,
                    d.prone_exit
                ),
                CrouchLevel::Standing,
                "ratio {ratio}"
            );
        }
        // Reversed / non-finite thresholds fall back to the defaults.
        assert_eq!(
            level_from_ratio(0.9, 5.0, -1.0, f32::NAN, 0.0),
            CrouchLevel::Standing
        );
    }

    // --- stateful hysteresis -------------------------------------------------

    #[test]
    fn tracker_starts_standing_and_resets() {
        let mut t = CrouchLevelTracker::new();
        assert_eq!(t.level(), CrouchLevel::Standing);
        t.update_default(0.2);
        assert_eq!(t.level(), CrouchLevel::Prone);
        t.reset();
        assert_eq!(t.level(), CrouchLevel::Standing);
        assert_eq!(
            CrouchLevelTracker::with_level(CrouchLevel::Crouching).level(),
            CrouchLevel::Crouching
        );
    }

    #[test]
    fn tracker_enters_crouch_on_the_enter_threshold() {
        let mut t = CrouchLevelTracker::new();
        assert_eq!(t.update_default(0.7501), CrouchLevel::Standing);
        assert_eq!(t.update_default(0.75), CrouchLevel::Crouching);
    }

    #[test]
    fn tracker_exits_crouch_only_on_the_exit_threshold() {
        let mut t = CrouchLevelTracker::new();
        t.update_default(0.74);
        assert_eq!(t.level(), CrouchLevel::Crouching);
        assert_eq!(t.update_default(0.79), CrouchLevel::Crouching);
        assert_eq!(t.update_default(0.7999), CrouchLevel::Crouching);
        assert_eq!(t.update_default(0.80), CrouchLevel::Standing);
    }

    #[test]
    fn tracker_enters_prone_from_crouching() {
        let mut t = CrouchLevelTracker::new();
        t.update_default(0.70);
        assert_eq!(t.update_default(0.3501), CrouchLevel::Crouching);
        assert_eq!(t.update_default(0.35), CrouchLevel::Prone);
    }

    #[test]
    fn tracker_exits_prone_only_on_the_prone_exit_threshold() {
        let mut t = CrouchLevelTracker::new();
        t.update_default(0.20);
        assert_eq!(t.level(), CrouchLevel::Prone);
        assert_eq!(t.update_default(0.39), CrouchLevel::Prone);
        assert_eq!(t.update_default(0.3999), CrouchLevel::Prone);
        assert_eq!(t.update_default(0.40), CrouchLevel::Crouching);
    }

    #[test]
    fn tracker_never_flickers_near_the_crouch_boundary() {
        let mut t = CrouchLevelTracker::new();
        // Bobbing just above the enter threshold while standing must stay standing.
        for r in [0.755, 0.751, 0.752, 0.760, 0.758, 0.770] {
            assert_eq!(t.update_default(r), CrouchLevel::Standing, "ratio {r}");
        }
        // Once crouched, bobbing inside the hold band must stay crouching.
        assert_eq!(t.update_default(0.75), CrouchLevel::Crouching);
        for r in [0.76, 0.74, 0.78, 0.751, 0.799] {
            assert_eq!(t.update_default(r), CrouchLevel::Crouching, "ratio {r}");
        }
    }

    #[test]
    fn tracker_never_flickers_near_the_prone_boundary() {
        let mut t = CrouchLevelTracker::new();
        t.update_default(0.60);
        assert_eq!(t.update_default(0.36), CrouchLevel::Crouching);
        for r in [0.355, 0.365, 0.351, 0.399] {
            assert_eq!(t.update_default(r), CrouchLevel::Crouching, "ratio {r}");
        }
        assert_eq!(t.update_default(0.35), CrouchLevel::Prone);
        for r in [0.34, 0.36, 0.349, 0.399] {
            assert_eq!(t.update_default(r), CrouchLevel::Prone, "ratio {r}");
        }
    }

    #[test]
    fn tracker_walks_down_and_back_up_through_every_level() {
        let mut t = CrouchLevelTracker::new();
        let down = [1.0, 0.80, 0.76, 0.749, 0.50, 0.36, 0.34, 0.10];
        let mut seen = Vec::new();
        for r in down {
            seen.push(t.update_default(r));
        }
        assert_eq!(
            seen,
            [
                CrouchLevel::Standing,
                CrouchLevel::Standing,
                CrouchLevel::Standing,
                CrouchLevel::Crouching,
                CrouchLevel::Crouching,
                CrouchLevel::Crouching,
                CrouchLevel::Prone,
                CrouchLevel::Prone,
            ]
        );
        let up = [0.39, 0.41, 0.79, 0.81, 1.0];
        let mut seen = Vec::new();
        for r in up {
            seen.push(t.update_default(r));
        }
        assert_eq!(
            seen,
            [
                CrouchLevel::Prone,
                CrouchLevel::Crouching,
                CrouchLevel::Crouching,
                CrouchLevel::Standing,
                CrouchLevel::Standing,
            ]
        );
    }

    #[test]
    fn tracker_treats_non_finite_ratio_as_standing() {
        let mut t = CrouchLevelTracker::new();
        t.update_default(0.3);
        assert_eq!(t.level(), CrouchLevel::Prone);
        for r in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(t.update_default(r), CrouchLevel::Standing, "ratio {r}");
        }
    }

    #[test]
    fn thresholds_sanitize_invalid_values_and_order() {
        let d = CrouchThresholds::default();
        assert_eq!(d.sanitized(), d);
        // Broken order falls back to the default set.
        let reversed = CrouchThresholds {
            crouch_enter: 0.8,
            crouch_exit: 0.75,
            prone_enter: 0.4,
            prone_exit: 0.35,
        };
        assert_eq!(reversed.sanitized(), d);
        // Non-finite / out-of-range values fall back to their defaults.
        let bad = CrouchThresholds {
            crouch_enter: f32::NAN,
            crouch_exit: 9.0,
            prone_enter: -1.0,
            prone_exit: f32::INFINITY,
        };
        assert_eq!(bad.sanitized(), d);
    }

    #[test]
    fn tracker_honours_custom_thresholds() {
        let tight = CrouchThresholds {
            crouch_enter: 0.90,
            crouch_exit: 0.92,
            prone_enter: 0.50,
            prone_exit: 0.55,
        };
        let mut t = CrouchLevelTracker::new();
        assert_eq!(t.update(0.90, tight), CrouchLevel::Crouching);
        assert_eq!(t.update(0.51, tight), CrouchLevel::Crouching);
        assert_eq!(t.update(0.50, tight), CrouchLevel::Prone);
        assert_eq!(t.update(0.54, tight), CrouchLevel::Prone);
        assert_eq!(t.update(0.56, tight), CrouchLevel::Crouching);
        assert_eq!(t.update(0.93, tight), CrouchLevel::Standing);
    }

    // --- bend ----------------------------------------------------------------

    #[test]
    fn bend_combines_pitch_and_lean() {
        assert!(close(bend_forward_deg(20.0, 0.10, 200.0), 40.0));
        assert!(close(bend_forward_deg(0.0, 0.05, 100.0), 5.0));
        assert!(close(
            bend_forward_deg(12.5, 0.0, DEFAULT_LEAN_TO_DEG_SCALE),
            12.5
        ));
    }

    #[test]
    fn bend_is_monotonic_in_pitch_lean_and_scale() {
        let base = bend_forward_deg(0.0, 0.0, DEFAULT_LEAN_TO_DEG_SCALE);
        assert!(base >= 0.0);
        let mut prev = base;
        for pitch in [0.0, 10.0, 30.0, 60.0, 90.0] {
            let v = bend_forward_deg(pitch, 0.0, DEFAULT_LEAN_TO_DEG_SCALE);
            assert!(v >= prev, "pitch {pitch}");
            prev = v;
        }
        let mut prev = 0.0;
        for lean in [0.0, 0.05, 0.10, 0.20, 0.40] {
            let v = bend_forward_deg(0.0, lean, DEFAULT_LEAN_TO_DEG_SCALE);
            assert!(v >= prev, "lean {lean}");
            prev = v;
        }
        assert!(
            bend_forward_deg(0.0, 0.1, 300.0) > bend_forward_deg(0.0, 0.1, 100.0),
            "scale must raise the lean contribution"
        );
    }

    #[test]
    fn bend_sanitizes_bad_and_negative_inputs() {
        assert_eq!(bend_forward_deg(f32::NAN, f32::NAN, f32::NAN), 0.0);
        assert_eq!(bend_forward_deg(f32::INFINITY, -1.0, f32::INFINITY), 0.0);
        assert_eq!(bend_forward_deg(-30.0, 0.0, 200.0), 0.0);
        assert_eq!(bend_forward_deg(0.0, -0.2, 200.0), 0.0);
        assert_eq!(bend_forward_deg(10.0, 0.1, -50.0), 10.0);
    }

    #[test]
    fn bend_clamps_at_the_documented_maximum() {
        assert_eq!(
            bend_forward_deg(170.0, 0.5, DEFAULT_LEAN_TO_DEG_SCALE),
            MAX_BEND_FORWARD_DEG
        );
        assert_eq!(bend_forward_deg(20.0, 0.0, 0.0), 20.0);
    }

    #[test]
    fn bend_default_threshold_is_reachable_by_a_real_bend() {
        let bend = bend_forward_deg(15.0, 0.12, DEFAULT_LEAN_TO_DEG_SCALE);
        assert!(
            bend >= DEFAULT_BEND_CROUCH_DEG,
            "bend {bend} should cross the documented crouch hint"
        );
    }

    // --- duck object ---------------------------------------------------------

    #[test]
    fn duck_object_requires_crouch_or_prone() {
        for level in [CrouchLevel::Crouching, CrouchLevel::Prone] {
            assert!(should_duck_object(level, 0, 2), "level {level:?}");
        }
        for class in [0, 1, 2] {
            assert!(!should_duck_object(CrouchLevel::Standing, class, 2));
        }
    }

    #[test]
    fn duck_object_respects_the_weight_class() {
        assert!(should_duck_object(CrouchLevel::Crouching, 0, 2));
        assert!(should_duck_object(CrouchLevel::Crouching, 2, 2));
        assert!(!should_duck_object(CrouchLevel::Crouching, 3, 2));
        assert!(!should_duck_object(CrouchLevel::Prone, 200, 2));
    }

    #[test]
    fn duck_object_handles_extreme_weight_bounds() {
        assert!(!should_duck_object(CrouchLevel::Crouching, 1, 0));
        assert!(should_duck_object(CrouchLevel::Crouching, 0, 0));
        assert!(should_duck_object(CrouchLevel::Prone, u8::MAX, u8::MAX));
        assert!(!should_duck_object(CrouchLevel::Standing, u8::MAX, u8::MAX));
    }
}
