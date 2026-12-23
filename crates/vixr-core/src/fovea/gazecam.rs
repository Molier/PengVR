//! The gaze camera by turns (`[vr] gaze_cam`): the title draws one view a tick. Most ticks it is a narrow one turned to
//! where the wearer looks, as dense as a flat screen's; now and then a wide one for all the rest. The present lays the
//! newest of both on one picture, the wide camera's (`pengvin-gpu/src/external/turns.comp`).
//!
//! Drawing the surround less often than the gaze and moving it in between is the idea of Temporal Foveated Rendering
//! (Meta, VRST 2023; only its abstract was read). The code is ours.

use crate::stereo::camera::{Basis, compose};
use crate::stereo::orient::{qconj, qmul, qnorm, qrot};
use crate::stereo::plate::{View, step};

/// The gaze may be so far from the narrow view's middle before the camera turns, degrees.
pub const REST_DEG: f32 = 10.0;
/// The wide view is drawn this much higher than it is shown: the head turns on until the next one.
pub const WIDER_DEG: f32 = 8.0;
/// A camera that went further than this between two ticks was a cut, metres.
const CUT_M: f32 = 5.0;

/// Whether tick `n` draws the wide view, for one in about `every` ticks.
///
/// The title moves its camera by a sub-pixel step that comes round every 32 frames (measured, xr-fovea's capture). A
/// view drawn every second or fourth tick would only ever see 16 or 8 of the steps, all to one side of the pixel, and
/// its upscaler would have little to work with. So 4 is two in seven, and other even numbers are one more.
pub fn wide(n: u64, every: u32) -> bool {
    match every {
        0..=3 => n.is_multiple_of(3),
        4 => matches!(n % 7, 0 | 3),
        _ => n.is_multiple_of(u64::from(every | 1)),
    }
}

/// Which way the narrow camera looks from the head: degrees right and up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Aim {
    pub right: f32,
    pub up: f32,
}

impl Aim {
    /// Where a direction of the head's space points.
    pub fn at([x, y, z]: [f32; 3]) -> Option<Self> {
        let aim = Self { right: x.atan2(-z).to_degrees(), up: y.atan2(x.hypot(z)).to_degrees() };
        ([x, y, z].iter().all(|v| v.is_finite()) && z < 0.0).then_some(aim)
    }

    /// The camera's orientation on a `head`: heading, then pitch, and no roll of its own.
    pub fn on(self, head: [f32; 4]) -> [f32; 4] {
        let half = |deg: f32| (deg.to_radians() * 0.5).sin_cos();
        let ((ys, yc), (ps, pc)) = (half(-self.right), half(self.up));
        qnorm(qmul(head, qmul([0.0, ys, 0.0, yc], [ps, 0.0, 0.0, pc])))
    }

    fn apart(self, other: Self) -> f32 {
        ((self.right - other.right) * self.up.to_radians().cos()).hypot(self.up - other.up)
    }
}

/// The narrow camera stands still while the gaze is near its middle and goes there at once when it leaves: each move
/// uncovers a border with no history, so few large ones are better than many small ones, and the border is where the
/// wearer does not look.
#[derive(Clone, Copy, Debug, Default)]
pub struct Steer {
    aim: Option<Aim>,
}

impl Steer {
    /// `middle_up` is the wide camera's pitch, `most` how far right and up the narrow one may turn from the wide one's
    /// middle. True when the camera moved.
    pub fn follow(&mut self, gaze: [f32; 3], middle_up: f32, most: [f32; 2]) -> (Aim, bool) {
        let look = Aim::at(gaze).unwrap_or(Aim { right: 0.0, up: middle_up });
        let [side, up] = most.map(|deg| deg.max(0.0));
        let held = |aim: Aim| Aim { right: aim.right.clamp(-side, side), up: aim.up.clamp(middle_up - up, middle_up + up) };
        let want = held(look);
        match self.aim {
            // At its furthest it cannot come nearer, however far the look is.
            Some(aim) if aim.apart(want) <= REST_DEG && held(aim) == aim => (aim, false),
            _ => {
                self.aim = Some(want);
                (want, true)
            }
        }
    }
}

/// How far the narrow camera may turn with its picture still inside the wide one's: right and up, degrees.
pub fn room(wide_vfov_deg: f32, narrow_vfov_deg: f32, aspect: f32) -> [f32; 2] {
    let side = |vfov: f32| (aspect * (vfov.to_radians() * 0.5).tan()).atan().to_degrees();
    [(side(wide_vfov_deg) - side(narrow_vfov_deg)).max(0.0), (0.5 * (wide_vfov_deg - narrow_vfov_deg)).max(0.0)]
}

/// Pixels a unit of tangent, for a picture so many pixels high.
pub fn focal(height: u32, fov_y: f32) -> f32 {
    0.5 * height as f32 / (0.5 * fov_y).tan()
}

/// The rows of a camera at the same place that looks along `to` where the one with `rows` looks along `from`.
pub fn turned(rows: &Basis, from: [f32; 4], to: [f32; 4]) -> Basis {
    compose(rows, qmul(qconj(from), to), [0.0; 3]).0
}

/// [`step`] for a shader: two rows of the turn with the move in the fourth lane, and the third row's move. The third
/// row is the first two's cross product. None for a cut.
pub fn packed(now: &View, before: &View) -> Option<([[f32; 4]; 2], f32)> {
    let [a, b, c] = step(now, before)?;
    let far = now.position.iter().zip(before.position).map(|(a, b)| (a - b) * (a - b)).sum::<f32>().sqrt();
    (far <= CUT_M).then_some(([a, b], c[3]))
}

/// A gaze to test with: `right,up,seconds` in degrees, one after the other with `;` between, over and over.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Script(Vec<[f32; 3]>);

impl Script {
    /// None when it is empty or no script.
    pub fn parse(text: &str) -> Option<Self> {
        let stop = |part: &str| -> Option<[f32; 3]> {
            let numbers: Vec<f32> = part.split(',').map(|n| n.trim().parse().ok()).collect::<Option<_>>()?;
            let [right, up, seconds] = numbers.try_into().ok()?;
            (right.abs() <= 60.0 && up.abs() <= 60.0 && seconds > 0.0 && seconds.is_finite()).then_some([right, up, seconds])
        };
        let stops: Vec<_> = text.split(';').filter(|part| !part.trim().is_empty()).map(stop).collect::<Option<_>>()?;
        (!stops.is_empty()).then_some(Self(stops))
    }

    /// The gaze `seconds` after the start, a direction of the head's space, and which stop it is.
    pub fn look(&self, seconds: f32) -> ([f32; 3], usize) {
        let whole: f32 = self.0.iter().map(|stop| stop[2]).sum();
        let mut left = seconds.max(0.0) % whole;
        let mut at = 0;
        while at + 1 < self.0.len() && left >= self.0[at][2] {
            left -= self.0[at][2];
            at += 1;
        }
        let [right, up, _] = self.0[at];
        (qrot(Aim { right, up }.on([0.0, 0.0, 0.0, 1.0]), [0.0, 0.0, -1.0]), at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stereo::orient::dst_to_src;

    const AHEAD: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
    const EAST: Basis = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];

    fn close(a: [f32; 3], b: [f32; 3]) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4), "{a:?} is not {b:?}");
    }

    #[test]
    fn both_views_get_every_sub_pixel_step() {
        for every in [3, 4, 5, 6, 7] {
            for which in [true, false] {
                let steps: std::collections::BTreeSet<u64> = (0..32 * 7 * 5 * 3).filter(|&n| wide(n, every) == which).map(|n| n % 32).collect();
                assert_eq!(steps.len(), 32, "every {every}, wide {which}");
            }
        }
        let share = |every| (0..420).filter(|&n| wide(n, every)).count();
        assert_eq!([3, 4, 5].map(share), [140, 120, 84]);
        // Never two in a row, and the first tick has a surround.
        assert!([3, 4, 5].iter().all(|&every| wide(0, every) && (0..420).all(|n| !(wide(n, every) && wide(n + 1, every)))));
    }

    #[test]
    fn the_camera_waits_for_the_gaze_to_leave_its_middle() {
        let mut steer = Steer::default();
        let gaze = |right, up| qrot(Aim { right, up }.on(AHEAD), [0.0, 0.0, -1.0]);
        let room = [22.0, 20.0];
        assert_eq!(steer.follow(gaze(0.0, -5.0), -5.0, room).1, true);
        let (aim, moved) = steer.follow(gaze(8.0, -5.0), -5.0, room);
        assert!(!moved && aim.right.abs() < 1e-3);
        let (aim, moved) = steer.follow(gaze(15.0, 0.0), -5.0, room);
        assert!(moved && (aim.right - 15.0).abs() < 1e-3 && aim.up.abs() < 1e-3, "{aim:?}");
        // Beyond its room it stops there, and does not move again for a look further out.
        let (aim, moved) = steer.follow(gaze(-40.0, 0.0), -5.0, room);
        assert!(moved && aim.right == -22.0);
        assert!(!steer.follow(gaze(-50.0, 0.0), -5.0, room).1);
        // No gaze: the middle of the wide view.
        assert_eq!(steer.follow([f32::NAN; 3], -5.0, room).0, Aim { right: 0.0, up: -5.0 });
    }

    #[test]
    fn the_narrow_view_stays_in_the_wide_one() {
        let [side, up] = room(90.0, 50.0, 1.5);
        assert!((up - 20.0).abs() < 1e-3 && (side - 21.35).abs() < 0.1, "{side}");
        assert_eq!(room(50.0, 90.0, 1.5), [0.0, 0.0]);
    }

    #[test]
    fn a_turned_camera_looks_where_the_gaze_does() {
        let head = Aim { right: 20.0, up: 5.0 }.on(AHEAD);
        let gaze = qrot(Aim { right: 12.0, up: -9.0 }.on(AHEAD), [0.0, 0.0, -1.0]);
        let camera = Aim::at(gaze).unwrap().on(head);
        close(qrot(dst_to_src(camera, head), gaze), [0.0, 0.0, -1.0]);
        // The horizon stays level in it when the head is.
        assert!(qrot(Aim { right: 30.0, up: 20.0 }.on(AHEAD), [1.0, 0.0, 0.0])[1].abs() < 1e-6);
    }

    #[test]
    fn rows_turn_with_the_orientation() {
        // Facing east; a camera a quarter right of it faces south.
        let right = Aim { right: 90.0, up: 0.0 }.on(AHEAD);
        close(turned(&EAST, AHEAD, right)[1], [0.0, -1.0, 0.0]);
        let back = turned(&turned(&EAST, AHEAD, right), right, AHEAD);
        (0..3).for_each(|i| close(back[i], EAST[i]));
    }

    #[test]
    fn a_packed_step_keeps_the_third_row() {
        let head = Aim { right: 17.0, up: -8.0 }.on(AHEAD);
        let now = View { rows: turned(&EAST, AHEAD, head), position: [3000.0, -200.0, 30.0] };
        let before = View { rows: EAST, position: [2999.5, -200.25, 30.125] };
        let [a, b, c] = step(&now, &before).unwrap();
        let (rows, away) = packed(&now, &before).unwrap();
        assert_eq!((rows, away), ([a, b], c[3]));
        let cross = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        close(cross, [c[0], c[1], c[2]]);
        assert_eq!(packed(&now, &View { position: [2900.0, -200.0, 30.0], ..before }), None, "a cut");
    }

    #[test]
    fn a_scripted_gaze_goes_round() {
        let script = Script::parse("0,0,2; 20,-10,1;").unwrap();
        assert_eq!([0.0, 1.9, 2.1, 3.1, 5.5].map(|s| script.look(s).1), [0, 0, 1, 0, 1]);
        let aim = Aim::at(script.look(2.5).0).unwrap();
        assert!((aim.right - 20.0).abs() < 1e-3 && (aim.up + 10.0).abs() < 1e-3);
        assert!([" ", "", "1,2", "1,2,0", "a,b,c", "90,0,1"].iter().all(|text| Script::parse(text).is_none()));
    }
}
