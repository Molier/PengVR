//! Taking a thing: two thresholds, which hand gets which thing, and the authored pose the hand goes to.
//! All lengths metres, times seconds. "devkit" is the Half-Life: Alyx reference kept outside the tree; the numbers
//! are behaviour and settings only, no Valve code.
//!
//! Sources: devkit `interactions/README.md` sections 1 and 4 and `interactions/numbers.md` (reach, sweep radii,
//! regrab pause); devkit `engine-notes/hand-interaction/README.md` (pose engage and disengage distances); grip
//! thresholds from Amusingdock25_larp-roomscale-vr e5931b8 `crates/larp-gpu/src/vr/doors.rs` (`GRIP_ON`,
//! `GRIP_OFF`, GPL-3.0); the early-press window is devkit `PORTING.md` part A (magazine grab).

use super::vec3;

/// `vr_hand_use_distance`, 6 in: a thing this close to the hand can be taken.
pub const REACH_M: f32 = 0.1524;
/// `vr_hand_use_sweep_radius`, 2 in: things this close win over everything farther.
pub const SWEEP_EXACT_M: f32 = 0.0508;
/// `vr_hand_use_sweep_radius_large`, 4 in: the second, generous ring.
pub const SWEEP_LARGE_M: f32 = 0.1016;
/// `vr_hand_regrab_time`: after letting go the hand takes nothing for this long.
pub const REGRAB_S: f32 = 0.25;
/// A grip closed this long before the thing was in reach still takes it.
pub const EARLY_PRESS_S: f32 = 0.25;
/// Grip value that closes.
pub const GRIP_ON: f32 = 0.6;
/// Grip value under which it opens again (looser than [`GRIP_ON`]).
pub const GRIP_OFF: f32 = 0.35;

/// A button or gesture value with a strict start and a looser end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Latch {
    pub on: f32,
    pub off: f32,
    down: bool,
}

impl Latch {
    pub const fn new(on: f32, off: f32) -> Self {
        Self {
            on,
            off,
            down: false,
        }
    }

    pub const fn grip() -> Self {
        Self::new(GRIP_ON, GRIP_OFF)
    }

    pub fn down(&self) -> bool {
        self.down
    }

    /// Returns (pressed this frame, released this frame). A non-finite value releases.
    pub fn step(&mut self, value: f32) -> (bool, bool) {
        let was = self.down;
        self.down = if was {
            value >= self.off
        } else {
            value >= self.on
        };
        (self.down && !was, was && !self.down)
    }
}

/// How far a thing is from each hand (surface distance, 0 inside), `None` if it cannot be taken by that hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub id: u64,
    pub distance: [Option<f32>; 2],
}

/// The thing a hand would take: nearest within the exact ring, else within the large ring, else within reach.
/// (The ring order is read from the variable names: exact first, generous second.) The ring only matters
/// against `current`, the thing already offered: it is kept while it stays in the same ring, so two neighbours do
/// not flicker.
pub fn pick(candidates: &[Candidate], hand: usize, current: Option<u64>) -> Option<u64> {
    let ring = |d: f32| {
        if d <= SWEEP_EXACT_M {
            0
        } else if d <= SWEEP_LARGE_M {
            1
        } else {
            2
        }
    };
    let mut best: Option<(u8, f32, u64)> = None;
    for c in candidates {
        let Some(d) = c.distance.get(hand).copied().flatten() else {
            continue;
        };
        if !(0.0..=REACH_M).contains(&d) {
            continue;
        }
        let key = (ring(d), if Some(c.id) == current { -1.0 } else { d }, c.id);
        if best.is_none_or(|b| (key.0, key.1) < (b.0, b.1)) {
            best = Some(key);
        }
    }
    best.map(|b| b.2)
}

/// What one frame of grabbing says.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GrabFrame {
    /// Thing under each free hand: shape the fingers, tick once when it changes.
    pub hover: [Option<u64>; 2],
    /// The hover changed to a new thing: a light pulse.
    pub tick: [bool; 2],
    pub took: [Option<u64>; 2],
    pub dropped: [Option<u64>; 2],
}

/// Both hands' grab state.
#[derive(Clone, Copy, Debug)]
pub struct Grab {
    grip: [Latch; 2],
    held: [Option<u64>; 2],
    hover: [Option<u64>; 2],
    pressed_at: [Option<f32>; 2],
    released_at: [Option<f32>; 2],
}

impl Default for Grab {
    fn default() -> Self {
        Self {
            grip: [Latch::grip(); 2],
            held: [None; 2],
            hover: [None; 2],
            pressed_at: [None; 2],
            released_at: [None; 2],
        }
    }
}

impl Grab {
    pub fn held(&self) -> [Option<u64>; 2] {
        self.held
    }

    /// Something else took the thing away (broken, forced detach, gone).
    pub fn force_drop(&mut self, hand: usize, now: f32) {
        if hand < 2 && self.held[hand].take().is_some() {
            self.released_at[hand] = Some(now);
            self.pressed_at[hand] = None;
        }
    }

    /// A pulled thing caught in the air goes straight into the hand.
    pub fn give(&mut self, hand: usize, id: u64) {
        if hand < 2 {
            self.held[hand] = Some(id);
        }
    }

    /// `grip[h]`: `None` if the hand is not tracked (it keeps what it holds). `two_handed(id)`: whether a second
    /// hand joins the hold; otherwise a second hand that takes a held thing gets it from the first.
    /// When both free hands close on one thing in one frame, the nearer hand gets it.
    pub fn step(
        &mut self,
        grip: [Option<f32>; 2],
        candidates: &[Candidate],
        now: f32,
        two_handed: impl Fn(u64) -> bool,
    ) -> GrabFrame {
        let mut out = GrabFrame::default();
        let mut want: [Option<(u64, f32)>; 2] = [None; 2];
        for h in 0..2 {
            let Some(value) = grip[h] else {
                continue;
            };
            let (pressed, released) = self.grip[h].step(value);
            if pressed {
                self.pressed_at[h] = Some(now);
            }
            if released {
                self.pressed_at[h] = None;
                if let Some(id) = self.held[h].take() {
                    out.dropped[h] = Some(id);
                    self.released_at[h] = Some(now);
                }
            }
            if self.held[h].is_some() {
                self.hover[h] = None;
                continue;
            }
            let paused = self.released_at[h].is_some_and(|t| now - t < REGRAB_S);
            let found = if paused {
                None
            } else {
                pick(candidates, h, self.hover[h])
            };
            out.tick[h] = found.is_some() && found != self.hover[h];
            self.hover[h] = found;
            out.hover[h] = found;
            let fresh = self.pressed_at[h].is_some_and(|t| now - t <= EARLY_PRESS_S);
            if let (true, Some(id)) = (fresh && self.grip[h].down(), found) {
                let d = candidates
                    .iter()
                    .find(|c| c.id == id)
                    .and_then(|c| c.distance[h])
                    .unwrap_or(f32::MAX);
                want[h] = Some((id, d));
            }
        }
        if let [Some(a), Some(b)] = want
            && a.0 == b.0
            && !two_handed(a.0)
        {
            want[if a.1 <= b.1 { 1 } else { 0 }] = None;
        }
        for h in 0..2 {
            let Some((id, _)) = want[h] else {
                continue;
            };
            let other = 1 - h;
            if self.held[other] == Some(id) && !two_handed(id) {
                self.held[other] = None;
                out.dropped[other] = Some(id);
                // Handed over, not thrown: no regrab pause for the giver.
            }
            self.held[h] = Some(id);
            self.pressed_at[h] = None;
            out.took[h] = Some(id);
            out.hover[h] = None;
        }
        out
    }
}

/// One authored place for a hand on a thing (`prop_handpose`): where, how the fingers sit, and how near it engages.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandPlace {
    pub position: [f32; 3],
    /// Thumb to pinky, 1 = fully closed.
    pub curls: [f32; 5],
    /// Engage distance.
    pub engage: f32,
    /// Let go of the pose past this distance (farther than `engage`).
    pub disengage: f32,
}

impl HandPlace {
    /// Alyx's support grip on all its guns: min 4.0, max 4.5, disengage 5.0 units (inches).
    pub const SUPPORT_ENGAGE_M: f32 = 0.1143;
    pub const SUPPORT_DISENGAGE_M: f32 = 0.127;
}

/// The authored place the hand takes: the nearest one in reach (a wheel has many fixed places, not a free angle);
/// `current` is kept until its disengage distance.
pub fn pick_place(places: &[HandPlace], hand: [f32; 3], current: Option<usize>) -> Option<usize> {
    let dist = |p: &HandPlace| vec3::length(vec3::sub(p.position, hand));
    if let Some(i) = current
        && places.get(i).is_some_and(|p| dist(p) <= p.disengage)
    {
        return Some(i);
    }
    places
        .iter()
        .enumerate()
        .map(|(i, p)| (i, dist(p), p.engage))
        .filter(|&(_, d, engage)| d <= engage)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|p| p.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(id: u64, l: f32, r: f32) -> Candidate {
        Candidate {
            id,
            distance: [Some(l), Some(r)],
        }
    }

    #[test]
    fn grip_closes_at_the_strict_value_and_opens_at_the_loose_one() {
        let mut l = Latch::grip();
        assert_eq!(l.step(0.59), (false, false));
        assert_eq!(l.step(0.60), (true, false));
        assert_eq!(l.step(0.36), (false, false));
        assert_eq!(l.step(0.34), (false, true));
        assert_eq!(l.step(f32::NAN), (false, false));
    }

    #[test]
    fn reach_is_six_inches_and_the_offer_does_not_flicker() {
        assert_eq!(pick(&[one(1, 0.16, 0.16)], 0, None), None);
        let two = [one(1, 0.14, 1.0), one(2, 0.13, 1.0)];
        assert_eq!(pick(&two, 0, None), Some(2));
        assert_eq!(pick(&two, 0, Some(1)), Some(1));
        // A thing in the exact ring beats the offered one farther out.
        let near = [one(1, 0.09, 1.0), one(2, 0.04, 1.0)];
        assert_eq!(pick(&near, 0, Some(1)), Some(2));
    }

    #[test]
    fn a_slightly_early_grip_still_takes_and_a_stale_one_does_not() {
        let mut g = Grab::default();
        let far = [one(1, 1.0, 1.0)];
        let near = [one(1, 0.05, 1.0)];
        g.step([Some(1.0), None], &far, 0.0, |_| false);
        assert_eq!(
            g.step([Some(1.0), None], &near, 0.2, |_| false).took[0],
            Some(1)
        );
        let mut g = Grab::default();
        g.step([Some(1.0), None], &far, 0.0, |_| false);
        assert_eq!(
            g.step([Some(1.0), None], &near, 0.3, |_| false).took[0],
            None
        );
    }

    #[test]
    fn the_nearer_hand_wins_and_the_other_can_take_it_over() {
        let mut g = Grab::default();
        let things = [one(1, 0.04, 0.02)];
        let f = g.step([Some(1.0), Some(1.0)], &things, 0.0, |_| false);
        assert_eq!(f.took, [None, Some(1)]);
        g.step([Some(0.0), Some(1.0)], &things, 0.1, |_| false);
        let f = g.step([Some(1.0), Some(1.0)], &things, 0.2, |_| false);
        assert_eq!(f.took, [Some(1), None]);
        assert_eq!(f.dropped, [None, Some(1)]);
    }

    #[test]
    fn two_handed_things_keep_both_hands() {
        let mut g = Grab::default();
        let f = g.step([Some(1.0), Some(1.0)], &[one(7, 0.0, 0.0)], 0.0, |_| true);
        assert_eq!(f.took, [Some(7), Some(7)]);
        assert_eq!(g.held(), [Some(7), Some(7)]);
    }

    #[test]
    fn nothing_is_taken_for_a_quarter_second_after_a_release() {
        let mut g = Grab::default();
        let t = [one(1, 0.0, 1.0)];
        g.step([Some(1.0), None], &t, 0.0, |_| false);
        assert_eq!(
            g.step([Some(0.0), None], &t, 1.0, |_| false).dropped[0],
            Some(1)
        );
        assert_eq!(g.step([Some(1.0), None], &t, 1.1, |_| false).took[0], None);
        g.step([Some(0.0), None], &t, 1.2, |_| false);
        assert_eq!(
            g.step([Some(1.0), None], &t, 1.26, |_| false).took[0],
            Some(1)
        );
    }

    #[test]
    fn a_lost_hand_keeps_its_hold() {
        let mut g = Grab::default();
        g.step([Some(1.0), None], &[one(1, 0.0, 1.0)], 0.0, |_| false);
        g.step([None, None], &[], 0.1, |_| false);
        assert_eq!(g.held()[0], Some(1));
    }

    #[test]
    fn the_hand_goes_to_the_nearest_authored_place_and_keeps_it_a_little_longer() {
        let at = |x: f32| HandPlace {
            position: [x, 0.0, 0.0],
            curls: [1.0; 5],
            engage: HandPlace::SUPPORT_ENGAGE_M,
            disengage: HandPlace::SUPPORT_DISENGAGE_M,
        };
        let places = [at(0.0), at(0.2)];
        assert_eq!(pick_place(&places, [0.12, 0.0, 0.0], None), Some(1));
        assert_eq!(pick_place(&places, [0.12, 0.0, 0.0], Some(0)), Some(0));
        assert_eq!(pick_place(&places, [0.13, 0.0, 0.0], Some(0)), Some(1));
    }
}
