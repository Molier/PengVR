//! Reload gesture recognition for magazine, pump-action and hinged-latch parts.
//!
//! Design source: GTAVXR (ideas and tuning numbers only, no code; it has no licence to reuse code under).
//!
//! The recognizers are weapon-family agnostic: they map hand poses plus a
//! part-origin pose onto the small [`ReloadPhase`] state machine and never
//! blend animation. The runtime drives the native reload transaction once a
//! gesture reports [`ReloadPhase::Seated`].
//!
//! * [`MagazineReload`]: capture at the well mouth, axial insertion inside a
//!   start window, seating at full depth and a lateral release band.
//! * [`PumpAction`]: a full stroke back followed by a full stroke forward.
//! * [`HingedLatch`]: a 1-DOF hinged part (revolver cylinder, break-action
//!   barrel) opened past a threshold and closed again into a deadband.
//!
//! All lengths are metres and all angles are degrees. Non-finite positions or
//! angles are sanitized to "not captured" and report [`ReloadPhase::Idle`].

use super::vec3;

/// Radial capture gate used by [`MagazineReload::update`], in metres.
pub const CAPTURE_RADIAL_TOL_M: f32 = 0.07;

/// Minimum approach-axis dot used by [`MagazineReload::update`].
/// How far in front of the well mouth (along the axis) a hand may still be captured, metres. Without it the
/// approach cone is unbounded and a hand a metre away on the axis would capture.
pub const CAPTURE_APPROACH_MAX_M: f32 = 0.12;
pub const CAPTURE_AXIS_DOT_MIN: f32 = 0.707;

/// Angle below which a hinged latch counts as closed again, in degrees.
pub const LATCH_CLOSED_DEADBAND_DEG: f32 = 2.0;

/// One phase of a reload gesture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReloadPhase {
    /// No part is held: the gesture has not started or the hand has released.
    Idle,
    /// The hand holds the part at its socket.
    Captured,
    /// The part is travelling into its seat.
    Inserting,
    /// The part reached its seat: the reload transaction can commit.
    Seated,
    /// A caller rejected the gesture; kept until the hand releases.
    Rejected,
}

/// A magazine well: a mouth point, an insertion axis and a full depth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MagazineReload {
    /// The well mouth (where the magazine enters).
    pub well_mouth: [f32; 3],
    /// Insertion direction (normalized on use).
    pub well_axis: [f32; 3],
    /// Travel from the mouth to the fully seated magazine, `> 0`.
    pub full_depth_m: f32,
}

impl MagazineReload {
    /// The mouth and unit insertion axis, or `None` for degenerate geometry.
    fn geometry(&self) -> Option<([f32; 3], [f32; 3])> {
        if !vec3::is_finite(self.well_mouth) {
            return None;
        }
        if !self.full_depth_m.is_finite() || self.full_depth_m <= 0.0 {
            return None;
        }
        let axis = vec3::normalize(self.well_axis)?;
        Some((self.well_mouth, axis))
    }

    /// Whether the hand is inside the capture gate.
    ///
    /// The direction from the hand to the well mouth must line up with
    /// `well_axis` (dot `>= axis_dot_min`) and the hand must be within
    /// `radial_tol_m` of the well-mouth axis and no more than
    /// [`CAPTURE_APPROACH_MAX_M`] in front of the mouth. A hand exactly at the mouth has
    /// no approach direction left to test and passes the axial gate.
    pub fn capture(&self, hand_pos: [f32; 3], radial_tol_m: f32, axis_dot_min: f32) -> bool {
        if !vec3::is_finite(hand_pos) || !radial_tol_m.is_finite() || !axis_dot_min.is_finite() {
            return false;
        }
        let Some((mouth, axis)) = self.geometry() else {
            return false;
        };
        let rel = vec3::sub(hand_pos, mouth);
        let axial = vec3::dot(rel, axis);
        let radial = vec3::length(vec3::sub(rel, vec3::scale(axis, axial)));
        if radial > radial_tol_m.max(0.0) || axial < -CAPTURE_APPROACH_MAX_M {
            return false;
        }
        match vec3::normalize(vec3::sub(mouth, hand_pos)) {
            Some(dir) => vec3::dot(dir, axis) >= axis_dot_min,
            None => true,
        }
    }

    /// Advance the magazine phase machine by one frame.
    ///
    /// * `Idle -> Captured` when [`Self::capture`] passes with the default
    ///   capture gate ([`CAPTURE_RADIAL_TOL_M`], [`CAPTURE_AXIS_DOT_MIN`]).
    /// * `Captured -> Inserting` only when the axial progress starts inside
    ///   the first `start_fraction_max` of `full_depth_m`.
    /// * `Inserting -> Seated` at full depth.
    /// * Any held phase reverts to `Idle` once the lateral distance exceeds
    ///   `lateral_tol_m + release_hysteresis_m`. The hysteresis loosens the
    ///   exit only; it never widens entry.
    pub fn update(
        &self,
        phase: ReloadPhase,
        hand_pos: [f32; 3],
        start_fraction_max: f32,
        lateral_tol_m: f32,
        release_hysteresis_m: f32,
    ) -> ReloadPhase {
        if !vec3::is_finite(hand_pos)
            || !start_fraction_max.is_finite()
            || !lateral_tol_m.is_finite()
            || !release_hysteresis_m.is_finite()
        {
            return ReloadPhase::Idle;
        }
        let Some((mouth, axis)) = self.geometry() else {
            return ReloadPhase::Idle;
        };

        let rel = vec3::sub(hand_pos, mouth);
        let axial = vec3::dot(rel, axis);
        let lateral = vec3::length(vec3::sub(rel, vec3::scale(axis, axial)));
        let fraction = axial / self.full_depth_m;

        // Release band: tolerance plus hysteresis, applied to held phases.
        // Entry stays governed by the tighter capture gate.
        let release_tol = lateral_tol_m.max(0.0) + release_hysteresis_m.max(0.0);
        if phase != ReloadPhase::Idle && lateral > release_tol {
            return ReloadPhase::Idle;
        }

        match phase {
            ReloadPhase::Idle => {
                if self.capture(hand_pos, CAPTURE_RADIAL_TOL_M, CAPTURE_AXIS_DOT_MIN) {
                    ReloadPhase::Captured
                } else {
                    ReloadPhase::Idle
                }
            }
            ReloadPhase::Captured => {
                // Insertion must *start* in the first part of the stroke; a
                // hand that jumps in late stays captured (and can pull back
                // to retry) instead of teleporting to a seat.
                if fraction > 0.0 && fraction <= start_fraction_max.max(0.0) && fraction < 1.0 {
                    ReloadPhase::Inserting
                } else {
                    ReloadPhase::Captured
                }
            }
            ReloadPhase::Inserting => {
                if fraction >= 1.0 {
                    ReloadPhase::Seated
                } else if fraction <= 0.0 {
                    // Pulled back out of the well: the insertion has to start again.
                    ReloadPhase::Captured
                } else {
                    ReloadPhase::Inserting
                }
            }
            ReloadPhase::Seated => ReloadPhase::Seated,
            ReloadPhase::Rejected => ReloadPhase::Rejected,
        }
    }
}

/// A pump-action or tube-magazine stroke: back to eject, forward to chamber.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PumpAction {
    /// Full fore-end travel in metres, `> 0`.
    pub stroke_full_m: f32,
}

impl PumpAction {
    /// Map the back/forward stroke lengths onto a phase.
    ///
    /// A full back stroke moves `Captured -> Inserting` (the shell is out and
    /// the forward stroke is pending); a full forward stroke then seats. Any
    /// partial stroke stays `Captured`.
    pub fn update(&self, back_m: f32, forward_m: f32) -> ReloadPhase {
        if !back_m.is_finite() || !forward_m.is_finite() {
            return ReloadPhase::Idle;
        }
        if !self.stroke_full_m.is_finite() || self.stroke_full_m <= 0.0 {
            return ReloadPhase::Idle;
        }
        let back = back_m.max(0.0);
        let forward = forward_m.max(0.0);
        if back < self.stroke_full_m {
            ReloadPhase::Captured
        } else if forward < self.stroke_full_m {
            ReloadPhase::Inserting
        } else {
            ReloadPhase::Seated
        }
    }
}

/// A 1-DOF hinged part: revolver cylinder, break-action barrel, feed cover.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HingedLatch {
    /// Maximum opening angle in degrees, `> 0`.
    pub open_angle_max_deg: f32,
}

impl HingedLatch {
    /// Advance the latch gesture from `phase` with the current hinge angle.
    ///
    /// `Idle`/`Seated` -> `Captured` once opened to `open_threshold_deg`; `Captured` -> `Seated` once closed again
    /// into [`LATCH_CLOSED_DEADBAND_DEG`] (the edge the caller acts on); anything in between keeps the phase, so a
    /// latch that was never opened can never report `Seated`, and a half-closed latch stays `Captured`. The angle is
    /// clamped to the mechanical limit, and a threshold below the deadband is raised to just above it. Non-finite
    /// input or limits return `Idle`.
    pub fn update(
        &self,
        phase: ReloadPhase,
        angle_deg: f32,
        open_threshold_deg: f32,
    ) -> ReloadPhase {
        if !angle_deg.is_finite() || !open_threshold_deg.is_finite() {
            return ReloadPhase::Idle;
        }
        if !self.open_angle_max_deg.is_finite() || self.open_angle_max_deg <= 0.0 {
            return ReloadPhase::Idle;
        }
        let angle = angle_deg.clamp(0.0, self.open_angle_max_deg);
        let threshold = open_threshold_deg.max(LATCH_CLOSED_DEADBAND_DEG + 1.0);
        match phase {
            ReloadPhase::Captured | ReloadPhase::Inserting => {
                if angle <= LATCH_CLOSED_DEADBAND_DEG {
                    ReloadPhase::Seated
                } else {
                    ReloadPhase::Captured
                }
            }
            _ if angle >= threshold => ReloadPhase::Captured,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn magazine() -> MagazineReload {
        MagazineReload {
            well_mouth: [0.0, 0.0, 0.0],
            well_axis: [0.0, 0.0, 1.0],
            full_depth_m: 0.25,
        }
    }

    #[test]
    fn magazine_capture_accepts_aligned_hand_within_radius() {
        let m = magazine();
        assert!(m.capture([0.03, 0.02, -0.1], 0.07, 0.707));
    }

    #[test]
    fn magazine_capture_rejects_off_axis_approach() {
        let m = magazine();
        // Close to the axis but approaching from the side: the direction to
        // the mouth barely lines up with the insertion axis.
        assert!(!m.capture([0.06, 0.0, -0.02], 0.07, 0.707));
    }

    #[test]
    fn magazine_capture_rejects_radially_far_hand() {
        let m = magazine();
        // Aligned approach but 8 cm off the well axis.
        assert!(!m.capture([0.08, 0.0, -0.1], 0.07, 0.707));
    }

    #[test]
    fn magazine_capture_at_the_mouth_is_accepted() {
        let m = magazine();
        assert!(m.capture([0.0, 0.0, 0.0], 0.07, 0.707));
    }

    #[test]
    fn magazine_capture_sanitizes_non_finite_inputs() {
        let m = magazine();
        assert!(!m.capture([f32::NAN, 0.0, -0.1], 0.07, 0.707));
        assert!(!m.capture([0.0, f32::INFINITY, -0.1], 0.07, 0.707));
        assert!(!m.capture([0.0, 0.0, -0.1], f32::NAN, 0.707));
        assert!(!m.capture([0.0, 0.0, -0.1], 0.07, f32::NAN));

        let mut bad = magazine();
        bad.well_axis = [0.0; 3];
        assert!(!bad.capture([0.0, 0.0, -0.1], 0.07, 0.707));
        bad.well_axis = [0.0, 0.0, 1.0];
        bad.well_mouth = [f32::INFINITY, 0.0, 0.0];
        assert!(!bad.capture([0.0, 0.0, -0.1], 0.07, 0.707));
        bad.well_mouth = [0.0; 3];
        bad.full_depth_m = 0.0;
        assert!(!bad.capture([0.0, 0.0, -0.1], 0.07, 0.707));
    }

    #[test]
    fn magazine_update_captures_inside_the_gate() {
        let m = magazine();
        assert_eq!(
            m.update(ReloadPhase::Idle, [0.0, 0.0, -0.05], 0.35, 0.11, 0.04),
            ReloadPhase::Captured
        );
    }

    #[test]
    fn magazine_update_stays_idle_outside_the_gate() {
        let m = magazine();
        // 8 cm radial: outside the 7 cm capture gate.
        assert_eq!(
            m.update(ReloadPhase::Idle, [0.08, 0.0, -0.05], 0.35, 0.11, 0.04),
            ReloadPhase::Idle
        );
    }

    #[test]
    fn magazine_update_starts_inserting_inside_the_start_window() {
        let m = magazine();
        // 10% of the 25 cm depth: inside the first 35%.
        assert_eq!(
            m.update(ReloadPhase::Captured, [0.0, 0.0, 0.025], 0.35, 0.11, 0.04),
            ReloadPhase::Inserting
        );
    }

    #[test]
    fn magazine_update_keeps_captured_when_insertion_starts_too_late() {
        let m = magazine();
        // 50% of the stroke: past the 35% start window.
        assert_eq!(
            m.update(ReloadPhase::Captured, [0.0, 0.0, 0.125], 0.35, 0.11, 0.04),
            ReloadPhase::Captured
        );
    }

    #[test]
    fn magazine_update_seats_at_full_depth() {
        let m = magazine();
        assert_eq!(
            m.update(ReloadPhase::Inserting, [0.0, 0.0, 0.249], 0.35, 0.11, 0.04),
            ReloadPhase::Inserting
        );
        assert_eq!(
            m.update(ReloadPhase::Inserting, [0.0, 0.0, 0.25], 0.35, 0.11, 0.04),
            ReloadPhase::Seated
        );
        // Seated is kept while the part stays held.
        assert_eq!(
            m.update(ReloadPhase::Seated, [0.0, 0.0, 0.25], 0.35, 0.11, 0.04),
            ReloadPhase::Seated
        );
    }

    #[test]
    fn magazine_update_release_hysteresis_does_not_fire_prematurely() {
        let m = magazine();
        // 12 cm lateral: past the 11 cm tolerance but inside 11 + 4 cm.
        assert_eq!(
            m.update(ReloadPhase::Captured, [0.12, 0.0, 0.0], 0.35, 0.11, 0.04),
            ReloadPhase::Captured
        );
        // 16 cm: past the hysteresis band, the part is released.
        assert_eq!(
            m.update(ReloadPhase::Captured, [0.16, 0.0, 0.0], 0.35, 0.11, 0.04),
            ReloadPhase::Idle
        );
    }

    #[test]
    fn magazine_update_hysteresis_never_widens_entry() {
        let m = magazine();
        // 12 cm radial is inside the release band but outside the 7 cm
        // capture gate, so a fresh gesture cannot enter.
        assert_eq!(
            m.update(ReloadPhase::Idle, [0.12, 0.0, -0.05], 0.35, 0.11, 0.04),
            ReloadPhase::Idle
        );
    }

    #[test]
    fn magazine_update_keeps_a_rejected_gesture_until_release() {
        let m = magazine();
        assert_eq!(
            m.update(ReloadPhase::Rejected, [0.0, 0.0, 0.1], 0.35, 0.11, 0.04),
            ReloadPhase::Rejected
        );
        assert_eq!(
            m.update(ReloadPhase::Rejected, [0.2, 0.0, 0.1], 0.35, 0.11, 0.04),
            ReloadPhase::Idle
        );
    }

    #[test]
    fn magazine_update_sanitizes_non_finite_hand() {
        let m = magazine();
        assert_eq!(
            m.update(
                ReloadPhase::Inserting,
                [f32::NAN, 0.0, 0.1],
                0.35,
                0.11,
                0.04
            ),
            ReloadPhase::Idle
        );
        assert_eq!(
            m.update(
                ReloadPhase::Captured,
                [0.0, f32::INFINITY, 0.0],
                0.35,
                0.11,
                0.04
            ),
            ReloadPhase::Idle
        );
    }

    #[test]
    fn pump_partial_strokes_stay_captured() {
        let p = PumpAction { stroke_full_m: 0.1 };
        assert_eq!(p.update(0.05, 0.0), ReloadPhase::Captured);
        assert_eq!(p.update(0.05, 0.1), ReloadPhase::Captured);
        // The forward stroke alone cannot chamber without the full back
        // stroke.
        assert_eq!(p.update(0.0, 0.1), ReloadPhase::Captured);
    }

    #[test]
    fn pump_full_back_then_forward_seats() {
        let p = PumpAction { stroke_full_m: 0.1 };
        assert_eq!(p.update(0.1, 0.05), ReloadPhase::Inserting);
        assert_eq!(p.update(0.1, 0.1), ReloadPhase::Seated);
    }

    #[test]
    fn pump_sanitizes_non_finite_and_degenerate_strokes() {
        let mut p = PumpAction { stroke_full_m: 0.1 };
        assert_eq!(p.update(f32::NAN, 0.0), ReloadPhase::Idle);
        assert_eq!(p.update(0.0, f32::INFINITY), ReloadPhase::Idle);
        p.stroke_full_m = 0.0;
        assert_eq!(p.update(0.1, 0.1), ReloadPhase::Idle);
        p.stroke_full_m = f32::NAN;
        assert_eq!(p.update(0.1, 0.1), ReloadPhase::Idle);
    }

    #[test]
    fn latch_captures_once_open_past_the_threshold() {
        let l = HingedLatch {
            open_angle_max_deg: 90.0,
        };
        assert_eq!(l.update(ReloadPhase::Idle, 29.9, 30.0), ReloadPhase::Idle);
        assert_eq!(
            l.update(ReloadPhase::Idle, 30.0, 30.0),
            ReloadPhase::Captured
        );
        // Angles beyond the mechanical limit are clamped, not wrapped.
        assert_eq!(
            l.update(ReloadPhase::Idle, 180.0, 30.0),
            ReloadPhase::Captured
        );
    }

    #[test]
    fn latch_seats_only_when_closed_after_opening() {
        let l = HingedLatch {
            open_angle_max_deg: 90.0,
        };
        // A latch at rest, never opened, must not report a completed reload.
        assert_eq!(l.update(ReloadPhase::Idle, 0.0, 30.0), ReloadPhase::Idle);
        let mut p = l.update(ReloadPhase::Idle, 45.0, 30.0);
        assert_eq!(p, ReloadPhase::Captured);
        // Half closed: still open.
        p = l.update(p, 15.0, 30.0);
        assert_eq!(p, ReloadPhase::Captured);
        p = l.update(p, LATCH_CLOSED_DEADBAND_DEG + 0.1, 30.0);
        assert_eq!(p, ReloadPhase::Captured);
        p = l.update(p, LATCH_CLOSED_DEADBAND_DEG, 30.0);
        assert_eq!(p, ReloadPhase::Seated);
        // Stays seated while closed; a physically negative reading is clamped to closed.
        assert_eq!(l.update(p, -5.0, 30.0), ReloadPhase::Seated);
        // Opening again starts a new gesture.
        assert_eq!(l.update(p, 40.0, 30.0), ReloadPhase::Captured);
    }

    #[test]
    fn latch_threshold_below_the_deadband_cannot_open_and_seat_at_once() {
        let l = HingedLatch {
            open_angle_max_deg: 90.0,
        };
        assert_eq!(l.update(ReloadPhase::Idle, 1.0, 0.0), ReloadPhase::Idle);
        assert_eq!(
            l.update(ReloadPhase::Idle, LATCH_CLOSED_DEADBAND_DEG + 1.0, 0.0),
            ReloadPhase::Captured
        );
    }

    #[test]
    fn latch_sanitizes_non_finite_inputs() {
        let mut l = HingedLatch {
            open_angle_max_deg: 90.0,
        };
        assert_eq!(
            l.update(ReloadPhase::Captured, f32::NAN, 30.0),
            ReloadPhase::Idle
        );
        assert_eq!(
            l.update(ReloadPhase::Captured, f32::INFINITY, 30.0),
            ReloadPhase::Idle
        );
        assert_eq!(
            l.update(ReloadPhase::Idle, 45.0, f32::NAN),
            ReloadPhase::Idle
        );
        l.open_angle_max_deg = 0.0;
        assert_eq!(l.update(ReloadPhase::Idle, 45.0, 30.0), ReloadPhase::Idle);
        l.open_angle_max_deg = f32::NAN;
        assert_eq!(l.update(ReloadPhase::Idle, 45.0, 30.0), ReloadPhase::Idle);
    }

    #[test]
    fn magazine_capture_needs_the_hand_near_the_mouth() {
        let m = MagazineReload {
            well_mouth: [0.0; 3],
            well_axis: [0.0, 0.0, 1.0],
            full_depth_m: 0.25,
        };
        assert!(m.capture([0.0, 0.0, -CAPTURE_APPROACH_MAX_M], 0.07, 0.707));
        assert!(
            !m.capture([0.0, 0.0, -1.0], 0.07, 0.707),
            "a metre away on the axis is not at the well"
        );
    }

    #[test]
    fn magazine_pulled_back_out_must_restart_the_insertion() {
        let m = MagazineReload {
            well_mouth: [0.0; 3],
            well_axis: [0.0, 0.0, 1.0],
            full_depth_m: 0.25,
        };
        let p = m.update(ReloadPhase::Inserting, [0.0, 0.0, -0.02], 0.35, 0.11, 0.04);
        assert_eq!(p, ReloadPhase::Captured);
        // Re-entering deep (past the start window) does not resume the old insertion.
        assert_eq!(
            m.update(p, [0.0, 0.0, 0.2], 0.35, 0.11, 0.04),
            ReloadPhase::Captured
        );
    }
}
