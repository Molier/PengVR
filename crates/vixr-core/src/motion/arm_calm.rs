// Adapted from two mods of the same title:
// - jokinclown1/gta6-vr-mod src/vrprobe.c at 7f11c8d (MIT, see THIRD-PARTY.md): `pole` is the elbow rule of `aw_apply`,
//   `Torso` its `tq_step` with the head's facing of the caller (v115), `Torso::shoulders` the shoulders' places (v82, v115).
// - bvrmods/larp-vr crates/larp-hle/src/arms.rs at 69cf12bb (GPL-3.0): `Votes` is its type of that name.
// VI-XR changes: Rust in place of C, our axes (right, ahead, up) and our order of the hands (left, right); the votes are
// kept by bone number and not searched for.
//! Arms that do not take the animation's unrest: `[vr] arms_calm`.
//!
//! The title's clip swings the shoulders with each step and turns the torso to the aim. Here the shoulders hang under the
//! headset, the elbow's side follows from where the arm points alone, and what is worn on a wrist is what has long been by
//! it, not what an animated hand passes in one frame (a coat's hem, a bag, a thigh).

use super::qmath::{dot3, quat_norm, quat_rotate_vec};

type V = [f32; 3];
type Q = [f32; 4];

/// The shoulders from the eyes, metres: to the side, down, back.
const SIDE_M: f32 = 0.18;
const DOWN_M: f32 = 0.21;
const BACK_M: f32 = 0.07;
/// A shoulder goes at most this far from the animation's.
pub const SHOULDER_MOST_M: f32 = 0.35;
/// The head turns this far before the torso comes along at once; within it the torso eases after.
const FREE: f32 = 40.0 * std::f32::consts::PI / 180.0;
const EASE_S: f32 = 1.5;
/// How near a wrist a loose bone stays to be worn on it: one right under the root, and one deeper.
pub const WORN_M: f32 = 0.12;
pub const WORN_DEEP_M: f32 = 0.06;

fn wrap(a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (a + PI).rem_euclid(TAU) - PI
}

/// Which way the torso faces, radians right of the body's heading.
#[derive(Clone, Copy, Debug, Default)]
pub struct Torso(Option<f32>);

impl Torso {
    /// `head`: the head's turn from the body's heading (OpenXR axes); `dt` seconds since the last step, 0 after a gap.
    pub fn step(&mut self, head: Q, dt: f32) -> f32 {
        let ahead = quat_rotate_vec(&head, &[0.0, 0.0, -1.0]);
        let up = quat_rotate_vec(&head, &[0.0, 1.0, 0.0]);
        // Level; looking straight up or down, from the head's top.
        let right = ahead[0] - ahead[1] * up[0];
        let front = -(ahead[2] - ahead[1] * up[2]);
        if !(right * right + front * front > 1e-4) {
            return self.0.unwrap_or(0.0);
        }
        let faces = right.atan2(front);
        let mut torso = self.0.unwrap_or(faces);
        let mut off = wrap(faces - torso);
        let held = off.clamp(-FREE, FREE);
        torso += off - held;
        off = held;
        torso = wrap(torso + off * (1.0 - (-dt.clamp(0.0, 0.2) / EASE_S).exp()));
        self.0 = Some(torso);
        torso
    }

    /// The shoulders (left, right) from the eyes: right, ahead (of the body's heading) and up.
    pub fn shoulders(&self) -> [V; 2] {
        let (s, c) = self.0.unwrap_or(0.0).sin_cos();
        [-SIDE_M, SIDE_M].map(|side| [side * c - BACK_M * s, -side * s - BACK_M * c, -DOWN_M])
    }
}

/// Which side of an arm pointing along `along` (unit, model space) its elbow is on. For an arm that points ahead, out and
/// down it is back, down and out; for any other direction that side is carried along by the shortest turn. It breaks
/// only behind the other shoulder, where a hand cannot be.
pub fn pole(right: bool, along: V) -> Option<V> {
    let out = if right { 1.0 } else { -1.0 };
    let from: V = [out * 0.40562, 0.76053, -0.50702];
    let side: V = [out * 0.44742, -0.64890, -0.61542];
    let w = 1.0 + dot3(&from, &along);
    let turned = if w > 5e-4 {
        let c = super::qmath::cross3(&from, &along);
        let mut q = [c[0], c[1], c[2], w];
        quat_norm(&mut q);
        quat_rotate_vec(&q, &side)
    } else {
        side
    };
    let off = dot3(&turned, &along);
    super::aim::normalize(std::array::from_fn(|i| turned[i] - along[i] * off))
}

#[derive(Clone, Copy, Debug, Default)]
struct Vote {
    seen: u32,
    near: [u32; 2],
}

/// Votes on what stays by a hand, by bone.
#[derive(Clone, Debug, Default)]
pub struct Votes(Vec<Vote>);

impl Votes {
    pub fn count(&mut self, bone: usize, near: [bool; 2]) {
        if bone >= 4096 {
            return;
        }
        if self.0.len() <= bone {
            self.0.resize(bone + 1, Vote::default());
        }
        let v = &mut self.0[bone];
        v.seen += 1;
        for (n, is) in v.near.iter_mut().zip(near) {
            *n += u32::from(is);
        }
        // Lately's that count: the older halved.
        if v.seen >= 240 {
            v.seen /= 2;
            v.near = v.near.map(|n| n / 2);
        }
    }

    /// The hand `bone` is worn on: by it nine times in ten, seen 30 times.
    pub fn side(&self, bone: usize) -> Option<usize> {
        let v = self.0.get(bone)?;
        (v.seen >= 30).then(|| (0..2).find(|&s| v.near[s] * 10 >= v.seen * 9)).flatten()
    }
}

/// What [`super::arm_rig::plan_with`] needs of all this for a palette.
pub struct Calm<'a> {
    /// Where the shoulders (left, right) are to be, in model space.
    pub shoulders: [V; 2],
    pub votes: &'a mut Votes,
    /// The left and the right arm's.
    pub sleeves: &'a mut [super::sleeves::Sleeve; 2],
}

impl Calm<'_> {
    /// How far the arm at the animated `shoulder` is moved.
    pub fn shift(&self, side: usize, shoulder: V) -> V {
        let by: V = std::array::from_fn(|i| self.shoulders[side][i] - shoulder[i]);
        let far = dot3(&by, &by).sqrt();
        if !far.is_finite() {
            return [0.0; 3];
        }
        by.map(|v| v * (SHOULDER_MOST_M / far.max(SHOULDER_MOST_M)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facing(right_deg: f32) -> Q {
        let (s, c) = (-right_deg.to_radians() * 0.5).sin_cos();
        [0.0, s, 0.0, c]
    }

    #[test]
    fn a_glance_leaves_the_torso_and_a_turn_takes_it_along() {
        let mut torso = Torso::default();
        torso.step(facing(0.0), 0.0);
        assert!(torso.step(facing(30.0), 1.0 / 90.0).to_degrees() < 0.5, "a glance");
        assert!((torso.step(facing(90.0), 0.0).to_degrees() - 50.0).abs() < 0.1, "past 40 degrees it comes along");
        for _ in 0..900 {
            torso.step(facing(90.0), 1.0 / 90.0);
        }
        assert!((torso.step(facing(90.0), 0.0).to_degrees() - 90.0).abs() < 0.5);
        // Facing right: the right shoulder is behind, the left one ahead.
        let [left, right] = torso.shoulders();
        assert!(left[1] > 0.17 && right[1] < -0.17 && right[0] < 0.0 && (right[2] + DOWN_M).abs() < 1e-6);
    }

    #[test]
    fn a_nod_to_the_floor_does_not_turn_the_shoulders() {
        let mut torso = Torso::default();
        for pitch in [-60f32, -89.0, -91.0, 60.0] {
            let (s, c) = (pitch.to_radians() * 0.5).sin_cos();
            assert!(torso.step([s, 0.0, 0.0, c], 0.01).abs() < 1e-3, "{pitch}");
        }
    }

    #[test]
    fn the_elbow_goes_steadily_as_the_hand_sweeps_in_front_and_hangs() {
        for right in [false, true] {
            let out = if right { 1.0f32 } else { -1.0 };
            // From straight ahead, down past the hip, where a fixed pole along the arm would flip the elbow.
            let mut before: Option<V> = None;
            for i in 0..=120 {
                let a = (i as f32).to_radians();
                let along = [out * 0.05 * a.sin(), a.cos(), -a.sin()];
                let along = super::super::aim::normalize(along).unwrap();
                let now = pole(right, along).unwrap();
                assert!(dot3(&now, &along).abs() < 1e-4);
                if let Some(before) = before {
                    assert!(dot3(&before, &now) > 0.995, "{i}: {before:?} {now:?}");
                }
                before = Some(now);
            }
            // A hand held out in front: the elbow is down and out.
            let ahead = pole(right, [0.0, 1.0, 0.0]).unwrap();
            assert!(ahead[2] < -0.5 && ahead[0] * out > 0.0);
        }
    }

    #[test]
    fn what_a_hand_passes_is_not_worn_and_what_stays_is() {
        let mut votes = Votes::default();
        for i in 0..300 {
            votes.count(7, [false, true]);
            votes.count(9, [i % 3 == 0, false]);
            assert_eq!(votes.side(7), (i >= 29).then_some(1));
        }
        assert_eq!((votes.side(9), votes.side(8), votes.side(5000)), (None, None, None));
    }

    #[test]
    fn a_shoulder_goes_no_further_than_an_arm_can_hide() {
        let mut votes = Votes::default();
        let calm = Calm { shoulders: [[-0.18, 0.0, 1.4], [0.18, 1.0, 1.4]], votes: &mut votes, sleeves: &mut Default::default() };
        assert!(calm.shift(0, [-0.18, 0.0, 1.35]).iter().zip([0.0, 0.0, 0.05]).all(|(a, b)| (a - b).abs() < 1e-6));
        assert!((calm.shift(1, [0.18, 0.0, 1.4])[1] - SHOULDER_MOST_M).abs() < 1e-6);
        assert_eq!(calm.shift(0, [f32::NAN; 3]), [0.0; 3]);
    }
}
