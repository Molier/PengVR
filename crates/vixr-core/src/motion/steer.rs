// Keeping the title's heading apart from the heading the picture is drawn from, and taking the hand's share of the
// title's turn back out, is the method of jokinclown1's vrprobe.c (the look hook) and of egaliTechnology/larp-vr's aim
// loop (crates/larp-gpu/src/vr/mod.rs, GPL-3.0). This formulation, with an absolute body heading, is ours.
//! The title's look steered by the hand (or the head) while the picture stays with the head.
//!
//! ```text
//!   base            the way the body faces: the recentred origin's heading in the title's world. The stick turns it.
//!   base + head     the picture (drawn camera)
//!   base + hand     what the title's look is led to: its camera, the character and the gun
//! ```
//!
//! The title adds a turn (yaw, pitch) to its look once an update. [`Steer::step`] gives the turn that takes the look as
//! it is now to where the hand points, so an error never lasts longer than one update and nothing adds up.
//!
//! Angles are radians, left and up positive, as the title's. OpenXR's right, up, back are the title's right, up and
//! minus forward: an aim pose points along its -Z ([`angles`]).

use std::f32::consts::{PI, TAU};

use super::aim::{TwoHand, V3, converge};
use crate::stereo::orient::qrot;

/// How far the look goes up and down; the title has its own bounds inside this.
pub const PITCH_MAX: f32 = 1.48;
/// How fast a change of what aims (head to hand, one hand to two) blends in.
const EASE_S: f32 = 0.06;
/// Nearer than this a hand ray's target would swing the aim about.
const FORWARD: V3 = [0.0, 0.0, -1.0];

pub fn wrap(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

/// Yaw and pitch of a direction in OpenXR axes.
pub fn angles(dir: V3) -> Option<[f32; 2]> {
    let n = dir.iter().map(|c| c * c).sum::<f32>().sqrt();
    if !(n.is_finite() && n > 1e-6) {
        return None;
    }
    Some([(-dir[0]).atan2(-dir[2]), (dir[1] / n).clamp(-1.0, 1.0).asin()])
}

/// The direction in OpenXR axes with this yaw and pitch: [`angles`] back.
pub fn direction([yaw, pitch]: [f32; 2]) -> V3 {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    [-sy * cp, sp, -cy * cp]
}

/// What the look follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lead {
    Head,
    Hand,
    BothHands,
}

/// An aim pose, a support hand and an eye, all from the recentred origin.
#[derive(Clone, Copy, Debug)]
pub struct Ray {
    pub from: V3,
    /// `x, y, z, w`; points along -Z.
    pub orientation: [f32; 4],
    /// The other hand, while it holds on.
    pub support: Option<V3>,
}

/// The point of a line `reach` metres from the eye it is given from; `None` for a line that is never that near.
pub fn along(from: V3, way: V3, reach: f32) -> Option<V3> {
    let dot = |a: V3, b: V3| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    let ahead = dot(from, way);
    let far = ahead * ahead - dot(from, from) + reach * reach;
    (far >= 0.0).then(|| {
        let by = far.sqrt() - ahead;
        std::array::from_fn(|i| from[i] + way[i] * by)
    })
}

/// Where the title's camera at `eye` must look so that its middle is on the hand's ray `distance` metres out.
/// `trim`: added to the pose's pitch, for a grip held at another angle than the gun's.
pub fn hand_look(ray: &Ray, eye: V3, distance: f32, trim: f32) -> Option<([f32; 2], Lead)> {
    let (s, c) = (trim * 0.5).sin_cos();
    let own = qrot(crate::stereo::orient::qmul(ray.orientation, [s, 0.0, 0.0, c]), FORWARD);
    let both = ray.support.and_then(|at| TwoHand::default().axis(ray.from, own, at));
    let dir = both.unwrap_or(own);
    let look = angles(converge(eye, ray.from, dir, distance)?)?;
    Some((look, if both.is_some() { Lead::BothHands } else { Lead::Hand }))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Steer {
    base: Option<f32>,
    lead: Option<Lead>,
    /// The look asked for last, from the base.
    asked: [f32; 2],
    /// What is left of the last change of lead.
    ease: [f32; 2],
}

impl Steer {
    pub const fn new() -> Self {
        Self { base: None, lead: None, asked: [0.0; 2], ease: [0.0; 2] }
    }

    /// Takes over a look `have` with the body facing `base`, whatever the title looked at.
    pub fn facing(base: f32, have: [f32; 2]) -> Self {
        Self { base: Some(base), asked: [wrap(have[0] - base), have[1]], ..Self::new() }
    }

    /// The body's heading, while steering.
    pub fn base(&self) -> Option<f32> {
        self.base
    }

    pub fn lead(&self) -> Option<Lead> {
        self.lead
    }

    /// The title has its look back; the next step starts from the heading it then has.
    pub fn stop(&mut self) {
        *self = Self::new();
    }

    /// The turn to give the title, whose look is `have` (yaw, pitch). `look`: where the lead points from the base.
    /// `turn`: how far the stick turned the body since the last step. `dt`: seconds since then.
    pub fn step(&mut self, have: [f32; 2], look: [f32; 2], lead: Lead, turn: f32, dt: f32) -> Option<[f32; 2]> {
        if !have.iter().chain(&look).chain([&turn]).all(|v| v.is_finite()) {
            return None;
        }
        // Taking over changes nothing in the picture: the body faces where the title looked.
        let started = self.base.is_none();
        let base = wrap(self.base.unwrap_or(have[0]) + turn);
        self.base = Some(base);
        if self.lead.replace(lead) != Some(lead) {
            let was = if started { [wrap(have[0] - base), have[1]] } else { self.asked };
            self.ease = [wrap(was[0] - look[0]), was[1] - look[1]];
        } else {
            let left = (-dt.clamp(0.0, 0.1) / EASE_S).exp();
            self.ease = self.ease.map(|e| if e.abs() < 1e-4 { 0.0 } else { e * left });
        }
        self.asked = [wrap(look[0] + self.ease[0]), (look[1] + self.ease[1]).clamp(-PITCH_MAX, PITCH_MAX)];
        Some([wrap(base + self.asked[0] - have[0]), self.asked[1] - have[1]])
    }
}

/// The title's look from a vehicle's seat. There it counts from the vehicle, not from north: seen in runs, where it stayed at
/// 0 while a car turned and its camera with it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ride {
    /// The vehicle's heading.
    faces: f32,
    /// What the title's camera has besides the look and the heading: the slope, the seat's own tilt.
    trim: [f32; 2],
    seen: Option<f32>,
    fits: Option<f32>,
}

/// A camera within this of the look belongs to it; and how long one without keeps the lead.
const RIDE_NEAR: f32 = 0.5;
const RIDE_GAP_S: f32 = 0.3;

impl Ride {
    /// A frame of the title at `now`: its `camera` in the world, its `look`, and the way the body in the seat faces.
    pub fn camera(&mut self, camera: [f32; 2], look: [f32; 2], faces: f32, now: f32) {
        let dt = self.seen.replace(now).map_or(0.0, |at| (now - at).clamp(0.0, 0.1));
        self.faces = faces;
        let off = [wrap(camera[0] - look[0] - faces), camera[1] - look[1]];
        if !off.iter().all(|a| a.abs() < RIDE_NEAR) {
            return;
        }
        let part = if self.fits.is_none() { 1.0 } else { 1.0 - (-dt / 0.3).exp() };
        self.trim = std::array::from_fn(|i| self.trim[i] + (off[i] - self.trim[i]) * part);
        self.fits = Some(now);
    }

    /// The vehicle's heading while its camera is the look's.
    pub fn faces(&self, now: f32) -> Option<f32> {
        self.fits.filter(|at| now - at < RIDE_GAP_S).map(|_| self.faces)
    }

    /// The title's look whose camera points at `want`, which counts from the vehicle's heading.
    pub fn look(&self, want: [f32; 2]) -> [f32; 2] {
        [wrap(want[0] - self.trim[0]), want[1] - self.trim[1]]
    }
}

/// The stick `[right, up]` turned so that it means the same way seen from a view `left` radians to the left of the
/// heading the title walks by.
pub fn walk(stick: [f32; 2], left: f32) -> [f32; 2] {
    let (s, c) = left.sin_cos();
    [stick[0] * c - stick[1] * s, stick[0] * s + stick[1] * c]
}

/// Steps of a set angle from flicks of a stick.
#[derive(Clone, Copy, Debug, Default)]
pub struct Flick {
    held: bool,
}

impl Flick {
    /// 1 on the poll that pushes the stick right, -1 left, else 0. It must come back near the middle in between.
    pub fn step(&mut self, x: f32) -> f32 {
        use crate::comfort::turn::SnapTurnState;
        if x.abs() < SnapTurnState::REARM_BELOW {
            self.held = false;
        }
        if !self.held && x.abs() > SnapTurnState::FLICK_ON {
            self.held = true;
            return x.signum();
        }
        0.0
    }
}

/// How fast a stick pushed `x` turns, as a share of the full speed: nothing near the middle, fine beside it.
pub fn turn_rate(x: f32) -> f32 {
    const DEAD: f32 = 0.18;
    let push = ((x.abs() - DEAD) / (1.0 - DEAD)).clamp(0.0, 1.0);
    if x.is_finite() { push.powf(1.6).copysign(x) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stereo::orient::qmul;

    fn yawed(deg: f32) -> [f32; 4] {
        let (s, c) = (deg.to_radians() * 0.5).sin_cos();
        [0.0, s, 0.0, c]
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn a_mark_is_on_the_barrels_line_as_far_away_as_what_it_is_on() {
        let (from, way) = ([0.2, -0.3, -0.5], [0.0, 0.0, -1.0]);
        for reach in [1.0, 4.0, 60.0] {
            let at = along(from, way, reach).unwrap();
            assert!(near(at[0], 0.2) && near(at[1], -0.3) && at[2] < -0.5);
            assert!((at.iter().map(|v| v * v).sum::<f32>().sqrt() - reach).abs() < 1e-3);
        }
        assert_eq!(along(from, way, 0.3), None);
    }

    #[test]
    fn an_aim_pose_points_along_minus_z_with_left_and_up_positive() {
        let up = |deg: f32| {
            let (s, c) = (deg.to_radians() * 0.5).sin_cos();
            [s, 0.0, 0.0, c]
        };
        let [yaw, pitch] = angles(qrot(qmul(yawed(30.0), up(20.0)), FORWARD)).unwrap();
        assert!(near(yaw.to_degrees(), 30.0) && near(pitch.to_degrees(), 20.0), "{yaw} {pitch}");
        for look in [[0.0, 0.0], [2.5, -0.4], [-3.0, 1.2]] {
            let back = angles(direction(look)).unwrap();
            assert!(near(back[0], look[0]) && near(back[1], look[1]));
        }
        assert_eq!(angles([0.0; 3]), None);
    }

    /// egali's hand frame has the barrel along +X; a quarter turn left about Y takes +X to our -Z.
    #[test]
    fn a_plus_x_barrel_is_ours_after_a_quarter_turn() {
        let barrel = qrot(yawed(90.0), [1.0, 0.0, 0.0]);
        assert!(barrel.iter().zip(FORWARD).all(|(a, b)| near(*a, b)), "{barrel:?}");
        // The same ray through egali's own target maths: its yaw is positive to the right.
        let dir = qrot(yawed(20.0), FORWARD);
        let (right, up) = super::super::gun_aim::look_target(None, dir).unwrap();
        let ours = angles(dir).unwrap();
        assert!(near(-right, ours[0]) && near(up, ours[1]));
    }

    #[test]
    fn the_look_reaches_the_hand_and_the_picture_does_not_move() {
        let mut steer = Steer::new();
        let (mut have, hand) = ([1.0f32, 0.1f32], [0.5f32, -0.3f32]);
        for n in 0..60 {
            let turn = steer.step(have, hand, Lead::Hand, 0.0, 1.0 / 60.0).unwrap();
            if n == 0 {
                assert!(near(turn[0], 0.0) && near(turn[1], 0.0), "taking over is no jump: {turn:?}");
            }
            have = [wrap(have[0] + turn[0]), have[1] + turn[1]];
            assert!(near(steer.base().unwrap(), 1.0));
        }
        assert!(near(have[0], 1.5) && near(have[1], -0.3), "{have:?}");
        // Whatever the title adds is gone after one update.
        have[0] += 0.2;
        let turn = steer.step(have, hand, Lead::Hand, 0.0, 1.0 / 60.0).unwrap();
        assert!(near(turn[0], -0.2));
    }

    #[test]
    fn the_stick_turns_the_body_and_the_look_with_it_at_once_across_half_a_turn() {
        let mut steer = Steer::new();
        steer.step([3.1, 0.0], [0.0, 0.0], Lead::Head, 0.0, 0.01);
        let turn = steer.step([3.1, 0.0], [0.0, 0.0], Lead::Head, 0.5, 0.01).unwrap();
        assert!(near(turn[0], 0.5), "{turn:?}");
        assert!(near(steer.base().unwrap(), wrap(3.6)));
        steer.stop();
        assert_eq!(steer.base(), None);
    }

    #[test]
    fn a_change_of_lead_is_eased() {
        let mut steer = Steer::new();
        let mut have = [0.0, 0.0];
        steer.step(have, [0.0, 0.0], Lead::Head, 0.0, 0.01);
        let first = steer.step(have, [1.0, 0.0], Lead::Hand, 0.0, 0.01).unwrap();
        assert!(near(first[0], 0.0));
        for _ in 0..100 {
            let turn = steer.step(have, [1.0, 0.0], Lead::Hand, 0.0, 0.01).unwrap();
            assert!(turn[0] >= -1e-6 && turn[0] < 0.2);
            have[0] += turn[0];
        }
        assert!((have[0] - 1.0).abs() < 1e-3);
        assert_eq!(steer.step([f32::NAN, 0.0], [0.0; 2], Lead::Hand, 0.0, 0.01), None);
    }

    #[test]
    fn the_shot_meets_the_hands_ray_at_the_aiming_distance() {
        let ray = Ray { from: [0.25, -0.3, -0.4], orientation: yawed(0.0), support: None };
        let (look, lead) = hand_look(&ray, [0.0; 3], 12.0, 0.0).unwrap();
        assert_eq!(lead, Lead::Hand);
        // 12 m along the hand's ray, seen from the eye.
        let hit = direction(look).map(|c| c * (12.4f32.powi(2) + 0.25f32.powi(2) + 0.3f32.powi(2)).sqrt());
        assert!((hit[0] - 0.25).abs() < 1e-3 && (hit[1] + 0.3).abs() < 1e-3 && (hit[2] + 12.4).abs() < 1e-3, "{hit:?}");
        // A trim of the grip pitches the look by as much.
        let trimmed = hand_look(&Ray { from: [0.0; 3], ..ray }, [0.0; 3], 12.0, 0.2).unwrap().0;
        assert!(near(trimmed[1], 0.2));
        // A hand on the barrel aims along both; a hand elsewhere does not.
        let both = |at| hand_look(&Ray { support: Some(at), ..ray }, [0.0; 3], 12.0, 0.0).unwrap().1;
        assert_eq!(both([0.2, -0.28, -0.75]), Lead::BothHands);
        assert_eq!(both([-0.3, -0.5, 0.1]), Lead::Hand);
    }

    #[test]
    fn from_a_car_the_camera_meets_the_hand_while_the_car_turns() {
        // The title: the camera is the car's heading and slope with the look on top.
        let (slope, mut car, mut now) = (-0.07, 0.6f32, 0.0);
        let mut have = [-0.38f32, 0.0];
        let mut ride = Ride::default();
        assert_eq!(ride.faces(0.0), None);
        ride.camera([wrap(car + have[0]), have[1] + slope], have, car, now);
        assert_eq!(ride.faces(now), Some(car));
        let mut steer = Steer::facing(0.0, have);
        let hand = [0.5, 0.1];
        for _ in 0..180 {
            now += 1.0 / 60.0;
            car = wrap(car + 0.03);
            let turn = steer.step(have, ride.look(hand), Lead::Hand, 0.0, 1.0 / 60.0).unwrap();
            have = [wrap(have[0] + turn[0]), have[1] + turn[1]];
            ride.camera([wrap(car + have[0]), have[1] + slope], have, car, now);
        }
        assert_eq!(steer.base(), Some(0.0));
        assert!(near(wrap(car + have[0]), wrap(car + 0.5)) && near(have[1] + slope, 0.1), "{have:?}");
        // On foot the look counts from north: that is not a car's.
        let mut foot = Ride::default();
        foot.camera([1.7, 0.0], [1.7, 0.0], 1.6, 0.0);
        assert_eq!(foot.faces(0.0), None);
        // Another camera for longer than a moment gives the look back.
        ride.camera([wrap(car + 3.0), 0.0], have, car, now + 0.2);
        assert!(ride.faces(now + 0.2).is_some() && ride.faces(now + 0.4).is_none());
    }

    #[test]
    fn walking_ahead_follows_the_view_not_the_gun() {
        // Looking a quarter left of the gun, ahead is the title's left.
        let [x, y] = walk([0.0, 1.0], PI / 2.0);
        assert!(near(x, -1.0) && near(y, 0.0));
        assert_eq!(walk([0.3, -0.4], 0.0), [0.3, -0.4]);
    }

    #[test]
    fn a_flick_is_one_step_and_a_light_push_turns_slowly() {
        let mut flick = Flick::default();
        let steps: Vec<f32> = [0.0, 0.5, 0.9, 1.0, 0.5, 0.9, 0.1, -0.8].iter().map(|&x| flick.step(x)).collect();
        assert_eq!(steps, [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -1.0]);
        assert_eq!(turn_rate(0.1), 0.0);
        assert!(near(turn_rate(-1.0), -1.0) && turn_rate(0.5) < 0.3 && turn_rate(0.5) > 0.0);
        assert_eq!(turn_rate(f32::NAN), 0.0);
    }
}
