// Holster zones. The reach radii, the stow reach (`(reach + 0.08).max(0.22)`) and the hand-to-grab-span distance
// (`span_dist`) are ported from cyberpunk-vr-port (https://github.com/dariulone/cyberpunk-vr-port), commit d0b863bac,
// `rust/crates/cvr-ffi/src/mechanics/holster.rs` (the `RIGHT` table lines 172-232, `stow_reach` 1991, `span_dist`
// 2003, the nearest-copy choice in `grab` 2203-2232). MIT License, Copyright (c) 2026 dariulone; see vr-mod/NOTICE.md.
// VI-XR changes: zones are body-frame points rather than the engine's bone slots (the slot poses were Cyberpunk's
// skeleton and are not taken); the over-the-shoulder box test, the grip thresholds and the tap-vs-hold rule follow
// GTAVXR's published design (ideas only, no GTAVXR code; it has no licence).
//! Holsters: where on the body a hand reaches to draw or put away a weapon, and the grip gesture that does it.
//!
//! Body frame: `right`, `up`, `fwd` unit axes and an origin (the hips' centre for hip, thigh and back zones, the
//! chest's for chest and shoulder zones), metres. The title side feeds the anchors from the player's bones (or the
//! head with a fixed body model when bones are not available) and acts on [`Event`]s with its own equip natives.

use super::pointer::{Click, Edge};

pub type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn dist(a: V3, b: V3) -> f32 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

/// The distance from `p` to the segment `a..b` (to `a` alone without `b`): a long gun over the shoulder is taken
/// anywhere along its stock, a blade anywhere along its handle.
pub fn span_dist(p: V3, a: V3, b: Option<V3>) -> f32 {
    let Some(b) = b else { return dist(p, a) };
    let ab = sub(b, a);
    let l2 = dot(ab, ab);
    let mut t = 0.0;
    if l2 > 1e-9 {
        t = (dot(sub(p, a), ab) / l2).clamp(0.0, 1.0);
    }
    dist(p, [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Hips,
    Chest,
}

/// What a zone holds by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pistol,
    Long,
    Melee,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    pub name: &'static str,
    pub anchor: Anchor,
    /// Centre in body words: [right, up, fwd] from the anchor, for the RIGHT side; [`Zone::mirrored`] flips `right`.
    pub at: V3,
    /// A grab line from the centre ([right, up, fwd] direction, length): a stock or handle taken anywhere along it.
    pub grab: Option<(V3, f32)>,
    /// Reach radius, metres (cyberpunk-vr-port's per-place values).
    pub reach: f32,
    pub kind: Kind,
    /// Only this hand (0 left, 1 right) draws from it; `None` = either.
    pub hand: Option<usize>,
}

impl Zone {
    pub fn mirrored(mut self) -> Zone {
        self.at[0] = -self.at[0];
        if let Some((d, l)) = self.grab {
            self.grab = Some(([-d[0], d[1], d[2]], l));
        }
        self.hand = self.hand.map(|h| 1 - h);
        self
    }
    /// Putting a weapon back is more forgiving than taking it.
    pub fn stow_reach(&self) -> f32 {
        (self.reach + 0.08).max(0.22)
    }
}

/// The default zones (right-handed player; the radii are cyberpunk-vr-port's: hip .15, other hip .13, underarm .14,
/// back of the shoulder .25 with a .32 m grab line, lower back .22, thigh .12). The centres are a generic adult body,
/// to be tuned against the title's skeleton.
pub const DEFAULT_ZONES: [Zone; 7] = [
    Zone {
        name: "hip_r",
        anchor: Anchor::Hips,
        at: [0.20, 0.0, 0.02],
        grab: None,
        reach: 0.15,
        kind: Kind::Pistol,
        hand: Some(1),
    },
    Zone {
        name: "hip_l",
        anchor: Anchor::Hips,
        at: [-0.20, 0.0, 0.02],
        grab: None,
        reach: 0.13,
        kind: Kind::Melee,
        hand: None,
    },
    Zone {
        name: "underarm_l",
        anchor: Anchor::Chest,
        at: [-0.10, -0.08, 0.04],
        grab: None,
        reach: 0.14,
        kind: Kind::Pistol,
        hand: Some(1),
    },
    Zone {
        name: "shoulder_r",
        anchor: Anchor::Chest,
        at: [0.12, 0.18, -0.10],
        grab: Some(([0.0, -0.7, -0.7], 0.32)),
        reach: 0.25,
        kind: Kind::Long,
        hand: None,
    },
    Zone {
        name: "shoulder_l",
        anchor: Anchor::Chest,
        at: [-0.12, 0.18, -0.10],
        grab: Some(([0.0, -0.7, -0.7], 0.32)),
        reach: 0.25,
        kind: Kind::Long,
        hand: None,
    },
    Zone {
        name: "lower_back",
        anchor: Anchor::Hips,
        at: [0.0, 0.05, -0.15],
        grab: None,
        reach: 0.22,
        kind: Kind::Any,
        hand: None,
    },
    Zone {
        name: "thigh_r",
        anchor: Anchor::Hips,
        at: [0.17, -0.25, 0.03],
        grab: None,
        reach: 0.12,
        kind: Kind::Melee,
        hand: Some(1),
    },
];

/// The body's frame this frame.
#[derive(Clone, Copy, Debug)]
pub struct BodyFrame {
    pub hips: V3,
    pub chest: V3,
    pub right: V3,
    pub up: V3,
    pub fwd: V3,
}

impl BodyFrame {
    fn place(&self, anchor: Anchor, w: V3) -> V3 {
        let o = match anchor {
            Anchor::Hips => self.hips,
            Anchor::Chest => self.chest,
        };
        let mut p = o;
        for k in 0..3 {
            p[k] += self.right[k] * w[0] + self.up[k] * w[1] + self.fwd[k] * w[2];
        }
        p
    }
    fn dir_to_world(&self, w: V3) -> V3 {
        let mut p = [0.0; 3];
        for k in 0..3 {
            p[k] = self.right[k] * w[0] + self.up[k] * w[1] + self.fwd[k] * w[2];
        }
        p
    }
    /// The distance from a hand to a zone's grab span.
    pub fn zone_dist(&self, z: &Zone, hand: V3) -> f32 {
        let a = self.place(z.anchor, z.at);
        let b = z.grab.map(|(d, l)| {
            let mut d = self.dir_to_world(d);
            let n = dot(d, d).sqrt();
            if n > 1e-6 {
                for v in &mut d {
                    *v *= l / n;
                }
            }
            [a[0] + d[0], a[1] + d[1], a[2] + d[2]]
        });
        span_dist(hand, a, b)
    }
}

/// The nearest zone within reach of a hand (`stowing`: the wider stow reach), and how far.
pub fn nearest(
    zones: &[Zone],
    body: &BodyFrame,
    hand_idx: usize,
    hand: V3,
    stowing: bool,
) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (i, z) in zones.iter().enumerate() {
        if z.hand.is_some_and(|h| h != hand_idx) {
            continue;
        }
        let d = body.zone_dist(z, hand);
        let r = if stowing { z.stow_reach() } else { z.reach };
        if d.is_finite() && d < r && best.is_none_or(|b| d < b.1) {
            best = Some((i, d));
        }
    }
    best
}

/// GTAVXR's shoulder box (design): the hand in the head-yaw frame, 5.5-36 cm toward its own side, -17..+19 cm up,
/// -3.5..+30 cm behind the head, within 39 cm of it (the ear and shoulder volume, not the torso). `local` = hand - head
/// in [right, up, fwd] of the head's yaw.
pub fn in_shoulder_box(local: V3, hand_idx: usize) -> bool {
    let side = if hand_idx == 1 { local[0] } else { -local[0] };
    let back = -local[2];
    (0.055..=0.36).contains(&side)
        && (-0.17..=0.19).contains(&local[1])
        && (-0.035..=0.30).contains(&back)
        && dot(local, local) <= 0.39 * 0.39
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// Grip closed in a zone with the hand empty: draw what the zone holds.
    Draw { hand: usize, zone: usize },
    /// Grip let go in a zone (stow reach) with a weapon in the hand: put it there.
    Stow { hand: usize, zone: usize },
    /// Grip held in a zone past [`Holsters::WHEEL_AFTER_S`]: open the weapon wheel for that zone.
    Wheel { hand: usize, zone: usize },
}

/// One hand's grip against the zones: a short squeeze in a zone draws, a held squeeze opens the zone's wheel, opening
/// the hand in a zone while armed stows.
#[derive(Clone, Copy, Debug)]
pub struct Holsters {
    grip: [Click; 2],
    pressed_in: [Option<(usize, f32)>; 2],
    wheel_open: [bool; 2],
}

impl Default for Holsters {
    fn default() -> Self {
        Holsters {
            grip: [Click::GRIP; 2],
            pressed_in: [None; 2],
            wheel_open: [false; 2],
        }
    }
}

impl Holsters {
    /// GTAVXR's tap window (design): a release within .35 s is a tap.
    pub const TAP_S: f32 = 0.35;
    pub const WHEEL_AFTER_S: f32 = 0.35;

    /// One frame for one hand. `armed`: the hand holds a weapon. `now_s`: a monotonic clock.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        zones: &[Zone],
        body: &BodyFrame,
        hand_idx: usize,
        hand: V3,
        grip: f32,
        armed: bool,
        now_s: f32,
    ) -> Option<Event> {
        let h = hand_idx.min(1);
        match self.grip[h].update(grip) {
            Edge::Down => {
                self.pressed_in[h] = None;
                self.wheel_open[h] = false;
                if !armed && let Some((z, _)) = nearest(zones, body, h, hand, false) {
                    self.pressed_in[h] = Some((z, now_s));
                }
                None
            }
            Edge::Up => {
                let was = self.pressed_in[h].take();
                let wheel = core::mem::replace(&mut self.wheel_open[h], false);
                if let Some((zone, at)) = was {
                    if !wheel && now_s - at <= Self::TAP_S {
                        return Some(Event::Draw { hand: h, zone });
                    }
                    return None;
                }
                if armed {
                    return nearest(zones, body, h, hand, true)
                        .map(|(zone, _)| Event::Stow { hand: h, zone });
                }
                None
            }
            Edge::None => {
                if let Some((zone, at)) = self.pressed_in[h]
                    && !self.wheel_open[h]
                    && now_s - at > Self::WHEEL_AFTER_S
                {
                    self.wheel_open[h] = true;
                    return Some(Event::Wheel { hand: h, zone });
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: BodyFrame = BodyFrame {
        hips: [0.0, 1.0, 0.0],
        chest: [0.0, 1.35, 0.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        fwd: [0.0, 0.0, -1.0],
    };

    #[test]
    fn span_distance() {
        assert!((span_dist([1.0, 0.0, 0.0], [0.0; 3], None) - 1.0).abs() < 1e-6);
        assert!((span_dist([0.5, 1.0, 0.0], [0.0; 3], Some([1.0, 0.0, 0.0])) - 1.0).abs() < 1e-6);
        assert!((span_dist([2.0, 0.0, 0.0], [0.0; 3], Some([1.0, 0.0, 0.0])) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn the_right_hand_at_the_right_hip_finds_it_the_left_does_not() {
        let at = [0.21, 1.0, -0.02];
        assert_eq!(
            nearest(&DEFAULT_ZONES, &BODY, 1, at, false).map(|n| DEFAULT_ZONES[n.0].name),
            Some("hip_r")
        );
        assert_eq!(
            nearest(&DEFAULT_ZONES, &BODY, 0, at, false).map(|n| DEFAULT_ZONES[n.0].name),
            None
        );
    }

    #[test]
    fn the_shoulder_is_taken_along_its_stock() {
        // 20 cm down the grab line behind the right shoulder, 10 cm off it
        let z = &DEFAULT_ZONES[3];
        let d = BODY.zone_dist(z, [0.12 + 0.10, 1.35 + 0.18 - 0.14, 0.10 + 0.14]);
        assert!(d < z.reach && (d - 0.10).abs() < 0.01, "{d}");
    }

    #[test]
    fn tap_draws_hold_opens_the_wheel_release_armed_stows() {
        let mut h = Holsters::default();
        let at = [0.21, 1.0, -0.02];
        assert_eq!(
            h.update(&DEFAULT_ZONES, &BODY, 1, at, 0.9, false, 0.0),
            None
        );
        assert_eq!(
            h.update(&DEFAULT_ZONES, &BODY, 1, at, 0.1, false, 0.2),
            Some(Event::Draw { hand: 1, zone: 0 })
        );
        assert_eq!(
            h.update(&DEFAULT_ZONES, &BODY, 1, at, 0.9, false, 1.0),
            None
        );
        assert_eq!(
            h.update(&DEFAULT_ZONES, &BODY, 1, at, 0.9, false, 1.5),
            Some(Event::Wheel { hand: 1, zone: 0 })
        );
        assert_eq!(
            h.update(&DEFAULT_ZONES, &BODY, 1, at, 0.1, false, 2.0),
            None
        );
        // armed: the grip closes on the gun (no zone press), opening it at the hip stows
        assert_eq!(
            h.update(&DEFAULT_ZONES, &BODY, 1, [0.4, 1.2, -0.5], 0.9, true, 3.0),
            None
        );
        assert_eq!(
            h.update(&DEFAULT_ZONES, &BODY, 1, [0.27, 1.0, 0.0], 0.1, true, 4.0),
            Some(Event::Stow { hand: 1, zone: 0 })
        );
    }

    #[test]
    fn shoulder_box() {
        assert!(in_shoulder_box([0.15, 0.0, -0.10], 1));
        assert!(!in_shoulder_box([0.15, 0.0, -0.10], 0));
        assert!(!in_shoulder_box([0.15, -0.3, -0.10], 1));
        assert!(
            !in_shoulder_box([0.15, 0.0, 0.20], 1),
            "in front of the face is not the shoulder"
        );
    }
}
