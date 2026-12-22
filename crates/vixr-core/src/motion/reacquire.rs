// Adapted from cyberpunk-vr-port rust/crates/cvr-body/src/reacquire.rs at f5a2684 (MIT), whose spring is Unity's
// SmoothDamp (Game Programming Gems 4, 1.10). VI-XR changes: on the arms' wrist target, a limit to how long a lost hand
// is kept, and no C layout. See THIRD-PARTY.md.
//! A hand that loses tracking stays where it was for a moment, and glides to where it is when it comes back.
//!
//! On the first pose after a gap the way from the pose last given to the new one is kept as an offset, whose weight goes
//! from 1 to 0 by a critically damped spring: the hand follows the controller from the first frame, and the jump is spread
//! over a few tenths of a second.

#![forbid(unsafe_code)]

use super::grip_target::WristTarget;
use super::qmath::{Q, V3, quat_conj, quat_mul, quat_norm};

const SMOOTH_S: f32 = 0.12;
/// Gaps shorter than this end without a glide.
const GAP_S: f32 = 0.1;
/// A hand away for longer is given up: the title's own arm is drawn again.
const KEEP_S: f32 = 1.0;
/// Jumps smaller than this (metres, and radians) need no glide.
const NOTICED: [f32; 2] = [0.002, 0.01];

#[derive(Clone, Copy, Debug, Default)]
pub struct Reacquire {
    last: Option<WristTarget>,
    /// How long the hand has been away.
    gap: f32,
    offset: Option<(V3, Q)>,
    weight: f32,
    speed: f32,
}

/// `weight` towards 0, one step.
fn damp(weight: f32, speed: &mut f32, dt: f32) -> f32 {
    let omega = 2.0 / SMOOTH_S;
    let x = omega * dt;
    let decay = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
    let temp = (*speed + omega * weight) * dt;
    *speed = (*speed - omega * temp) * decay;
    let out = (weight + temp) * decay;
    if out < 0.01 { 0.0 } else { out }
}

impl Reacquire {
    /// Where the hand is drawn; `None` when it is not known, or no longer.
    pub fn step(&mut self, tracked: Option<WristTarget>, dt: f32) -> Option<WristTarget> {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        let Some(now) = tracked else {
            self.gap += dt;
            if self.gap > KEEP_S {
                *self = Self::default();
            }
            return self.last;
        };
        if let Some(last) = self.last
            && self.gap >= GAP_S
        {
            let by: V3 = std::array::from_fn(|i| last.wrist[i] - now.wrist[i]);
            let mut turn = quat_mul(&last.rotation, &quat_conj(&now.rotation));
            if turn[3] < 0.0 {
                turn = turn.map(|c| -c);
            }
            let far = by.iter().map(|c| c * c).sum::<f32>().sqrt();
            if far > NOTICED[0] || 2.0 * turn[3].min(1.0).acos() > NOTICED[1] {
                (self.offset, self.weight, self.speed) = (Some((by, turn)), 1.0, 0.0);
            }
        }
        self.gap = 0.0;
        let mut out = now;
        if let Some((by, turn)) = self.offset {
            self.weight = damp(self.weight, &mut self.speed, dt);
            let w = self.weight;
            if w == 0.0 {
                self.offset = None;
            } else {
                out.wrist = std::array::from_fn(|i| now.wrist[i] + by[i] * w);
                let mut part = [turn[0] * w, turn[1] * w, turn[2] * w, 1.0 + (turn[3] - 1.0) * w];
                quat_norm(&mut part);
                out.rotation = quat_mul(&part, &now.rotation);
            }
        }
        self.last = Some(out);
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 45.0;

    fn hand(x: f32, turn: f32) -> WristTarget {
        let (s, c) = (turn / 2.0).sin_cos();
        WristTarget { wrist: [x, 0.4, 1.2], rotation: [0.0, 0.0, s, c] }
    }

    #[test]
    fn a_tracked_hand_is_passed_on_as_it_is_and_an_unknown_one_is_not_made_up() {
        let mut r = Reacquire::default();
        assert_eq!(r.step(None, DT), None);
        assert_eq!(r.step(Some(hand(0.1, 0.0)), DT), Some(hand(0.1, 0.0)));
        assert_eq!(r.step(Some(hand(0.5, 1.0)), DT), Some(hand(0.5, 1.0)), "a fast hand is no gap");
    }

    #[test]
    fn a_lost_hand_waits_and_glides_back() {
        let mut r = Reacquire::default();
        r.step(Some(hand(0.1, 0.0)), DT);
        for _ in 0..10 {
            assert_eq!(r.step(None, DT), Some(hand(0.1, 0.0)));
        }
        let (mut last, mut frames) = (0.1f32, 0);
        loop {
            let now = r.step(Some(hand(0.4, 0.8)), DT).unwrap();
            let step = now.wrist[0] - last;
            assert!((-1e-4..0.13).contains(&step), "no snap and no way back: {step}");
            assert!((now.rotation.iter().map(|c| c * c).sum::<f32>() - 1.0).abs() < 1e-3);
            (last, frames) = (now.wrist[0], frames + 1);
            if now == hand(0.4, 0.8) {
                break;
            }
            assert!(frames < 45, "there within a second");
        }
        assert!(frames > 5);
    }

    #[test]
    fn a_hand_away_for_long_is_the_titles_again() {
        let mut r = Reacquire::default();
        r.step(Some(hand(0.1, 0.0)), DT);
        assert!((0..50).map(|_| r.step(None, DT)).last().unwrap().is_none());
        assert_eq!(r.step(Some(hand(0.4, 0.0)), DT), Some(hand(0.4, 0.0)), "and starts where it is");
    }
}
