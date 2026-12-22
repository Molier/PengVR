// Translated from jokinclown1's gta6-vr-mod, src/vrprobe.c at 7f11c8d (MIT License, Copyright (c) 2026 jokinclown1):
// `bs20_neck` (the neck behind the eyes), the cap of `bs20_obj` and its v122 "eyes at the view". The numbers are its
// own. VI-XR changes: places are relative, the ease is here, and nothing of the title is touched. See THIRD-PARTY.md.
//! Where the player's drawn body stands: under the wearer's head, not where the title has it.
//!
//! The view goes wherever the wearer's head goes, and the character stays where it stands. A step back, or a chair that
//! rolled, puts the view into its chest or its neck. So the drawn body is moved level until its own eyes are the view's.
//! Looking down, the wearer's eyes go ahead of their neck: the body stays behind by that, and the chest is seen from
//! above and not from inside. Metres; tracking space is +x right, +y up, -z ahead.

#![forbid(unsafe_code)]

use crate::motion::qmath::quat_rotate_vec;

/// The neck from between the eyes.
const NECK_DOWN_M: f32 = 0.11;
const NECK_BACK_M: f32 = 0.08;
/// No further than this: beyond it the wearer has walked off, and a body that slides along is stranger.
const MOST_M: f32 = 0.60;
/// Given up from here on (a camera of a scene, or a place just jumped to).
const ELSEWHERE_M: f32 = 1.5;
const EASE_S: f32 = 0.3;

/// How far the neck is from where it is with a level gaze the same way, for a `head` turned so: right and back.
pub fn neck_back(head: [f32; 4]) -> [f32; 2] {
    let up = quat_rotate_vec(&head, &[0.0, 1.0, 0.0]);
    let back = quat_rotate_vec(&head, &[0.0, 0.0, 1.0]);
    let neck = [0, 2].map(|i| NECK_BACK_M * back[i] - NECK_DOWN_M * up[i]);
    let level = back[0].hypot(back[2]);
    // Straight up or down the gaze has no heading, the top of the head has.
    let from = if level > 0.3 { [back[0], back[2]] } else if back[1] > 0.0 { [-up[0], -up[2]] } else { [up[0], up[2]] };
    let n = from[0].hypot(from[1]);
    if !(n > 1e-3) {
        return [0.0; 2];
    }
    [0, 1].map(|i| neck[i] - NECK_BACK_M * from[i] / n)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OwnBody {
    share: f32,
    last: [f32; 2],
}

impl OwnBody {
    /// How far to move the drawn body, level: `off` is the view from the title's own eyes, `neck` what
    /// [`neck_back`] says of the head, both in the same axes. `None`: the body is the title's.
    pub fn step(&mut self, off: Option<([f32; 2], [f32; 2])>, dt: f32) -> [f32; 2] {
        let to = off.map(|(off, neck)| [off[0] + neck[0], off[1] + neck[1]]).filter(|to| to[0].hypot(to[1]) < ELSEWHERE_M);
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        self.share = (self.share + if to.is_some() { dt } else { -dt } / EASE_S).clamp(0.0, 1.0);
        if let Some(to) = to {
            let far = to[0].hypot(to[1]);
            self.last = to.map(|v| if far > MOST_M { v * MOST_M / far } else { v });
        }
        let share = self.share * self.share * (3.0 - 2.0 * self.share);
        self.last.map(|v| v * share)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pitched(deg: f32) -> [f32; 4] {
        let (s, c) = (deg.to_radians() * 0.5).sin_cos();
        [s, 0.0, 0.0, c]
    }

    #[test]
    fn looking_down_leaves_the_neck_behind_and_looking_round_does_not() {
        let (s, c) = 35f32.to_radians().sin_cos();
        for level in [pitched(0.0), [0.0, s, 0.0, c]] {
            assert!(neck_back(level).iter().all(|v| v.abs() < 1e-5));
        }
        let [right, back] = neck_back(pitched(-60.0));
        assert!(right.abs() < 1e-5 && (0.05..0.08).contains(&back), "{back}");
        // Past straight down it goes on the same way.
        let steep = [-75.0, -85.0, -95.0].map(|deg| neck_back(pitched(deg))[1]);
        assert!(steep.windows(2).all(|w| (w[0] - w[1]).abs() < 0.03) && steep.iter().all(|&b| b > 0.0), "{steep:?}");
    }

    #[test]
    fn the_body_comes_under_the_view_at_once_but_never_far_and_leaves_gently() {
        let mut body = OwnBody::default();
        for _ in 0..30 {
            body.step(Some(([0.0; 2], [0.0; 2])), 0.02);
        }
        assert!((body.step(Some(([0.0, -0.3], [0.0, -0.05])), 0.02)[1] + 0.35).abs() < 1e-5);
        let far = body.step(Some(([0.9, 0.0], [0.0; 2])), 0.02);
        assert!((far[0] - MOST_M).abs() < 1e-5);
        let mut last = far[0];
        for _ in 0..20 {
            let [x, _] = body.step(None, 0.02);
            assert!(x <= last && last - x < 0.08);
            last = x;
        }
        assert_eq!(last, 0.0);
        assert_eq!(OwnBody::default().step(Some(([3.0, 0.0], [0.0; 2])), 0.02), [0.0; 2]);
    }
}
