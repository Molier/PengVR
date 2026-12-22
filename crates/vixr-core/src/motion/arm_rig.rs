// Adapted from egaliTechnology/larp-vr crates/larp-hle/src/arm_ik.rs at 9ead949 (GPL-3.0), itself adapted from
// kestrel-next 021b70bb (GPL-3.0-or-later): `discover` is upstream's `discover`, `plan` its `plan_with_fists` without
// the fists, `Wrist` and `Binding` its types of those names (`transform`, `carries`, `place_with_anim_body`).
// VI-XR changes: no title memory and no logging here; places are relative to the player, not world metres in f32, so
// they stay exact far from the map's origin. `Binding` keeps a thing where the title's own animation has it in the hand,
// and `gripping` turns the hand so that the gun's barrel goes along the controller: the rule of bvrmods/larp-vr
// crates/larp-hle/src/{arms,aimtarget}.rs at 69cf12bb (GPL-3.0), in place of upstream's fixed place in the palm.
//! The player's two arms in the title's model-space bones: which bones they are, where each goes when the wrists are
//! at the hands, and how a held thing goes with them.
//!
//! Model space is the player's: +x right, +y ahead, +z up, metres. The left arm is index 0.

use super::arm_calm::{self, Calm};
use super::grip_target::{WristTarget, qfrom_columns};
use super::model_ik::{share_roll, solve, solve_with};
use super::qmath::{cross3, dot3, quat_conj, quat_mul, quat_norm, quat_rotate_vec};

type V = [f32; 3];
type Q = [f32; 4];
/// One bone's model-space pose as the title keeps it: rotation (xyzw), place, a spare, scale, a spare.
pub type Bone = [f32; 12];

/// From the wrist to the controller's grip point, ahead (`grip_target`).
const GRIP: f32 = 0.07;
/// How much of what the animation does to a held thing is taken with each frame, as bvrmods/larp-vr's `GRIP_EASE`: its
/// sway is not seen, a gun being drawn arrives within a second or two.
const EASE: f32 = 0.03;

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V, s: f32) -> V {
    a.map(|x| x * s)
}
fn length(a: V) -> f32 {
    dot3(&a, &a).sqrt()
}
fn unit(a: V) -> Option<V> {
    let n = length(a);
    (n > 1e-6 && n.is_finite()).then(|| scale(a, 1.0 / n))
}
fn qmul(a: Q, b: Q) -> Q {
    quat_mul(&a, &b)
}
fn qrot(q: Q, v: V) -> V {
    quat_rotate_vec(&q, &v)
}
fn qnorm(mut q: Q) -> Q {
    quat_norm(&mut q);
    q
}
fn conj(q: Q) -> Q {
    quat_conj(&q)
}
/// The least turn taking direction `a` to `b`.
fn qbetween(a: V, b: V) -> Option<Q> {
    let (a, b) = (unit(a)?, unit(b)?);
    let c = cross3(&a, &b);
    let w = 1.0 + dot3(&a, &b);
    if w < 1e-5 {
        // Opposite: half a turn about any axis across.
        let axis = unit(cross3(&a, &[1.0, 0.0, 0.0])).or_else(|| unit(cross3(&a, &[0.0, 1.0, 0.0])))?;
        return Some([axis[0], axis[1], axis[2], 0.0]);
    }
    Some(qnorm([c[0], c[1], c[2], w]))
}

/// One arm: shoulder, elbow and wrist, and every bone hanging from them with the joint (0 to 2) it goes with.
#[derive(Debug)]
pub struct Arm {
    pub joints: [usize; 3],
    members: Vec<(usize, usize)>,
}
pub type Rig = [Arm; 2];

/// Finds the arms from the bones' `parents`, their `poses` and the `map` from a bone to its pose. Finger branches
/// identify the two wrists even if the hands cross.
pub fn discover(parents: &[i16], poses: &[Bone], map: &[i16]) -> Option<Rig> {
    let n = parents.len();
    let mut children = vec![Vec::new(); n];
    for (i, &p) in parents.iter().enumerate() {
        if p >= 0 && p as usize != i {
            if let Some(kids) = children.get_mut(p as usize) {
                kids.push(i);
            }
        }
    }
    let point = |i: usize| {
        let b = *poses.get(usize::try_from(*map.get(i)?).ok()?)?;
        valid(b).then(|| position(b))
    };
    // Some player models have additional branching chains (hair, cloth)
    // or short helper bones in the arm. Require a plausible pair of limbs
    // on opposite shoulders. Never pick the first two branches by index.
    let parent_joint = |mut i: usize| -> Option<usize> {
        let end = point(i)?;
        for _ in 0..=2 {
            i = usize::try_from(*parents.get(i)?).ok()?;
            let len = length(sub(point(i)?, end));
            if len >= 0.06 {
                // A short inline twist joint is not an elbow. Let the
                // geometric search inspect its ancestors before binding.
                return (0.20..0.45).contains(&len).then_some(i);
            }
        }
        None
    };
    // Preserve the unambiguous original layout even when an outfit
    // omits model-space entries for some individual fingers.
    let mut classic = (0..n).filter(|&i| {
        children[i]
            .iter()
            .filter(|&&j| children[j].iter().any(|&k| !children[k].is_empty()))
            .count()
            >= 4
    });
    let direct = |w: usize| -> Option<[usize; 3]> {
        let e = usize::try_from(parents[w]).ok()?;
        let s = usize::try_from(*parents.get(e)?).ok()?;
        (parent_joint(w)? == e && parent_joint(e)? == s).then_some([s, e, w])
    };
    let original = match (classic.next(), classic.next(), classic.next()) {
        (Some(a), Some(b), None) => direct(a).zip(direct(b)),
        _ => None,
    };
    let mut limbs = [None; 2];
    if let Some((a, b)) = original {
        limbs = [Some(a), Some(b)];
    } else {
        // Additional multi-branch roots (hair, cloth, face) can look
        // like palms. Rank by compact articulated digits and limb geometry
        // instead of failing the whole player on the first extra root.
        let mut best = [f32::NEG_INFINITY; 2];
        let mut runner = best;
        for palm in 0..n {
            if children[palm].len() < 3 {
                continue;
            }
            let articulated = children[palm]
                .iter()
                .filter(|&&j| !children[j].is_empty())
                .count();
            if articulated < 3 {
                continue;
            }
            // A palm helper may sit below the wrist. Allow unmapped helpers
            // and split twist bones, but only move a mapped, valid chain.
            let mut wrist = palm;
            for _ in 0..=2 {
                let w = wrist;
                let Some(parent) = usize::try_from(parents[w])
                    .ok()
                    .filter(|&i| i < n && i != w)
                else {
                    break;
                };
                wrist = parent;
                let Some(hand) = point(w) else { continue };
                if point(palm).is_some_and(|p| length(sub(p, hand)) > 0.135) {
                    break;
                }
                let digits = children[palm]
                    .iter()
                    .filter(|&&j| {
                        !children[j].is_empty()
                            && std::iter::once(&j)
                                .chain(children[j].iter())
                                .filter_map(|&i| point(i))
                                .any(|p| (0.004..0.19).contains(&length(sub(p, hand))))
                    })
                    .count();
                if digits < 3 {
                    continue;
                }
                let mut joints = [0; 7];
                let mut count = 0;
                let mut i = parent;
                for _ in 0..10 {
                    if i >= n || i == w || joints[..count].contains(&i) {
                        break;
                    }
                    if point(i).is_some() {
                        joints[count] = i;
                        count += 1;
                        if count == joints.len() {
                            break;
                        }
                    }
                    let Ok(next) = usize::try_from(parents[i]) else {
                        break;
                    };
                    i = next;
                }
                let mut candidate = None;
                for (k, &e) in joints[..count].iter().enumerate() {
                    let elbow = point(e)?;
                    let fore = length(sub(hand, elbow));
                    if !(0.13..0.45).contains(&fore) {
                        continue;
                    }
                    // An inline helper stays on its segment. Never skip the
                    // actual bend to treat a twist bone as the elbow.
                    if joints[..k]
                        .iter()
                        .any(|&i| point(i).is_some_and(|p| distance(p, hand, elbow) > 0.045))
                    {
                        continue;
                    }
                    for j in k + 1..count {
                        let s = joints[j];
                        let sh = point(s)?;
                        if joints[k + 1..j]
                            .iter()
                            .any(|&i| point(i).is_some_and(|p| distance(p, elbow, sh) > 0.045))
                        {
                            continue;
                        }
                        let upper = length(sub(sh, elbow));
                        if !(0.13..0.46).contains(&upper) || !(0.055..0.42).contains(&sh[0].abs()) {
                            continue;
                        }
                        let score = digits.min(5) as f32 * 2.0
                            - (fore - 0.255).abs() * 12.
                            - (upper - 0.29).abs() * 12.
                            - (sh[0].abs() - 0.18).abs() * 8.
                            - if w == palm { 0. } else { 0.65 };
                        if candidate.is_none_or(|(v, _, _)| score > v) {
                            candidate = Some((score, usize::from(sh[0] > 0.), [s, e, w]));
                        }
                    }
                }
                if let Some((score, side, chain)) = candidate {
                    if score > best[side] {
                        if limbs[side] != Some(chain) {
                            runner[side] = best[side];
                        }
                        best[side] = score;
                        limbs[side] = Some(chain);
                    } else if limbs[side] != Some(chain) {
                        runner[side] = runner[side].max(score);
                    }
                }
            }
        }
        if (0..2).any(|i| best[i] < 2.5 || best[i] - runner[i] < 0.05) {
            return None;
        }
    }
    let mut visited = vec![false; n];
    let mut chain = |[s, e, w]: [usize; 3]| -> Option<Arm> {
        let mut pending = vec![(s, 0)];
        let mut members = Vec::new();
        while let Some((i, part)) = pending.pop() {
            if *visited.get(i)? {
                return None;
            }
            visited[i] = true;
            let part = if i == w {
                2
            } else if i == e {
                1
            } else {
                part
            };
            members.push((i, part));
            pending.extend(children[i].iter().map(|&child| (child, part)));
        }
        Some(Arm {
            joints: [s, e, w],
            members,
        })
    };
    Some([chain(limbs[0]?)?, chain(limbs[1]?)?])
}

fn position(b: Bone) -> V {
    [b[4], b[5], b[6]]
}
fn orientation(b: Bone) -> Q {
    [b[0], b[1], b[2], b[3]]
}
fn valid(b: Bone) -> bool {
    b[..7].iter().all(|x| x.is_finite())
        && length(position(b)) < 8.
        && (0.8..1.2).contains(&b[..4].iter().map(|v| v * v).sum::<f32>())
}
fn distance(p: V, a: V, b: V) -> f32 {
    let v = sub(b, a);
    let along = (dot3(&sub(p, a), &v) / dot3(&v, &v).max(1e-6)).clamp(0., 1.);
    length(sub(sub(p, a), scale(v, along)))
}

/// What [`plan`] did to a wrist.
#[derive(Clone, Debug)]
pub struct Wrist {
    from: V,
    to: V,
    rotation: Q,
    delta: Q,
    bones: [u64; 64],
}

/// The bones to change, as places in `poses` and their new values, for the wrists to be at `targets` (left, right);
/// `None` when the poses are not what the rig was found in. What it did to each wrist goes in `wrists`.
pub fn plan(
    rig: &Rig,
    parents: &[i16],
    poses: &[Bone],
    map: &[i16],
    targets: [Option<WristTarget>; 2],
    wrists: &mut [Option<Wrist>; 2],
) -> Option<Vec<(usize, Bone)>> {
    plan_with(rig, parents, poses, map, targets, wrists, None)
}

/// [`plan`], with the shoulders, the elbows and what is worn on a wrist by [`arm_calm`] when `calm` is given.
pub fn plan_with(
    rig: &Rig,
    parents: &[i16],
    poses: &[Bone],
    map: &[i16],
    targets: [Option<WristTarget>; 2],
    wrists: &mut [Option<Wrist>; 2],
    mut calm: Option<Calm<'_>>,
) -> Option<Vec<(usize, Bone)>> {
    let index = |i: usize| {
        usize::try_from(*map.get(i)?)
            .ok()
            .filter(|&v| v < poses.len())
    };
    let mut changes = Vec::new();
    let mut seen = vec![false; poses.len()];
    let mut sides = [false; 2];
    let mut animated = [[f32::NAN; 3]; 2];
    for arm in rig {
        let [s, e, w] = arm.joints;
        let joints = [poses[index(s)?], poses[index(e)?], poses[index(w)?]];
        if !joints.iter().copied().all(valid) {
            return None;
        }
        let old = joints.map(position);
        let side = usize::from(old[0][0] > 0.);
        if sides[side] {
            return None;
        }
        sides[side] = true;
        animated[side] = old[2];
        let Some(goal) = targets[side] else { continue };
        let new = match &calm {
            Some(calm) => {
                let by = calm.shift(side, old[0]);
                solve_with(old.map(|joint| add(joint, by)), goal.wrist, |along| arm_calm::pole(side == 1, along))?
            }
            None => solve(old, goal.wrist)?,
        };
        let mut turns = [
            qbetween(sub(old[1], old[0]), sub(new[1], new[0]))?,
            qbetween(sub(old[2], old[1]), sub(new[2], new[1]))?,
            qmul(goal.rotation, conj(qnorm(orientation(joints[2])))),
        ];
        share_roll(&mut turns, new)?;
        let mut wrist = Wrist {
            from: old[2],
            to: new[2],
            rotation: goal.rotation,
            delta: turns[2],
            bones: [0; 64],
        };
        for &(i, mut part) in &arm.members {
            if part == 2 && i < 4096 {
                wrist.bones[i / 64] |= 1u64 << (i % 64);
            }
            let Some(idx) = index(i) else { continue };
            if seen[idx] {
                return None;
            }
            seen[idx] = true;
            let mut bone = poses[idx];
            if !valid(bone) {
                return None;
            }
            let p = position(bone);
            if part < 2 && i != s && i != e {
                part = usize::from(distance(p, old[1], old[2]) < distance(p, old[0], old[1]));
            }
            let rot = qnorm(qmul(turns[part], orientation(bone)));
            let pos = add(new[part], qrot(turns[part], sub(p, old[part])));
            bone[..4].copy_from_slice(&rot);
            bone[4..7].copy_from_slice(&pos);
            if !valid(bone) {
                return None;
            }
            changes.push((idx, bone));
        }
        wrists[side] = Some(wrist);
    }
    // Carry loose wrist-worn accessories (watches, straps, bracelets) that hang from
    // non-arm bones near either posed wrist (within 10 cm) along with that wrist.
    if !parents.is_empty() && wrists.iter().any(Option::is_some) {
        let mut arm_ancestor = vec![false; parents.len()];
        for arm in rig {
            let mut cur = arm.joints[0];
            for _ in 0..64 {
                if cur >= arm_ancestor.len() || arm_ancestor[cur] {
                    break;
                }
                arm_ancestor[cur] = true;
                let p = parents[cur];
                if p < 0 || p as usize == cur {
                    break;
                }
                cur = p as usize;
            }
        }
        let mut worn_side: Vec<Option<usize>> = vec![None; parents.len()];
        if let Some(calm) = &mut calm {
            for i in (0..parents.len()).filter(|&i| !arm_ancestor[i]) {
                let Some(idx) = index(i).filter(|&idx| !seen[idx] && valid(poses[idx])) else { continue };
                let near = if parents[i] <= 0 { arm_calm::WORN_M } else { arm_calm::WORN_DEEP_M };
                calm.votes.count(i, animated.map(|at| length(sub(position(poses[idx]), at)) < near));
            }
        }
        // Two passes handle child bones whose index precedes or follows their parent.
        for _ in 0..2 {
            for i in 0..parents.len() {
                if arm_ancestor[i] || worn_side[i].is_some() {
                    continue;
                }
                let Some(idx) = index(i) else { continue };
                if seen[idx] {
                    continue;
                }
                let bone = poses[idx];
                if !valid(bone) {
                    continue;
                }
                let inherited = usize::try_from(parents[i])
                    .ok()
                    .and_then(|pi| worn_side.get(pi).copied().flatten());
                let chosen = inherited.or_else(|| {
                    let p = position(bone);
                    if let Some(calm) = &mut calm {
                        return calm.votes.side(i);
                    }
                    let mut best: Option<(usize, f32)> = None;
                    for (side, w) in wrists.iter().enumerate() {
                        if let Some(w) = w {
                            let d = length(sub(p, w.from));
                            if d <= 0.10 && best.is_none_or(|(_, bd)| d < bd) {
                                best = Some((side, d));
                            }
                        }
                    }
                    best.map(|(s, _)| s)
                });
                if let Some(side) = chosen {
                    worn_side[i] = Some(side);
                }
            }
        }
        for (i, side) in worn_side.into_iter().enumerate() {
            let Some(side) = side else { continue };
            let Some(w) = wrists[side].as_mut() else { continue };
            let Some(idx) = index(i) else { continue };
            if seen[idx] {
                continue;
            }
            let mut bone = poses[idx];
            if !valid(bone) {
                continue;
            }
            let p = position(bone);
            let rot = qnorm(qmul(w.delta, orientation(bone)));
            let pos = add(w.to, qrot(w.delta, sub(p, w.from)));
            bone[..4].copy_from_slice(&rot);
            bone[4..7].copy_from_slice(&pos);
            if valid(bone) {
                seen[idx] = true;
                if i < 4096 {
                    w.bones[i / 64] |= 1u64 << (i % 64);
                }
                changes.push((idx, bone));
            }
        }
    }
    (!changes.is_empty()).then_some(changes)
}

impl Wrist {
    /// Whether the skeleton's `bone` goes with this hand.
    pub fn carries(&self, bone: usize) -> bool {
        bone < 4096 && self.bones[bone / 64] & (1u64 << (bone % 64)) != 0
    }

    /// How far a place in model space is from where the animation has the wrist.
    pub fn from_animation(&self, at: V) -> f32 {
        length(sub(at, self.from))
    }

    /// A thing the animated hand held, moved with the wrist. `None` when it is too far away to be held.
    pub fn moved(&self, held: &Held) -> Option<Held> {
        let offset = sub(held.at, self.from);
        (length(offset) <= 1.2).then(|| Held {
            axes: held.axes.map(|axis| qrot(self.delta, axis)),
            at: add(self.to, qrot(self.delta, offset)),
        })
    }
}

/// A held thing in the player's model space: its three axes, which may be scaled, and its place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Held {
    pub axes: [V; 3],
    pub at: V,
}

/// Where a held thing sits in the hand: in the wrist's own space, as the title's animation has it, eased.
#[derive(Clone, Copy, Debug)]
pub struct Binding {
    /// The thing's turn: +x its first axis (a gun's barrel), +y its third (up), +z right of them, as a hand's target.
    turn: Q,
    at: V,
    /// How long its three axes are.
    size: V,
}

impl Binding {
    /// `held` in the animated hand; `None` when it is not held or its axes are none.
    fn seen(wrist: &Wrist, held: &Held) -> Option<Self> {
        let posed = wrist.moved(held)?;
        let back = conj(wrist.rotation);
        let size = posed.axes.map(length);
        let ahead = normalize(posed.axes[0])?;
        let right = normalize(cross3(&ahead, &posed.axes[2]))?;
        let turn = qnorm(qmul(back, qfrom_columns(&ahead, &cross3(&right, &ahead), &right)));
        let at = qrot(back, sub(posed.at, wrist.to));
        turn.iter().chain(&at).chain(&size).all(|x| x.is_finite()).then_some(Self { turn, at, size })
    }

    /// Where `held`, as the animation has it, goes: along with the hand, its axes as the hand was turned for.
    /// `learn`: this is the frame's first sample of the grip; the title places a thing several times in one.
    pub fn place(slot: &mut Option<Self>, wrist: &Wrist, held: &Held, learn: bool) -> Option<Held> {
        let now = Self::seen(wrist, held)?;
        let b = slot.get_or_insert(now);
        let near = if dot4(&b.turn, &now.turn) < 0.0 { now.turn.map(|x| -x) } else { now.turn };
        let ease = if learn { EASE } else { 0.0 };
        b.turn = qnorm(std::array::from_fn(|i| b.turn[i] + (near[i] - b.turn[i]) * ease));
        b.at = add(b.at, scale(sub(now.at, b.at), ease));
        b.size = now.size;
        let turn = qmul(wrist.rotation, b.turn);
        // Its own axes: the first, the second to the left of it, the third up.
        let axes = [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
        let placed = Held {
            axes: std::array::from_fn(|i| scale(qrot(turn, axes[i]), b.size[i])),
            at: add(wrist.to, qrot(wrist.rotation, b.at)),
        };
        placed.axes.as_flattened().iter().chain(&placed.at).all(|x| x.is_finite()).then_some(placed)
    }

    /// The hand's target for the thing's barrel, and not the fingers, to go along `aim`; the hand turns about the grip.
    pub fn gripping(&self, aim: WristTarget) -> WristTarget {
        let rotation = qnorm(qmul(aim.rotation, conj(self.turn)));
        let ahead = |q: Q| qrot(q, [GRIP, 0.0, 0.0]);
        WristTarget { wrist: sub(add(aim.wrist, ahead(aim.rotation)), ahead(rotation)), rotation }
    }
}

fn normalize(v: V) -> Option<V> {
    let l = length(v);
    (l > 1e-4 && l.is_finite()).then(|| scale(v, 1.0 / l))
}

fn dot4(a: &Q, b: &Q) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = 61;

    fn close(a: V, b: V) {
        assert!(length(sub(a, b)) < 1e-3, "{a:?} != {b:?}");
    }

    /// Upstream's `fixture`: two arms of three joints with five fingers of three bones each.
    fn fixture() -> (Vec<i16>, Vec<Bone>, Vec<i16>) {
        let mut parent = vec![-1i16; N];
        let mut pose = vec![[0.; 12]; N];
        for b in &mut pose {
            b[3] = 1.;
            b[8..11].fill(1.);
        }
        for (s, sign) in [(1usize, -1.), (31, 1.)] {
            parent[s] = 0;
            parent[s + 1] = s as i16;
            parent[s + 2] = s as i16 + 1;
            pose[s][4..7].copy_from_slice(&[0.20 * sign, 0., 1.3]);
            pose[s + 1][4..7].copy_from_slice(&[0.30 * sign, 0., 1.0]);
            pose[s + 2][4..7].copy_from_slice(&[0.25 * sign, 0.3, 1.15]);
            for finger in 0..5 {
                for j in 0..3 {
                    let i = s + 3 + finger * 3 + j;
                    parent[i] = if j == 0 { s as i16 + 2 } else { (i - 1) as i16 };
                    pose[i][4..7].copy_from_slice(&[0.25 * sign + 0.02 * (j + 1) as f32, 0.30, 1.15]);
                }
            }
        }
        (parent, pose, (0..N as i16).collect())
    }

    /// A hand pointing ahead, its palm's up being up: +x ahead, +y up, +z right.
    fn ahead(wrist: V) -> WristTarget {
        WristTarget { wrist, rotation: [0.5, 0.5, 0.5, 0.5] }
    }

    #[test]
    fn both_arms_are_found_and_go_to_the_hands_whole() {
        let (parents, poses, map) = fixture();
        let rig = discover(&parents, &poses, &map).unwrap();
        assert_eq!([rig[0].joints, rig[1].joints], [[1, 2, 3], [31, 32, 33]]);
        let mut wrists = [None, None];
        let goals = [ahead([-0.1, 0.37, 1.25]), ahead([0.1, 0.37, 1.25])];
        let changes = plan(&rig, &parents, &poses, &map, goals.map(Some), &mut wrists).unwrap();
        assert_eq!(changes.len(), 36);
        let mut after = poses.clone();
        for (i, bone) in changes {
            after[i] = bone;
        }
        for (joints, goal) in [([1, 2, 3], goals[0]), ([31, 32, 33], goals[1])] {
            let [s, e, w] = joints.map(|i| position(after[i]));
            close(w, goal.wrist);
            close(qrot(orientation(after[joints[2]]), [1., 0., 0.]), [0., 1., 0.]);
            for (a, b, i, j) in [(s, e, 0, 1), (e, w, 1, 2)] {
                let was = length(sub(position(poses[joints[i]]), position(poses[joints[j]])));
                assert!((length(sub(a, b)) - was).abs() < 1e-3);
            }
            // The fingers are as far from the wrist as they were.
            let finger = joints[2] + 3;
            let was = length(sub(position(poses[finger]), position(poses[joints[2]])));
            assert!((length(sub(position(after[finger]), w)) - was).abs() < 1e-3);
        }
        assert!(wrists[1].as_ref().is_some_and(|w| w.carries(40) && !w.carries(10)));
    }

    #[test]
    fn one_hand_moves_one_arm_and_broken_poses_move_none() {
        let (parents, mut poses, mut map) = fixture();
        let rig = discover(&parents, &poses, &map).unwrap();
        let mut wrists = [None, None];
        let right = [None, Some(ahead([0.2, 0.4, 1.2]))];
        let changes = plan(&rig, &parents, &poses, &map, right, &mut wrists).unwrap();
        assert!(changes.iter().all(|&(i, _)| i >= 31) && wrists[0].is_none());
        map[33] = map[32];
        assert!(plan(&rig, &parents, &poses, &map, right, &mut [None, None]).is_none());
        map[33] = 33;
        poses[40][4] = f32::NAN;
        assert!(plan(&rig, &parents, &poses, &map, right, &mut [None, None]).is_none());
        assert!(discover(&[-1; 40], &poses, &map).is_none());
    }

    #[test]
    fn a_watch_goes_with_the_wrist_it_is_on() {
        let (mut parents, mut poses, mut map) = fixture();
        parents.push(0);
        map.push(N as i16);
        let mut watch = poses[33];
        watch[6] += 0.03;
        poses.push(watch);
        let rig = discover(&parents, &poses, &map).unwrap();
        let changes = plan(&rig, &parents, &poses, &map, [None, Some(ahead([0.2, 0.4, 1.2]))], &mut [None, None]).unwrap();
        let moved = changes.iter().find(|&&(i, _)| i == N).unwrap().1;
        assert!((length(sub(position(moved), [0.2, 0.4, 1.2])) - 0.03).abs() < 1e-3);
    }

    #[test]
    fn calm_arms_do_not_swing_with_the_clip_and_leave_a_bone_the_hand_passes() {
        let (mut parents, mut poses, mut map) = fixture();
        for (i, up) in [(N, 0.03), (N + 1, 0.0)] {
            parents.push(0);
            map.push(i as i16);
            let mut bone = poses[33];
            bone[6] += up;
            poses.push(bone);
        }
        let rig = discover(&parents, &poses, &map).unwrap();
        let goal = ahead([0.2, 0.4, 1.2]);
        let mut votes = arm_calm::Votes::default();
        let shoulders = [[-0.18, -0.05, 1.32], [0.18, -0.05, 1.32]];
        let mut elbows = Vec::new();
        for frame in 0..60 {
            // The clip sways the whole arm 8 cm; the hem (the last bone) is by the hand now and then.
            let sway = 0.04 * (frame as f32 * 0.5).sin();
            let mut now = poses.clone();
            for (i, bone) in now.iter_mut().enumerate() {
                if (31..=N).contains(&i) {
                    bone[4] += sway;
                }
            }
            now[N + 1][5] += if frame % 4 == 0 { 0.0 } else { 0.4 };
            let calm = Calm { shoulders, votes: &mut votes };
            let changes = plan_with(&rig, &parents, &now, &map, [None, Some(goal)], &mut [None, None], Some(calm)).unwrap();
            let at = |bone: usize| changes.iter().find(|&&(i, _)| i == bone).map(|&(_, b)| position(b));
            close(at(33).unwrap(), goal.wrist);
            assert_eq!(at(N).is_some(), frame >= 29, "the watch, once it is known: {frame}");
            assert!(at(N + 1).is_none(), "the hem stays: {frame}");
            elbows.push(at(32).unwrap());
        }
        assert!(elbows.iter().all(|&e| length(sub(e, elbows[0])) < 2e-3), "{elbows:?}");
    }

    #[test]
    fn a_gun_stays_in_the_grip_and_its_barrel_goes_along_the_controller() {
        let (parents, poses, map) = fixture();
        let rig = discover(&parents, &poses, &map).unwrap();
        let posed = |goal| {
            let mut wrists = [None, None];
            plan(&rig, &parents, &poses, &map, [None, Some(goal)], &mut wrists).unwrap();
            wrists[1].take().unwrap()
        };
        // The animated hand's axes are the model's, so a barrel along +x is along the hand.
        let gun = Held { axes: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]], at: [0.30, 0.32, 1.15] };
        let mut slot = None;
        let first = Binding::place(&mut slot, &posed(ahead([0.1, 0.37, 1.25])), &gun, true).unwrap();
        close(first.axes[0], [0., 1., 0.]);
        // As far from the wrist as the title has it.
        assert!((length(sub(first.at, [0.1, 0.37, 1.25])) - length(sub(gun.at, [0.25, 0.3, 1.15]))).abs() < 1e-3);
        // The clip sways the gun; in the hand hardly any of it is seen, and a lasting move is.
        let swayed = Held { at: [0.31, 0.33, 1.16], ..gun };
        let mut second = Binding::place(&mut slot, &posed(ahead([0.1, 0.37, 1.25])), &swayed, true).unwrap();
        assert!(length(sub(first.at, second.at)) < 0.0015);
        let again = Binding::place(&mut slot, &posed(ahead([0.1, 0.37, 1.25])), &swayed, false).unwrap();
        close(again.at, second.at);
        for _ in 0..150 {
            second = Binding::place(&mut slot, &posed(ahead([0.1, 0.37, 1.25])), &swayed, true).unwrap();
        }
        close(sub(second.at, first.at), [0.01, 0.01, 0.01]);
        assert!(Binding::place(&mut None, &posed(ahead([0.1, 0.37, 1.25])), &Held { at: [3., 0., 0.], ..gun }, true).is_none());

        // A gun that lies 40 degrees up in the hand: the hand goes down by it, and the barrel along the controller.
        let (s, c) = 40f32.to_radians().sin_cos();
        let tipped = Held { axes: [[c, 0., s], [0., 2., 0.], [-s, 0., c]], at: gun.at };
        let aim = ahead([0.1, 0.37, 1.25]);
        let mut slot = None;
        Binding::place(&mut slot, &posed(aim), &tipped, true).unwrap();
        let hand = slot.unwrap().gripping(aim);
        let placed = Binding::place(&mut slot, &posed(hand), &tipped, true).unwrap();
        close(placed.axes[0], qrot(aim.rotation, [1., 0., 0.]));
        close(placed.axes[2], qrot(aim.rotation, [0., 1., 0.]));
        assert!((length(placed.axes[1]) - 2.0).abs() < 1e-3);
        close(add(hand.wrist, qrot(hand.rotation, [GRIP, 0., 0.])), add(aim.wrist, qrot(aim.rotation, [GRIP, 0., 0.])));
    }
}
