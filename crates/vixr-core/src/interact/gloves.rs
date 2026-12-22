//! Pulling a far thing to the hand, Half-Life: Alyx's way: point, close the hand to lock, flick, catch.
//! One [`Glove`] per hand. Lengths metres, times seconds, any world frame: `gravity` and `up` say which way is down.
//!
//! Source: the Half-Life: Alyx reference kept outside the tree ("devkit"): `engine-notes/gravity-gloves/README.md`
//! sections 1-4 (flick, launch solve, homing, catch) and `gravity-gloves/README.md` sections 1-5 and `numbers.md`
//! (aim cone, select and lock times). Behaviour and settings only; the code here is our own. Where the notes do not say
//! (how candidates are scored, what FOV "60" is measured from) the choice made is marked "ours".

use super::grab::{GRIP_ON, Latch};
use super::vec3::{add, cross, dot, is_finite, length, normalize, scale, sub};

/// `vr_hand_pull_mindist` 12 in and `vr_hand_pull_conelength` 400 in.
pub const MIN_M: f32 = 0.3048;
pub const MAX_M: f32 = 10.16;
/// `vr_hand_pull_cone` (cosine, 15 degrees) with its apex `vr_hand_pull_coneoffset` 10 in behind the hand.
pub const CONE_COS: f32 = 0.965;
pub const CONE_BACK_M: f32 = 0.254;
/// `vr_hand_pull_detach_cone` (cosine, 60 degrees): a locked thing is kept this far off the hand's aim.
pub const DETACH_COS: f32 = 0.5;
/// `vr_gg_fov_max_for_target`, `..._vert_...`: taken as half angles from the head's forward (ours).
pub const FOV_SIDE_DEG: f32 = 60.0;
pub const FOV_VERT_DEG: f32 = 70.0;
/// `vr_gg_target_select_time`, `vr_gg_target_change_time`, `vr_gg_lock_release_delay`.
pub const SELECT_S: f32 = 0.1;
pub const CHANGE_S: f32 = 0.1;
pub const LOCK_LINGER_S: f32 = 0.25;
/// Lock grip on Index controllers (`bindings_knuckles.json`): on 0.8, off 0.75.
pub const LOCK_ON: f32 = 0.8;
pub const LOCK_OFF: f32 = 0.75;
/// `vr_gg_pull_gesture_speed` 5 (the unit in/s is inferred): the change of hand velocity across the 8-sample history, divided by 8, in in/s,
/// so 40 in/s of change. HIGGS uses 1.2 m/s toward the hand.
pub const FLICK_DV_MPS: f32 = 40.0 * 0.0254;
const FLICK_SAMPLES: usize = 8;
/// Homing: `vr_hand_pull_acceleration_max` 500 in/s^2, `..._shutoff_time`, `..._start_time`.
pub const HOMING_MAX_MPS2: f32 = 12.7;
pub const HOMING_OFF_S: f32 = 0.05;
pub const HOMING_START_S: f32 = 0.6;
/// `vr_hand_pull_catch_vibrate_time`, and the 30 in inside which the warning pulse is given.
pub const WARN_S: f32 = 0.125;
pub const WARN_M: f32 = 0.762;
/// Caught within 10 in of the hand.
pub const CATCH_M: f32 = 0.254;
/// After the arrival time plus this the thing was missed and just falls.
pub const MISS_AFTER_S: f32 = 0.1;
/// The flight aims 6 in above the controller.
pub const AIM_ABOVE_M: f32 = 0.1524;

fn remap(x: f32, from: [f32; 2], to: [f32; 2]) -> f32 {
    let t = ((x - from[0]) / (from[1] - from[0])).clamp(0.0, 1.0);
    to[0] + (to[1] - to[0]) * t
}

/// Flight time for a pull over `distance`: 0.6 s at 2.54 m up to 0.8 s at 10.16 m.
pub fn flight_time(distance: f32) -> f32 {
    remap(distance, [2.54, 10.16], [0.6, 0.8])
}

/// Most the arc may bend toward the flick, radians: 20 degrees near (2.54 m) to 10 far (6.35 m).
pub fn bend_limit(distance: f32) -> f32 {
    remap(distance, [2.54, 6.35], [20.0, 10.0]).to_radians()
}

/// The launch velocity that carries `object` to `hand` (controller origin) in [`flight_time`], bent toward the flick
/// around the straight line by at most [`bend_limit`]. A downward flick bends as its upward mirror image.
/// Returns (velocity, flight time).
pub fn launch(
    object: [f32; 3],
    hand: [f32; 3],
    flick: [f32; 3],
    gravity: [f32; 3],
) -> Option<([f32; 3], f32)> {
    let g = normalize(gravity)?;
    let d = sub(add(hand, scale(g, -AIM_ABOVE_M)), object);
    let distance = length(d);
    let axis = normalize(d)?;
    if !is_finite(d) || !is_finite(flick) {
        return None;
    }
    let t = flight_time(distance);
    let mut v = sub(scale(d, 1.0 / t), scale(gravity, 0.5 * t));
    let flat = |x: [f32; 3]| normalize(sub(x, scale(axis, dot(x, axis))));
    let down = dot(flick, g);
    let flick = if down > 0.0 {
        sub(flick, scale(g, 2.0 * down))
    } else {
        flick
    };
    if let (Some(from), Some(to)) = (flat(v), flat(flick)) {
        let limit = bend_limit(distance);
        let angle = dot(cross(from, to), axis)
            .atan2(dot(from, to))
            .clamp(-limit, limit);
        let (s, c) = angle.sin_cos();
        v = add(
            add(scale(v, c), scale(cross(axis, v), s)),
            scale(axis, dot(axis, v) * (1.0 - c)),
        );
    }
    Some((v, t))
}

/// One step of the steering in flight: the new velocity. `remaining` is the time to the planned catch. Never pulls
/// downward beyond gravity; off in the last 50 ms; gentle at first and hard near the hand.
pub fn home(
    position: [f32; 3],
    velocity: [f32; 3],
    target: [f32; 3],
    remaining: f32,
    gravity: [f32; 3],
    dt: f32,
) -> [f32; 3] {
    if !(remaining > HOMING_OFF_S && dt > 0.0 && dt <= 0.1) {
        return velocity;
    }
    let Some(g) = normalize(gravity) else {
        return velocity;
    };
    let need = sub(scale(sub(target, position), 1.0 / remaining), velocity);
    let mut want = sub(
        scale(need, 1.0 / remaining),
        scale(gravity, 0.5 * remaining),
    );
    let down = dot(want, g);
    if down > 0.0 {
        want = sub(want, scale(g, down));
    }
    let Some(dir) = normalize(want) else {
        return velocity;
    };
    // Bias(x, 0.9): x^(ln 0.9 / ln 0.5).
    let x = (1.0 - remaining / HOMING_START_S).clamp(0.0, 1.0);
    let ramp = x.powf(0.9f32.ln() / 0.5f32.ln());
    let out = add(
        velocity,
        scale(dir, length(want).min(HOMING_MAX_MPS2) * ramp * dt),
    );
    if is_finite(out) { out } else { velocity }
}

/// Something that can be pulled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Far {
    pub id: u64,
    pub position: [f32; 3],
}

/// What a frame gives the glove.
#[derive(Clone, Copy, Debug)]
pub struct GloveInput<'a> {
    pub now: f32,
    /// Controller position, the direction it points, and its velocity (room velocity: without stick movement).
    pub hand: [f32; 3],
    pub pointing: [f32; 3],
    pub velocity: [f32; 3],
    pub grip: f32,
    pub head: [f32; 3],
    pub head_forward: [f32; 3],
    pub gravity: [f32; 3],
    /// The hand holds something (or a menu or a gun has it): no pulling.
    pub busy: bool,
    pub things: &'a [Far],
}

/// What the wiring does this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GloveEvent {
    Nothing,
    /// A new thing is offered: highlight it, light pulse.
    Highlight(u64),
    /// The hand closed on it: stronger highlight, pulse.
    Locked(u64),
    /// Give the thing this velocity now; it arrives in `time`.
    Launch {
        id: u64,
        velocity: [f32; 3],
        time: f32,
    },
    /// Warning pulse: it is about to arrive.
    Arriving(u64),
    /// Put it in the hand.
    Caught(u64),
    /// Stop steering it.
    Missed(u64),
}

#[derive(Clone, Copy, Debug, Default)]
enum Phase {
    #[default]
    Seek,
    Locked {
        id: u64,
        opened: Option<f32>,
    },
    Flight {
        id: u64,
        arrive: f32,
        warned: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Glove {
    phase: Phase,
    lock: Latch,
    offered: Option<u64>,
    pending: Option<(Option<u64>, f32)>,
    history: [(f32, [f32; 3]); FLICK_SAMPLES],
    filled: usize,
}

impl Default for Glove {
    fn default() -> Self {
        Self {
            phase: Phase::Seek,
            lock: Latch::new(LOCK_ON, LOCK_OFF),
            offered: None,
            pending: None,
            history: [(0.0, [0.0; 3]); FLICK_SAMPLES],
            filled: 0,
        }
    }
}

/// The thing the hand points at: inside the cone, in range, in view; the smallest angle wins (scoring ours).
pub fn aim(input: &GloveInput<'_>) -> Option<u64> {
    let pointing = normalize(input.pointing)?;
    let apex = sub(input.hand, scale(pointing, CONE_BACK_M));
    let down = normalize(input.gravity)?;
    let ahead = normalize(input.head_forward)?;
    let level = |v: [f32; 3]| sub(v, scale(down, dot(v, down)));
    let pitch = |v: [f32; 3]| (-dot(v, down)).atan2(length(level(v)));
    let mut best: Option<(f32, u64)> = None;
    for thing in input.things {
        let from_hand = length(sub(thing.position, input.hand));
        if !(MIN_M..=MAX_M).contains(&from_hand) {
            continue;
        }
        let (Some(ray), Some(seen)) = (
            normalize(sub(thing.position, apex)),
            normalize(sub(thing.position, input.head)),
        ) else {
            continue;
        };
        let cos = dot(ray, pointing);
        let side = match (normalize(level(seen)), normalize(level(ahead))) {
            (Some(a), Some(b)) => dot(a, b).clamp(-1.0, 1.0).acos(),
            _ => 0.0,
        };
        if cos < CONE_COS
            || side > FOV_SIDE_DEG.to_radians()
            || (pitch(seen) - pitch(ahead)).abs() > FOV_VERT_DEG.to_radians()
        {
            continue;
        }
        if best.is_none_or(|b| cos > b.0) {
            best = Some((cos, thing.id));
        }
    }
    best.map(|b| b.1)
}

impl Glove {
    pub fn locked(&self) -> Option<u64> {
        match self.phase {
            Phase::Locked { id, .. } => Some(id),
            _ => None,
        }
    }

    pub fn in_flight(&self) -> Option<u64> {
        match self.phase {
            Phase::Flight { id, .. } => Some(id),
            _ => None,
        }
    }

    /// Time left of a flight, for [`home`].
    pub fn remaining(&self, now: f32) -> Option<f32> {
        match self.phase {
            Phase::Flight { arrive, .. } => Some(arrive - now),
            _ => None,
        }
    }

    /// The other hand launched it, or it is gone.
    pub fn forget(&mut self, id: u64) {
        if self.locked() == Some(id) || self.in_flight() == Some(id) {
            self.phase = Phase::Seek;
        }
        if self.offered == Some(id) {
            self.offered = None;
        }
    }

    /// The hand's change of velocity across the history, if it is speeding up.
    fn flick(&mut self, now: f32, velocity: [f32; 3]) -> Option<[f32; 3]> {
        self.history.rotate_left(1);
        self.history[FLICK_SAMPLES - 1] = (now, velocity);
        self.filled = (self.filled + 1).min(FLICK_SAMPLES);
        // Oldest sample not older than the history at 90 Hz, so a slow frame rate means the same.
        let oldest = self.history[FLICK_SAMPLES - self.filled..]
            .iter()
            .find(|s| now - s.0 <= 0.09)?
            .1;
        let change = sub(velocity, oldest);
        (length(change) > FLICK_DV_MPS && length(velocity) > length(oldest)).then_some(change)
    }

    pub fn step(&mut self, input: &GloveInput<'_>) -> GloveEvent {
        let flick = self.flick(input.now, input.velocity);
        let (pressed, _) = self.lock.step(input.grip);
        let find = |id: u64| input.things.iter().find(|t| t.id == id).copied();
        match self.phase {
            Phase::Flight { id, arrive, warned } => {
                let remaining = arrive - input.now;
                let Some(thing) = find(id) else {
                    self.phase = Phase::Seek;
                    return GloveEvent::Missed(id);
                };
                let distance = length(sub(thing.position, input.hand));
                // The distance bound on the timed catch is ours.
                let near_in_time = remaining <= 0.01 && distance <= WARN_M;
                if !input.busy && input.grip >= GRIP_ON && (distance <= CATCH_M || near_in_time) {
                    self.phase = Phase::Seek;
                    return GloveEvent::Caught(id);
                }
                if remaining < -MISS_AFTER_S {
                    self.phase = Phase::Seek;
                    return GloveEvent::Missed(id);
                }
                let warn = !warned && remaining <= WARN_S && distance <= WARN_M;
                self.phase = Phase::Flight {
                    id,
                    arrive,
                    warned: warned || warn,
                };
                if warn {
                    GloveEvent::Arriving(id)
                } else {
                    GloveEvent::Nothing
                }
            }
            Phase::Locked { id, opened } => {
                let opened = if self.lock.down() {
                    None
                } else {
                    Some(opened.unwrap_or(input.now))
                };
                let kept = opened.is_none_or(|t| input.now - t <= LOCK_LINGER_S);
                let on_it = find(id).filter(|thing| {
                    let to = normalize(sub(thing.position, input.hand));
                    match (to, normalize(input.pointing)) {
                        (Some(a), Some(b)) => dot(a, b) >= DETACH_COS,
                        _ => false,
                    }
                });
                let Some(thing) = on_it.filter(|_| kept && !input.busy) else {
                    // The flick itself turns the hand past the cone: still honour a flick of this frame.
                    let Some((thing, flick)) = find(id).zip(flick).filter(|_| kept && !input.busy)
                    else {
                        self.phase = Phase::Seek;
                        self.offered = None;
                        return GloveEvent::Nothing;
                    };
                    return self.fire(input, thing, flick);
                };
                if let Some(flick) = flick {
                    return self.fire(input, thing, flick);
                }
                self.phase = Phase::Locked { id, opened };
                GloveEvent::Nothing
            }
            Phase::Seek => {
                if input.busy {
                    (self.offered, self.pending) = (None, None);
                    return GloveEvent::Nothing;
                }
                let found = aim(input);
                let mut event = GloveEvent::Nothing;
                if found == self.offered {
                    self.pending = None;
                } else {
                    let since = match self.pending {
                        Some((p, since)) if p == found => since,
                        _ => input.now,
                    };
                    self.pending = Some((found, since));
                    let wait = if self.offered.is_none() {
                        SELECT_S
                    } else {
                        CHANGE_S
                    };
                    if input.now - since >= wait - 1e-4 {
                        (self.offered, self.pending) = (found, None);
                        event = found.map_or(GloveEvent::Nothing, GloveEvent::Highlight);
                    }
                }
                if let (true, Some(id)) = (pressed, self.offered) {
                    self.phase = Phase::Locked { id, opened: None };
                    return GloveEvent::Locked(id);
                }
                event
            }
        }
    }

    fn fire(&mut self, input: &GloveInput<'_>, thing: Far, flick: [f32; 3]) -> GloveEvent {
        let Some((velocity, time)) = launch(thing.position, input.hand, flick, input.gravity)
        else {
            self.phase = Phase::Seek;
            return GloveEvent::Nothing;
        };
        self.offered = None;
        self.phase = Phase::Flight {
            id: thing.id,
            arrive: input.now + time,
            warned: false,
        };
        GloveEvent::Launch {
            id: thing.id,
            velocity,
            time,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: [f32; 3] = [0.0, -9.81, 0.0];

    fn input<'a>(now: f32, grip: f32, velocity: [f32; 3], things: &'a [Far]) -> GloveInput<'a> {
        GloveInput {
            now,
            hand: [0.0, 1.2, 0.0],
            pointing: [0.0, 0.0, -1.0],
            velocity,
            grip,
            head: [0.0, 1.6, 0.0],
            head_forward: [0.0, 0.0, -1.0],
            gravity: G,
            busy: false,
            things,
        }
    }

    const CAN: [Far; 1] = [Far {
        id: 5,
        position: [0.0, 0.5, -3.0],
    }];

    #[test]
    fn the_cone_and_range_are_alyx_s() {
        let at = |x: f32, z: f32| {
            let t = [Far {
                id: 1,
                position: [x, 1.2, z],
            }];
            aim(&input(0.0, 0.0, [0.0; 3], &t))
        };
        assert_eq!(at(0.0, -0.29), None);
        assert_eq!(at(0.0, -10.0), Some(1));
        assert_eq!(at(0.0, -10.3), None);
        // 15 degrees from the apex behind the hand: at 3 m that is 0.88 m to the side.
        assert_eq!(at(0.85, -3.0), Some(1));
        assert_eq!(at(0.92, -3.0), None);
    }

    #[test]
    fn flight_times_and_bend() {
        assert_eq!(flight_time(1.0), 0.6);
        assert_eq!(flight_time(10.16), 0.8);
        assert!((bend_limit(2.54).to_degrees() - 20.0).abs() < 1e-4);
        assert!((bend_limit(9.0).to_degrees() - 10.0).abs() < 1e-4);
    }

    #[test]
    fn a_straight_launch_lands_above_the_hand_and_a_side_flick_curves_it() {
        let (hand, object) = ([0.0, 1.2, 0.0], [0.0, 0.5, -3.0]);
        let (v, t) = launch(object, hand, [0.0; 3], G).unwrap();
        let end: [f32; 3] = std::array::from_fn(|i| object[i] + v[i] * t + 0.5 * G[i] * t * t);
        assert!(
            (end[1] - 1.3524).abs() < 1e-3 && end[2].abs() < 1e-3,
            "{end:?}"
        );
        let (right, _) = launch(object, hand, [2.0, 0.0, 0.0], G).unwrap();
        assert!(right[0] > 0.1, "{right:?}");
        let speed = |v: [f32; 3]| length(v);
        assert!((speed(right) - speed(v)).abs() < 1e-4);
        // A downward flick never bends the arc downward.
        let (down, _) = launch(object, hand, [0.0, -2.0, 0.0], G).unwrap();
        assert!(down[1] >= v[1] - 1e-4);
    }

    #[test]
    fn homing_is_capped_never_pulls_down_and_stops_at_the_end() {
        let v = home([0.0; 3], [0.0; 3], [0.0, 0.0, -5.0], 0.3, G, 0.01);
        assert!(
            length(v) <= 12.7 * 0.01 + 1e-6 && v[2] < 0.0 && v[1] >= 0.0,
            "{v:?}"
        );
        let v = home([0.0; 3], [0.0; 3], [0.0, -5.0, 0.0], 0.3, G, 0.01);
        assert!(v[1] >= 0.0);
        assert_eq!(home([0.0; 3], [1.0; 3], [0.0; 3], 0.04, G, 0.01), [1.0; 3]);
    }

    /// Offered after 0.1 s, locked by closing, launched by a flick, caught with the hand closed.
    #[test]
    fn point_squeeze_flick_catch() {
        let mut g = Glove::default();
        assert_eq!(
            g.step(&input(0.0, 0.0, [0.0; 3], &CAN)),
            GloveEvent::Nothing
        );
        assert_eq!(
            g.step(&input(0.1, 0.0, [0.0; 3], &CAN)),
            GloveEvent::Highlight(5)
        );
        assert_eq!(
            g.step(&input(0.11, 0.9, [0.0; 3], &CAN)),
            GloveEvent::Locked(5)
        );
        // Fast but steady is not a flick.
        for i in 0..20 {
            let t = 0.12 + i as f32 / 90.0;
            let v = [0.0, 0.0, if i < 10 { 0.1 * i as f32 } else { 1.0 }];
            assert_eq!(g.step(&input(t, 0.9, v, &CAN)), GloveEvent::Nothing, "{i}");
        }
        let e = g.step(&input(0.36, 0.9, [0.0, 2.5, 1.0], &CAN));
        let GloveEvent::Launch { id: 5, time, .. } = e else {
            panic!("{e:?}");
        };
        let near = [Far {
            id: 5,
            position: [0.0, 1.3, -0.5],
        }];
        let arrive = 0.36 + time;
        assert_eq!(
            g.step(&input(arrive - 0.1, 0.0, [0.0; 3], &near)),
            GloveEvent::Arriving(5)
        );
        let at = [Far {
            id: 5,
            position: [0.0, 1.25, -0.1],
        }];
        assert_eq!(
            g.step(&input(arrive - 0.05, 0.65, [0.0; 3], &at)),
            GloveEvent::Caught(5)
        );
    }

    #[test]
    fn an_open_hand_does_not_catch() {
        let mut g = Glove::default();
        g.step(&input(0.0, 0.0, [0.0; 3], &CAN));
        g.step(&input(0.1, 0.0, [0.0; 3], &CAN));
        g.step(&input(0.11, 0.9, [0.0; 3], &CAN));
        // The grip opens in the flick: still within the 0.25 s of the lock.
        let e = g.step(&input(0.2, 0.0, [0.0, 2.0, 1.0], &CAN));
        assert!(matches!(e, GloveEvent::Launch { .. }), "{e:?}");
        let at = [Far {
            id: 5,
            position: [0.0, 1.25, -0.1],
        }];
        assert_eq!(
            g.step(&input(0.7, 0.0, [0.0; 3], &at)),
            GloveEvent::Arriving(5)
        );
        assert_eq!(
            g.step(&input(1.5, 0.0, [0.0; 3], &at)),
            GloveEvent::Missed(5)
        );
    }

    #[test]
    fn the_lock_is_dropped_a_quarter_second_after_the_hand_opens() {
        let mut g = Glove::default();
        g.step(&input(0.0, 0.0, [0.0; 3], &CAN));
        g.step(&input(0.1, 0.0, [0.0; 3], &CAN));
        g.step(&input(0.11, 0.9, [0.0; 3], &CAN));
        g.step(&input(0.2, 0.0, [0.0; 3], &CAN));
        assert_eq!(g.locked(), Some(5));
        g.step(&input(0.46, 0.0, [0.0; 3], &CAN));
        assert_eq!(g.locked(), None);
    }
}
