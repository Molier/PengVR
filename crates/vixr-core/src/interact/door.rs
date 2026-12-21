//! Projecting a hand onto a door's motion, in its own frame.
//!
//! Two door kinds share one normalized open ratio in `[-1, 1]` (negative is
//! the opposite sense, e.g. pushing a door closed or a drawer past its rest):
//!
//! * [`HingedDoor`]: the signed angle of the hand around the hinge axis from
//!   the closed handle direction, divided by the swing limit.
//! * [`SlidingDoor`]: the hand's offset along the track from its start,
//!   divided by the travel.
//!
//! Both apply a handle deadband: a ratio within [`HANDLE_DEADBAND`] is zero,
//! so hand tremor at the rest position does not move the door. A locked door
//! is rejected outright, and degenerate geometry (zero axis, non-positive
//! travel or swing, non-finite input) is an error rather than a NaN.

use super::vec3;

/// Normalized deadband around the rest position, ignored by hand tremor.
pub const HANDLE_DEADBAND: f32 = 0.02;

/// Whether the door can move at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DoorState {
    pub locked: bool,
}

impl DoorState {
    pub const OPEN: Self = Self { locked: false };
    pub const LOCKED: Self = Self { locked: true };
}

/// Why a projection failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorError {
    /// The door is locked.
    Locked,
    /// Zero axis/direction, non-positive travel or swing, or non-finite input.
    Degenerate,
}

impl std::fmt::Display for DoorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Locked => write!(f, "door is locked"),
            Self::Degenerate => write!(f, "door geometry or hand position is degenerate"),
        }
    }
}

impl std::error::Error for DoorError {}

/// A door that swings about a hinge axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HingedDoor {
    /// A point on the hinge line.
    pub hinge: [f32; 3],
    /// Hinge axis (normalized on use).
    pub axis: [f32; 3],
    /// Direction from the hinge to the handle when closed (normalized on
    /// use).
    pub closed_dir: [f32; 3],
    /// Swing limit in radians, `> 0`.
    pub max_angle: f32,
}

/// A sliding door or drawer on a straight track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlidingDoor {
    /// The track's rest point.
    pub track_start: [f32; 3],
    /// Track direction (normalized on use).
    pub track_dir: [f32; 3],
    /// Full travel in metres, `> 0`.
    pub travel: f32,
}

/// Either door kind.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DoorKind {
    Hinged(HingedDoor),
    Sliding(SlidingDoor),
}

/// Clamp to `[-1, 1]` and zero anything inside the deadband.
fn deadband(ratio: f32) -> f32 {
    let r = ratio.clamp(-1.0, 1.0);
    if r.abs() <= HANDLE_DEADBAND { 0.0 } else { r }
}

impl HingedDoor {
    /// The hand's signed angle around the hinge, in radians, in `(-π, π]`.
    ///
    /// Only the hand's offset perpendicular to the hinge axis matters.
    pub fn angle(&self, hand: [f32; 3]) -> Result<f32, DoorError> {
        if !vec3::is_finite(hand) || !vec3::is_finite(self.hinge) {
            return Err(DoorError::Degenerate);
        }
        let axis = vec3::normalize(self.axis).ok_or(DoorError::Degenerate)?;
        if !self.max_angle.is_finite() || self.max_angle <= 0.0 {
            return Err(DoorError::Degenerate);
        }
        let plane = |p: [f32; 3]| -> Option<[f32; 3]> {
            let v = vec3::sub(p, self.hinge);
            let along = vec3::scale(axis, vec3::dot(v, axis));
            vec3::normalize(vec3::sub(v, along))
        };
        let closed = plane(vec3::add(self.hinge, self.closed_dir)).ok_or(DoorError::Degenerate)?;
        let hand_dir = plane(hand).ok_or(DoorError::Degenerate)?;
        // Signed angle from closed to hand about the axis.
        let sin = vec3::dot(vec3::cross(closed, hand_dir), axis);
        let cos = vec3::dot(closed, hand_dir).clamp(-1.0, 1.0);
        Ok(sin.atan2(cos))
    }

    /// The normalized open ratio, deadband applied, without a lock check.
    pub fn ratio(&self, hand: [f32; 3]) -> Result<f32, DoorError> {
        Ok(deadband(self.angle(hand)? / self.max_angle))
    }

    /// The normalized open ratio, rejecting a locked door.
    pub fn project(&self, hand: [f32; 3], state: DoorState) -> Result<f32, DoorError> {
        if state.locked {
            return Err(DoorError::Locked);
        }
        self.ratio(hand)
    }

    /// As [`Self::project`], but unwraps the angle to the turn nearest
    /// `previous` so a hand crossing the `±π` seam does not flip the sign.
    pub fn project_continuous(
        &self,
        previous: f32,
        hand: [f32; 3],
        state: DoorState,
    ) -> Result<f32, DoorError> {
        if state.locked {
            return Err(DoorError::Locked);
        }
        let raw = self.angle(hand)? / self.max_angle;
        let period = (std::f32::consts::TAU / self.max_angle).abs();
        let turns = if period.is_finite() && period > 0.0 {
            ((previous - raw) / period).round()
        } else {
            0.0
        };
        Ok(deadband(raw + turns * period))
    }
}

impl SlidingDoor {
    /// The normalized travel ratio, deadband applied, without a lock check.
    pub fn ratio(&self, hand: [f32; 3]) -> Result<f32, DoorError> {
        if !vec3::is_finite(hand) || !vec3::is_finite(self.track_start) {
            return Err(DoorError::Degenerate);
        }
        let dir = vec3::normalize(self.track_dir).ok_or(DoorError::Degenerate)?;
        if !self.travel.is_finite() || self.travel <= 0.0 {
            return Err(DoorError::Degenerate);
        }
        let offset = vec3::dot(vec3::sub(hand, self.track_start), dir);
        Ok(deadband(offset / self.travel))
    }

    /// The normalized travel ratio, rejecting a locked door.
    pub fn project(&self, hand: [f32; 3], state: DoorState) -> Result<f32, DoorError> {
        if state.locked {
            return Err(DoorError::Locked);
        }
        self.ratio(hand)
    }
}

impl DoorKind {
    /// Project a hand onto whichever door this is.
    pub fn project(&self, hand: [f32; 3], state: DoorState) -> Result<f32, DoorError> {
        match self {
            Self::Hinged(door) => door.project(hand, state),
            Self::Sliding(door) => door.project(hand, state),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f32::consts::PI;

    fn hinged(max_angle: f32) -> HingedDoor {
        HingedDoor {
            hinge: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
            closed_dir: [1.0, 0.0, 0.0],
            max_angle,
        }
    }

    /// A hand at `angle` radians around the hinge, 0.5 m out.
    fn hand_at(angle: f32) -> [f32; 3] {
        [0.5 * angle.cos(), 0.5 * angle.sin(), 0.0]
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn hinged_ratio_is_zero_at_the_closed_handle() {
        let door = hinged(PI / 2.0);
        assert_eq!(door.ratio(hand_at(0.0)), Ok(0.0));
    }

    #[test]
    fn hinged_ratio_is_one_at_the_swing_limit() {
        let door = hinged(PI / 2.0);
        let r = door.ratio(hand_at(PI / 2.0)).unwrap();
        assert!(close(r, 1.0), "{r}");
    }

    #[test]
    fn hinged_ratio_is_negative_in_the_other_sense() {
        let door = hinged(PI / 2.0);
        let r = door.ratio(hand_at(-PI / 2.0)).unwrap();
        assert!(close(r, -1.0), "{r}");
    }

    #[test]
    fn hinged_ratio_clamps_beyond_the_limit() {
        let door = hinged(PI / 4.0);
        // Well past the 45 degree limit in each sense (not exactly PI, where
        // sin(PI) in f32 makes the sign ambiguous).
        assert_eq!(door.ratio(hand_at(3.0 * PI / 4.0)).unwrap(), 1.0);
        assert_eq!(door.ratio(hand_at(-3.0 * PI / 4.0)).unwrap(), -1.0);
    }

    #[test]
    fn hinged_deadband_zeroes_small_motion_but_keeps_full_scale() {
        let door = hinged(PI);
        // 1 degree of a 180 degree swing is inside the 2% deadband.
        assert_eq!(door.ratio(hand_at(PI / 180.0)), Ok(0.0));
        // Just outside the deadband the ratio is the plain projection.
        let just_out = HANDLE_DEADBAND * PI + 0.01;
        let r = door.ratio(hand_at(just_out)).unwrap();
        assert!(r > HANDLE_DEADBAND && r < 0.03, "{r}");
        // At the limit it is still exactly 1.
        let door = hinged(1.0);
        assert!(close(door.ratio(hand_at(1.0)).unwrap(), 1.0));
    }

    #[test]
    fn hinged_ignores_motion_along_the_hinge_axis() {
        let door = hinged(PI / 2.0);
        let flat = hand_at(PI / 4.0);
        let lifted = [flat[0], flat[1], 0.7];
        assert_eq!(door.ratio(flat), door.ratio(lifted));
    }

    #[test]
    fn hinged_locked_door_is_rejected() {
        let door = hinged(PI / 2.0);
        assert_eq!(
            door.project(hand_at(0.1), DoorState::LOCKED),
            Err(DoorError::Locked)
        );
        assert!(door.project(hand_at(0.1), DoorState::OPEN).is_ok());
    }

    #[test]
    fn hinged_degenerate_inputs_are_rejected() {
        let mut door = hinged(PI / 2.0);
        assert_eq!(door.ratio([f32::NAN, 0.0, 0.0]), Err(DoorError::Degenerate));
        door.max_angle = 0.0;
        assert_eq!(door.ratio(hand_at(0.1)), Err(DoorError::Degenerate));
        door.max_angle = PI;
        door.axis = [0.0; 3];
        assert_eq!(door.ratio(hand_at(0.1)), Err(DoorError::Degenerate));
        door.axis = [0.0, 0.0, 1.0];
        door.closed_dir = [0.0, 0.0, 0.0];
        assert_eq!(door.ratio(hand_at(0.1)), Err(DoorError::Degenerate));
    }

    #[test]
    fn hinged_angle_wraps_at_the_seam() {
        let door = hinged(PI);
        // Just before and just after the ±180 degree seam.
        let before = door.angle(hand_at(PI - 0.02)).unwrap();
        let after = door.angle(hand_at(PI + 0.02)).unwrap();
        assert!(before > 3.1);
        assert!(after < -3.1, "{after}");
    }

    #[test]
    fn continuous_projection_does_not_flip_across_the_seam() {
        let door = hinged(PI);
        let previous = door.ratio(hand_at(PI - 0.02)).unwrap();
        let unwrapped = door
            .project_continuous(previous, hand_at(PI + 0.02), DoorState::OPEN)
            .unwrap();
        let naive = door.ratio(hand_at(PI + 0.02)).unwrap();
        assert!(naive < -0.9, "the naive ratio flips: {naive}");
        assert!(
            unwrapped > 0.9,
            "the continuous ratio keeps its sign: {unwrapped}"
        );
    }

    fn sliding() -> SlidingDoor {
        SlidingDoor {
            track_start: [1.0, 2.0, 3.0],
            track_dir: [1.0, 0.0, 0.0],
            travel: 0.5,
        }
    }

    #[test]
    fn sliding_maps_the_track_offset() {
        let door = sliding();
        assert_eq!(door.ratio([1.0, 2.0, 3.0]), Ok(0.0));
        assert!(close(door.ratio([1.25, 2.0, 3.0]).unwrap(), 0.5));
        assert!(close(door.ratio([1.5, 2.0, 3.0]).unwrap(), 1.0));
    }

    #[test]
    fn sliding_clamps_and_goes_negative() {
        let door = sliding();
        assert_eq!(door.ratio([1.75, 2.0, 3.0]).unwrap(), 1.0);
        assert_eq!(door.ratio([0.5, 2.0, 3.0]).unwrap(), -1.0);
    }

    #[test]
    fn sliding_deadband_zeroes_small_motion() {
        let door = sliding();
        // 5 mm of a 0.5 m travel is 1%, inside the deadband.
        assert_eq!(door.ratio([1.005, 2.0, 3.0]), Ok(0.0));
        // 1 cm is 2%: just outside, kept as is.
        let r = door.ratio([1.02, 2.0, 3.0]).unwrap();
        assert!(r > HANDLE_DEADBAND && r < 0.05, "{r}");
    }

    #[test]
    fn sliding_ignores_offset_perpendicular_to_the_track() {
        let door = sliding();
        assert_eq!(door.ratio([1.25, 2.0, 3.0]), door.ratio([1.25, -9.0, 42.0]));
    }

    #[test]
    fn sliding_locked_and_degenerate_are_rejected() {
        let mut door = sliding();
        assert_eq!(
            door.project([1.0, 2.0, 3.0], DoorState::LOCKED),
            Err(DoorError::Locked)
        );
        door.travel = 0.0;
        assert_eq!(door.ratio([1.2, 2.0, 3.0]), Err(DoorError::Degenerate));
        door.travel = 0.5;
        door.track_dir = [0.0; 3];
        assert_eq!(door.ratio([1.2, 2.0, 3.0]), Err(DoorError::Degenerate));
        door.track_dir = [1.0, 0.0, 0.0];
        assert_eq!(
            door.ratio([f32::INFINITY, 2.0, 3.0]),
            Err(DoorError::Degenerate)
        );
    }

    #[test]
    fn door_kind_dispatches_to_both_kinds() {
        let hinge = DoorKind::Hinged(hinged(PI / 2.0));
        let slide = DoorKind::Sliding(sliding());
        assert!(hinge.project(hand_at(0.0), DoorState::OPEN).is_ok());
        assert!(slide.project([1.25, 2.0, 3.0], DoorState::OPEN).is_ok());
        assert_eq!(
            hinge.project(hand_at(0.0), DoorState::LOCKED),
            Err(DoorError::Locked)
        );
    }
}
