//! Pure parabolic-arc trajectory and landing-spot validity for blink/teleport locomotion.
//!
//! The runtime feeds controller pose + stick axes per frame and draws the returned arc
//! samples / accepts-or-rejects the landing. No platform APIs, no `unsafe`.
//!
//! Axis convention (original, generic): Y is up, gravity pulls toward -Y. The aim direction
//! is a world-space direction vector (normalized internally); `launch_speed_mps` scales it.

#![forbid(unsafe_code)]

use crate::interact::vec3::{is_finite as is_finite_vec, normalize, sub};

/// Parameters for a teleport arc. Values are original (generic VR defaults).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcParams {
    /// Initial speed along the aim direction, metres per second.
    pub launch_speed_mps: f32,
    /// Downward gravitational acceleration magnitude, metres per second squared.
    pub gravity_mps2: f32,
    /// Maximum simulation time, seconds.
    pub max_time_s: f32,
}

impl ArcParams {
    /// Sane generic defaults (original): 8 m/s launch, Earth gravity, 3 s horizon.
    pub const DEFAULT: ArcParams = ArcParams {
        launch_speed_mps: 8.0,
        gravity_mps2: 9.81,
        max_time_s: 3.0,
    };
}

impl Default for ArcParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

fn len_xz(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[2] * v[2]).sqrt()
}

fn lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Standard projectile position at time `t_s`.
///
/// `t_s` is clamped to `[0, max_time_s]`. Non-finite `origin`/`aim_dir`, non-finite
/// params, or a degenerate aim direction returns `origin`.
#[must_use]
pub fn sample_arc(origin: [f32; 3], aim_dir: [f32; 3], params: ArcParams, t_s: f32) -> [f32; 3] {
    if !is_finite_vec(origin) || !is_finite_vec(aim_dir) {
        return origin;
    }
    if !params.launch_speed_mps.is_finite()
        || !params.gravity_mps2.is_finite()
        || !params.max_time_s.is_finite()
    {
        return origin;
    }
    let Some(dir) = normalize(aim_dir) else {
        return origin;
    };
    let max_t = if params.max_time_s < 0.0 {
        0.0
    } else {
        params.max_time_s
    };
    let t = if t_s.is_finite() {
        t_s.clamp(0.0, max_t)
    } else {
        0.0
    };
    let v = params.launch_speed_mps;
    let g = params.gravity_mps2;
    [
        origin[0] + dir[0] * v * t,
        origin[1] + dir[1] * v * t - 0.5 * g * t * t,
        origin[2] + dir[2] * v * t,
    ]
}

/// March the arc in `steps` segments (`>= 1`) and linearly interpolate the segment that
/// crosses `ground_y`.
///
/// Returns `None` if the arc never crosses `ground_y` within `max_time_s`, or if inputs
/// are non-finite/degenerate.
#[must_use]
pub fn arc_ground_hit(
    origin: [f32; 3],
    aim_dir: [f32; 3],
    params: ArcParams,
    ground_y: f32,
    steps: u32,
) -> Option<[f32; 3]> {
    if !is_finite_vec(origin) || !is_finite_vec(aim_dir) || !ground_y.is_finite() {
        return None;
    }
    if !params.launch_speed_mps.is_finite()
        || !params.gravity_mps2.is_finite()
        || !params.max_time_s.is_finite()
        || params.max_time_s <= 0.0
    {
        return None;
    }
    // Validate aim is usable (sample_arc would return origin, but we want a real hit decision).
    normalize(aim_dir)?;
    let n = steps.max(1);
    let dt = params.max_time_s / (n as f32);
    let mut prev = sample_arc(origin, aim_dir, params, 0.0);
    // A start exactly on/under ground counts as an immediate hit.
    if prev[1] <= ground_y {
        return Some(prev);
    }
    for i in 1..=n {
        let next_t = dt * (i as f32);
        let next = sample_arc(origin, aim_dir, params, next_t);
        let y0 = prev[1];
        let y1 = next[1];
        if y0 > ground_y && y1 <= ground_y {
            let denom = y1 - y0;
            if denom.abs() < 1e-9 {
                return Some(next);
            }
            let alpha = ((ground_y - y0) / denom).clamp(0.0, 1.0);
            return Some(lerp(prev, next, alpha));
        }
        prev = next;
    }
    None
}

/// Validity of a candidate teleport landing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LandingValidity {
    /// Landing is acceptable.
    Valid,
    /// Landing is farther than the allowed XZ distance.
    TooFar,
    /// Surface is too steep to stand on.
    TooSteep,
    /// Inputs were non-finite or otherwise unusable.
    Invalid,
}

/// Validate a candidate landing point.
///
/// Distance is measured in XZ. Non-finite inputs yield [`LandingValidity::Invalid`].
/// A surface is too steep when `surface_normal_y < min_normal_y`.
#[must_use]
pub fn validate_landing(
    origin: [f32; 3],
    hit: [f32; 3],
    max_distance_m: f32,
    surface_normal_y: f32,
    min_normal_y: f32,
) -> LandingValidity {
    if !is_finite_vec(origin)
        || !is_finite_vec(hit)
        || !max_distance_m.is_finite()
        || !surface_normal_y.is_finite()
        || !min_normal_y.is_finite()
    {
        return LandingValidity::Invalid;
    }
    let dist = len_xz(sub(hit, origin));
    if dist > max_distance_m {
        return LandingValidity::TooFar;
    }
    if surface_normal_y < min_normal_y {
        return LandingValidity::TooSteep;
    }
    LandingValidity::Valid
}

/// Fraction of the push threshold the stick must fall below to release (confirm) an aim.
pub const RELEASE_FRACTION: f32 = 0.5;

/// Phase of the teleport-aim gesture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TeleportPhase {
    /// No teleport gesture active.
    Idle,
    /// Stick held past threshold: show the arc.
    Aiming,
    /// Stick released while aiming: confirm the teleport this frame.
    Confirmed,
}

/// Small state machine for stick-push-to-aim -> hold -> release-to-confirm teleport.
///
/// Pure state: no clock, no I/O. Feed it the stick magnitude each frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TeleportGesture {
    aiming: bool,
}

impl TeleportGesture {
    /// A new gesture in the idle state.
    #[must_use]
    pub fn new() -> Self {
        Self { aiming: false }
    }

    /// Whether the arc should currently be shown.
    #[must_use]
    pub fn is_aiming(&self) -> bool {
        self.aiming
    }

    /// Update the gesture with the current stick magnitude.
    ///
    /// Returns [`TeleportPhase::Aiming`] while held past `stick_push_threshold`,
    /// [`TeleportPhase::Confirmed`] on the frame the stick is released after aiming,
    /// and [`TeleportPhase::Idle`] otherwise. Non-finite inputs are treated as zero/not-pushed.
    /// Release has hysteresis: once aiming, the stick must fall below
    /// `RELEASE_FRACTION * stick_push_threshold` to confirm, so a stick hovering at the
    /// threshold cannot fire a teleport by jitter.
    pub fn update(&mut self, stick_mag: f32, stick_push_threshold: f32) -> TeleportPhase {
        let mag = if stick_mag.is_finite() && stick_mag >= 0.0 {
            stick_mag
        } else {
            0.0
        };
        let threshold = if stick_push_threshold.is_finite() && stick_push_threshold >= 0.0 {
            stick_push_threshold
        } else {
            f32::INFINITY
        };
        let pushed = mag >= threshold;
        if self.aiming {
            if mag >= threshold * RELEASE_FRACTION {
                TeleportPhase::Aiming
            } else {
                self.aiming = false;
                TeleportPhase::Confirmed
            }
        } else if pushed {
            self.aiming = true;
            TeleportPhase::Aiming
        } else {
            TeleportPhase::Idle
        }
    }
}

impl Default for TeleportGesture {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    fn close3(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        close(a[0], b[0], eps) && close(a[1], b[1], eps) && close(a[2], b[2], eps)
    }

    #[test]
    fn arc_at_t0_equals_origin() {
        let origin = [1.0, 2.0, 3.0];
        let p = sample_arc(origin, [0.0, 1.0, 1.0], ArcParams::DEFAULT, 0.0);
        assert!(close3(p, origin, 1e-6), "{p:?}");
    }

    #[test]
    fn gravity_pulls_arc_down_over_time() {
        let origin = [0.0, 2.0, 0.0];
        let p1 = sample_arc(origin, [1.0, 0.0, 0.0], ArcParams::DEFAULT, 0.2);
        let p2 = sample_arc(origin, [1.0, 0.0, 0.0], ArcParams::DEFAULT, 0.6);
        assert!(p1[1] < origin[1], "p1 should have fallen: {p1:?}");
        assert!(p2[1] < p1[1], "arc should keep falling: {p1:?} {p2:?}");
        // X should advance.
        assert!(p2[0] > p1[0], "arc should move forward: {p1:?} {p2:?}");
    }

    #[test]
    fn ground_hit_interpolates_within_1cm_on_analytic_case() {
        // Straight-down drop: origin at y=10, aim horizontal, gravity 10 m/s^2, speed 0.
        // y(t) = 10 - 0.5*10*t^2 = 10 - 5*t^2. Hits ground_y=0 at t=sqrt(2) ~= 1.4142135.
        let params = ArcParams {
            launch_speed_mps: 0.0,
            gravity_mps2: 10.0,
            max_time_s: 3.0,
        };
        // aim_dir must be normalizable; use horizontal direction (speed is 0 anyway).
        let hit = arc_ground_hit([5.0, 10.0, -2.0], [1.0, 0.0, 0.0], params, 0.0, 64)
            .expect("should hit ground");
        let expected_t = 2.0f32.sqrt();
        // With speed 0 and horizontal aim, x/z stay at origin.
        assert!(close(hit[0], 5.0, 0.01), "x: {hit:?}");
        assert!(close(hit[1], 0.0, 0.01), "y: {hit:?}");
        assert!(close(hit[2], -2.0, 0.01), "z: {hit:?}");
        // Also verify the implied time by checking a denser march gives same point.
        let hit2 = arc_ground_hit([5.0, 10.0, -2.0], [1.0, 0.0, 0.0], params, 0.0, 256)
            .expect("should hit ground");
        assert!(
            close3(hit, hit2, 0.005),
            "dense march should agree: {hit:?} {hit2:?}"
        );
        // Sanity: expected time is within the horizon.
        assert!(expected_t < params.max_time_s);
    }

    #[test]
    fn ground_hit_no_hit_case() {
        // Arc aimed upward, never reaches a ground far below within short time.
        let params = ArcParams {
            launch_speed_mps: 5.0,
            gravity_mps2: 1.0,
            max_time_s: 0.5,
        };
        let hit = arc_ground_hit([0.0, 10.0, 0.0], [0.0, 1.0, 0.0], params, 0.0, 32);
        assert!(hit.is_none(), "should not hit: {hit:?}");
    }

    #[test]
    fn ground_hit_returns_none_for_non_finite_inputs() {
        let p = ArcParams::DEFAULT;
        assert!(arc_ground_hit([f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], p, 0.0, 16).is_none());
        assert!(arc_ground_hit([0.0, 1.0, 0.0], [f32::INFINITY, 0.0, 0.0], p, 0.0, 16).is_none());
        assert!(arc_ground_hit([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], p, f32::NAN, 16).is_none());
    }

    #[test]
    fn sample_arc_clamps_time_to_horizon() {
        let origin = [0.0, 0.0, 0.0];
        let params = ArcParams {
            launch_speed_mps: 10.0,
            gravity_mps2: 0.0,
            max_time_s: 1.0,
        };
        let at_1 = sample_arc(origin, [1.0, 0.0, 0.0], params, 1.0);
        let at_5 = sample_arc(origin, [1.0, 0.0, 0.0], params, 5.0);
        assert!(
            close3(at_1, at_5, 1e-6),
            "t should clamp to max_time_s: {at_1:?} {at_5:?}"
        );
        let at_neg = sample_arc(origin, [1.0, 0.0, 0.0], params, -1.0);
        assert!(
            close3(at_neg, origin, 1e-6),
            "negative t should clamp to 0: {at_neg:?}"
        );
    }

    #[test]
    fn sample_arc_rejects_non_finite_as_origin() {
        let origin = [3.0, 4.0, 5.0];
        assert_eq!(
            sample_arc(origin, [f32::NAN, 0.0, 0.0], ArcParams::DEFAULT, 1.0),
            origin
        );
        assert_eq!(
            sample_arc(origin, [1.0, f32::INFINITY, 0.0], ArcParams::DEFAULT, 1.0),
            origin
        );
        let bad_origin = [f32::NAN, 0.0, 0.0];
        let out = sample_arc(bad_origin, [1.0, 0.0, 0.0], ArcParams::DEFAULT, 1.0);
        assert!(out[0].is_nan());
        assert_eq!(out[1], 0.0);
        assert_eq!(out[2], 0.0);
    }

    #[test]
    fn sample_arc_rejects_degenerate_aim() {
        let origin = [1.0, 2.0, 3.0];
        assert_eq!(
            sample_arc(origin, [0.0, 0.0, 0.0], ArcParams::DEFAULT, 1.0),
            origin
        );
    }

    #[test]
    fn validate_landing_distance_rejection() {
        let origin = [0.0, 0.0, 0.0];
        let hit = [3.0, 0.0, 4.0]; // 5m away in XZ
        assert_eq!(
            validate_landing(origin, hit, 10.0, 1.0, 0.7),
            LandingValidity::Valid
        );
        assert_eq!(
            validate_landing(origin, hit, 4.0, 1.0, 0.7),
            LandingValidity::TooFar
        );
        // Exactly at limit is accepted (not > max).
        assert_eq!(
            validate_landing(origin, hit, 5.0, 1.0, 0.7),
            LandingValidity::Valid
        );
    }

    #[test]
    fn validate_landing_steepness_rejection() {
        let origin = [0.0, 0.0, 0.0];
        let hit = [1.0, 0.0, 0.0];
        assert_eq!(
            validate_landing(origin, hit, 10.0, 0.5, 0.7),
            LandingValidity::TooSteep
        );
        assert_eq!(
            validate_landing(origin, hit, 10.0, 0.7, 0.7),
            LandingValidity::Valid
        );
        assert_eq!(
            validate_landing(origin, hit, 10.0, 1.0, 0.7),
            LandingValidity::Valid
        );
    }

    #[test]
    fn validate_landing_rejects_non_finite_inputs() {
        let o = [0.0, 0.0, 0.0];
        let h = [1.0, 0.0, 0.0];
        assert_eq!(
            validate_landing([f32::NAN, 0.0, 0.0], h, 10.0, 1.0, 0.7),
            LandingValidity::Invalid
        );
        assert_eq!(
            validate_landing(o, [1.0, f32::INFINITY, 0.0], 10.0, 1.0, 0.7),
            LandingValidity::Invalid
        );
        assert_eq!(
            validate_landing(o, h, f32::NAN, 1.0, 0.7),
            LandingValidity::Invalid
        );
        assert_eq!(
            validate_landing(o, h, 10.0, f32::NAN, 0.7),
            LandingValidity::Invalid
        );
        assert_eq!(
            validate_landing(o, h, 10.0, 1.0, f32::INFINITY),
            LandingValidity::Invalid
        );
    }

    #[test]
    fn gesture_phase_transitions() {
        let mut g = TeleportGesture::new();
        assert_eq!(g.update(0.0, 0.5), TeleportPhase::Idle);
        assert!(!g.is_aiming());
        assert_eq!(g.update(0.8, 0.5), TeleportPhase::Aiming);
        assert!(g.is_aiming());
        assert_eq!(g.update(0.9, 0.5), TeleportPhase::Aiming);
        assert_eq!(g.update(0.1, 0.5), TeleportPhase::Confirmed);
        assert!(!g.is_aiming());
        // After confirm it returns to idle.
        assert_eq!(g.update(0.1, 0.5), TeleportPhase::Idle);
    }

    #[test]
    fn gesture_release_has_hysteresis_against_stick_jitter() {
        let mut g = TeleportGesture::new();
        assert_eq!(g.update(0.52, 0.5), TeleportPhase::Aiming);
        // Hovering just under the push threshold must not confirm a teleport.
        for mag in [0.49, 0.51, 0.45, 0.3, 0.26] {
            assert_eq!(g.update(mag, 0.5), TeleportPhase::Aiming, "mag {mag}");
        }
        assert_eq!(g.update(0.24, 0.5), TeleportPhase::Confirmed);
        // Re-arming needs the full push threshold again.
        assert_eq!(g.update(0.4, 0.5), TeleportPhase::Idle);
    }

    #[test]
    fn gesture_release_without_aim_stays_idle() {
        let mut g = TeleportGesture::new();
        assert_eq!(g.update(0.0, 0.5), TeleportPhase::Idle);
        assert_eq!(g.update(0.1, 0.5), TeleportPhase::Idle);
        assert_eq!(g.update(0.0, 0.5), TeleportPhase::Idle);
        assert!(!g.is_aiming());
    }

    #[test]
    fn gesture_sanitizes_non_finite_inputs() {
        let mut g = TeleportGesture::new();
        assert_eq!(g.update(f32::NAN, 0.5), TeleportPhase::Idle);
        assert_eq!(g.update(f32::INFINITY, 0.5), TeleportPhase::Idle);
        // Non-finite threshold is treated as unreachable (infinite) so no push triggers.
        assert_eq!(g.update(1.0, f32::NAN), TeleportPhase::Idle);
        // Negative stick is treated as not pushed.
        assert_eq!(g.update(-1.0, 0.5), TeleportPhase::Idle);
    }

    #[test]
    fn arc_ground_hit_immediate_when_already_below_ground() {
        let origin = [0.0, -1.0, 0.0];
        let hit = arc_ground_hit(origin, [1.0, 0.0, 0.0], ArcParams::DEFAULT, 0.0, 10)
            .expect("already below ground should hit immediately");
        assert_eq!(hit, origin);
    }
}
