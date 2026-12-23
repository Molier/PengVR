// The angles and the time are numbers measured in Half-Life: Alyx's hand animations (no code, text or asset of it is
// here); that the finger lies along the gun off the trigger and is the title's on it, and that the thumb is the one
// shorter chain of a hand, are rules of vilaherba-design's gta6-vr, vivr/src/fingers.rs (GPL-3.0). Written anew.
//! The gun hand's index finger follows the trigger, and the others close a little with it.

use super::arm_rig::Bone;
use super::qmath::{cross3, dot3, quat_conj, quat_mul, quat_norm, quat_rotate_vec};

type V = [f32; 3];
type Q = [f32; 4];

/// How a hand's joints are turned against the bone each hangs from: finger by finger, the thumb last.
pub type Shape = Vec<Vec<Q>>;

/// Off the trigger the finger's first two joints come this far towards straight, degrees.
const OFF: [f32; 2] = [24.0, 44.0];
/// A pull closes its last two joints by this.
const PULL: [f32; 2] = [19.0, 14.0];
/// And the other fingers' middle joints by this.
const OTHERS: f32 = 7.0;
/// Off or on the trigger within this, seconds.
const OFF_S: f32 = 0.13;

/// The fingers of a hand: their joints from the palm outwards, the index first and the thumb last.
#[derive(Clone, Debug, PartialEq)]
pub struct Fingers {
    wrist: usize,
    chains: Vec<Vec<usize>>,
    /// What hangs from each joint, itself included.
    below: Vec<Vec<Vec<usize>>>,
}

fn at(poses: &[Bone], map: &[i16], bone: usize) -> Option<V> {
    let b = poses.get(usize::try_from(*map.get(bone)?).ok()?)?;
    Some([b[4], b[5], b[6]]).filter(|at| at.iter().all(|v| v.is_finite()))
}
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
fn length(a: V) -> f32 {
    dot3(&a, &a).sqrt()
}

impl Fingers {
    /// Those of the hand at `wrist`, from the skeleton's `parents` and one pose; `None` for a hand without a thumb that
    /// can be told and three fingers.
    pub fn find(parents: &[i16], poses: &[Bone], map: &[i16], wrist: usize) -> Option<Self> {
        let kids = |of: usize| (0..parents.len()).filter(move |&i| i != of && parents[i] == of as i16);
        let deep = |bone: usize| {
            let (mut level, mut depth) = (vec![bone], 0);
            while !level.is_empty() && depth < 8 {
                level = level.into_iter().flat_map(kids).collect();
                depth += 1;
            }
            depth
        };
        let mut chains: Vec<Vec<usize>> = kids(wrist)
            .filter(|&root| deep(root) >= 3)
            .map(|root| {
                let mut chain = vec![root];
                while let Some(next) = kids(chain[chain.len() - 1]).max_by_key(|&k| deep(k)) {
                    chain.push(next);
                }
                chain
            })
            .collect();
        let most = chains.iter().map(Vec::len).max()?;
        let mut short = chains.iter().enumerate().filter(|(_, chain)| chain.len() < most).map(|(i, _)| i);
        let thumb = short.next().filter(|_| short.next().is_none() && chains.len() >= 4)?;
        let last = chains.swap_remove(thumb);
        let thumb = at(poses, map, last[0])?;
        // Side by side in the palm, the index next to the thumb: by where each finger leaves the palm.
        let far = |chain: &[usize]| at(poses, map, chain[1]).map_or(f32::MAX, |p| length(sub(p, thumb)));
        chains.sort_by(|a, b| far(a).total_cmp(&far(b)));
        chains.push(last);
        let below = |bone: usize| {
            let mut all = vec![bone];
            let mut i = 0;
            while i < all.len() && all.len() < 64 {
                all.extend(kids(all[i]));
                i += 1;
            }
            all
        };
        let below = chains.iter().map(|chain| chain.iter().map(|&bone| below(bone)).collect()).collect();
        Some(Self { wrist, chains, below })
    }

    pub fn index(&self) -> &[usize] {
        &self.chains[0]
    }

    /// The hand as `turned` has its bones.
    fn shape_of(&self, turned: impl Fn(usize) -> Option<Q>) -> Option<Shape> {
        let chain = |chain: &Vec<usize>| {
            let mut from = turned(self.wrist)?;
            chain
                .iter()
                .map(|&bone| {
                    let here = turned(bone)?;
                    let mut q = quat_mul(&quat_conj(&from), &here);
                    quat_norm(&mut q);
                    from = here;
                    q.iter().all(|v| v.is_finite()).then_some(q)
                })
                .collect()
        };
        self.chains.iter().map(chain).collect()
    }

    /// The hand as a pose has it.
    pub fn shape(&self, poses: &[Bone], map: &[i16]) -> Option<Shape> {
        self.shape_of(|bone| poses.get(usize::try_from(*map.get(bone)?).ok()?).map(|b| [b[0], b[1], b[2], b[3]]))
    }

    /// Gives the hand in `changes` the shape `on`, its index `off` of the way to that of `away`.
    pub fn take(&self, changes: &mut [(usize, Bone)], map: &[i16], on: &Shape, away: &Shape, off: f32) {
        let place = |bone: usize| map.get(bone).and_then(|&i| usize::try_from(i).ok());
        for (n, (chain, below)) in self.chains.iter().zip(&self.below).enumerate() {
            let mut from = self.wrist;
            for (joint, &bone) in chain.iter().enumerate() {
                let spot = |bone: usize| {
                    let to = place(bone)?;
                    changes.iter().find(|(i, _)| *i == to).map(|(_, b)| *b)
                };
                let (Some(parent), Some(here)) = (spot(from), spot(bone)) else { break };
                let (Some(on), Some(away)) = (on.get(n).and_then(|c| c.get(joint)), away.get(n).and_then(|c| c.get(joint))) else { break };
                from = bone;
                let share = if n == 0 { off } else { 0.0 };
                let sign = if (0..4).map(|i| on[i] * away[i]).sum::<f32>() < 0.0 { -1.0 } else { 1.0 };
                let mut local: Q = std::array::from_fn(|i| on[i] * (1.0 - share) + away[i] * sign * share);
                quat_norm(&mut local);
                let to = quat_mul(&[parent[0], parent[1], parent[2], parent[3]], &local);
                let turn = quat_mul(&to, &quat_conj(&[here[0], here[1], here[2], here[3]]));
                turn_all(changes, below[joint].iter().filter_map(|&bone| place(bone)), &turn, [here[4], here[5], here[6]]);
            }
        }
    }

    /// Bends the fingers in `changes` (places in the poses and the bones there): `off` how far the index has left the
    /// trigger, `pull` how far that is pulled, both `0..=1`.
    pub fn pose(&self, changes: &mut [(usize, Bone)], map: &[i16], off: f32, pull: f32) {
        if off <= 0.0 && pull <= 0.0 {
            return;
        }
        let place = |bone: usize| map.get(bone).and_then(|&i| usize::try_from(i).ok());
        let fingers = self.chains.len() - 1;
        for (chain, below) in self.chains.iter().zip(&self.below).take(fingers) {
            let index = std::ptr::eq(chain, &self.chains[0]);
            // The palm's bone, then the joints of the finger itself.
            for joint in 1..chain.len().min(4) {
                let by = match (index, joint) {
                    (true, 1) => -OFF[0] * off,
                    (true, 2) => PULL[0] * pull - OFF[1] * off,
                    (true, _) => PULL[1] * pull,
                    (false, 2) => OTHERS * pull,
                    _ => 0.0,
                };
                let spot = |bone: usize| {
                    let to = place(bone)?;
                    changes.iter().find(|(i, _)| *i == to).map(|(_, b)| [b[4], b[5], b[6]])
                };
                // The tip has no bone after it: it bends as the joint before did.
                let (Some(before), Some(here)) = (spot(chain[joint - 1]), spot(chain[joint])) else { continue };
                let next = chain.get(joint + 1).and_then(|&bone| spot(bone));
                let bent = match next {
                    Some(next) => (sub(here, before), sub(next, here)),
                    None if joint >= 2 => match spot(chain[joint - 2]) {
                        Some(first) => (sub(before, first), sub(here, before)),
                        None => continue,
                    },
                    None => continue,
                };
                let axis = cross3(&bent.0, &bent.1);
                let (sin, cos) = (length(axis), dot3(&bent.0, &bent.1));
                let bend = sin.atan2(cos).to_degrees();
                if by == 0.0 || !(bend > 2.0) || !(sin > 1e-9) {
                    continue;
                }
                // Not past straight, nor closed further than a finger goes.
                let by = by.clamp(-bend, (110.0 - bend).max(0.0));
                let (s, c) = (by.to_radians() * 0.5).sin_cos();
                let turn = [axis[0] / sin * s, axis[1] / sin * s, axis[2] / sin * s, c];
                turn_all(changes, below[joint].iter().filter_map(|&bone| place(bone)), &turn, here);
            }
        }
    }
}

/// Turns the bones at `places` about `here`.
fn turn_all(changes: &mut [(usize, Bone)], places: impl Iterator<Item = usize>, turn: &Q, here: V) {
    for to in places {
        let Some((_, b)) = changes.iter_mut().find(|(i, _)| *i == to) else { continue };
        let off = quat_rotate_vec(turn, &sub([b[4], b[5], b[6]], here));
        let mut q = quat_mul(turn, &[b[0], b[1], b[2], b[3]]);
        quat_norm(&mut q);
        b[..4].copy_from_slice(&q);
        (0..3).for_each(|i| b[4 + i] = here[i] + off[i]);
    }
}

/// The title's own hand on one kind of gun, aiming and carrying it: the finger is on the trigger only in the first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shapes {
    aimed: Option<Shape>,
    carried: Option<Shape>,
}

impl Shapes {
    /// `aiming` for how long the title has been aiming, or not (seconds). Its poses glide into each other over a second or
    /// so: the aimed one is always the newest, the carried one is kept, as a reload is carrying too.
    pub fn learn(&mut self, aiming: bool, since_s: f32, shape: impl FnOnce() -> Option<Shape>) {
        let (to, after) = if aiming { (&mut self.aimed, 0.4) } else { (&mut self.carried, 0.8) };
        if since_s > after && (aiming || to.is_none()) {
            *to = shape().or(to.take());
        }
    }

    pub fn both(&self) -> Option<(&Shape, &Shape)> {
        self.aimed.as_ref().zip(self.carried.as_ref())
    }
}

/// How far the index is off the trigger, eased.
#[derive(Clone, Copy, Debug, Default)]
pub struct Off(f32);

impl Off {
    pub fn step(&mut self, touched: bool, dt: f32) -> f32 {
        self.0 = (self.0 + if touched { -dt } else { dt } / OFF_S).clamp(0.0, 1.0);
        self.0 * self.0 * (3.0 - 2.0 * self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hand along +y: four fingers of four bones side by side, each bent 30 degrees at its joints, and a thumb of three.
    fn hand() -> (Vec<i16>, Vec<Bone>, Vec<i16>) {
        let (mut parents, mut poses) = (vec![-1i16], vec![[0f32; 12]]);
        // The little finger first: the order of the bones says nothing.
        for (x, bones) in [(0.06, 4), (0.04, 4), (0.02, 4), (0.0, 4), (-0.03, 3)] {
            let (mut at, mut down) = ([x, 0.02, 0.0f32], 0.0f32);
            for bone in 0..bones {
                parents.push(if bone == 0 { 0 } else { parents.len() as i16 - 1 });
                let mut pose = [0f32; 12];
                pose[4..7].copy_from_slice(&at);
                poses.push(pose);
                let step = if bone == 0 { 0.06 } else { 0.03 };
                at = [at[0], at[1] + step * down.cos(), at[2] - step * down.sin()];
                down += 30f32.to_radians();
            }
        }
        poses.iter_mut().for_each(|b| b[3] = 1.0);
        let map = (0..parents.len() as i16).collect();
        (parents, poses, map)
    }

    #[test]
    fn the_index_is_next_to_the_thumb_and_follows_the_trigger() {
        let (parents, poses, map) = hand();
        let fingers = Fingers::find(&parents, &poses, &map, 0).unwrap();
        assert_eq!(fingers.index(), [13, 14, 15, 16]);
        assert_eq!(fingers.chains.len(), 5);
        assert_eq!(fingers.chains[4], [17, 18, 19]);
        let posed = |off, pull| {
            let mut changes: Vec<_> = poses.iter().copied().enumerate().collect();
            fingers.pose(&mut changes, &map, off, pull);
            changes.into_iter().map(|(_, b)| [b[4], b[5], b[6]]).collect::<Vec<V>>()
        };
        let given = posed(0.0, 0.0);
        assert_eq!(given[16], [poses[16][4], poses[16][5], poses[16][6]]);
        // Off: straighter, so the tip is further out and higher; the other fingers and the thumb stay.
        let off = posed(1.0, 0.0);
        assert!(off[16][1] > given[16][1] + 0.01 && off[16][2] > given[16][2] + 0.01, "{:?} {:?}", off[16], given[16]);
        assert!((0..13).chain(17..20).all(|i| off[i] == given[i]));
        // Pulled: nearer the palm, and the others a little too; no bone is longer or shorter.
        let pulled = posed(0.0, 1.0);
        assert!(pulled[16][1] < given[16][1] - 0.003 && pulled[4][1] < given[4][1] - 0.001);
        for all in [&off, &pulled] {
            for i in 1..all.len() {
                let p = parents[i] as usize;
                assert!((length(sub(all[i], all[p])) - length(sub(given[i], given[p]))).abs() < 1e-5);
            }
        }
        assert!(Fingers::find(&parents[..17], &poses, &map, 0).is_none(), "no thumb");
    }

    #[test]
    fn a_hand_takes_the_shape_it_had() {
        let (parents, poses, map) = hand();
        let fingers = Fingers::find(&parents, &poses, &map, 0).unwrap();
        let all = |poses: &[Bone]| poses.iter().copied().enumerate().collect::<Vec<_>>();
        // The hand closed by a pull, its bones' turns with it, is another shape.
        let mut closed = all(&poses);
        fingers.pose(&mut closed, &map, 0.0, 1.0);
        let closed: Vec<Bone> = closed.into_iter().map(|(_, b)| b).collect();
        let (open, shut) = (fingers.shape(&poses, &map).unwrap(), fingers.shape(&closed, &map).unwrap());
        assert_ne!(open, shut);
        let near = |a: &[(usize, Bone)], b: &[Bone], of: std::ops::Range<usize>| of.into_iter().all(|i| length(sub([a[i].1[4], a[i].1[5], a[i].1[6]], [b[i][4], b[i][5], b[i][6]])) < 1e-4);
        let mut taken = all(&poses);
        fingers.take(&mut taken, &map, &shut, &open, 0.0);
        assert!(near(&taken, &closed, 0..20));
        // Off the trigger only the index is the other shape's.
        let mut taken = all(&poses);
        fingers.take(&mut taken, &map, &shut, &open, 1.0);
        assert!(near(&taken, &poses, 13..17) && near(&taken, &closed, 0..13));
        // The newest aimed one, the first carried one, and none while the title is on its way.
        let mut shapes = Shapes::default();
        shapes.learn(true, 0.1, || Some(shut.clone()));
        shapes.learn(false, 1.0, || Some(open.clone()));
        assert!(shapes.both().is_none());
        shapes.learn(true, 0.5, || Some(open.clone()));
        shapes.learn(true, 0.9, || Some(shut.clone()));
        shapes.learn(true, 0.9, || None);
        shapes.learn(false, 2.0, || Some(shut.clone()));
        assert_eq!(shapes.both(), Some((&shut, &open)));
    }

    #[test]
    fn the_finger_takes_its_time() {
        let mut off = Off::default();
        assert!((0..3).map(|_| off.step(false, 0.022)).all(|v| v < 0.6));
        assert_eq!((0..6).map(|_| off.step(false, 0.022)).last(), Some(1.0));
        assert_eq!((0..9).map(|_| off.step(true, 0.022)).last(), Some(0.0));
    }
}
