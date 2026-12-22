// Translated from jokinclown1's gta6-vr-mod, src/vrprobe.c at 7f11c8d (MIT License, Copyright (c) 2026 jokinclown1):
// `rs_step` and `rs_learn`, its "room-scale drive" (v114, with the settling step of v115 and the wait of v125). The rules
// and the numbers are its own. VI-XR changes: seconds on one clock, names, and what it says when a step ends is a type.
// See THIRD-PARTY.md.
//! Walking in the room walks the character: when the head has left the place the body stands at, the title's own walk
//! brings the body under it.
//!
//! The left stick is pushed for the title until the body is there, so its walls, stairs and shadows hold. What the body
//! walked is taken off the head's offset by the host, and so the view stays where the head is. It lets go early by what
//! is still on its way: how far the body coasts, and how far a second of stick takes it, are learned from the steps.
//!
//! Lengths are the title's metres, on the level. Right and ahead are any level axes, the same for the offset, the stick
//! and every call of one step.

#![forbid(unsafe_code)]

/// The head this far from the body starts a step.
pub const START_M: f32 = 0.30;
/// A step back the way the last one came, soon after it, starts this much later: no hunting to and fro.
const BACK_MORE_M: f32 = 0.15;
const BACK_S: f32 = 3.0;
/// Once the body stands after a step, one short step more when the head is still this far off.
const SETTLE_M: f32 = 0.12;
const SETTLE_S: [f32; 2] = [0.3, 3.0];
/// Arrived: within this, or with what is on its way within the second.
const THERE_M: f32 = 0.08;
const COASTS_THERE_M: f32 = 0.06;
/// The least between two steps, the longest the coasting is watched.
const BETWEEN_S: f32 = 0.4;
const TAIL_S: f32 = 2.0;
/// Less than this walked in that time is a wall; then it rests.
const BLOCKED_M: f32 = 0.10;
const BLOCKED_S: f32 = 2.0;
const REST_S: f32 = 2.6;
const LONGEST_S: f32 = 30.0;
/// The head walking on faster than this, after a second, is a walk and not a step.
const WALKS_MPS: f32 = 0.3;
/// The stick of a step: always the same, so that what it does can be learned.
const STICK: f32 = 0.5;
const LEAD_S: f32 = 0.30;

/// Why a step ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    There,
    /// The wearer's own stick.
    Stick,
    /// Hardly moved: a wall.
    Blocked,
    /// Something else has the body now.
    Taken,
}

/// What the head and the body do now.
#[derive(Clone, Copy, Debug, Default)]
pub struct Now {
    /// The head's level offset from where the body stands, right and ahead.
    pub off: [f32; 2],
    /// How far the body has walked, all told: a running sum.
    pub walked: f32,
    /// First person on foot, with nothing else steering.
    pub free: bool,
    /// The wearer's own left stick is in use.
    pub stick: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Roomscale {
    on: Option<f32>,
    ended: Option<(f32, End)>,
    rest_until: f32,
    tail: bool,
    /// The way of the step, and the head's distance along it at the last call.
    way: [f32; 2],
    ahead: f32,
    at: Option<f32>,
    walked: f32,
    /// How fast the distance falls, and how fast the body goes.
    closing: f32,
    speed: f32,
    /// Stick-seconds given since the count began, and in all.
    given: f32,
    given_all: f32,
    /// What was on its way when that count began.
    on_its_way: f32,
    counted_from: f32,
    walked_from: f32,
    checked: (f32, f32),
    pushed: f32,
    settled: bool,
    /// At the end of the last step that arrived: the distance, the least since, the speed, the stick given.
    stop: (f32, f32, f32, f32),
    /// Learned: the coasting as seconds of speed, and metres a stick-second (0: not yet).
    lead: Option<f32>,
    pace: f32,
}

impl Roomscale {
    /// The last step's end, when it was at `now` or later than `since`.
    pub fn ended(&self) -> Option<(f32, End)> {
        self.ended
    }

    /// While a step goes on.
    pub fn walking(&self) -> bool {
        self.on.is_some()
    }

    /// Whether the body's own movement at `now` is the step's, coasting included: only that is taken off the head's
    /// offset. A body pushed about by something else keeps its view on it.
    pub fn owns(&self, now: f32) -> bool {
        self.on.is_some() || self.ended.is_some_and(|(at, _)| now - at < 0.6 || now - at < 2.5 && self.speed > 0.03)
    }

    fn learn(&mut self, walked: f32) {
        self.tail = false;
        let (stopped, least, speed, given) = self.stop;
        let coasted = stopped - least;
        let total = walked - self.walked_from;
        if speed > 0.15 {
            let lead = self.lead.unwrap_or(LEAD_S);
            self.lead = Some(lead + ((coasted / speed).clamp(0.05, 1.0) - lead) * 0.5);
        }
        if given > 0.05 && total > 0.1 {
            let pace = total / given;
            if pace > 0.3 && pace < 6.0 {
                self.pace = if self.pace > 0.0 { self.pace + (pace - self.pace) * 0.5 } else { pace };
            }
        }
    }

    fn end(&mut self, now: f32, why: End) {
        self.on = None;
        self.pushed = 0.0;
        self.ended = Some((now, why));
        self.rest_until = now + if why == End::Blocked { REST_S } else { 0.0 };
    }

    /// The left stick to give the title, right and ahead; `None` leaves it alone.
    pub fn step(&mut self, seen: &Now, now: f32) -> Option<[f32; 2]> {
        let Now { off, walked, free, stick } = *seen;
        if !off.iter().chain([&walked, &now]).all(|v| v.is_finite()) {
            self.on = None;
            return None;
        }
        let far = off[0].hypot(off[1]);
        let lead = self.lead.unwrap_or(LEAD_S);
        if self.on.is_some() && far > 0.15 {
            let way: [f32; 2] = std::array::from_fn(|i| self.way[i] + 0.15 * (off[i] / far - self.way[i]));
            let n = way[0].hypot(way[1]);
            if n > 0.1 {
                self.way = way.map(|v| v / n);
            }
        }
        // Below nothing once the body has passed the head.
        let along = off[0] * self.way[0] + off[1] * self.way[1];
        let dt = self.at.map_or(0.0, |at| now - at);
        let dt = if dt > 0.0 && dt < 0.2 {
            self.closing += ((self.ahead - along) / dt - self.closing) * 0.35;
            self.speed += ((walked - self.walked) / dt - self.speed) * 0.35;
            dt
        } else {
            (self.closing, self.speed) = (0.0, 0.0);
            0.0
        };
        (self.ahead, self.at, self.walked) = (along, Some(now), walked);
        let head_speed = (self.speed - self.closing).max(0.0);
        if self.on.is_some() {
            self.given += self.pushed * dt;
            self.given_all += self.pushed * dt;
        }
        let since_end = self.ended.map_or(f32::INFINITY, |(at, _)| now - at);
        if self.tail {
            self.stop.1 = self.stop.1.min(along);
            if stick || !free {
                self.tail = false;
            } else if since_end >= TAIL_S {
                self.learn(walked);
            }
        }
        if !free || stick {
            if self.on.is_some() {
                self.end(now, if stick { End::Stick } else { End::Taken });
            }
            return None;
        }
        let Some(started) = self.on else {
            self.start(off, far, along, since_end, now, walked);
            return self.on.map(|_| self.push(off, far, now, walked, head_speed, lead));
        };
        let walks = head_speed > WALKS_MPS && now - started > 1.0;
        if walks {
            (self.on_its_way, self.given, self.counted_from) = (self.speed * lead, 0.0, walked);
        }
        let coming = if self.pace > 0.0 {
            self.on_its_way + self.pace * self.given - (walked - self.counted_from)
        } else {
            self.closing.max(0.0) * lead
        }
        .max(0.0);
        // Not before the body has begun to move.
        let waits = walked - self.walked_from < 0.03 && now - started < 0.45;
        let there = far < THERE_M || !waits && along - coming < COASTS_THERE_M;
        if along < 0.0 || !walks && head_speed < WALKS_MPS && there {
            self.end(now, End::There);
            self.tail = true;
            self.stop = (along, along, self.speed, self.given_all);
            return None;
        }
        if now - self.checked.0 >= BLOCKED_S {
            if walked - self.checked.1 < BLOCKED_M || now - started > LONGEST_S {
                self.end(now, End::Blocked);
                return None;
            }
            self.checked = (now, walked);
        }
        Some(self.push(off, far, now, walked, head_speed, lead))
    }

    fn start(&mut self, off: [f32; 2], far: f32, along: f32, since_end: f32, now: f32, walked: f32) {
        let arrived = matches!(self.ended, Some((_, End::There)));
        let stands = self.speed < 0.05;
        let (need, settles) = if since_end < BACK_S && along < 0.0 {
            (START_M + BACK_MORE_M, false)
        } else if arrived && !self.settled && stands && since_end > SETTLE_S[0] && since_end < SETTLE_S[1] {
            (SETTLE_M, true)
        } else {
            (START_M, false)
        };
        if far <= need || now < self.rest_until || since_end < BETWEEN_S {
            return;
        }
        if self.tail && stands {
            self.learn(walked);
        }
        self.settled = settles;
        self.on = Some(now);
        self.tail = false;
        self.way = off.map(|v| v / far);
        self.ahead = far;
        (self.given, self.given_all, self.on_its_way) = (0.0, 0.0, 0.0);
        (self.counted_from, self.walked_from, self.checked) = (walked, walked, (now, walked));
    }

    /// A step has one steady stick. While the wearer walks on, more of it the further the head is, with the body behind
    /// by what it will coast, so that it comes to rest under the head.
    fn push(&mut self, off: [f32; 2], far: f32, now: f32, walked: f32, head_speed: f32, lead: f32) -> [f32; 2] {
        let on_for = now - self.on.unwrap_or(now);
        let mut m = if head_speed > WALKS_MPS && on_for > 1.0 {
            let trail = (head_speed * lead).min(0.30);
            (0.45 + (self.ahead - 0.10 - trail) * 1.5).clamp(0.30, 0.90)
        } else {
            STICK
        };
        if on_for > 1.0 && self.speed < 0.05 && walked - self.walked_from < 0.05 {
            // It does not move: more stick.
            m = m.max(0.45 + 0.25 * (on_for - 1.0).min(1.0));
        }
        self.pushed = m;
        off.map(|v| v / far.max(1e-3) * m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    /// A title whose body follows the stick with some inertia, at `pace` metres a second for a full stick.
    struct World {
        head: [f32; 2],
        body: [f32; 2],
        speed: [f32; 2],
        walked: f32,
        now: f32,
        pace: f32,
        drive: Roomscale,
        pushed: Option<[f32; 2]>,
    }

    impl World {
        fn new(pace: f32) -> Self {
            Self { head: [0.0; 2], body: [0.0; 2], speed: [0.0; 2], walked: 0.0, now: 0.0, pace, drive: Roomscale::default(), pushed: None }
        }
        fn run(&mut self, seconds: f32, stick: bool) -> u32 {
            let mut begun = 0;
            for _ in 0..(seconds / DT) as u32 {
                self.now += DT;
                let was = self.drive.walking();
                let off = std::array::from_fn(|i| self.head[i] - self.body[i]);
                self.pushed = self.drive.step(&Now { off, walked: self.walked, free: true, stick }, self.now);
                begun += u32::from(self.drive.walking() && !was);
                let want = self.pushed.unwrap_or_default().map(|v| v * self.pace);
                for i in 0..2 {
                    self.speed[i] += (want[i] - self.speed[i]) * (DT / 0.15);
                    self.body[i] += self.speed[i] * DT;
                }
                self.walked += self.speed[0].hypot(self.speed[1]) * DT;
            }
            begun
        }
        fn off(&self) -> f32 {
            (self.head[0] - self.body[0]).hypot(self.head[1] - self.body[1])
        }
    }

    #[test]
    fn leaning_leaves_the_body_and_a_step_brings_it_under_the_head() {
        for pace in [1.2, 2.0, 3.0] {
            let mut w = World::new(pace);
            w.head = [0.2, 0.1];
            assert_eq!(w.run(3.0, false), 0);
            assert_eq!(w.body, [0.0; 2]);
            for (n, to) in [[0.5, 0.4], [1.2, 0.4], [1.2, -0.5], [0.4, -0.9], [0.4, 0.2]].into_iter().enumerate() {
                w.head = to;
                let steps = w.run(5.0, false);
                assert!((1..=2).contains(&steps), "{pace} {n}: {steps} steps");
                assert!(w.off() < 0.16, "{pace} {n}: {}", w.off());
                assert!(!w.drive.walking());
            }
            assert_eq!(w.run(5.0, false), 0, "it comes to rest");
        }
    }

    #[test]
    fn walking_on_in_the_room_the_body_keeps_up() {
        let mut w = World::new(2.0);
        for _ in 0..240 {
            w.head[1] += 0.7 * DT;
            w.run(DT * 1.5, false);
        }
        assert!(w.off() < 0.75, "{}", w.off());
        w.run(4.0, false);
        assert!(w.off() < 0.16, "{}", w.off());
    }

    #[test]
    fn a_wall_ends_it_and_the_wearers_stick_always_wins() {
        let mut w = World::new(0.0);
        w.head = [0.0, 0.6];
        assert_eq!(w.run(2.5, false), 1);
        assert!(matches!(w.drive.ended(), Some((_, End::Blocked))) && w.pushed.is_none());
        assert_eq!(w.run(2.0, false), 0, "it rests");
        assert_eq!(w.run(1.5, false), 1);
        assert!(w.pushed.is_some());
        w.run(DT * 1.5, true);
        assert!(w.pushed.is_none() && matches!(w.drive.ended(), Some((_, End::Stick))));
    }

    #[test]
    fn only_the_steps_own_way_is_taken_off_the_head() {
        let mut w = World::new(2.0);
        assert!(!w.drive.owns(w.now));
        w.head = [0.5, 0.0];
        w.run(0.3, false);
        assert!(w.drive.owns(w.now));
        w.run(5.0, false);
        assert!(!w.drive.owns(w.now));
        assert_eq!(w.drive.step(&Now { off: [f32::NAN, 0.0], ..Now::default() }, w.now), None);
    }
}
