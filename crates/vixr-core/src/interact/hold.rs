//! A thing in the hand: how it gets there, how it follows, when it is lost, what needs two hands, and the hand
//! against a wall.
//! All lengths metres (mass kg), times seconds. "devkit" is the Half-Life: Alyx reference kept outside the tree;
//! numbers only, no Valve code.
//!
//! Sources: devkit `interactions/README.md` sections 1-3 and `interactions/numbers.md` (ease-in 0.1 s, forced detach
//! 8 in, two-handed throw interval); devkit `engine-notes/gravity-gloves/README.md` section 5 (carry types by mass
//! and box diagonal). The velocity follow is translated from Valve's SteamVR Unity Plugin (BSD-3-Clause, commit
//! 056c823) `Assets/SteamVR/InteractionSystem/Core/Scripts/Hand.cs` (`UpdateAttachedVelocity`,
//! `GetUpdatedAttachedVelocities`).

use super::vec3;

/// `vr_hand_pickup_pose_slerp_duration`: a taken thing eases to its place in this time.
pub const EASE_S: f32 = 0.1;
/// `vr_hand_force_detach_dist`, 8 in: hand and held thing farther apart than this let go.
pub const DETACH_M: f32 = 0.2032;
/// `vr_two_handed_throw_interval`: both hands must open within this to throw a two-handed thing.
pub const TWO_HAND_THROW_S: f32 = 0.3;
/// `Hand.cs` `VelocityMagic` and `MaxVelocityChange`.
pub const FOLLOW_GAIN: f32 = 6000.0;
pub const FOLLOW_MAX_CHANGE_MPS: f32 = 10.0;

/// The share of the way from where it was to its place in the hand, `held_for` seconds after the take (smooth ends).
pub fn ease(held_for: f32) -> f32 {
    let t = (held_for / EASE_S).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The velocity to set on a held physical body this physics step: toward `error` (target minus body), changed from
/// `velocity` by at most 10 m/s. The gain is per second of `dt`, as upstream: keep `dt` the physics step.
pub fn follow_velocity(velocity: [f32; 3], error: [f32; 3], dt: f32) -> [f32; 3] {
    if !vec3::is_finite(velocity) || !vec3::is_finite(error) || !(dt > 0.0 && dt <= 0.1) {
        return [0.0; 3];
    }
    // Never more than the whole error in one step (upstream runs at 90 Hz where the gain stays under that).
    let gain = (FOLLOW_GAIN * dt).min(1.0 / dt);
    let want = vec3::scale(error, gain);
    let change = vec3::clamp_length(vec3::sub(want, velocity), FOLLOW_MAX_CHANGE_MPS);
    vec3::add(velocity, change)
}

/// Whether the hold breaks: the thing is stuck too far from the hand. `held_for` excuses the ease-in of a catch.
pub fn detached(hand: [f32; 3], thing_grip: [f32; 3], held_for: f32) -> bool {
    if !vec3::is_finite(hand) || !vec3::is_finite(thing_grip) {
        return true;
    }
    held_for > EASE_S && vec3::length(vec3::sub(hand, thing_grip)) > DETACH_M
}

/// What a hand may do with a thing (`CarryType_t`, the values the mass and size test produces).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarryType {
    OneHandRigid,
    OneHandSoft,
    TwoHandPickup,
    TwoHandDrag,
    TwoHandDragPlanar,
    TooHeavy,
}

impl CarryType {
    /// `mass` in kg, `diagonal` the bounding box diagonal in metres. `soft` things (limp) use the soft pair.
    pub fn classify(mass: f32, diagonal: f32, soft: bool) -> Self {
        const IN: f32 = 0.0254;
        if !(mass.is_finite() && diagonal.is_finite()) {
            Self::TooHeavy
        } else if !soft && mass <= 20.0 && diagonal <= 20.0 * IN {
            Self::OneHandRigid
        } else if mass <= 25.0 && diagonal <= 50.0 * IN {
            Self::OneHandSoft
        } else if mass <= 200.0 {
            Self::TwoHandPickup
        } else if mass <= 299.0 {
            Self::TwoHandDrag
        } else if mass <= 500.0 {
            Self::TwoHandDragPlanar
        } else {
            Self::TooHeavy
        }
    }

    pub fn needs_two_hands(self) -> bool {
        matches!(
            self,
            Self::TwoHandPickup | Self::TwoHandDrag | Self::TwoHandDragPlanar
        )
    }
}

/// What a two-handed thing does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CarryState {
    /// Fewer than two hands on it yet: it does not move.
    Waiting,
    /// Carried: the hands' midpoint and the unit line from left to right.
    Carried {
        middle: [f32; 3],
        across: [f32; 3],
    },
    /// Both hands opened close enough together: throw it.
    Thrown,
    /// One hand stayed: set it down.
    Dropped,
}

/// A two-handed lift.
#[derive(Clone, Copy, Debug, Default)]
pub struct TwoHandCarry {
    lifted: bool,
    first_open: Option<f32>,
}

impl TwoHandCarry {
    /// `hands[h]`: the hand's position while it holds the thing, `None` once it has let go.
    pub fn step(&mut self, hands: [Option<[f32; 3]>; 2], now: f32) -> CarryState {
        match hands {
            [Some(l), Some(r)] => {
                self.lifted = true;
                self.first_open = None;
                CarryState::Carried {
                    middle: vec3::scale(vec3::add(l, r), 0.5),
                    across: vec3::normalize(vec3::sub(r, l)).unwrap_or([1.0, 0.0, 0.0]),
                }
            }
            _ if !self.lifted => CarryState::Waiting,
            [None, None] => {
                let in_time = self
                    .first_open
                    .is_none_or(|t| now - t <= TWO_HAND_THROW_S);
                *self = Self::default();
                if in_time {
                    CarryState::Thrown
                } else {
                    CarryState::Dropped
                }
            }
            _ => {
                let t = *self.first_open.get_or_insert(now);
                if now - t > TWO_HAND_THROW_S {
                    *self = Self::default();
                    CarryState::Dropped
                } else {
                    CarryState::Waiting
                }
            }
        }
    }
}

/// Where the shown hand is when the real one is behind a surface: moved out along the surface's normal so it rests
/// `radius` in front of the plane (it slides with the real hand). `point` and `normal` come from a probe toward the
/// real hand; the normal faces the player's side. Returns the shown position and how far it is from the real one
/// (more than [`DETACH_M`] with a thing in hand: drop it).
pub fn clip_to_wall(real: [f32; 3], point: [f32; 3], normal: [f32; 3], radius: f32) -> ([f32; 3], f32) {
    let Some(n) = vec3::normalize(normal) else {
        return (real, 0.0);
    };
    if !vec3::is_finite(real) || !vec3::is_finite(point) || !radius.is_finite() {
        return (real, 0.0);
    }
    let depth = radius - vec3::dot(vec3::sub(real, point), n);
    if depth <= 0.0 {
        return (real, 0.0);
    }
    (vec3::add(real, vec3::scale(n, depth)), depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_takes_a_tenth_of_a_second() {
        assert_eq!(ease(0.0), 0.0);
        assert!((ease(0.05) - 0.5).abs() < 1e-6);
        assert_eq!(ease(0.1), 1.0);
    }

    #[test]
    fn follow_closes_a_small_error_and_caps_a_large_change() {
        let dt = 1.0 / 90.0;
        let v = follow_velocity([0.0; 3], [0.01, 0.0, 0.0], dt);
        assert!((v[0] - 0.01 * 6000.0 * dt).abs() < 1e-4, "{v:?}");
        let v = follow_velocity([0.0; 3], [2.0, 0.0, 0.0], dt);
        assert!((v[0] - 10.0).abs() < 1e-4, "{v:?}");
        // At a 30 Hz step the gain may not overshoot.
        let v = follow_velocity([0.0; 3], [0.01, 0.0, 0.0], 1.0 / 30.0);
        assert!((v[0] - 0.3).abs() < 1e-4, "{v:?}");
    }

    #[test]
    fn eight_inches_of_separation_lets_go() {
        assert!(!detached([0.0; 3], [0.20, 0.0, 0.0], 1.0));
        assert!(detached([0.0; 3], [0.21, 0.0, 0.0], 1.0));
        assert!(!detached([0.0; 3], [0.21, 0.0, 0.0], 0.05));
    }

    #[test]
    fn carry_types_follow_the_mass_and_size_table() {
        use CarryType::*;
        assert_eq!(CarryType::classify(20.0, 0.5, false), OneHandRigid);
        assert_eq!(CarryType::classify(20.0, 0.52, false), OneHandSoft);
        assert_eq!(CarryType::classify(5.0, 1.3, false), TwoHandPickup);
        assert_eq!(CarryType::classify(250.0, 1.0, false), TwoHandDrag);
        assert_eq!(CarryType::classify(400.0, 1.0, false), TwoHandDragPlanar);
        assert_eq!(CarryType::classify(501.0, 1.0, false), TooHeavy);
        assert!(!OneHandSoft.needs_two_hands() && TwoHandDrag.needs_two_hands());
    }

    #[test]
    fn a_two_handed_throw_needs_both_hands_to_open_together() {
        let (l, r) = (Some([-0.2, 1.0, 0.0]), Some([0.2, 1.0, 0.0]));
        let mut c = TwoHandCarry::default();
        assert_eq!(c.step([l, None], 0.0), CarryState::Waiting);
        assert!(matches!(c.step([l, r], 0.1), CarryState::Carried { .. }));
        assert_eq!(c.step([l, None], 1.0), CarryState::Waiting);
        assert_eq!(c.step([None, None], 1.25), CarryState::Thrown);
        c.step([l, r], 2.0);
        c.step([l, None], 3.0);
        assert_eq!(c.step([l, None], 3.31), CarryState::Dropped);
    }

    #[test]
    fn the_shown_hand_stays_in_front_of_a_wall() {
        let wall = ([0.0, 0.0, -1.0], [0.0, 0.0, 1.0]);
        let (p, sep) = clip_to_wall([0.1, 0.2, -1.3], wall.0, wall.1, 0.04);
        assert!((p[2] + 0.96).abs() < 1e-6 && (p[0] - 0.1).abs() < 1e-6, "{p:?}");
        assert!(sep > DETACH_M);
        assert_eq!(clip_to_wall([0.0, 0.0, -0.5], wall.0, wall.1, 0.04).1, 0.0);
    }
}
