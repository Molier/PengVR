//! A panel that stays put while the head moves a little and glides after it when it goes further: the title's
//! interface in the headset. Fixed to the head its edges cannot be looked at; fixed to the room it gets lost.

#![forbid(unsafe_code)]

use crate::motion::steer::wrap;

/// Further than this from where the panel is, in heading (radians) or place (metres), it comes along.
const LOOSE_YAW: f32 = 0.5;
const LOOSE_M: f32 = 0.35;
/// It stops this near.
const THERE_YAW: f32 = 0.03;
const THERE_M: f32 = 0.02;
/// The share of the way gone in a second is 1 - e^-RATE.
const RATE: f32 = 5.0;

/// The place and heading (left positive) the panel hangs before.
#[derive(Clone, Copy, Debug, Default)]
pub struct Follow {
    at: Option<([f32; 3], f32)>,
    moving: bool,
}

impl Follow {
    /// The head now, and `dt` seconds since the last call; gives where the panel hangs from.
    pub fn step(&mut self, head: [f32; 3], yaw: f32, dt: f32) -> ([f32; 3], f32) {
        let (place, heading) = *self.at.get_or_insert((head, yaw));
        let away: [f32; 3] = std::array::from_fn(|i| head[i] - place[i]);
        let turn = wrap(yaw - heading);
        let far = away.iter().map(|d| d * d).sum::<f32>().sqrt();
        self.moving = if self.moving {
            turn.abs() > THERE_YAW || far > THERE_M
        } else {
            turn.abs() > LOOSE_YAW || far > LOOSE_M
        };
        if self.moving {
            let share = 1.0 - (-RATE * dt.clamp(0.0, 0.1)).exp();
            self.at = Some((std::array::from_fn(|i| place[i] + away[i] * share), wrap(heading + turn * share)));
        }
        self.at.unwrap_or((head, yaw))
    }

    /// The next step puts it straight before the head.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_moves_leave_it_and_a_turn_brings_it_along() {
        let mut follow = Follow::default();
        assert_eq!(follow.step([0.0, 1.6, 0.0], 0.2, 0.01), ([0.0, 1.6, 0.0], 0.2));
        assert_eq!(follow.step([0.1, 1.6, 0.0], 0.5, 0.01), ([0.0, 1.6, 0.0], 0.2));
        let mut last = 0.2;
        for _ in 0..200 {
            let (_, yaw) = follow.step([0.1, 1.6, 0.0], 1.4, 0.011);
            assert!(yaw >= last && yaw <= 1.4);
            last = yaw;
        }
        assert!((last - 1.4).abs() < 0.04);
        // There, so it rests again.
        assert_eq!(follow.step([0.1, 1.6, 0.0], 1.2, 0.011).1, last);
    }

    #[test]
    fn it_goes_the_short_way_round() {
        let mut follow = Follow::default();
        follow.step([0.0; 3], 3.0, 0.01);
        let (_, yaw) = follow.step([0.0; 3], -2.6, 0.05);
        assert!(yaw > 3.0 || yaw < -2.6, "{yaw}");
    }
}
