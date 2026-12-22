// Ported from cyberpunk-vr-port (https://github.com/dariulone/cyberpunk-vr-port), commit f5a2684,
// `rust/crates/cvr-ffi/src/mechanics/vr_healing.rs` (`HeadFrame`, `tick` and their numbers). MIT License, Copyright
// (c) 2026 dariulone; see vr-mod/NOTICE.md. Changes: the gesture alone, in OpenXR's axes; its item, pose, haptic and
// bone-capsule code stays with its title. Only the head's torso cylinder is jabbed.
//! Healing by hand: grip behind the left shoulder to take the item, then an inhaler at the mouth with the trigger, or an
//! injector primed with the trigger and jabbed into the body.

#![forbid(unsafe_code)]

use crate::ui::quad::{rotate, yaw_of};

const TRIGGER_ON: f32 = 0.60;
const TRIGGER_OFF: f32 = 0.40;
/// The eyes against the neck's pivot, which the head pitches about.
const PIVOT_FWD: f32 = 0.024;
const PIVOT_UP: f32 = 0.166;
/// The grab zone against the pivot: forward, right, up, radius and what keeps a hand in it.
const SHOULDER: [f32; 3] = [-0.16, -0.20, 0.02];
const SHOULDER_RADIUS: f32 = 0.26;
const SHOULDER_EXIT_HYST: f32 = 0.04;
/// Never in front of the face or on the right half.
const SHOULDER_MAX_F: f32 = 0.03;
const SHOULDER_MAX_R: f32 = 0.02;
const MOUTH_BELOW_EYE: f32 = 0.09;
const MOUTH_NEAR: f32 = 0.20;
const MOUTH_EXIT_HYST: f32 = 0.03;
const TIP_RADIUS: f32 = 0.038;
const CLEAR_MARGIN: f32 = 0.045;
/// The torso: its axis forward of the pivot, its top and bottom against it, its radius.
const TORSO_F: f32 = 0.02;
const TORSO_TOP: f32 = -0.04;
const TORSO_BOTTOM: f32 = -0.58;
const TORSO_RADIUS: f32 = 0.175;

/// How the item is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealKind {
    Inhaler,
    Injector,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealEvent {
    /// The hand came into the grab zone with something to take (a light tick).
    Touched,
    Grabbed,
    /// At the mouth, or the injector armed.
    Primed,
    /// Use the item now.
    Apply,
    /// Let go without using it.
    Stowed,
}

#[derive(Clone, Copy, Debug)]
pub struct HealSample {
    /// Head orientation and position, the left hand's palm, in one level space (y up, -z forward).
    pub head: [f32; 4],
    pub head_pos: [f32; 3],
    pub hand: [f32; 3],
    pub grip: bool,
    pub trigger: f32,
    /// What would be taken now: `None` with nothing to use, the hand busy, in a vehicle or in a menu.
    pub item: Option<HealKind>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HealGesture {
    holding: Option<HealKind>,
    grip: bool,
    trigger: bool,
    in_zone: bool,
    primed: bool,
    need_clear: bool,
}

struct Body {
    pivot: [f32; 3],
    f: [f32; 3],
    r: [f32; 3],
}

impl Body {
    fn new(head: [f32; 4], pos: [f32; 3]) -> Self {
        let yaw = crate::ui::quad::yaw_quat(yaw_of(head));
        let (f, r) = (rotate(yaw, [0.0, 0.0, -1.0]), rotate(yaw, [1.0, 0.0, 0.0]));
        let pitch = rotate(head, [0.0, 0.0, -1.0])[1].clamp(-1.0, 1.0).asin();
        let ahead = PIVOT_FWD * pitch.cos() - PIVOT_UP * pitch.sin();
        let above = PIVOT_FWD * pitch.sin() + PIVOT_UP * pitch.cos();
        let pivot = [pos[0] - f[0] * ahead, pos[1] - above, pos[2] - f[2] * ahead];
        Self { pivot, f, r }
    }

    /// Forward, right, up of `p` against the pivot.
    fn rel(&self, p: [f32; 3]) -> [f32; 3] {
        let d: [f32; 3] = std::array::from_fn(|i| p[i] - self.pivot[i]);
        let dot = |a: [f32; 3]| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
        [dot(self.f), dot(self.r), d[1]]
    }

    fn in_shoulder(&self, hand: [f32; 3], radius: f32) -> bool {
        let p = self.rel(hand);
        let d2: f32 = (0..3).map(|i| (p[i] - SHOULDER[i]).powi(2)).sum();
        d2 <= radius * radius && p[0] <= SHOULDER_MAX_F && p[1] <= SHOULDER_MAX_R
    }

    /// Distance from the tip to the torso; zero or less touches.
    fn clearance(&self, p: [f32; 3]) -> f32 {
        let [f, r, u] = self.rel(p);
        let out = ((f - TORSO_F).hypot(r) - TORSO_RADIUS).max(0.0);
        out.hypot(u - u.clamp(TORSO_BOTTOM, TORSO_TOP)) - TIP_RADIUS
    }
}

impl HealGesture {
    /// The item in the hand: draw it there, pose the fingers, keep the trigger from the title.
    pub fn holding(&self) -> Option<HealKind> {
        self.holding
    }

    pub fn step(&mut self, s: &HealSample) -> Option<HealEvent> {
        let finite = s.head.iter().chain(&s.head_pos).chain(&s.hand).all(|v| v.is_finite());
        if !finite {
            let held = self.holding.is_some();
            *self = Self::default();
            return held.then_some(HealEvent::Stowed);
        }
        let trigger = s.trigger >= TRIGGER_ON || (s.trigger > TRIGGER_OFF && self.trigger);
        let grip_down = s.grip && !self.grip;
        let trigger_down = trigger && !self.trigger;
        (self.grip, self.trigger) = (s.grip, trigger);
        let body = Body::new(s.head, s.head_pos);
        let Some(kind) = self.holding else {
            let was = self.in_zone;
            let radius = SHOULDER_RADIUS + if was { SHOULDER_EXIT_HYST } else { 0.0 };
            self.in_zone = body.in_shoulder(s.hand, radius);
            if self.in_zone && grip_down && s.item.is_some() {
                (self.holding, self.in_zone, self.primed, self.need_clear) = (s.item, false, false, false);
                return Some(HealEvent::Grabbed);
            }
            return (self.in_zone && !was && s.item.is_some()).then_some(HealEvent::Touched);
        };
        if !s.grip || s.item != Some(kind) {
            self.holding = None;
            return Some(HealEvent::Stowed);
        }
        match kind {
            HealKind::Inhaler => {
                let eye = s.head_pos;
                let mouth = [eye[0], eye[1] - MOUTH_BELOW_EYE, eye[2]];
                let d = (0..3).map(|i| (s.hand[i] - mouth[i]).powi(2)).sum::<f32>().sqrt();
                let was = self.primed;
                self.primed = d <= MOUTH_NEAR + if was { MOUTH_EXIT_HYST } else { 0.0 };
                if trigger_down && self.primed {
                    return Some(HealEvent::Apply);
                }
                (self.primed && !was).then_some(HealEvent::Primed)
            }
            HealKind::Injector => {
                let clearance = body.clearance(s.hand);
                if trigger_down {
                    // Armed while resting on the body: it must come away first.
                    (self.primed, self.need_clear) = (true, clearance <= 0.0);
                    return Some(HealEvent::Primed);
                }
                if self.primed && self.need_clear {
                    self.need_clear = clearance <= CLEAR_MARGIN;
                } else if self.primed && clearance <= 0.0 {
                    self.primed = false;
                    return Some(HealEvent::Apply);
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: [f32; 3] = [0.0, 1.65, 0.0];

    /// A hand at forward, right, up of the neck's pivot of a level head.
    fn at(f: f32, r: f32, u: f32) -> [f32; 3] {
        [r, 1.65 - PIVOT_UP + u, -(f - PIVOT_FWD)]
    }

    fn sample(hand: [f32; 3], grip: bool, trigger: f32, kind: HealKind) -> HealSample {
        HealSample { head: [0.0, 0.0, 0.0, 1.0], head_pos: HEAD, hand, grip, trigger, item: Some(kind) }
    }

    #[test]
    fn only_behind_the_left_shoulder_takes_the_item() {
        for (hand, ok) in [
            (at(-0.15, -0.20, 0.08), true),
            (at(-0.24, -0.26, -0.06), true),
            (at(0.14, -0.10, -0.10), false),
            (at(-0.16, 0.20, 0.02), false),
            (at(-0.04, -0.22, -0.48), false),
        ] {
            let mut g = HealGesture::default();
            g.step(&sample(hand, true, 0.0, HealKind::Injector));
            assert_eq!(g.holding().is_some(), ok, "{hand:?}");
        }
    }

    #[test]
    fn an_injector_is_primed_and_jabbed() {
        let mut g = HealGesture::default();
        let k = HealKind::Injector;
        let back = at(-0.16, -0.20, 0.02);
        assert_eq!(g.step(&sample(back, false, 0.0, k)), Some(HealEvent::Touched));
        assert_eq!(g.step(&sample(back, true, 0.0, k)), Some(HealEvent::Grabbed));
        let air = at(0.45, -0.10, -0.15);
        assert_eq!(g.step(&sample(air, true, 0.7, k)), Some(HealEvent::Primed));
        assert_eq!(g.step(&sample(air, true, 0.5, k)), None);
        assert_eq!(g.step(&sample(at(0.14, 0.0, -0.20), true, 0.5, k)), Some(HealEvent::Apply));
        assert_eq!(g.step(&sample(at(0.14, 0.0, -0.20), true, 0.5, k)), None);
        assert_eq!(g.step(&sample(air, false, 0.0, k)), Some(HealEvent::Stowed));
    }

    #[test]
    fn an_injector_armed_on_the_body_waits_and_an_inhaler_needs_the_mouth() {
        let mut g = HealGesture::default();
        let back = at(-0.16, -0.20, 0.02);
        let chest = at(0.14, 0.0, -0.20);
        g.step(&sample(back, true, 0.0, HealKind::Injector));
        g.step(&sample(chest, true, 1.0, HealKind::Injector));
        assert_eq!(g.step(&sample(chest, true, 1.0, HealKind::Injector)), None);
        g.step(&sample(at(0.45, 0.0, -0.2), true, 0.0, HealKind::Injector));
        assert_eq!(g.step(&sample(chest, true, 0.0, HealKind::Injector)), Some(HealEvent::Apply));

        let mut g = HealGesture::default();
        let k = HealKind::Inhaler;
        g.step(&sample(back, true, 0.0, k));
        assert_eq!(g.step(&sample(at(0.45, 0.0, 0.0), true, 1.0, k)), None);
        g.step(&sample(at(0.45, 0.0, 0.0), true, 0.0, k));
        let mouth = [0.0, 1.56, -0.10];
        assert_eq!(g.step(&sample(mouth, true, 0.0, k)), Some(HealEvent::Primed));
        assert_eq!(g.step(&sample(mouth, true, 1.0, k)), Some(HealEvent::Apply));
    }
}
