// Ported from Amusingdock25's larp-roomscale-vr (https://github.com/Amusingdock25/larp-roomscale-vr, commit e5931b8,
// GPL-3.0), `crates/larp-gpu/src/vr/blink.rs` (`observe`, `fade`): every threshold, hold and fade time. Changes: no
// statics, clock, environment or title reads; the caller gives the frame's time step and the facts.
//! Closing the view while the title's camera moves by itself: getting in and out of vehicles, vaults, falls, ragdoll.
//! Motion the wearer did not ask for is what makes people sick in a headset.
//!
//! Degrees per second, metres, seconds. The camera given here is the title's own, **before** the head pose goes on.

#![forbid(unsafe_code)]

/// The camera turning faster than this with the turn stick at rest.
pub const YAW_DPS: f32 = 110.0;
/// Pitching faster than this, only while the horizon is not levelled.
pub const PITCH_DPS: f32 = 90.0;
/// Moving faster than this over the ground with the move stick at rest.
pub const REST_MPS: f32 = 3.2;
/// Over the ground at all (the title's sprint is about 7).
pub const ANY_MPS: f32 = 9.0;
/// Up or down: a fall of about 2.5 m; a jump stays under it.
pub const FALL_MPS: f32 = 7.0;
/// After the get-in button, for this long, these lower thresholds apply, in a vehicle too.
const EXPECT_S: f32 = 6.0;
const EXPECT: (f32, f32, f32) = (40.0, 40.0, 0.5);
/// Closed at least this long after a seat change.
pub const SEAT_HOLD_S: f32 = 0.9;
/// Opens once nothing has been over half a threshold for this long.
const CALM_S: f32 = 0.4;
/// Never closed longer than this; [`LIMIT_COVER_S`] while a seat change or the get-in button is covered.
const LIMIT_S: f32 = 4.0;
const LIMIT_COVER_S: f32 = 7.0;
/// No blink for this long after a scripted camera, after the aim held the view, and after play starts.
const AFTER_SCRIPTED_S: f32 = 0.5;
const AFTER_HELD_S: f32 = 0.6;
const AFTER_LOAD_S: f32 = 1.5;
const FADE_IN_S: f32 = 0.12;
const FADE_OUT_S: f32 = 0.35;
/// The rates are smoothed with this time constant; a longer step or a longer jump is a cut and counts as nothing.
const RATE_TAU_S: f32 = 0.06;
const GAP_S: f32 = 0.25;
const JUMP_M: f32 = 2.0;
/// A stick under this is at rest.
const STICK_REST: f32 = 0.15;

/// One frame of the title's camera and of what the player asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlinkSample {
    /// The camera over the ground, any two level axes, metres.
    pub ground: [f32; 2],
    /// Its height, metres.
    pub height: f32,
    /// Heading and pitch of its forward, radians.
    pub yaw: f32,
    pub pitch: f32,
    /// The move stick and the turn stick's x, as the title gets them.
    pub move_stick: [f32; 2],
    pub turn_stick_x: f32,
    /// A snap turn is being made.
    pub snapping: bool,
    /// The button that gets in and out of vehicles is down.
    pub seat_button: bool,
    pub in_vehicle: bool,
    /// The title is known to be in play (not loading, not a menu).
    pub in_play: bool,
    /// A scripted camera or the flat screen shows.
    pub scripted: bool,
    /// The view is held by something else (the aim).
    pub held: bool,
    /// The horizon is levelled, so the camera's pitch does not reach the eyes.
    pub levelled: bool,
}

/// What the wearer sees of it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Blink {
    last: Option<([f32; 2], f32, f32, f32)>,
    /// Smoothed: yaw deg/s, pitch deg/s, ground m/s, vertical m/s.
    rates: [f32; 4],
    vehicle: Option<bool>,
    button_was: bool,
    expect: f32,
    seat_hold: f32,
    /// Covering a seat change: the longer limit.
    covering_seat: bool,
    closed_for: Option<f32>,
    calm_for: f32,
    suppressed: bool,
    quiet: f32,
    fade: f32,
}

fn wrap(a: f32) -> f32 {
    (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

impl Blink {
    /// 0 open .. 1 closed to black.
    pub fn fade(&self) -> f32 {
        self.fade
    }

    /// Meant to be shut now (the fade may still be on its way).
    pub fn closed(&self) -> bool {
        self.closed_for.is_some()
    }

    /// The camera's smoothed speed over the ground, m/s.
    pub fn ground_speed(&self) -> f32 {
        self.rates[2]
    }

    /// Call once a frame; returns [`Self::fade`].
    pub fn observe(&mut self, s: &BlinkSample, dt: f32) -> f32 {
        // The title drops the vehicle flag while a menu is open. Neither that
        // change nor restoring it on return is a change of seat.
        if !s.in_play || s.scripted {
            *self = Self {
                quiet: if s.in_play { AFTER_SCRIPTED_S } else { AFTER_LOAD_S },
                ..Self::default()
            };
            return 0.0;
        }
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.expect = (self.expect - dt).max(0.0);
        self.seat_hold = (self.seat_hold - dt).max(0.0);
        self.quiet = (self.quiet - dt).max(0.0);
        if s.seat_button && !self.button_was {
            self.expect = EXPECT_S;
        }
        self.button_was = s.seat_button;
        let expecting = self.expect > 0.0;
        let mut why = false;
        if self.vehicle.replace(s.in_vehicle).is_some_and(|was| was != s.in_vehicle) {
            why = true;
            self.seat_hold = SEAT_HOLD_S;
            self.covering_seat = true;
            self.expect = 0.0;
        }
        let finite = [s.ground[0], s.ground[1], s.height, s.yaw, s.pitch].iter().all(|v| v.is_finite());
        if !finite {
            (self.last, self.rates) = (None, [0.0; 4]);
        } else if let Some((ground, height, yaw, pitch)) = self.last.replace((s.ground, s.height, s.yaw, s.pitch)) {
            let h = (s.ground[0] - ground[0]).hypot(s.ground[1] - ground[1]);
            let up = (s.height - height).abs();
            if dt > 1e-4 && dt < GAP_S && h.hypot(up) < JUMP_M {
                let raw = [
                    wrap(s.yaw - yaw).abs().to_degrees() / dt,
                    (s.pitch - pitch).abs().to_degrees() / dt,
                    h / dt,
                    up / dt,
                ];
                let a = 1.0 - (-dt / RATE_TAU_S).exp();
                for (rate, raw) in self.rates.iter_mut().zip(raw) {
                    *rate += a * (raw - *rate);
                }
            } else {
                self.rates = [0.0; 4];
            }
        }
        if s.held {
            self.quiet = self.quiet.max(AFTER_HELD_S);
        }
        let watch = !s.held && self.quiet <= 0.0 && (!s.in_vehicle || expecting);
        let right_rest = s.turn_stick_x.abs() < STICK_REST && !s.snapping;
        let left_rest = s.move_stick[0].hypot(s.move_stick[1]) < STICK_REST;
        let (yaw_line, pitch_line, speed_line) = if expecting { EXPECT } else { (YAW_DPS, PITCH_DPS, REST_MPS) };
        let [yaw, pitch, speed, fall] = self.rates;
        let over = |k: f32| {
            (right_rest && yaw > yaw_line * k)
                || (!s.levelled && pitch > pitch_line * k)
                || (!s.in_vehicle && ((left_rest && speed > speed_line * k) || speed > ANY_MPS * k || fall > FALL_MPS * k))
        };
        if watch && over(1.0) && !self.suppressed {
            why = true;
        }
        if watch && over(0.5) {
            self.calm_for = 0.0;
        } else {
            self.calm_for += dt;
            self.suppressed &= self.calm_for < CALM_S;
        }
        if why && self.closed_for.is_none() {
            (self.closed_for, self.calm_for) = (Some(0.0), 0.0);
        } else if let Some(t) = self.closed_for.as_mut() {
            *t += dt;
        }
        if let Some(since) = self.closed_for {
            let held_shut = self.seat_hold > 0.0;
            let limit = if expecting || self.covering_seat { LIMIT_COVER_S } else { LIMIT_S };
            let too_long = since > limit && !held_shut;
            if too_long {
                // Something keeps moving the camera (a platform, a long fall): open, no new blink until it is calm.
                self.suppressed = true;
            }
            if (self.calm_for > CALM_S && !held_shut) || too_long {
                (self.closed_for, self.covering_seat) = (None, false);
            }
        }
        let step = if self.closed_for.is_some() { dt.min(0.1) / FADE_IN_S } else { -dt.min(0.1) / FADE_OUT_S };
        self.fade = (self.fade + step).clamp(0.0, 1.0);
        self.fade
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 90.0;

    fn standing() -> BlinkSample {
        BlinkSample { in_play: true, ..BlinkSample::default() }
    }

    /// Past the first moments of play, when nothing blinks.
    fn settled(s: &BlinkSample) -> Blink {
        let mut b = Blink::default();
        run(&mut b, *s, 2.0, |_| {});
        b
    }

    /// Gives the highest fade.
    fn run(b: &mut Blink, mut s: BlinkSample, seconds: f32, mut move_by: impl FnMut(&mut BlinkSample)) -> f32 {
        let mut top: f32 = 0.0;
        for _ in 0..(seconds / DT).round() as u32 {
            move_by(&mut s);
            top = top.max(b.observe(&s, DT));
        }
        top
    }

    #[test]
    fn only_motion_past_the_donors_lines_closes_the_view() {
        let yaw = |dps: f32| move |s: &mut BlinkSample| s.yaw += dps.to_radians() * DT;
        let go = |mps: f32| move |s: &mut BlinkSample| s.ground[0] += mps * DT;
        let fall = |mps: f32| move |s: &mut BlinkSample| s.height -= mps * DT;
        let top = |start: BlinkSample, f: &mut dyn FnMut(&mut BlinkSample)| run(&mut settled(&start), start, 0.5, f);
        let s = standing();
        assert_eq!(top(s, &mut yaw(100.0)), 0.0);
        assert_eq!(top(s, &mut yaw(130.0)), 1.0);
        assert_eq!(top(s, &mut go(3.0)), 0.0);
        assert_eq!(top(s, &mut go(3.5)), 1.0);
        let walking = BlinkSample { move_stick: [0.0, 1.0], ..s };
        assert_eq!(top(walking, &mut go(8.0)), 0.0);
        assert_eq!(top(walking, &mut go(10.0)), 1.0);
        assert_eq!(top(s, &mut fall(6.5)), 0.0);
        assert_eq!(top(s, &mut fall(7.5)), 1.0);
        let turning = BlinkSample { turn_stick_x: 0.8, ..s };
        assert_eq!(top(turning, &mut yaw(300.0)), 0.0);
        let driving = BlinkSample { in_vehicle: true, ..s };
        assert_eq!(top(driving, &mut go(30.0)), 0.0);
    }

    #[test]
    fn a_seat_change_is_covered_and_opens_again() {
        let mut b = settled(&standing());
        let seated = BlinkSample { in_vehicle: true, ..standing() };
        assert_eq!(run(&mut b, seated, 0.3, |_| {}), 1.0);
        assert!(b.closed());
        run(&mut b, seated, SEAT_HOLD_S - 0.35, |_| {});
        assert_eq!(b.fade(), 1.0);
        run(&mut b, seated, 1.0, |_| {});
        assert_eq!(b.fade(), 0.0);
    }

    #[test]
    fn endless_motion_opens_after_four_seconds_and_stays_open() {
        let mut b = settled(&standing());
        let mut s = standing();
        let mut drive = |b: &mut Blink, seconds: f32| {
            run(b, s, seconds, |x| {
                s.ground[0] += 5.0 * DT;
                x.ground[0] = s.ground[0];
            })
        };
        drive(&mut b, 3.9);
        assert_eq!(b.fade(), 1.0);
        drive(&mut b, 1.0);
        assert_eq!(b.fade(), 0.0);
        drive(&mut b, 2.0);
        assert_eq!(b.fade(), 0.0);
    }

    #[test]
    fn a_menu_is_not_getting_out_and_back_into_a_car() {
        let driving = BlinkSample { in_vehicle: true, ..standing() };
        let mut b = settled(&driving);
        assert_eq!(b.observe(&BlinkSample::default(), DT), 0.0);
        assert_eq!(b.observe(&driving, DT), 0.0);
        assert!(!b.closed());
        b.observe(&standing(), DT);
        assert!(b.closed());
        assert_eq!(b.observe(&BlinkSample { scripted: true, ..standing() }, DT), 0.0);
        assert!(!b.closed());
    }

    #[test]
    fn a_jump_of_the_camera_a_scripted_one_and_loading_do_not_blink() {
        let mut b = settled(&standing());
        let far = BlinkSample { ground: [500.0, 0.0], ..standing() };
        assert_eq!(run(&mut b, far, 0.3, |_| {}), 0.0);
        let scripted = BlinkSample { scripted: true, ..far };
        assert_eq!(run(&mut b, scripted, 0.3, |s| s.yaw += 3.0 * DT), 0.0);
        let loading = BlinkSample { in_play: false, ..far };
        assert_eq!(run(&mut b, loading, 0.3, |s| s.yaw += 3.0 * DT), 0.0);
    }
}
