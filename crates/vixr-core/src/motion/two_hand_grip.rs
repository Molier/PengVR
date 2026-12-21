// Adapted from egaliTechnology/larp-vr crates/larp-hle/src/arm_ik.rs at 9ead949 (GPL-3.0), itself adapted from
// kestrel-next (GPL-3.0-or-later). `TwoHandGrip::step` is upstream `apply_two_hand_with` (lines 279-356) with its
// state struct; `quat_from_to` comes from our `qmath` (same shortest-arc rule as upstream `qbetween`).
// VI-XR changes: `Target`/`TwoHandGrip` made public, the static mutex removed so callers own the state.
//! Two-handed gun stabilisation: when a long gun is held in the right hand and the left hand rests on the barrel
//! ahead of the right wrist, the right hand's aim axis is turned onto the right-to-left line (keeping the right
//! hand's roll) and the left wrist is placed on the foregrip.
//!
//! This is the model-space rule of upstream's arm IK: the aim axis is the hand rotation's local +x, the support hand
//! engages and releases with hysteresis on its position along the barrel and radially away from it, and the effect
//! is blended in and out over frames rather than switched.

use super::aim::normalize;
use super::qmath::{dot3, quat_from_to, quat_mul, quat_norm};

pub type V3 = [f32; 3];
pub type Q = [f32; 4];

/// A wrist target: where the wrist is and which way the hand (its +x axis) points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub wrist: V3,
    pub rotation: Q,
}

/// Index 0 is the left hand, 1 the right hand (upstream's `targets` order).
pub type Pair = [Option<Target>; 2];

/// Engage/release hysteresis along the barrel (`arm_ik.rs:315-318`) and radially (`:315-318`).
const ENTER_ALONG: core::ops::RangeInclusive<f32> = 0.14..=0.62;
const ENTER_RADIAL_MAX: f32 = 0.16;
const EXIT_ALONG: core::ops::RangeInclusive<f32> = 0.08..=0.72;
const EXIT_RADIAL_MAX: f32 = 0.24;
/// Blend added or removed per frame (`arm_ik.rs:321-325`).
const BLEND_STEP: f32 = 0.25;
/// The left wrist's place along the blended direction (`arm_ik.rs:345`).
const FOREGRIP_MIN_M: f32 = 0.16;
const FOREGRIP_MAX_M: f32 = 0.52;

/// `arm_ik.rs:279-286` (`TwoHandState`): engaged flag and cross-fade weight.
#[derive(Clone, Copy, Debug, Default)]
pub struct TwoHandGrip {
    held: bool,
    blend: f32,
}

impl TwoHandGrip {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the grip is currently engaged (after the last step).
    pub fn held(&self) -> bool {
        self.held
    }

    /// The current blend weight, 0..=1.
    pub fn blend(&self) -> f32 {
        self.blend
    }

    /// `arm_ik.rs:293-356` (`apply_two_hand_with`): one frame. Mirrors the targets when the pair is complete,
    /// otherwise only fades the blend out. Returns whether the hands are engaged after this frame.
    pub fn step(&mut self, targets: &mut Pair, armed: bool) -> bool {
        let (Some(left), Some(right)) = (targets[0], targets[1]) else {
            self.held = false;
            self.blend = (self.blend - BLEND_STEP).max(0.0);
            return false;
        };
        let Some(aim_dir) = normalize(qrot(&right.rotation, &[1.0, 0.0, 0.0])) else {
            self.held = false;
            self.blend = 0.0;
            return false;
        };
        let delta = sub(&left.wrist, &right.wrist);
        let along = dot3(&delta, &aim_dir);
        let radial = length(&sub(&delta, &scale(&aim_dir, along)));

        if !armed {
            self.held = false;
        } else if !self.held {
            if ENTER_ALONG.contains(&along) && radial <= ENTER_RADIAL_MAX {
                self.held = true;
            }
        } else if !EXIT_ALONG.contains(&along) || radial > EXIT_RADIAL_MAX {
            self.held = false;
        }

        self.blend = if self.held {
            (self.blend + BLEND_STEP).min(1.0)
        } else {
            (self.blend - BLEND_STEP).max(0.0)
        };
        if self.blend <= 0.01 {
            return false;
        }
        let Some(two_dir) = normalize(delta) else {
            return false;
        };
        let blended_dir = normalize(add(
            &scale(&aim_dir, 1.0 - self.blend),
            &scale(&two_dir, self.blend),
        ))
        .unwrap_or(two_dir);
        if let Some(turn) = shortest_turn(&aim_dir, &blended_dir) {
            let mut new_rot = quat_mul(&turn, &right.rotation);
            quat_norm(&mut new_rot);
            targets[1] = Some(Target {
                wrist: right.wrist,
                rotation: new_rot,
            });
        }
        let foregrip_dist = along.clamp(FOREGRIP_MIN_M, FOREGRIP_MAX_M);
        let foregrip_pos = add(&right.wrist, &scale(&blended_dir, foregrip_dist));
        let new_left_wrist = add(
            &scale(&left.wrist, 1.0 - self.blend),
            &scale(&foregrip_pos, self.blend),
        );
        targets[0] = Some(Target {
            wrist: new_left_wrist,
            rotation: left.rotation,
        });
        self.held
    }
}

fn sub(a: &V3, b: &V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: &V3, b: &V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: &V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn length(a: &V3) -> f32 {
    dot3(a, a).sqrt()
}
fn qrot(q: &Q, v: &V3) -> V3 {
    super::qmath::quat_rotate_vec(q, v)
}

/// The shortest turn from `a` to `b` (`qbetween`, `arm_ik.rs:224-234`), via our `qmath::quat_from_to`.
fn shortest_turn(a: &V3, b: &V3) -> Option<Q> {
    let ua = normalize(*a)?;
    let ub = normalize(*b)?;
    Some(quat_from_to(&ua, &ub))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::qmath::quat_rotate_vec;

    fn close(a: V3, b: V3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4)
    }

    /// A rotation whose local +x points along `(r, f, u)` columns `ahead, up, right` (`arm_ik.rs:1237`).
    fn pointing_along_y() -> Q {
        // ahead = +Y, up = +Z, right = +X: columns (x=ahead, y=up, z=right).
        // q = 90 degrees about +Z, [0, 0, sin45, cos45].
        let k = core::f32::consts::FRAC_1_SQRT_2;
        [0.0, 0.0, k, k]
    }

    fn aim_of(t: Target) -> V3 {
        normalize(quat_rotate_vec(&t.rotation, &[1.0, 0.0, 0.0])).unwrap()
    }

    /// `arm_ik.rs:1233-1265` (`two_hand_aim_engages_along_barrel_and_releases_with_hysteresis`).
    #[test]
    fn engages_along_the_barrel_and_releases_with_hysteresis() {
        let mut state = TwoHandGrip::new();
        let right = Target {
            wrist: [0.15, 0.30, 1.25],
            rotation: pointing_along_y(),
        };
        let left_near = Target {
            wrist: [0.22, 0.65, 1.28], // 0.35 m ahead, ~0.076 m radial
            rotation: right.rotation,
        };
        // Unarmed never engages.
        let mut t = [Some(left_near), Some(right)];
        assert!(!state.step(&mut t, false));
        assert_eq!(state.blend(), 0.0);

        // Armed engages (4 frames to full blend) and turns the aim onto the right->left line.
        for _ in 0..4 {
            t = [Some(left_near), Some(right)];
            assert!(state.step(&mut t, true));
        }
        assert_eq!(state.blend(), 1.0);
        let aimed = aim_of(t[1].unwrap());
        let expected = normalize(sub(&left_near.wrist, &right.wrist)).unwrap();
        assert!(dot3(&aimed, &expected) > 0.999, "{aimed:?}");
        // The left wrist moved onto the foregrip, 0.35 m ahead of the right wrist along the line.
        let wl = t[0].unwrap().wrist;
        assert!(
            close(wl, add(&right.wrist, &scale(&expected, 0.35))),
            "{wl:?}"
        );
        // The right wrist stays put.
        assert_eq!(t[1].unwrap().wrist, right.wrist);

        // Moving the left hand far away disengages.
        let left_far = Target {
            wrist: [-0.30, 0.10, 1.00],
            rotation: right.rotation,
        };
        t = [Some(left_far), Some(right)];
        assert!(!state.step(&mut t, true));
        assert!(!state.held());
    }

    #[test]
    fn blend_fades_out_over_frames_and_pairs_clear_immediately() {
        let mut state = TwoHandGrip::new();
        let right = Target {
            wrist: [0.15, 0.30, 1.25],
            rotation: pointing_along_y(),
        };
        let left = Target {
            wrist: [0.22, 0.65, 1.28],
            rotation: right.rotation,
        };
        let mut t = [Some(left), Some(right)];
        for _ in 0..2 {
            state.step(&mut t, true);
        }
        assert!((state.blend() - 0.5).abs() < 1e-6);
        // Without the support hand the blend decays by a quarter per frame.
        let mut t2 = [None, Some(right)];
        assert!(!state.step(&mut t2, true));
        assert!((state.blend() - 0.25).abs() < 1e-6);
        assert!(!state.step(&mut t2, true));
        assert_eq!(state.blend(), 0.0);
        // Degenerate aim rotation is refused without panicking.
        let mut t3 = [
            Some(left),
            Some(Target {
                wrist: right.wrist,
                rotation: [f32::NAN, 0.0, 0.0, 1.0],
            }),
        ];
        assert!(!state.step(&mut t3, true));
        assert_eq!(state.blend(), 0.0);
    }

    #[test]
    fn foregrip_distance_is_clamped_and_the_left_rotation_is_kept() {
        let mut state = TwoHandGrip::new();
        let right = Target {
            wrist: [0.0, 0.0, 0.0],
            rotation: pointing_along_y(),
        };
        // Left hand 0.14 m ahead along +Y (inside the engage window), on the barrel line.
        let left = Target {
            wrist: [0.0, 0.14, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        };
        let mut t = [Some(left), Some(right)];
        for _ in 0..4 {
            state.step(&mut t, true);
        }
        // The foregrip clamps to at least 0.16 m.
        let wl = t[0].unwrap().wrist;
        assert!(close(wl, [0.0, 0.16, 0.0]), "{wl:?}");
        assert_eq!(t[0].unwrap().rotation, [0.0, 0.0, 0.0, 1.0]);
        // A far but still in-window left hand clamps to 0.52 m.
        let mut state = TwoHandGrip::new();
        let far = Target {
            wrist: [0.0, 0.60, 0.0],
            rotation: left.rotation,
        };
        let mut t = [Some(far), Some(right)];
        for _ in 0..4 {
            state.step(&mut t, true);
        }
        assert!(close(t[0].unwrap().wrist, [0.0, 0.52, 0.0]));
    }

    #[test]
    fn radial_distance_controls_engage_and_release_bands() {
        let right = Target {
            wrist: [0.0, 0.0, 0.0],
            rotation: pointing_along_y(),
        };
        let at = |x: f32, y: f32| Target {
            wrist: [x, y, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        };
        // 0.20 m radial: outside the 0.16 engage limit -> never engages.
        let mut state = TwoHandGrip::new();
        let mut t = [Some(at(0.20, 0.30)), Some(right)];
        assert!(!state.step(&mut t, true));
        // 0.14 m radial: engages; 0.20 m radial stays engaged (under the 0.24 release limit).
        let mut state = TwoHandGrip::new();
        let mut t = [Some(at(0.14, 0.30)), Some(right)];
        assert!(state.step(&mut t, true));
        let mut t = [Some(at(0.20, 0.30)), Some(right)];
        assert!(state.step(&mut t, true));
        // 0.30 m radial releases.
        let mut t = [Some(at(0.30, 0.30)), Some(right)];
        assert!(!state.step(&mut t, true));
    }
}
