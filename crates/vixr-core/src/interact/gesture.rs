// The rules and their numbers are from jokinclown1's gta6-vr-mod src/vrprobe.c at 7f11c8d (MIT License, Copyright (c)
// 2026 jokinclown1): `pc24_step` (the head's crouch), `gc23_step` (the title's), and v119/v120's swing (2.2 m/s without a
// weapon, two ticks, level, not coming back, a tap of 100 ms, 0.65 s apart). Rewritten here; see THIRD-PARTY.md.
//! Movements of the body that press a button of the title: kneeling crouches, a swing of an empty hand hits, a magazine
//! from the belt reloads.
//!
//! Metres and seconds. The title's crouch is a toggle and its state is only seen from its camera, so a press is only
//! made when the two differ, and not again before the title had time to follow.

/// Something that must hold for a while before it counts.
#[derive(Clone, Copy, Debug, Default)]
struct Settled {
    on: bool,
    since: Option<f32>,
}

impl Settled {
    fn step(&mut self, want: bool, now: f32, hold: f32) -> bool {
        if want == self.on {
            self.since = None;
        } else if now - *self.since.get_or_insert(now) >= hold {
            (self.on, self.since) = (want, None);
        }
        self.on
    }
}

/// Towards `to` with a time constant.
fn ease(from: f32, to: f32, dt: f32, tau: f32) -> f32 {
    from + (to - from) * (1.0 - (-dt / tau).exp())
}

/// The head this far below standing kneels, and stands again above the second.
const KNEEL_IN: f32 = 0.30;
const KNEEL_OUT: f32 = 0.20;
/// The title's camera this far below its standing height: it crouches.
const LOW_IN: f32 = 0.20;
const LOW_OUT: f32 = 0.12;
/// The title takes about half a second to crouch and more than one to stand up.
const FOLLOWS: f32 = 1.6;
/// Presses for one kneel that the title does not follow: it will not crouch here.
const TRIES: u8 = 2;
/// No more than this is put back on the title's camera.
const LIFT_MAX: f32 = 0.80;

/// Crouching by kneeling.
#[derive(Clone, Copy, Debug, Default)]
pub struct Crouch {
    /// The head's standing height, learned.
    standing: Option<f32>,
    kneels: Settled,
    /// The title's camera over the body's place, standing, learned; and as seen last, with its time.
    camera: Option<f32>,
    seen: Option<(f32, f32)>,
    low: Settled,
    /// The title crouches because of us: its camera's drop is ours to take back out.
    ours: bool,
    pressed: Option<f32>,
    tries: u8,
    stepped: Option<f32>,
}

impl Crouch {
    /// The title's camera is `height` over the body's place at `now`. Gives how much to raise it: the real head has
    /// already gone down.
    pub fn camera(&mut self, height: f32, now: f32) -> f32 {
        if !height.is_finite() {
            return 0.0;
        }
        let dt = self.seen.map_or(0.0, |(_, at)| (now - at).clamp(0.0, 0.5));
        self.seen = Some((height, now));
        let standing = *self.camera.get_or_insert(height);
        if !self.kneels.on && !self.ours {
            // A crouch by the button is no new standing height; one that lasts is learned slowly.
            let tau = if height > standing { 0.3 } else if standing - height < 0.10 { 2.0 } else { 20.0 };
            self.camera = Some(ease(standing, height, dt, tau));
        }
        let drop = self.camera.unwrap_or(height) - height;
        self.low.step(drop > if self.low.on { LOW_OUT } else { LOW_IN }, now, 0.15);
        if self.ours && !self.kneels.on && drop < 0.03 && self.pressed.is_none_or(|at| now - at > 0.5) {
            self.ours = false;
        }
        if self.ours { drop.clamp(0.0, LIFT_MAX) } else { 0.0 }
    }

    /// The head is at `height` (any level origin). Whether to press the title's crouch now. `free`: in play, on foot,
    /// in first person, not aiming: the title stands up by itself to aim.
    pub fn step(&mut self, height: f32, free: bool, now: f32) -> bool {
        if !height.is_finite() {
            return false;
        }
        let dt = self.stepped.replace(now).map_or(0.0, |at| (now - at).clamp(0.0, 0.5));
        let standing = *self.standing.get_or_insert(height);
        if height > standing {
            self.standing = Some(ease(standing, height, dt, 0.5));
        } else if standing - height < 0.12 {
            self.standing = Some(ease(standing, height, dt, 20.0));
        }
        let down = self.standing.unwrap_or(height) - height;
        let was = self.kneels.on;
        let kneels = self.kneels.step(down > if was { KNEEL_OUT } else { KNEEL_IN }, now, 0.1);
        if kneels != was {
            self.tries = 0;
        }
        let live = self.seen.is_some_and(|(_, at)| now - at < 0.25);
        // A crouch the player pressed is the player's to end.
        let differs = if kneels { !self.low.on } else { self.low.on && self.ours };
        let waited = self.pressed.is_none_or(|at| now - at >= FOLLOWS);
        if !(free && live && differs && waited && self.tries < TRIES) {
            return false;
        }
        self.tries += 1;
        self.pressed = Some(now);
        self.ours |= kneels;
        true
    }

    /// Recentred, or the headset was away: the standing height is learned again.
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    pub fn kneels(&self) -> bool {
        self.kneels.on
    }

    /// The title's camera is at its crouching height.
    pub fn low(&self) -> bool {
        self.low.on
    }
}

/// A hand's speed for a hit, m/s, and how long it must last and rest.
const SWING: f32 = 2.2;
const SWING_LASTS: f32 = 0.02;
const SWING_REST: f32 = 0.65;
/// How far ahead of the head a hit has the hand, at least.
const SWING_AHEAD: f32 = 0.20;

/// Hitting by swinging a hand.
#[derive(Clone, Copy, Debug, Default)]
pub struct Swing {
    last: Option<([f32; 3], f32)>,
    fast_since: Option<f32>,
    hit: Option<f32>,
}

impl Swing {
    /// `hand` against the head, along the head's heading: right, up, ahead. Gives the speed of a swing that hits now.
    pub fn step(&mut self, hand: Option<[f32; 3]>, now: f32) -> Option<f32> {
        let Some(hand) = hand else {
            (self.last, self.fast_since) = (None, None);
            return None;
        };
        let Some((was, at)) = self.last else {
            self.last = Some((hand, now));
            return None;
        };
        let dt = now - at;
        // Polls come faster than new poses.
        if dt < 0.008 {
            return None;
        }
        self.last = Some((hand, now));
        let v: [f32; 3] = std::array::from_fn(|i| (hand[i] - was[i]) / dt);
        let speed = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        let level = v[0].hypot(v[2]);
        // Not a jump of the tracking, not a wave up or down, not the hand coming back.
        let hits = dt < 0.1 && (SWING..20.0).contains(&speed) && level > 0.7 * speed && v[2] > -0.3 * speed && hand[2] > SWING_AHEAD;
        if !hits {
            self.fast_since = None;
            return None;
        }
        let since = *self.fast_since.get_or_insert(at);
        let rested = self.hit.is_none_or(|at| now - at >= SWING_REST);
        (rested && now - since >= SWING_LASTS).then(|| {
            self.hit = Some(now);
            speed
        })
    }
}

/// How far below the gun hand, along the gun's own down, the other hand takes a magazine from the belt.
const FETCH: f32 = 0.30;
/// How near the well it must come to put it in, and within what time. Wider than Half-Life: Alyx
/// (0.13 to 0.15 m), as the well's place is not known for each gun; a hand still at the belt stays out of it.
const INSERT: f32 = 0.20;
/// A hand closed this long before it was at the belt has taken one too: Alyx's window.
const EARLY: f32 = 0.25;
const FETCH_KEEPS: f32 = 4.0;
/// Where the well may be from the gun hand, ahead and below: in the grip of a pistol, before it on a long gun.
const WELLS: [[f32; 2]; 2] = [[0.0, 0.10], [0.10, 0.12]];

/// Whether a free hand is over its shoulder, `at` from between the eyes: outwards, up and ahead of the head's heading,
/// metres. The place is Titanfall 2 VR's and Half-Life: Alyx's; its size is ours.
pub fn over_the_shoulder([out, up, ahead]: [f32; 3]) -> bool {
    (0.02..0.40).contains(&out) && (-0.32..0.15).contains(&up) && (-0.45..0.0).contains(&ahead)
}

/// Reloading by hand, after vilaherba-design's gta6-vr (vivr/src/twohand.rs, `mag_step`; GPL-3.0): the free hand goes to
/// the belt, then to the gun. Ours also wants its grip held from there to there, so that a hand that comes up to steady
/// the gun does not reload it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Magazine {
    held: bool,
    closed: Option<f32>,
    fetched: Option<f32>,
}

impl Magazine {
    /// A magazine is in the hand: it holds nothing else.
    pub fn in_hand(&self) -> bool {
        self.fetched.is_some()
    }

    /// `free`: the other hand's place from the gun hand; `ahead` and `down`: the gun's; `held`: the other hand's grip.
    /// `None` without a gun or without both hands. `over`: the other hand is over its own shoulder, where a magazine is
    /// too. True when the magazine goes in.
    pub fn step(&mut self, seen: Option<([f32; 3], [f32; 3], [f32; 3])>, over: bool, held: bool, now: f32) -> bool {
        if held && !std::mem::replace(&mut self.held, held) {
            self.closed = Some(now);
        }
        self.held = held;
        let Some((free, ahead, down)) = seen.filter(|_| held) else {
            self.fetched = None;
            return false;
        };
        let along = |axis: [f32; 3]| free.iter().zip(axis).map(|(a, b)| a * b).sum::<f32>();
        if (over || along(down) > FETCH) && self.closed.is_some_and(|at| now - at <= EARLY) {
            (self.fetched, self.closed) = (Some(now), None);
        }
        if self.fetched.is_some_and(|at| now - at > FETCH_KEEPS) {
            self.fetched = None;
        }
        let near = WELLS.iter().any(|&[before, below]| {
            (0..3).map(|i| free[i] - ahead[i] * before - down[i] * below).map(|d| d * d).sum::<f32>() < INSERT * INSERT
        });
        near && self.fetched.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 90.0;

    /// A title that crouches 0.55 m lower half a second after each press, unless it refuses.
    struct Title {
        crouched: bool,
        height: f32,
        refuses: bool,
    }

    /// Runs `seconds` with the head at `head`; gives the presses and the last drawn eye height.
    fn run(c: &mut Crouch, title: &mut Title, now: &mut f32, head: f32, seconds: f32) -> (u32, f32) {
        let (mut presses, mut eye) = (0, 0.0);
        for _ in 0..(seconds / DT) as u32 {
            *now += DT;
            let to = if title.crouched { 1.10 } else { 1.65 };
            title.height += (to - title.height).clamp(-1.2 * DT, 1.2 * DT);
            eye = title.height + c.camera(title.height, *now) + head;
            if c.step(head, true, *now) {
                presses += 1;
                title.crouched ^= !title.refuses;
            }
        }
        (presses, eye)
    }

    #[test]
    fn kneeling_crouches_once_and_the_eyes_go_down_only_as_far_as_the_head() {
        let (mut c, mut now) = (Crouch::default(), 0.0);
        let mut title = Title { crouched: false, height: 1.65, refuses: false };
        assert_eq!(run(&mut c, &mut title, &mut now, 0.0, 2.0).0, 0);
        let (presses, eye) = run(&mut c, &mut title, &mut now, -0.6, 4.0);
        assert!(presses == 1 && title.crouched && c.low());
        assert!((eye - 1.05).abs() < 0.02, "{eye}");
        let (presses, eye) = run(&mut c, &mut title, &mut now, 0.0, 4.0);
        assert!(presses == 1 && !title.crouched && !c.kneels());
        assert!((eye - 1.65).abs() < 0.02, "{eye}");
    }

    #[test]
    fn a_nod_does_nothing_and_a_title_that_will_not_crouch_is_asked_twice() {
        let (mut c, mut now) = (Crouch::default(), 0.0);
        let mut title = Title { crouched: false, height: 1.65, refuses: true };
        run(&mut c, &mut title, &mut now, 0.0, 1.0);
        assert_eq!(run(&mut c, &mut title, &mut now, -0.2, 2.0).0, 0);
        assert_eq!(run(&mut c, &mut title, &mut now, -0.6, 8.0).0, 2);
        assert_eq!(run(&mut c, &mut title, &mut now, 0.0, 3.0).0, 0);
    }

    #[test]
    fn a_crouch_by_the_button_stays_the_players() {
        let (mut c, mut now) = (Crouch::default(), 0.0);
        let mut title = Title { crouched: false, height: 1.65, refuses: false };
        run(&mut c, &mut title, &mut now, 0.0, 1.0);
        title.crouched = true;
        let (presses, eye) = run(&mut c, &mut title, &mut now, 0.0, 5.0);
        assert_eq!(presses, 0);
        assert!((eye - 1.10).abs() < 0.02, "not raised: {eye}");
    }

    #[test]
    fn a_magazine_from_the_belt_goes_in_once_and_a_steadying_hand_is_none() {
        let gun = |free: [f32; 3]| Some((free, [0.0, 0.0, -1.0], [0.0, -1.0, 0.0]));
        let (belt, pistol, rifle) = (gun([-0.2, -0.4, 0.1]), gun([0.0, -0.11, 0.02]), gun([0.0, -0.14, -0.12]));
        for well in [pistol, rifle] {
            let mut m = Magazine::default();
            assert!(!m.step(belt, false, false, 0.0) && !m.step(belt, false, true, 0.1) && m.in_hand());
            assert!(!m.step(gun([-0.15, -0.3, 0.0]), false, true, 0.5));
            assert!(m.step(well, false, true, 0.8) && !m.step(well, false, true, 0.9) && !m.in_hand());
        }
        // Taken hold of at the gun, let go on the way, or too slow.
        let mut m = Magazine::default();
        assert!(!m.step(belt, false, false, 0.0) && !m.step(rifle, false, true, 0.5));
        assert!(!m.step(belt, false, false, 1.0) && !m.step(belt, false, true, 1.1) && !m.step(belt, false, false, 1.2) && !m.step(rifle, false, true, 1.5));
        assert!(!m.step(belt, false, false, 2.0) && !m.step(belt, false, true, 2.1) && !m.step(rifle, false, true, 7.0));
        // Closed a moment before the belt counts, long before does not.
        for (early, takes) in [(0.2, true), (0.4, false)] {
            let mut m = Magazine::default();
            assert!(!m.step(gun([-0.3, -0.2, 0.1]), false, true, 20.0) && !m.step(belt, false, true, 20.0 + early));
            assert_eq!(m.in_hand(), takes);
        }
        // The gun is put away.
        assert!(!m.step(belt, false, false, 8.0) && !m.step(belt, false, true, 8.1) && !m.step(None, false, true, 8.2) && !m.step(rifle, false, true, 8.3));
        // Closed just before it was over the shoulder.
        let up = gun([-0.2, 0.25, 0.3]);
        let mut m = Magazine::default();
        assert!(!m.step(up, false, false, 0.0) && !m.step(up, false, true, 0.1) && !m.in_hand());
        assert!(!m.step(up, true, true, 0.3) && m.in_hand() && m.step(rifle, false, true, 1.0));
        assert!(over_the_shoulder([0.18, -0.15, -0.1]) && !over_the_shoulder([0.1, -0.2, 0.3]) && !over_the_shoulder([-0.2, -0.1, -0.1]));
    }

    #[test]
    fn a_swing_ahead_hits_once_and_waving_or_pulling_back_does_not() {
        let hits = |v: [f32; 3], seconds: f32| {
            let (mut swing, mut hits) = (Swing::default(), 0);
            for i in 0..(seconds / DT) as u32 {
                let t = i as f32 * DT;
                let hand = [v[0] * t, -0.2 + v[1] * t, 0.3 + v[2] * t];
                hits += u32::from(swing.step(Some(hand), t).is_some());
            }
            hits
        };
        assert_eq!(hits([0.0, 0.0, 3.0], 0.2), 1);
        assert_eq!(hits([3.0, 0.0, 0.3], 0.2), 1);
        assert_eq!(hits([0.0, 0.0, 1.5], 0.3), 0);
        assert_eq!(hits([0.0, 3.0, 0.5], 0.2), 0);
        assert_eq!(hits([0.0, 0.0, -3.0], 0.2), 0);
        let mut jump = Swing::default();
        jump.step(Some([0.0; 3]), 0.0);
        assert!(jump.step(Some([0.0, 0.0, 1.0]), 0.011).is_none(), "a tracking jump");
    }
}
