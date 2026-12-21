//! Left-handed mode mirroring and single-controller role switching.
//!
//! VI-XR's own code; the left-hand mode idea is cyberpunk-vr-port's `cvr-input` `handedness` (MIT, commit d0b863ba,
//! see vr-mod/NOTICE.md), whose button-mirroring code is not taken.
//!
//! The motion modules ([`super::melee`] style consumers such as the holster,
//! aim and blade maths) are authored around a right-handed default: a
//! "dominant hand" role and an "off hand" role, filled by physical position.
//! This module keeps those consumers hand-agnostic by answering two questions
//! in pure form:
//!
//! * **Left-handed mode** ([`Handedness::LeftDominant`]): which physical hand
//!   fills which role ([`dominant_hand`]/[`off_hand`]) and how a hand-local
//!   offset pose is mirrored across the player's sagittal plane
//!   ([`mirror_local_pose`], [`resolve_hand_pose`]).
//! * **Single-controller mode** ([`SingleControllerSwitch`]): one physical
//!   controller drives both logical hand roles in sequence, toggling between
//!   them on demand.
//!
//! # Which `Hand` is defined where
//!
//! [`Hand`] is the crate's one hand enum, [`crate::frame::Hand`], re-exported here.
//!
//! # Angles and conventions
//!
//! Poses are hand-local offsets in the player's tracking frame, in metres and
//! degrees. Euler angles are component-wise rotations about the tracking
//! axes: component 0 rotates about X (the left–right axis), component 1 about
//! Y (up), component 2 about Z (forward) — the aerospace `roll`/`pitch`/`yaw`
//! naming for an X/Y/Z order.
//!
//! Everything is plain `f32` arithmetic: no platform APIs, no `unsafe`, no
//! dependencies.

pub use crate::frame::Hand;

/// The configured dominance of the player, set in the runtime options.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Handedness {
    /// Right-handed play: the default the motion maths is authored around.
    /// No mirroring happens at all.
    #[default]
    RightDominant,
    /// Left-handed play: the dominant and off-hand roles swap physical
    /// hands, and hand-local poses are mirrored so the hand-agnostic
    /// right-authored motion maths keeps working.
    LeftDominant,
}

/// The physical hand currently filling the dominant role.
///
/// `RightDominant` keeps the authored default; `LeftDominant` swaps it.
#[must_use]
pub fn dominant_hand(handedness: Handedness) -> Hand {
    match handedness {
        Handedness::RightDominant => Hand::Right,
        Handedness::LeftDominant => Hand::Left,
    }
}

/// The physical hand currently filling the off-hand role.
///
/// Always the opposite of [`dominant_hand`].
#[must_use]
pub fn off_hand(handedness: Handedness) -> Hand {
    match handedness {
        Handedness::RightDominant => Hand::Left,
        Handedness::LeftDominant => Hand::Right,
    }
}

/// Mirror a hand-local offset pose across the player's sagittal plane.
///
/// The sagittal plane is the vertical plane dividing the player's left and
/// right halves — the plane at `x == 0`, whose normal is the X axis. In
/// left-handed mode a hand-local offset captured for the physically
/// dominant hand has to appear on the other side of that plane, with its
/// orientation mirrored to match.
///
/// # Position
///
/// The X coordinate (left–right offset) negates; Y (height) and Z (forward/
/// back) are unchanged: standing on the other side of your body's midline
/// does not change how high or how far forward your hand is.
///
/// # Orientation — exactly which Euler components flip, and why
///
/// Let `M` be the mirror `diag(-1, 1, 1)`. The mirror image of a rotation
/// `R` is the conjugated map `M R M^-1`, which is itself a proper rotation
/// (the two `-1` factors cancel in the determinant) equal to a rotation by
/// *`-angle`* about the *mirrored* axis `M * axis`:
///
/// * Component 0 (roll, about the X axis): the axis `(1, 0, 0)` mirrors to
///   `(-1, 0, 0)`, and rotating by `-angle` about `-X` is the same rotation
///   as rotating by `+angle` about `+X`. **Unchanged** — this is the
///   component along the mirror normal, the one "nodding" style tilt that a
///   mirror preserves.
/// * Component 1 (pitch, about the Y axis): the axis `(0, 1, 0)` mirrors to
///   itself, so the angle alone negates. **Flips.**
/// * Component 2 (yaw, about the Z axis): the axis `(0, 0, 1)` mirrors to
///   itself, so the angle alone negates. **Flips.**
///
/// Intuition: the two in-plane rotations (about up and about forward)
/// reverse their sense when viewed in a mirror, while the tilt along the
/// left–right mirror normal does not. This also matches the quaternion
/// form of the same mirror, `(w, x, -y, -z)`, whose Euler decomposition in
/// this convention is exactly `(roll, -pitch, -yaw)`.
///
/// # Non-finite input
///
/// If any of the six components is NaN or infinite, the input is returned
/// *unchanged* (bit for bit): a negation could flip the sign of an
/// infinity, and mirroring a corrupt pose would only launder it. This
/// function does not invent zeros — a bad pose should be rejected upstream,
/// not silently repaired here.
#[must_use]
pub fn mirror_local_pose(pos: [f32; 3], rot_euler_deg: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let finite = pos.iter().all(|c| c.is_finite()) && rot_euler_deg.iter().all(|c| c.is_finite());
    if !finite {
        return (pos, rot_euler_deg);
    }
    (
        [-pos[0], pos[1], pos[2]],
        [rot_euler_deg[0], -rot_euler_deg[1], -rot_euler_deg[2]],
    )
}

/// Resolve a raw hand-local pose for the player's configured handedness.
///
/// * `Handedness::RightDominant`: the pose is returned unchanged — the
///   motion maths is authored for exactly this case.
/// * `Handedness::LeftDominant`: the pose is mirrored via
///   [`mirror_local_pose`]. Both physical hands mirror, because the whole
///   hand-local frame flips: the left hand now carries the dominant role
///   and the right hand the off-hand role, and each offset has to appear
///   on the mirrored side of the sagittal plane for the right-authored
///   consumers. The `hand` argument names which physical hand the caller
///   is resolving; it is part of the signature so call sites stay
///   hand-agnostic (they can forward their hand uniformly) and so a future
///   per-hand refinement does not change the call shape.
///
/// Non-finite components pass through unchanged in both cases —
/// [`mirror_local_pose`]'s passthrough rule applies verbatim.
#[must_use]
pub fn resolve_hand_pose(
    handedness: Handedness,
    hand: Hand,
    raw_local_pos: [f32; 3],
    raw_local_rot_euler_deg: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    match handedness {
        Handedness::RightDominant => (raw_local_pos, raw_local_rot_euler_deg),
        Handedness::LeftDominant => {
            let _ = hand;
            mirror_local_pose(raw_local_pos, raw_local_rot_euler_deg)
        }
    }
}

/// Which logical hand role a single controller is currently driving.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ActiveRole {
    /// The controller is currently acting as the dominant hand.
    #[default]
    Dominant,
    /// The controller is currently acting as the off hand.
    OffHand,
}

/// Single-controller mode: one physical controller drives both logical hand
/// roles in sequence.
///
/// The switch starts on the dominant role and [`toggle`](Self::toggle)
/// flips between the two on demand (a grip chord, a button press — the
/// wiring is the caller's business). Role-to-physical-hand resolution goes
/// through [`Self::resolve_single`], so the same switch works for both
/// handedness settings without the caller special-casing anything.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SingleControllerSwitch {
    role: ActiveRole,
}

impl SingleControllerSwitch {
    /// A switch starting on the dominant role.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Flip to the other logical role and report the one now active.
    ///
    /// Cycles `Dominant -> OffHand -> Dominant -> ...` forever.
    pub fn toggle(&mut self) -> ActiveRole {
        self.role = match self.role {
            ActiveRole::Dominant => ActiveRole::OffHand,
            ActiveRole::OffHand => ActiveRole::Dominant,
        };
        self.role
    }

    /// The logical role currently being driven.
    #[must_use]
    pub fn current(&self) -> ActiveRole {
        self.role
    }

    /// Map the currently-active logical role to a physical hand under the
    /// player's handedness.
    ///
    /// The active role asks for the [`dominant_hand`] or [`off_hand`] of the
    /// configured [`Handedness`], so a single controller in left-handed
    /// mode resolves its dominant role to the physical left hand.
    #[must_use]
    pub fn resolve_single(&self, handedness: Handedness) -> Hand {
        match self.role {
            ActiveRole::Dominant => dominant_hand(handedness),
            ActiveRole::OffHand => off_hand(handedness),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dominant_hand_right_dominant_is_right() {
        assert_eq!(dominant_hand(Handedness::RightDominant), Hand::Right);
    }

    #[test]
    fn dominant_hand_left_dominant_is_left() {
        assert_eq!(dominant_hand(Handedness::LeftDominant), Hand::Left);
    }

    #[test]
    fn off_hand_right_dominant_is_left() {
        assert_eq!(off_hand(Handedness::RightDominant), Hand::Left);
    }

    #[test]
    fn off_hand_left_dominant_is_right() {
        assert_eq!(off_hand(Handedness::LeftDominant), Hand::Right);
    }

    #[test]
    fn dominant_and_off_hands_are_always_opposite() {
        for h in [Handedness::RightDominant, Handedness::LeftDominant] {
            assert_ne!(dominant_hand(h), off_hand(h));
        }
    }

    #[test]
    fn mirror_negates_x_position_only() {
        let (pos, _) = mirror_local_pose([0.25, 1.4, -0.6], [0.0; 3]);
        assert_eq!(pos, [-0.25, 1.4, -0.6]);
    }

    #[test]
    fn mirror_negates_pitch_and_yaw_keeps_roll() {
        let (_, rot) = mirror_local_pose([0.0; 3], [15.0, -30.0, 45.0]);
        assert_eq!(rot, [15.0, 30.0, -45.0]);
    }

    #[test]
    fn mirror_zero_pose_is_zero() {
        assert_eq!(mirror_local_pose([0.0; 3], [0.0; 3]), ([0.0; 3], [0.0; 3]));
    }

    #[test]
    fn mirror_of_mirror_round_trips_the_original() {
        let pos = [0.37, -1.2, 0.05];
        let rot = [12.5, -77.25, 180.0];
        let (pos1, rot1) = mirror_local_pose(pos, rot);
        assert_eq!(mirror_local_pose(pos1, rot1), (pos, rot));
    }

    #[test]
    fn resolve_right_dominant_returns_raw_pose_for_both_hands() {
        let pos = [0.2, 1.1, -0.3];
        let rot = [5.0, 10.0, -20.0];
        for hand in [Hand::Left, Hand::Right] {
            assert_eq!(
                resolve_hand_pose(Handedness::RightDominant, hand, pos, rot),
                (pos, rot)
            );
        }
    }

    #[test]
    fn resolve_left_dominant_mirrors_both_hands() {
        let pos = [0.2, 1.1, -0.3];
        let rot = [5.0, 10.0, -20.0];
        let expected = mirror_local_pose(pos, rot);
        for hand in [Hand::Left, Hand::Right] {
            assert_eq!(
                resolve_hand_pose(Handedness::LeftDominant, hand, pos, rot),
                expected
            );
        }
    }

    #[test]
    fn resolve_left_dominant_matches_direct_mirror() {
        // The dominant role's physical hand in left-handed mode is the left
        // one; its resolved pose must be exactly the mirrored offset.
        assert_eq!(
            resolve_hand_pose(
                Handedness::LeftDominant,
                dominant_hand(Handedness::LeftDominant),
                [0.4, 0.9, 0.15],
                [0.0, 25.0, -95.0]
            ),
            mirror_local_pose([0.4, 0.9, 0.15], [0.0, 25.0, -95.0])
        );
    }

    /// Bit-identical comparison: `NaN != NaN`, so a passthrough claim has
    /// to be checked on the raw bits, infinities included.
    fn assert_pos_rot_bits(got: ([f32; 3], [f32; 3]), want: ([f32; 3], [f32; 3])) {
        for (g, w) in got.0.iter().zip(want.0) {
            assert_eq!(g.to_bits(), w.to_bits());
        }
        for (g, w) in got.1.iter().zip(want.1) {
            assert_eq!(g.to_bits(), w.to_bits());
        }
    }

    #[test]
    fn resolve_passes_non_finite_through_under_left_dominant() {
        let pos = [f32::NAN, 1.0, f32::INFINITY];
        let rot = [0.0, f32::NEG_INFINITY, 3.0];
        let pos_out = resolve_hand_pose(Handedness::LeftDominant, Hand::Left, pos, rot);
        assert_pos_rot_bits(pos_out, (pos, rot));
    }

    #[test]
    fn new_switch_starts_on_dominant() {
        assert_eq!(
            SingleControllerSwitch::new().current(),
            ActiveRole::Dominant
        );
        assert_eq!(
            SingleControllerSwitch::default().current(),
            ActiveRole::Dominant
        );
    }

    #[test]
    fn toggle_cycles_dominant_offhand_dominant() {
        let mut sw = SingleControllerSwitch::new();
        assert_eq!(sw.toggle(), ActiveRole::OffHand);
        assert_eq!(sw.current(), ActiveRole::OffHand);
        assert_eq!(sw.toggle(), ActiveRole::Dominant);
        assert_eq!(sw.current(), ActiveRole::Dominant);
        assert_eq!(sw.toggle(), ActiveRole::OffHand);
    }

    #[test]
    fn resolve_single_right_dominant_maps_roles_to_default_hands() {
        let mut sw = SingleControllerSwitch::new();
        assert_eq!(sw.resolve_single(Handedness::RightDominant), Hand::Right);
        sw.toggle();
        assert_eq!(sw.resolve_single(Handedness::RightDominant), Hand::Left);
    }

    #[test]
    fn resolve_single_left_dominant_maps_roles_to_swapped_hands() {
        let mut sw = SingleControllerSwitch::new();
        assert_eq!(sw.resolve_single(Handedness::LeftDominant), Hand::Left);
        sw.toggle();
        assert_eq!(sw.resolve_single(Handedness::LeftDominant), Hand::Right);
    }

    #[test]
    fn resolve_single_agrees_with_role_resolvers_for_every_state() {
        // Every switch state x handedness combination must agree with the
        // plain dominant/off-hand resolvers.
        let mut sw = SingleControllerSwitch::new();
        for _ in 0..4 {
            for h in [Handedness::RightDominant, Handedness::LeftDominant] {
                let expected = match sw.current() {
                    ActiveRole::Dominant => dominant_hand(h),
                    ActiveRole::OffHand => off_hand(h),
                };
                assert_eq!(sw.resolve_single(h), expected);
            }
            sw.toggle();
        }
    }

    #[test]
    fn mirror_passes_nan_and_infinite_components_through_unchanged() {
        let pos = [f32::NAN, 1.5, f32::INFINITY];
        let rot = [10.0, f32::NEG_INFINITY, -5.0];
        let (pos_out, rot_out) = mirror_local_pose(pos, rot);
        assert_pos_rot_bits((pos_out, rot_out), (pos, rot));
        // Bit-for-bit: even the NaN sign must not be rewritten.
        assert!(pos_out[0].is_nan());
        assert!(rot_out[1] == f32::NEG_INFINITY);
    }

    #[test]
    fn mirror_passthrough_is_stable_over_repeated_calls() {
        // A corrupt pose never gets "laundered" into something finite.
        let pos = [f32::NAN; 3];
        let (p1, r1) = mirror_local_pose(pos, [f32::NAN; 3]);
        let (p2, r2) = mirror_local_pose(p1, r1);
        assert_pos_rot_bits((p2, r2), (pos, [f32::NAN; 3]));
        assert!(r2.iter().all(|c| c.is_nan()));
    }
}
