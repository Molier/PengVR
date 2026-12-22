// Ported from Amusingdock25's larp-roomscale-vr (https://github.com/Amusingdock25/larp-roomscale-vr, commit e5931b8,
// GPL-3.0), `crates/larp-gpu/src/vr/play.rs` (`theatre_update`, `theatre_screen`): the delays, the screen's distance and
// width, its anchoring once at entry. The fade between the two is ours (its blink opens into the screen).
//! What the wearer sees while a scripted camera (or a menu, or loading) takes over: the title's own shot, without the
//! head pose, on a screen that stands in the room where the wearer looked when it began.

#![forbid(unsafe_code)]

use crate::ui::quad::{facing_pose, rotate, yaw_of};

/// A scripted camera must last this long (a draw of a weapon changes the camera for a moment).
pub const ENTER_S: f32 = 0.25;
/// An unknown play state (loading, a menu) must last this long.
pub const MENU_ENTER_S: f32 = 1.5;
pub const DIST_M: f32 = 3.0;
pub const WIDTH_DEG: f32 = 70.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    /// In the headset's level space: centre, half-width axis, half-height axis.
    pub centre: [f32; 3],
    pub half_width: [f32; 3],
    pub half_height: [f32; 3],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Cutscene {
    scripted_for: f32,
    unknown_for: f32,
    screen: Option<Screen>,
}

impl Cutscene {
    /// Call once a frame. `head`: orientation and position. `aspect`: the picture's height over width. While this
    /// gives a screen, draw the title's camera as it is (its own field of view, no head pose) onto it.
    pub fn step(
        &mut self,
        scripted: bool,
        play_known: bool,
        head: Option<([f32; 4], [f32; 3])>,
        aspect: f32,
        dt: f32,
    ) -> Option<Screen> {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.scripted_for = if scripted { self.scripted_for + dt } else { 0.0 };
        self.unknown_for = if play_known { 0.0 } else { self.unknown_for + dt };
        let want = self.scripted_for >= ENTER_S || self.unknown_for >= MENU_ENTER_S;
        // Out at once when both are over; a screen already up stays where it is while either lasts.
        if !scripted && play_known {
            self.screen = None;
        } else if self.screen.is_none() && want {
            self.screen = head.and_then(|(q, p)| place(q, p, aspect));
        }
        self.screen
    }
}

fn place(orientation: [f32; 4], position: [f32; 3], aspect: f32) -> Option<Screen> {
    let finite = orientation.iter().chain(&position).chain([&aspect]).all(|v| v.is_finite());
    if !finite || aspect <= 0.0 {
        return None;
    }
    let (_, centre) = facing_pose(orientation, position, DIST_M);
    let right = rotate(crate::ui::quad::yaw_quat(yaw_of(orientation)), [1.0, 0.0, 0.0]);
    let half = DIST_M * (WIDTH_DEG.to_radians() * 0.5).tan();
    Some(Screen {
        centre,
        half_width: right.map(|v| v * half),
        half_height: [0.0, half * aspect, 0.0],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 90.0;
    const HEAD: ([f32; 4], [f32; 3]) = ([0.0, 0.0, 0.0, 1.0], [0.0, 1.6, 0.0]);

    fn run(c: &mut Cutscene, scripted: bool, known: bool, seconds: f32) -> Option<Screen> {
        let mut out = None;
        for _ in 0..(seconds * 90.0).round() as u32 {
            out = c.step(scripted, known, Some(HEAD), 9.0 / 16.0, DT);
        }
        out
    }

    #[test]
    fn a_scripted_camera_gets_a_screen_after_a_quarter_second_and_loses_it_at_once() {
        let mut c = Cutscene::default();
        assert_eq!(run(&mut c, true, true, 0.2), None);
        let s = run(&mut c, true, true, 0.1).unwrap();
        assert!((s.centre[2] + 3.0).abs() < 1e-5 && (s.centre[1] - 1.6).abs() < 1e-5);
        assert!((s.half_width[0] - 2.1006).abs() < 1e-3 && (s.half_height[1] - 1.1816).abs() < 1e-3, "{s:?}");
        assert_eq!(run(&mut c, false, true, 0.02), None);
    }

    #[test]
    fn a_menu_needs_longer_and_the_screen_does_not_follow_the_head() {
        let mut c = Cutscene::default();
        assert_eq!(run(&mut c, false, false, 1.4), None);
        let s = run(&mut c, false, false, 0.2).unwrap();
        let turned = ([0.0, 1.0, 0.0, 0.0], [1.0, 1.6, 0.0]);
        assert_eq!(c.step(false, false, Some(turned), 0.5, DT), Some(s));
        assert_eq!(c.step(false, false, None, 0.5, DT), Some(s));
    }

    #[test]
    fn a_flicker_of_the_camera_shows_nothing() {
        let mut c = Cutscene::default();
        for _ in 0..20 {
            assert_eq!(run(&mut c, true, true, 0.15), None);
            assert_eq!(run(&mut c, false, true, 0.05), None);
        }
    }
}
