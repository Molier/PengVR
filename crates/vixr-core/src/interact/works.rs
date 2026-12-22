//! Levers, valves, windows, doors and drawers as one thing: the object has an authored movement, and while it is
//! held the movement is set to wherever its handle comes nearest to the hand. Only the hand's position drives it.
//! Lengths metres; `t` is the share of the movement, 0 closed to 1 fully open.
//!
//! Source: the Half-Life: Alyx reference kept outside the tree ("devkit"), `interactions/README.md` section 4 (the
//! developer commentary's description, the end stops that count early, the re-arm distance, the locked give, the door
//! handle distances) and `interactions/numbers.md` (Doors). Own code.

use super::vec3::{add, dot, is_finite, length, scale, sub};

/// `vr_door_handle_interact_start_distance` and `..._hold_distance`: strict to take, loose to keep.
pub const TAKE_M: f32 = 0.1524;
pub const HOLD_M: f32 = 0.381;
/// `LimitLocked`: a locked lever still gives this much.
pub const LOCKED_GIVE: f32 = 0.15;

/// An end or notch that does something once: `at` counts before the real end (0.91 to 0.95), and it fires again only
/// after the movement went back by `rearm`.
#[derive(Clone, Copy, Debug)]
pub struct Stop {
    pub at: f32,
    pub rearm: f32,
    /// Fires going up (true) or going down.
    pub rising: bool,
    armed: bool,
}

impl Stop {
    pub const fn new(at: f32, rearm: f32, rising: bool) -> Self {
        Self {
            at,
            rearm,
            rising,
            armed: false,
        }
    }

    /// True the frame the movement reaches the stop.
    pub fn step(&mut self, t: f32) -> bool {
        let past = if self.rising {
            t - self.at
        } else {
            self.at - t
        };
        if past <= -self.rearm {
            self.armed = true;
        }
        let fire = self.armed && past >= 0.0;
        if fire {
            self.armed = false;
        }
        fire
    }
}

/// The handle's place along the movement: points at equal steps of `t` (two for a drawer, an arc's worth for a door).
pub fn handle_at(path: &[[f32; 3]], t: f32) -> Option<[f32; 3]> {
    let last = path.len().checked_sub(1)?;
    let x = t.clamp(0.0, 1.0) * last as f32;
    let i = (x as usize).min(last.saturating_sub(1));
    let (a, b) = (path[i], path[(i + 1).min(last)]);
    Some(add(a, scale(sub(b, a), x - i as f32)))
}

/// The `t` whose handle place is nearest the hand, among the stretch connected to `from` (searched no farther than
/// `reach` in `t` each way, so a path that comes back on itself is not jumped across).
pub fn nearest_t(path: &[[f32; 3]], hand: [f32; 3], from: f32, reach: f32) -> Option<f32> {
    let last = path.len().checked_sub(1)?;
    if last == 0 || !is_finite(hand) {
        return None;
    }
    let step = 1.0 / last as f32;
    let (lo, hi) = ((from - reach).max(0.0), (from + reach).min(1.0));
    let mut best: Option<(f32, f32)> = None;
    for i in 0..last {
        let (a, b) = (path[i], path[i + 1]);
        let t0 = i as f32 * step;
        if t0 + step < lo || t0 > hi {
            continue;
        }
        let ab = sub(b, a);
        let len2 = dot(ab, ab);
        let s = if len2 > 0.0 {
            dot(sub(hand, a), ab) / len2
        } else {
            0.0
        };
        let t = (t0 + s.clamp(0.0, 1.0) * step).clamp(lo, hi);
        let p = handle_at(path, t)?;
        let d = length(sub(p, hand));
        if best.is_none_or(|b| d < b.0) {
            best = Some((d, t));
        }
    }
    best.map(|b| b.1)
}

/// A circle's arc as a path: the handle at `closed` turned about `hinge` around the unit `axis` by up to `max_angle`
/// radians, for hinged doors and wheels.
pub fn arc_path<const N: usize>(
    hinge: [f32; 3],
    axis: [f32; 3],
    closed: [f32; 3],
    max_angle: f32,
) -> [[f32; 3]; N] {
    let r = sub(closed, hinge);
    std::array::from_fn(|i| {
        let (s, c) = (max_angle * i as f32 / (N.max(2) - 1) as f32).sin_cos();
        let turned = add(
            add(scale(r, c), scale(super::vec3::cross(axis, r), s)),
            scale(axis, dot(axis, r) * (1.0 - c)),
        );
        add(hinge, turned)
    })
}

/// A held or free movable thing.
#[derive(Clone, Copy, Debug, Default)]
pub struct Work {
    pub t: f32,
    held: bool,
    was_down: bool,
}

impl Work {
    pub const fn at(t: f32) -> Self {
        Self {
            t,
            held: false,
            was_down: false,
        }
    }

    pub fn held(&self) -> bool {
        self.held
    }

    /// `hand`: the holding hand's position and whether its grip is closed. Taken only by a grip that closes within
    /// [`TAKE_M`] of the handle; kept until the grip opens or the hand is past [`HOLD_M`]. `returns`: how much of the
    /// movement per second a released one springs back toward 0 (0 = stays). Returns the new `t`.
    pub fn step(
        &mut self,
        path: &[[f32; 3]],
        hand: Option<([f32; 3], bool)>,
        locked: bool,
        returns: f32,
        dt: f32,
    ) -> f32 {
        let distance = |p: [f32; 3]| handle_at(path, self.t).map(|h| length(sub(p, h)));
        let down = hand.is_some_and(|h| h.1);
        match hand {
            Some((p, true)) => {
                let d = distance(p).unwrap_or(f32::MAX);
                self.held = if self.held {
                    d <= HOLD_M
                } else {
                    !self.was_down && d <= TAKE_M
                };
            }
            _ => self.held = false,
        }
        self.was_down = down;
        if let (true, Some((p, _))) = (self.held, hand) {
            // A hand that moved by the whole hold distance in one frame still follows.
            if let Some(mut t) = nearest_t(path, p, self.t, 0.5) {
                if locked {
                    t = t.min(LOCKED_GIVE);
                }
                self.t = t;
            }
        } else if returns > 0.0 && dt > 0.0 {
            self.t = (self.t - returns * dt).max(0.0);
        }
        self.t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAWER: [[f32; 3]; 2] = [[0.0, 0.0, 0.0], [0.0, 0.0, 0.4]];

    #[test]
    fn a_drawer_follows_the_hand_along_its_track_only() {
        let mut w = Work::default();
        w.step(&DRAWER, Some(([0.1, 0.0, 0.0], true)), false, 0.0, 0.01);
        assert!(w.held());
        let t = w.step(&DRAWER, Some(([0.2, 0.1, 0.2], true)), false, 0.0, 0.01);
        assert!((t - 0.5).abs() < 1e-6, "{t}");
        assert!(w.held());
    }

    #[test]
    fn strict_to_take_loose_to_keep() {
        let mut w = Work::default();
        w.step(&DRAWER, Some(([0.16, 0.0, 0.0], true)), false, 0.0, 0.01);
        assert!(!w.held());
        // A grip already closed does not catch the handle by sweeping past it.
        w.step(&DRAWER, Some(([0.0; 3], true)), false, 0.0, 0.01);
        assert!(!w.held());
        w.step(&DRAWER, Some(([0.0; 3], false)), false, 0.0, 0.01);
        w.step(&DRAWER, Some(([0.0; 3], true)), false, 0.0, 0.01);
        assert!(w.held());
        w.step(&DRAWER, Some(([0.38, 0.0, 0.0], true)), false, 0.0, 0.01);
        assert!(w.held());
        w.step(&DRAWER, Some(([0.39, 0.0, 0.0], true)), false, 0.0, 0.01);
        assert!(!w.held());
    }

    #[test]
    fn a_locked_one_gives_a_little_and_a_sprung_one_returns() {
        let mut w = Work::default();
        w.step(&DRAWER, Some(([0.0; 3], true)), true, 0.0, 0.01);
        assert_eq!(
            w.step(&DRAWER, Some(([0.0, 0.0, 0.3], true)), true, 0.0, 0.01),
            LOCKED_GIVE
        );
        assert!((w.step(&DRAWER, None, true, 1.0, 0.1) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn a_stop_fires_once_until_the_movement_goes_back() {
        let mut open = Stop::new(0.91, 0.25, true);
        assert!(!open.step(0.0));
        assert!(open.step(0.93));
        assert!(!open.step(0.8));
        assert!(!open.step(0.95));
        assert!(!open.step(0.6));
        assert!(open.step(0.92));
        let mut shut = Stop::new(0.04, 0.25, false);
        // Starting shut fires nothing.
        assert!(!shut.step(0.0));
        assert!(!shut.step(0.5));
        assert!(shut.step(0.03));
    }

    #[test]
    fn a_door_s_handle_goes_round_its_hinge() {
        let path: [[f32; 3]; 9] = arc_path([0.0; 3], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 1.134);
        let half = 1.134f32 / 2.0;
        let t = nearest_t(&path, [half.cos() * 1.2, half.sin() * 1.2, 0.3], 0.3, 0.5).unwrap();
        assert!((t - 0.5).abs() < 0.01, "{t}");
    }
}
