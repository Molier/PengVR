// Ported from Amusingdock25's larp-roomscale-vr (https://github.com/Amusingdock25/larp-roomscale-vr, commit e5931b8,
// GPL-3.0), `crates/larp-gpu/src/vr/play.rs` (the wrist gesture in `gestures`, `panel`): the test, its numbers and the
// card's size and place. The looser line that keeps it (FRIK's two thresholds, 0.75 and 0.6; alyx-vr-devkit
// PORTING.md section 12, "two thresholds everywhere") is added.
//! The wrist card: looked at as a watch is, the back of the left hand turned to the face.
//! [`crate::ui::wrist`] holds the layout of what is on it; this says when it shows and where.

#![forbid(unsafe_code)]

use crate::ui::quad::rotate;

/// The hand within this of the head, and not nearer than the second (a hand in the face is not looked at).
pub const NEAR_M: f32 = 0.55;
pub const TOO_NEAR_M: f32 = 0.08;
/// The head at most this far above the hand.
pub const BELOW_M: f32 = 0.45;
/// How squarely the back of the hand faces the head (cosine): to show, and to stay.
pub const FACE_IN: f32 = 0.55;
pub const FACE_OUT: f32 = 0.40;
pub const DWELL_S: f32 = 0.3;
/// A loss shorter than this does not count.
pub const HOLD_S: f32 = 0.3;
/// The card's half width, metres (0.30 m wide).
pub const HALF_WIDTH_M: f32 = 0.15;

#[derive(Clone, Copy, Debug, Default)]
pub struct WristGaze {
    since: Option<f32>,
    lost_for: f32,
    shown: bool,
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn unit(v: [f32; 3]) -> Option<([f32; 3], f32)> {
    let l = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    (l.is_finite() && l > 1e-6).then(|| (v.map(|x| x / l), l))
}

impl WristGaze {
    /// `head`: its position. `left`: the left grip's orientation and position (its +x points away from the palm).
    /// Gives whether the card shows.
    pub fn step(&mut self, head: Option<[f32; 3]>, left: Option<([f32; 4], [f32; 3])>, dt: f32) -> bool {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let looked = head.zip(left).is_some_and(|(head, (q, hand))| {
            let to_head = sub(head, hand);
            let Some((dir, d)) = unit(to_head) else { return false };
            let line = if self.shown { FACE_OUT } else { FACE_IN };
            let back = rotate(q, [1.0, 0.0, 0.0]);
            d < NEAR_M && d > TOO_NEAR_M && to_head[1] < BELOW_M && (0..3).map(|i| back[i] * dir[i]).sum::<f32>() > line
        });
        if looked {
            self.lost_for = 0.0;
            self.since = Some(self.since.map_or(0.0, |t| t + dt));
        } else {
            self.lost_for += dt;
            if self.lost_for > HOLD_S {
                self.since = None;
            }
        }
        self.shown = self.since.is_some_and(|t| t >= DWELL_S);
        self.shown
    }

    /// The card over the back of the hand, facing the head: centre, half-width axis, half-height axis, in the space of
    /// `head` and `hand`. `aspect`: the card's height over width.
    pub fn card(head: [f32; 3], hand: [f32; 3], aspect: f32) -> Option<[[f32; 3]; 3]> {
        let (to_head, _) = unit(sub(head, hand))?;
        let centre: [f32; 3] = std::array::from_fn(|i| hand[i] + to_head[i] * 0.04 + if i == 1 { 0.16 } else { 0.0 });
        let (f, _) = unit(sub(head, centre))?;
        let (right, _) = unit([f[2], 0.0, -f[0]])?;
        let up = [
            f[1] * right[2] - f[2] * right[1],
            f[2] * right[0] - f[0] * right[2],
            f[0] * right[1] - f[1] * right[0],
        ];
        Some([centre, right.map(|v| v * HALF_WIDTH_M), up.map(|v| v * HALF_WIDTH_M * aspect)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: [f32; 3] = [0.0, 1.6, 0.0];
    const HAND: [f32; 3] = [-0.1, 1.35, -0.3];

    /// A grip whose +x is turned `off` degrees away from the direction to the head.
    fn grip(off: f32) -> ([f32; 4], [f32; 3]) {
        let (d, _) = unit(sub(HEAD, HAND)).unwrap();
        // The turn taking +x to `d`, then `off` about the world's up.
        let (axis, w) = ([0.0, -d[2], d[1]], 1.0 + d[0]);
        let n = (axis[1] * axis[1] + axis[2] * axis[2] + w * w).sqrt();
        let q = [0.0, axis[1] / n, axis[2] / n, w / n];
        let (s, c) = (off.to_radians() * 0.5).sin_cos();
        let y = [c * q[0] + s * q[2], c * q[1] + s * q[3], c * q[2] - s * q[0], c * q[3] - s * q[1]];
        (y, HAND)
    }

    fn run(w: &mut WristGaze, left: Option<([f32; 4], [f32; 3])>, seconds: f32) -> bool {
        let mut shown = false;
        for _ in 0..(seconds * 90.0).round() as u32 {
            shown = w.step(Some(HEAD), left, 1.0 / 90.0);
        }
        shown
    }

    #[test]
    fn the_card_shows_after_a_look_of_0_3_s_and_survives_a_flicker() {
        let mut w = WristGaze::default();
        assert!(!run(&mut w, Some(grip(0.0)), 0.25));
        assert!(run(&mut w, Some(grip(0.0)), 0.1));
        assert!(run(&mut w, None, 0.0) || run(&mut w, Some(grip(0.0)), 0.02));
        run(&mut w, None, 0.2);
        assert!(run(&mut w, Some(grip(0.0)), 0.02));
        assert!(!run(&mut w, None, 0.5));
    }

    #[test]
    fn a_looser_line_keeps_it_than_opens_it() {
        let mut w = WristGaze::default();
        assert!(!run(&mut w, Some(grip(75.0)), 1.0));
        assert!(run(&mut w, Some(grip(0.0)), 0.4));
        assert!(run(&mut w, Some(grip(75.0)), 1.0));
        assert!(!run(&mut w, Some(grip(110.0)), 1.0));
    }

    #[test]
    fn the_card_stands_over_the_hand_and_faces_the_head() {
        let [c, u, v] = WristGaze::card(HEAD, HAND, 0.625).unwrap();
        assert!(c[1] > HAND[1] + 0.15);
        assert!((u.iter().map(|x| x * x).sum::<f32>().sqrt() - 0.15).abs() < 1e-5 && u[1] == 0.0);
        assert!(v[1] > 0.0 && u[0] > 0.0);
        assert_eq!(WristGaze::card(HEAD, HEAD, 0.625), None);
    }
}
