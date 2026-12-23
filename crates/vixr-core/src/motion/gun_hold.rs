// The rules and numbers of cyberpunk-vr-port (https://github.com/dariulone/cyberpunk-vr-port, commit d0b863bac, MIT
// License, Copyright (c) 2026 dariulone): `rust/crates/cvr-rig/src/vrik/two_hand.rs` (the off hand turns the gun by how far
// it went since it took hold, a pistol is held and not steered, 220 ms in and 400 ms out, the taper under half a degree) and
// `cvr-body/src/hand_filter.rs` (`filter.rs` here). Half the cut-off with both hands: Amusingdock25/larp-roomscale-vr
// `vr/shoot.rs smooth_dir` (GPL-3.0). How long each class of gun is smoothed: times read in CircuitLord's Titanfall 2 VR
// (closed; numbers only, nothing of it is here). Where the off hand takes hold and lets go: `two_hand_grip.rs`. Written anew.
//! The gun in the hand as it is aimed and drawn: one pose for both, steadied, and turned by the other hand.

use super::filter::{FILTER_PRESETS, HandFilterPreset, OneEuroPoseFilter, slerp_quat};
use super::qmath::{dot3, quat_conj, quat_from_to, quat_mul, quat_norm, quat_rotate_vec, quat_scale};
use super::xr::{Quat, Vec3};

pub type V3 = [f32; 3];
pub type Q = [f32; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: V3,
    /// `x, y, z, w`; a gun points along -Z.
    pub orientation: Q,
}

/// The gun hand and, while it holds on, the other one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hands {
    pub gun: Pose,
    pub other: Option<V3>,
}

#[derive(Clone, Copy, Debug)]
pub struct Asked {
    /// Which of [`FILTER_PRESETS`]; 0 leaves the pose alone.
    pub level: usize,
    /// How many times larger than play the title draws what is aimed at.
    pub zoom: f32,
    /// The other hand turns this gun: a long one. A pistol it only steadies.
    pub long: bool,
    /// The wearer holds their breath: as steady as with both hands.
    pub focus: bool,
}

/// The time a gun's turn and its place are smoothed over at rest, seconds: a pistol, a long gun, one looked through.
const HOLDS: [[f32; 2]; 3] = [[0.060, 0.040], [0.090, 0.065], [0.130, 0.090]];
/// How much less the place is held back for every metre a second it goes, Hz: a swung gun stays in the hand.
const PLACE_BETA: f32 = 10.0;
/// From this enlargement on a gun is one looked through.
const LOOKED_THROUGH: f32 = 1.5;

/// The filter at rest for `asked`: harder levels take twice and four times as long.
fn preset(asked: &Asked) -> HandFilterPreset {
    let level = asked.level.min(FILTER_PRESETS.len() - 1);
    if level == 0 {
        return FILTER_PRESETS[0];
    }
    let class = if asked.zoom >= LOOKED_THROUGH { 2 } else { usize::from(asked.long) };
    let harder = (1 << (level - 1)) as f32;
    let [turn, place] = HOLDS[class].map(|s| 1.0 / (std::f32::consts::TAU * s * harder));
    // An enlarged picture enlarges the tremor with it: then as many times slower, or the class's time if that is more.
    let zoom = asked.zoom.clamp(1.0, 12.0);
    let turn = if class == 2 { turn.min(FILTER_PRESETS[level].ang_cutoff / zoom) } else { turn / zoom };
    HandFilterPreset { ang_cutoff: turn, lin_cutoff: place, lin_beta: PLACE_BETA / harder, ..FILTER_PRESETS[level] }
}

/// How fast a hand turns (degrees a second) and goes (metres a second) where it starts to be taken ahead of time, and
/// where wholly. A runtime's prediction adds the hand's speed times the time ahead: at 49 ms (an owner's log) a tremor at
/// 9 Hz comes out three times as large, and a slow hand is where it is in 49 ms anyway.
const TURNS: [f32; 2] = [15.0, 60.0];
const GOES: [f32; 2] = [0.15, 0.6];
/// Over which time that speed is taken: longer than half a tremor's swing.
const SPEED_S: f32 = 0.05;
const PAST: usize = 16;

const TAKES_S: f32 = 0.22;
const LEAVES_S: f32 = 0.40;
const TAPER: f32 = 0.5 * std::f32::consts::PI / 180.0;
const MOST: f32 = 85.0 * std::f32::consts::PI / 180.0;

#[derive(Clone, Copy, Debug, Default)]
struct OtherHand {
    on: bool,
    share: f32,
    /// The way to it from the gun, in the gun's own frame, when it took hold.
    from: V3,
    /// How far it has turned the gun since, in that frame.
    turn: Q,
}

impl OtherHand {
    fn step(&mut self, gun: &Pose, other: Option<V3>, dt: f32) {
        let way = other.and_then(|at| {
            let off = sub(at, gun.position);
            let own = quat_rotate_vec(&quat_conj(&gun.orientation), &off);
            let far = dot3(&own, &own).sqrt();
            let (along, beside) = (-own[2], own[0].hypot(own[1]));
            // Taken nearer than let go, or a hand at the edge takes and lets go from frame to frame.
            let holds = if self.on { (0.08..=0.72).contains(&along) && beside <= 0.24 } else { (0.14..=0.62).contains(&along) && beside <= 0.16 };
            (holds && far > 1e-3).then(|| own.map(|v| v / far))
        });
        if let Some(way) = way {
            if !self.on {
                self.from = way;
            }
            let mut turn = quat_from_to(&self.from, &way);
            quat_norm(&mut turn);
            let angle = 2.0 * turn[3].abs().min(1.0).acos();
            if angle > 1e-6 {
                let wanted = if angle < TAPER { angle * angle / TAPER } else { angle.min(MOST) };
                turn = quat_scale(&turn, wanted / angle);
            }
            self.turn = turn;
        }
        self.on = way.is_some();
        self.share = (self.share + if self.on { dt / TAKES_S } else { -dt / LEAVES_S }).clamp(0.0, 1.0);
    }

    fn turned(&self, q: Q) -> Q {
        if self.share <= 0.0 {
            return q;
        }
        let share = self.share * self.share * (3.0 - 2.0 * self.share);
        let mut q = quat_mul(&q, &quat_scale(&self.turn, share));
        quat_norm(&mut q);
        q
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GunHold {
    past: [Option<(f32, Pose)>; PAST],
    next: usize,
    at: Option<f32>,
    other: OtherHand,
    steer: f32,
    filter: OneEuroPoseFilter,
}

impl GunHold {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the other hand is on the gun.
    pub fn both(&self) -> bool {
        self.other.on
    }

    /// The gun at `seconds`: `ahead` are the hands at the time the picture is shown, as the runtime guesses them, `now`
    /// as they are. With `None` for the guess the hand is taken as it is.
    pub fn step(&mut self, seconds: f32, now: Hands, ahead: Option<Hands>, asked: Asked) -> Pose {
        let dt = self.at.replace(seconds).map_or(0.0, |at| seconds - at);
        if !(0.0..0.25).contains(&dt) {
            *self = Self { at: Some(seconds), ..Self::default() };
        }
        let share = ahead.map_or(0.0, |_| if asked.level == 0 { 1.0 } else { self.speed(seconds, &now.gun) });
        let hands = ahead.map_or(now, |ahead| between(&now, &ahead, share));
        self.past[self.next % PAST] = Some((seconds, now.gun));
        self.next = (self.next + 1) % PAST;

        self.other.step(&hands.gun, hands.other, dt);
        // A gun can be known as a long one only while it is held so: no jump then either.
        self.steer = (self.steer + if asked.long { dt } else { -dt } / TAKES_S).clamp(0.0, 1.0);
        let own = hands.gun.orientation;
        let turned = self.other.turned(own);
        let q = if self.steer >= 1.0 { turned } else { mix(own, turned, self.steer) };

        let mut preset = preset(&asked);
        let zoom = asked.zoom.clamp(1.0, 12.0);
        // The donor's own filter for a held breath (0.2 Hz) is 0.8 s behind a slow pan, and its button is also the title's aim.
        // The other hand braces a pistol and what is looked through. Any other long gun it already turns, from half a metre
        // away: Titanfall 2 VR even takes a third off its time then.
        let braced = self.other.on && (!asked.long || zoom >= LOOKED_THROUGH);
        preset.ang_cutoff /= if braced || asked.focus { 2.0 } else { 1.0 };
        preset.ang_beta /= zoom.sqrt();
        let [x, y, z] = hands.gun.position;
        let (at, q) = self.filter.step(Vec3 { x, y, z }, quat(q), dt, preset);
        Pose { position: [at.x, at.y, at.z], orientation: [q.x, q.y, q.z, q.w] }
    }

    /// How far the hand is to be taken ahead, `0..=1`.
    fn speed(&self, seconds: f32, now: &Pose) -> f32 {
        // The oldest of the last moments that is not older than asked by much; the oldest there is before that.
        let old = self.past.iter().flatten().filter(|(at, _)| seconds - at >= SPEED_S).max_by(|a, b| a.0.total_cmp(&b.0));
        let Some((at, then)) = old else { return 0.0 };
        let dt = (seconds - at).max(SPEED_S);
        let turn = quat_mul(&quat_conj(&then.orientation), &now.orientation);
        let turned = (2.0 * turn[3].abs().min(1.0).acos()).to_degrees() / dt;
        let off = sub(now.position, then.position);
        let went = dot3(&off, &off).sqrt() / dt;
        let share = |v: f32, [from, to]: [f32; 2]| ((v - from) / (to - from)).clamp(0.0, 1.0);
        share(turned, TURNS).max(share(went, GOES))
    }
}

/// How much three poses of a hand tremble (as it is, guessed ahead, as aimed): degrees rms from the middle of the frames
/// before and after, which leaves out what the hand means to do.
#[derive(Clone, Copy, Debug, Default)]
pub struct Shake {
    last: [Option<[[f32; 2]; 3]>; 2],
    sum: [f32; 3],
    count: u32,
}

impl Shake {
    /// The way a pose points: yaw (left positive) and pitch, degrees.
    pub fn angles(q: Q) -> [f32; 2] {
        let d = quat_rotate_vec(&q, &[0.0, 0.0, -1.0]);
        [(-d[0]).atan2(-d[2]).to_degrees(), d[1].clamp(-1.0, 1.0).asin().to_degrees()]
    }

    pub fn add(&mut self, poses: [Q; 3]) {
        let now = poses.map(Self::angles);
        if let [Some(a), Some(b)] = self.last {
            let off = |i: usize| (0..2).map(|k| (b[i][k] - (a[i][k] + now[i][k]) * 0.5).powi(2)).sum::<f32>();
            // Not across the back, where the angle starts anew.
            if (0..3).all(|i| off(i) < 100.0) {
                (0..3).for_each(|i| self.sum[i] += off(i));
                self.count += 1;
            }
        }
        self.last = [self.last[1], Some(now)];
    }

    pub fn degrees(&self) -> Option<[f32; 3]> {
        (self.count > 0).then(|| self.sum.map(|sum| (sum / self.count as f32).sqrt()))
    }
}

fn between(a: &Hands, b: &Hands, share: f32) -> Hands {
    let at = |a: V3, b: V3| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * share);
    Hands {
        gun: Pose { position: at(a.gun.position, b.gun.position), orientation: mix(a.gun.orientation, b.gun.orientation, share) },
        other: a.other.zip(b.other).map(|(a, b)| at(a, b)),
    }
}

fn mix(a: Q, b: Q, share: f32) -> Q {
    let q = slerp_quat(quat(a), quat(b), share);
    [q.x, q.y, q.z, q.w]
}

fn quat([x, y, z, w]: Q) -> Quat {
    Quat { x, y, z, w }
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 44.0;
    const PLAY: Asked = Asked { level: 1, zoom: 1.0, long: true, focus: false };

    /// Turned `yaw` degrees to the left and `pitch` up.
    fn turned(yaw: f32, pitch: f32) -> Q {
        let ((sy, cy), (sp, cp)) = ((yaw.to_radians() * 0.5).sin_cos(), (pitch.to_radians() * 0.5).sin_cos());
        quat_mul(&[0.0, sy, 0.0, cy], &[sp, 0.0, 0.0, cp])
    }
    fn gun(yaw: f32, pitch: f32) -> Pose {
        Pose { position: [0.1, -0.2, -0.3], orientation: turned(yaw, pitch) }
    }
    fn yaw(p: &Pose) -> f32 {
        let d = quat_rotate_vec(&p.orientation, &[0.0, 0.0, -1.0]);
        (-d[0]).atan2(-d[2]).to_degrees()
    }
    /// A 9 Hz tremor of 0.15 degrees rms and what a guess 49 ms ahead makes of it.
    fn shaken(asked: Asked) -> [f32; 2] {
        let mut hold = GunHold::new();
        let (mut raw, mut left, w) = (0.0, 0.0, 9.0 * std::f32::consts::TAU);
        for i in 0..440 {
            let t = i as f32 * DT;
            let tremor = |t: f32| 0.212 * (w * t).sin();
            let guess = tremor(t) + 0.049 * 0.212 * w * (w * t).cos();
            let hands = |yaw| Hands { gun: gun(yaw, 0.0), other: None };
            let p = hold.step(t, hands(tremor(t)), Some(hands(guess)), asked);
            if i > 44 {
                raw += guess * guess;
                left += yaw(&p).powi(2);
            }
        }
        [raw, left].map(|v: f32| (v / 395.0).sqrt())
    }

    #[test]
    fn a_tremor_does_not_reach_the_aim() {
        let [raw, left] = shaken(PLAY);
        assert!(raw > 0.4 && left < 0.08, "{raw} {left}");
        let [_, scoped] = shaken(Asked { zoom: 6.0, ..PLAY });
        assert!(scoped < 0.015, "{scoped}");
        let [raw, off] = shaken(Asked { level: 0, ..PLAY });
        assert!((raw - off).abs() < 0.02, "{raw} {off}");
    }

    #[test]
    fn a_fast_hand_is_not_held_back() {
        let mut hold = GunHold::new();
        let mut worst = 0.0f32;
        for i in 0..100 {
            let t = i as f32 * DT;
            let at = |t: f32| 60.0 * ((t - 1.0) / 0.4).clamp(0.0, 1.0);
            let hands = |yaw| Hands { gun: gun(yaw, 0.0), other: None };
            let p = hold.step(t, hands(at(t)), Some(hands(at(t + 0.049))), PLAY);
            if t > 1.2 {
                worst = worst.max((yaw(&p) - at(t)).abs());
            }
        }
        assert!(worst < 6.0, "{worst}");
    }

    #[test]
    fn the_other_hand_takes_hold_without_a_jump_and_turns_a_long_gun() {
        let level = Asked { level: 0, ..PLAY };
        // The left hand is under the fore-end and 3 cm aside: not on the barrel's line.
        let ahead = |by: f32| [0.1 - 0.03 - by, -0.2 - 0.04, -0.3 - 0.4];
        let mut hold = GunHold::new();
        let mut last = 0.0;
        for i in 0..200 {
            let hands = Hands { gun: gun(0.0, 0.0), other: Some(ahead(if i < 60 { 0.0 } else { 0.07 * ((i - 60) as f32 / 40.0).min(1.0) })) };
            let p = hold.step(i as f32 * DT, hands, None, level);
            assert!((yaw(&p) - last).abs() < 0.7, "{i}: {last} {}", yaw(&p));
            last = yaw(&p);
            assert!(i >= 60 || last.abs() < 1e-3);
        }
        assert!((8.0..11.0).contains(&last), "{last}");
        // A pistol goes where its own hand points.
        let mut hold = GunHold::new();
        for i in 0..100 {
            let hands = Hands { gun: gun(0.0, 0.0), other: Some(ahead(i as f32 * 0.001)) };
            let p = hold.step(i as f32 * DT, hands, None, Asked { long: false, ..level });
            assert!(yaw(&p).abs() < 1e-3);
        }
        assert!(hold.both());
    }

    #[test]
    fn a_hand_at_the_edge_does_not_take_and_let_go_in_turn() {
        let mut hold = GunHold::new();
        let mut changes = 0;
        for i in 0..200 {
            let edge = 0.15 + 0.02 * (i % 2) as f32;
            let was = hold.both();
            hold.step(i as f32 * DT, Hands { gun: gun(0.0, 0.0), other: Some([0.1 - edge, -0.2, -0.7]) }, None, PLAY);
            changes += u32::from(hold.both() != was);
        }
        assert_eq!(changes, 1);
        // It is let go when the hand goes away with its grip still held.
        hold.step(200.0 * DT, Hands { gun: gun(0.0, 0.0), other: Some([-0.4, -0.2, -0.7]) }, None, PLAY);
        assert!(!hold.both());
    }

    #[test]
    fn a_place_is_smoothed_at_rest_and_follows_a_swing() {
        for (long, most) in [(false, 0.045), (true, 0.07)] {
            let asked = Asked { long, ..PLAY };
            let mut hold = GunHold::new();
            let (mut late, mut last) = (0.0f32, 0.0);
            for i in 0..100 {
                let t = i as f32 * DT;
                // Two metres a second for a quarter of one.
                let x = 2.0 * (t - 1.0).clamp(0.0, 0.25);
                let hands = Hands { gun: Pose { position: [x, 0.0, 0.0], ..gun(0.0, 0.0) }, other: None };
                last = hold.step(t, hands, None, asked).position[0] - x;
                late = late.max(-last);
            }
            assert!(late < most && last.abs() < 1e-3, "{late} {last}");
        }
    }

    #[test]
    fn a_pause_starts_anew() {
        let mut hold = GunHold::new();
        for i in 0..20 {
            hold.step(i as f32 * DT, Hands { gun: gun(0.0, 0.0), other: None }, None, PLAY);
        }
        let p = hold.step(9.0, Hands { gun: gun(50.0, 0.0), other: None }, None, PLAY);
        assert!((yaw(&p) - 50.0).abs() < 1e-2);
    }

    /// How far the aim is behind a hand that turns `speed` degrees a second, degrees, once it has settled.
    fn behind(asked: Asked, speed: f32) -> f32 {
        let mut hold = GunHold::new();
        let mut off = 0.0;
        for i in 0..88 {
            let at = |t: f32| Hands { gun: gun(speed * t - 45.0, 0.0), other: None };
            let t = i as f32 * DT;
            off = speed * t - 45.0 - yaw(&hold.step(t, at(t), Some(at(t + 0.049)), asked));
        }
        off
    }

    #[test]
    fn a_pan_is_followed_closely() {
        let scope = Asked { zoom: 3.2, ..PLAY };
        let pistol = Asked { long: false, ..PLAY };
        for (asked, late_s) in [(pistol, 0.065), (PLAY, 0.095), (scope, 0.16), (Asked { focus: true, ..scope }, 0.3)] {
            for speed in [1.0, 2.0, 5.0, 10.0, 30.0] {
                let off = behind(asked, speed);
                assert!(off.abs() < late_s * speed, "{off} at {speed} with {asked:?}");
            }
        }
    }
}
