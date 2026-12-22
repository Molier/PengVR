//! The controllers as the title's gamepad: what each hand's controls mean by what the player is doing.
//!
//! | control               | title pad           | instead, when                                          |
//! |-----------------------|---------------------|--------------------------------------------------------|
//! | left stick            | left stick          | on foot, turned to walk where the head looks           |
//! | right stick           | right stick         | steering: turns the body, the title gets none          |
//! | triggers, shoulders   | the same            | left-handed: the other hand's                          |
//! | Menu                  | Menu, on letting go | held 0.7 s: recentre                                   |
//! | right stick up, down  |                     | steering, no D-pad on the controllers: D-pad up, down  |
//! | hand moved            |                     | weapon wheel open: right stick                         |

/// Buttons as `pengvin-xr`'s `input::button` and the host's pads have them.
const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
pub const LEFT_SHOULDER: u32 = 0x400;
const RIGHT_SHOULDER: u32 = 0x800;

/// Held this long, Menu recentres.
const RECENTRE_S: f32 = 0.7;
/// How long a button is held for the title when we press it: longer than two of its slowest frames.
pub const TAP_S: f32 = 0.12;
/// This far from where it opened the wheel, a hand points at a slot fully, metres.
const WHEEL_REACH_M: f32 = 0.10;
/// A stick pushed less than this is back in its middle.
const REST: f32 = 0.25;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controls {
    pub buttons: u32,
    pub triggers: [f32; 2],
    pub sticks: [[f32; 2]; 2],
    pub dpad: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Context {
    /// The hand or the head leads the title's look; the right stick turns the body.
    pub steering: bool,
    /// One of the title's wheels is open.
    pub wheel: bool,
    pub left_handed: bool,
    /// Where walking ahead is, left of the heading the title walks by, radians.
    pub walk: Option<f32>,
    /// The gun hand, `[right, up]` as the head sees it, metres.
    pub hand: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shaped {
    pub buttons: u32,
    pub triggers: [f32; 2],
    pub sticks: [[f32; 2]; 2],
    /// The stick's push for turning the body; right is positive.
    pub turn: f32,
    pub recentre: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Shaper {
    menu_since: Option<f32>,
    menu_until: f32,
    wheel_from: Option<[f32; 2]>,
    /// The right stick pointed at a slot and has not been back near its middle since.
    spent: bool,
}

impl Shaper {
    /// One poll; `now`: seconds on a clock that only goes on.
    pub fn step(&mut self, c: &Controls, ctx: &Context, now: f32) -> Shaped {
        let mut out = Shaped { buttons: c.buttons, triggers: c.triggers, sticks: c.sticks, ..Shaped::default() };
        self.menu(c.buttons, now, &mut out);
        if ctx.left_handed {
            out.triggers.swap(0, 1);
            let both = LEFT_SHOULDER | RIGHT_SHOULDER;
            if c.buttons & both == LEFT_SHOULDER || c.buttons & both == RIGHT_SHOULDER {
                out.buttons ^= both;
            }
        }
        if let Some(left) = ctx.walk.filter(|_| !ctx.wheel) {
            out.sticks[0] = crate::motion::steer::walk(c.sticks[0], left);
        }
        if ctx.wheel {
            self.spent = true;
            self.point(ctx.hand, &mut out.sticks[1]);
        } else {
            self.wheel_from = None;
            // The push that chose a slot is not also a turn, a look or the phone.
            self.spent &= c.sticks[1][0].hypot(c.sticks[1][1]) > REST;
            if self.spent {
                out.sticks[1] = [0.0; 2];
            }
            if ctx.steering {
                let [x, y] = std::mem::take(&mut out.sticks[1]);
                if x.abs() >= y.abs() {
                    out.turn = x;
                } else if !c.dpad {
                    out.buttons |= if y > 0.75 { UP } else if y < -0.75 { DOWN } else { 0 };
                }
            }
        }
        out
    }

    /// View and Menu together stay as they are: the host ends the title on them.
    fn menu(&mut self, buttons: u32, now: f32, out: &mut Shaped) {
        if buttons & MENU != 0 && buttons & VIEW == 0 {
            let since = *self.menu_since.get_or_insert(now);
            out.buttons &= !MENU;
            if now - since >= RECENTRE_S && since >= 0.0 {
                out.recentre = true;
                // Taken: nothing more until it is let go.
                self.menu_since = Some(-1.0);
            }
        } else if let Some(since) = self.menu_since.take() {
            if since >= 0.0 && buttons & VIEW == 0 {
                self.menu_until = now + TAP_S;
            }
        }
        if now < self.menu_until {
            out.buttons |= MENU;
        }
    }

    fn point(&mut self, hand: Option<[f32; 2]>, stick: &mut [f32; 2]) {
        let Some(hand) = hand else { return };
        let from = *self.wheel_from.get_or_insert(hand);
        let by = [(hand[0] - from[0]) / WHEEL_REACH_M, (hand[1] - from[1]) / WHEEL_REACH_M];
        let far = by[0].hypot(by[1]);
        // The stick itself wins; a hand hardly moved points nowhere.
        if stick[0].hypot(stick[1]) < 0.3 && far.is_finite() && far > 0.35 {
            *stick = by.map(|v| v / far.max(1.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELD: Controls = Controls { buttons: MENU, triggers: [0.0; 2], sticks: [[0.0; 2]; 2], dpad: true };

    #[test]
    fn menu_is_a_tap_on_letting_go_and_recentres_when_held() {
        let mut s = Shaper::default();
        let ctx = Context::default();
        assert_eq!(s.step(&HELD, &ctx, 1.0).buttons, 0);
        assert_eq!(s.step(&Controls::default(), &ctx, 1.2).buttons, MENU);
        assert_eq!(s.step(&Controls::default(), &ctx, 1.31).buttons, MENU);
        assert_eq!(s.step(&Controls::default(), &ctx, 1.33).buttons, 0);
        let held: Vec<bool> = [2.0, 2.5, 2.71, 2.8, 4.0].iter().map(|&t| s.step(&HELD, &ctx, t).recentre).collect();
        assert_eq!(held, [false, false, true, false, false]);
        assert_eq!(s.step(&Controls::default(), &ctx, 4.1).buttons, 0);
        let both = Controls { buttons: MENU | VIEW, ..HELD };
        assert_eq!(s.step(&both, &ctx, 5.0).buttons, MENU | VIEW);
    }

    #[test]
    fn steering_takes_the_right_stick_for_the_body() {
        let mut s = Shaper::default();
        let c = Controls { sticks: [[0.0, 1.0], [0.8, 0.1]], ..Controls::default() };
        let on = Context { steering: true, walk: Some(std::f32::consts::FRAC_PI_2), ..Context::default() };
        let out = s.step(&c, &on, 0.0);
        assert_eq!((out.sticks[1], out.turn), ([0.0; 2], 0.8));
        assert!((out.sticks[0][0] + 1.0).abs() < 1e-5 && out.sticks[0][1].abs() < 1e-5);
        let off = s.step(&c, &Context::default(), 0.0);
        assert_eq!((off.sticks, off.turn), (c.sticks, 0.0));
        // Without a D-pad the free axis stands in.
        let up = Controls { sticks: [[0.0; 2], [0.1, 0.9]], ..Controls::default() };
        assert_eq!(s.step(&up, &on, 0.0).buttons, UP);
        assert_eq!(s.step(&Controls { dpad: true, ..up }, &on, 0.0).buttons, 0);
    }

    #[test]
    fn the_push_that_chose_a_slot_does_nothing_after_the_wheel() {
        let mut s = Shaper::default();
        let foot = Context { steering: true, ..Context::default() };
        let pushed = |x, y| Controls { sticks: [[0.0; 2], [x, y]], ..Controls::default() };
        s.step(&pushed(0.0, 1.0), &Context { wheel: true, ..foot }, 0.0);
        assert_eq!(s.step(&pushed(0.0, 1.0), &foot, 0.1), Shaped::default());
        assert_eq!(s.step(&pushed(1.0, 0.0), &foot, 0.2), Shaped::default());
        s.step(&pushed(0.1, 0.1), &foot, 0.3);
        assert_eq!(s.step(&pushed(1.0, 0.0), &foot, 0.4).turn, 1.0);
        assert_eq!(s.step(&pushed(0.0, 1.0), &foot, 0.5).buttons, UP);
    }

    #[test]
    fn a_left_handed_player_fires_with_the_left_trigger() {
        let mut s = Shaper::default();
        let c = Controls { buttons: LEFT_SHOULDER, triggers: [1.0, 0.2], ..Controls::default() };
        let out = s.step(&c, &Context { left_handed: true, ..Context::default() }, 0.0);
        assert_eq!((out.triggers, out.buttons), ([0.2, 1.0], RIGHT_SHOULDER));
        let both = Controls { buttons: LEFT_SHOULDER | RIGHT_SHOULDER, ..c };
        assert_eq!(s.step(&both, &Context { left_handed: true, ..Context::default() }, 0.0).buttons, both.buttons);
    }

    #[test]
    fn an_open_wheel_is_pointed_at_with_the_hand() {
        let mut s = Shaper::default();
        let at = |x: f32, y: f32| Context { steering: true, wheel: true, hand: Some([x, y]), ..Context::default() };
        assert_eq!(s.step(&Controls::default(), &at(0.3, -0.2), 0.0).sticks[1], [0.0; 2]);
        let out = s.step(&Controls::default(), &at(0.5, -0.2), 0.0);
        assert!((out.sticks[1][0] - 1.0).abs() < 1e-5 && out.sticks[1][1].abs() < 1e-5 && out.turn == 0.0);
        let stick = Controls { sticks: [[0.0; 2], [0.0, -1.0]], ..Controls::default() };
        assert_eq!(s.step(&stick, &at(0.5, -0.2), 0.0).sticks[1], [0.0, -1.0]);
        // Closed and opened again, it starts from where the hand then is.
        s.step(&Controls::default(), &Context::default(), 0.0);
        assert_eq!(s.step(&Controls::default(), &at(0.5, -0.2), 0.0).sticks[1], [0.0; 2]);
    }
}
