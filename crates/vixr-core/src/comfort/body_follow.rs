// Ported from vivr (GTA6 VR, GPL-3.0-or-later, commit 6abf540), `vivr/src/body.rs`: `soft_lean`, `approach`,
// `bend_spine`, `squat`, `plan_with`, `knee_for`, `leg_fits` and their numbers. Changes: our `qmath` in place of its
// helpers; the frame-writing, history and fight detection (bound to its title) are not taken.
//! The own body leans and crouches with the wearer: the spine bends for sideways and forward, what is left of the
//! head's way down lowers the pelvis as a squat, and the legs keep their feet.
//!
//! Axes are the character's: x right, y forward, z up, metres. Only the body moves; the eyes stay the headset's.

#![forbid(unsafe_code)]

use crate::motion::qmath::{quat_from_to, quat_mul, quat_norm, quat_rotate_vec};

pub type V3 = [f32; 3];
pub type Q = [f32; 4];

pub const MAX_SPINE: usize = 6;
/// The most the body goes down, and the spine bends in all (radians).
pub const MAX_DROP_M: f32 = 0.6;
pub const MAX_BEND: f32 = 0.70;
/// The legs never fold closer than this share of their length.
const MIN_LEG_SHARE: f32 = 0.38;
/// The squat tips the upper body from this far down, fully from the second, by this much (radians).
const SQUAT_FROM_M: f32 = 0.04;
const SQUAT_FULL_M: f32 = 0.45;
const SQUAT_TIP: f32 = 0.42;
/// A knee this far off the hip-foot line says its own way; else forward and this much outward.
const KNEE_OWN_M: f32 = 0.06;
const KNEE_OUT: f32 = 0.2;
/// A lean below the first is ignored, from the second followed whole.
const DEAD_XY_M: f32 = 0.02;
const FULL_XY_M: f32 = 0.07;
const DEAD_Z_M: f32 = 0.03;
const FULL_Z_M: f32 = 0.09;
const MAX_LEAN_XY_M: f32 = 0.35;
const MAX_DOWN_M: f32 = 0.80;
/// The fastest the applied lean moves, and the longest time step.
pub const RATE_MPS: f32 = 2.0;
const MAX_STEP_S: f32 = 0.05;

const QI: Q = [0.0, 0.0, 0.0, 1.0];

fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: V3, s: f32) -> V3 {
    a.map(|v| v * s)
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
fn unit(a: V3) -> Option<V3> {
    let l = len(a);
    (l.is_finite() && l > 1e-6).then(|| mul(a, 1.0 / l))
}
fn ease(x: f32, lo: f32, hi: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
fn turn(q: Q, v: V3) -> V3 {
    quat_rotate_vec(&q, &v)
}
fn from_to(a: V3, b: V3) -> Q {
    match (unit(a), unit(b)) {
        (Some(a), Some(b)) => quat_from_to(&a, &b),
        _ => QI,
    }
}
fn angle(q: Q) -> f32 {
    2.0 * q[3].abs().min(1.0).acos()
}
/// The same turn's axis, by `t` of its angle.
fn part(q: Q, t: f32) -> Q {
    let q = if q[3] < 0.0 { q.map(|v| -v) } else { q };
    let s = (angle(q) * 0.5).sin();
    if s.abs() < 1e-6 {
        return QI;
    }
    let (sh, ch) = (angle(q) * t * 0.5).sin_cos();
    [q[0] / s * sh, q[1] / s * sh, q[2] / s * sh, ch]
}
fn then(first: Q, second: Q) -> Q {
    let mut q = quat_mul(&second, &first);
    quat_norm(&mut q);
    q
}

/// A rigid move of a part: a point `x` of the animated pose goes to `to + q (x - from)`, a turn `r` to `q r`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delta {
    pub from: V3,
    pub to: V3,
    pub q: Q,
}

impl Delta {
    pub const NONE: Delta = Delta { from: [0.0; 3], to: [0.0; 3], q: QI };

    pub fn point(&self, x: V3) -> V3 {
        add(self.to, turn(self.q, sub(x, self.from)))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Leg {
    pub hip: V3,
    pub knee: V3,
    pub foot: V3,
}

/// The joints as animated; `spine` from the lowest, `n_spine` of them used.
#[derive(Clone, Copy, Debug)]
pub struct Joints {
    pub spine: [V3; MAX_SPINE],
    pub n_spine: usize,
    pub head: V3,
    pub legs: [Option<Leg>; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub drop: f32,
    pub bend: f32,
    /// The pelvis and what hangs on it.
    pub torso: Delta,
    pub spine: [Delta; MAX_SPINE],
    /// Per leg: thigh, calf, foot.
    pub legs: [[Delta; 3]; 2],
    pub head: V3,
}

/// The lean that is followed: none of a small one, all of a clear one, within the limits, down only.
pub fn soft_lean(l: V3) -> Option<V3> {
    if !l.iter().all(|v| v.is_finite()) {
        return None;
    }
    let m = l[0].hypot(l[1]);
    let k = ease(m, DEAD_XY_M, FULL_XY_M) * if m > MAX_LEAN_XY_M { MAX_LEAN_XY_M / m } else { 1.0 };
    let d = -l[2];
    let down = (d * ease(d, DEAD_Z_M, FULL_Z_M)).clamp(0.0, MAX_DOWN_M);
    (k > 0.0 || down > 0.0).then(|| [l[0] * k, l[1] * k, -down])
}

/// The applied lean on its way to the wanted one, at most [`RATE_MPS`].
#[derive(Clone, Copy, Debug, Default)]
pub struct LeanFollow {
    now: V3,
}

impl LeanFollow {
    /// `lean`: the wearer's head from its standing place, `None` to go back to the animation.
    pub fn step(&mut self, lean: Option<V3>, dt: f32) -> V3 {
        let want = lean.and_then(soft_lean).unwrap_or([0.0; 3]);
        let dt = if dt.is_finite() { dt.clamp(0.0, MAX_STEP_S) } else { 0.0 };
        let d = sub(want, self.now);
        let (l, step) = (len(d), RATE_MPS * dt);
        self.now = if l <= step { want } else { add(self.now, mul(d, step / l)) };
        self.now
    }
}

fn leg_fits(leg: Leg, hip: V3) -> bool {
    let shortest = (len(sub(leg.knee, leg.hip)) + len(sub(leg.foot, leg.knee))) * MIN_LEG_SHARE;
    let d = sub(hip, leg.foot);
    d[2] >= (shortest * shortest - d[0] * d[0] - d[1] * d[1]).max(0.0).sqrt()
}

/// The knee for a hip moved to `hip`, the foot staying.
pub fn knee_for(leg: Leg, hip: V3) -> Option<V3> {
    if len(sub(hip, leg.hip)) < 1e-6 {
        return Some(leg.knee);
    }
    let a = len(sub(leg.knee, leg.hip));
    let b = len(sub(leg.foot, leg.knee));
    let to_foot = sub(leg.foot, hip);
    let c = len(to_foot).clamp((a - b).abs() + 1e-3, a + b - 1e-4);
    let dir = unit(to_foot)?;
    let line = unit(sub(leg.foot, leg.hip))?;
    let bent = sub(leg.knee, leg.hip);
    let pole = sub(bent, mul(line, dot(bent, line)));
    let ahead = unit([if leg.hip[0] < 0.0 { -KNEE_OUT } else { KNEE_OUT }, 1.0, 0.0])?;
    let share = 1.0 - ease(len(pole), 0.0, KNEE_OWN_M);
    let pole = unit(pole).map_or(ahead, |own| add(mul(own, 1.0 - share), mul(ahead, share)));
    let pole = unit(sub(pole, mul(dir, dot(pole, dir))))?;
    let x = (a * a - b * b + c * c) / (2.0 * c);
    let h = (a * a - x * x).max(0.0).sqrt();
    let k = add(hip, add(mul(dir, x), mul(pole, h)));
    k.iter().all(|v| v.is_finite()).then_some(k)
}

fn bend_spine(j: &Joints, n: usize, aim: V3) -> ([Delta; MAX_SPINE], V3, f32) {
    let mut spine = [Delta::NONE; MAX_SPINE];
    let v0 = sub(j.head, j.spine[0]);
    let mut whole = from_to(v0, add(v0, aim));
    let mut bend = angle(whole);
    if bend > MAX_BEND {
        whole = part(whole, MAX_BEND / bend);
        bend = MAX_BEND;
    }
    let step = part(whole, 1.0 / n as f32);
    let (mut q, mut at) = (QI, j.spine[0]);
    for k in 0..n {
        if k > 0 {
            at = spine[k - 1].point(j.spine[k]);
        }
        q = then(q, step);
        spine[k] = Delta { from: j.spine[k], to: at, q };
    }
    (spine, spine[n - 1].point(j.head), bend)
}

/// The plan that takes the head to where it is in `j` plus `lean` (down only).
pub fn plan(j: &Joints, lean: V3) -> Plan {
    let n = j.n_spine.min(MAX_SPINE);
    let goal = [j.head[0] + lean[0], j.head[1] + lean[1], j.head[2] + lean[2].min(0.0)];
    let mut spine = [Delta::NONE; MAX_SPINE];
    let (mut bend, mut head) = (0.0, j.head);
    if n > 0 {
        // Shared out, the bend moves the head less than one turn at the lowest joint would: aim again.
        let want = [goal[0] - j.head[0], goal[1] - j.head[1], 0.0];
        let mut aim = want;
        for _ in 0..4 {
            (spine, head, bend) = bend_spine(j, n, aim);
            let miss = sub(want, [head[0] - j.head[0], head[1] - j.head[1], 0.0]);
            if len(miss) < 0.005 || bend >= MAX_BEND - 1e-4 {
                break;
            }
            aim = add(aim, miss);
        }
    }
    let squat = |head: V3, d: f32| {
        let tip = SQUAT_TIP * ease(d, SQUAT_FROM_M, SQUAT_FULL_M);
        Delta {
            from: head,
            to: add(head, [0.0, 0.0, -d]),
            q: from_to([0.0, 0.0, 1.0], [0.0, tip.sin(), tip.cos()]),
        }
    };
    let mut drop = if goal[2].is_finite() { (head[2] - goal[2]).clamp(0.0, MAX_DROP_M) } else { 0.0 };
    let fits = |d: f32| {
        let t = squat(head, d);
        j.legs.iter().flatten().all(|leg| leg_fits(*leg, t.point(leg.hip)))
    };
    if drop > 0.0 && !fits(drop) {
        let (mut a, mut b) = (0.0, drop);
        for _ in 0..14 {
            let m = 0.5 * (a + b);
            if fits(m) {
                a = m;
            } else {
                b = m;
            }
        }
        drop = a;
    }
    let torso = squat(head, drop);
    for d in spine.iter_mut().take(n) {
        d.to = torso.point(d.to);
        d.q = then(d.q, torso.q);
    }
    let legs = j.legs.map(|leg| {
        let Some(leg) = leg else { return [Delta::NONE; 3] };
        let hip = torso.point(leg.hip);
        // No knee: the leg goes down with the body rather than tearing.
        let Some(knee) = knee_for(leg, hip) else { return [torso; 3] };
        [
            Delta { from: leg.hip, to: hip, q: from_to(sub(leg.knee, leg.hip), sub(knee, hip)) },
            Delta { from: leg.knee, to: knee, q: from_to(sub(leg.foot, leg.knee), sub(leg.foot, knee)) },
            Delta { from: leg.foot, to: leg.foot, q: QI },
        ]
    });
    Plan { drop, bend, torso, spine, legs, head: torso.point(head) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing() -> Joints {
        let leg = |x: f32| Some(Leg { hip: [x, 0.0, 0.95], knee: [x, 0.02, 0.50], foot: [x, 0.0, 0.08] });
        let mut spine = [[0.0; 3]; MAX_SPINE];
        for (k, s) in spine.iter_mut().enumerate().take(3) {
            *s = [0.0, 0.0, 1.05 + 0.15 * k as f32];
        }
        Joints { spine, n_spine: 3, head: [0.0, 0.0, 1.65], legs: [leg(-0.1), leg(0.1)] }
    }

    #[test]
    fn a_small_lean_is_ignored_and_a_large_one_bounded() {
        assert_eq!(soft_lean([0.01, 0.0, -0.02]), None);
        let l = soft_lean([1.0, 0.0, -2.0]).unwrap();
        assert!((l[0] - 0.35).abs() < 1e-5 && (l[2] + 0.80).abs() < 1e-5);
        assert_eq!(soft_lean([0.0, 0.0, 0.5]), None);
        let mut f = LeanFollow::default();
        assert!((f.step(Some([0.3, 0.0, 0.0]), 0.05)[0] - 0.1).abs() < 1e-5);
    }

    #[test]
    fn the_spine_takes_the_lean_and_the_head_arrives() {
        let p = plan(&standing(), [0.0, 0.2, 0.0]);
        assert!((p.head[1] - 0.2).abs() < 0.01 && p.drop < 0.05, "{p:?}");
        assert!(p.bend > 0.2 && p.bend <= MAX_BEND);
        assert!(plan(&standing(), [2.0, 0.0, 0.0]).bend <= MAX_BEND + 1e-5);
    }

    #[test]
    fn a_crouch_lowers_the_pelvis_and_the_feet_stay() {
        let j = standing();
        let p = plan(&j, [0.0, 0.0, -0.4]);
        assert!((p.drop - 0.4).abs() < 1e-4 && (p.head[2] - 1.25).abs() < 1e-3);
        for (leg, d) in j.legs.iter().flatten().zip(p.legs) {
            // The calf still ends at the foot, and keeps its length.
            let foot = d[1].point(leg.foot);
            assert!(len(sub(foot, leg.foot)) < 2e-3, "{foot:?}");
            assert!(d[1].to[1] > 0.1, "the knee goes forward");
        }
        assert!(plan(&j, [0.0, 0.0, -3.0]).drop <= MAX_DROP_M);
    }
}
