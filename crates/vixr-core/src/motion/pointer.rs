// `intersect` and `HoldChord` ported from cyberpunk-vr-port (https://github.com/dariulone/cyberpunk-vr-port), commit
// d0b863bac, `rust/crates/cvr-body/src/vr_overlay.rs` lines 150-226. MIT License, Copyright (c) 2026 dariulone; see
// vr-mod/NOTICE.md. VI-XR changes: the canvas size is a parameter (was the overlay's constants); the hit carries the
// panel-local point. `Click` and `RadialPick` are VI-XR's own (the press/release hysteresis numbers are GTAVXR's
// published design, grip .65/.45 and trigger .55/.20, taken as ideas only; no GTAVXR code).
//! A laser pointer for flat panels (menus, the wrist panel, the map) and a radial pick for wheels (weapon and radio).
//!
//! Space: OpenXR conventions (right-handed, -z forward out of the controller's aim pose, +y up). A panel's pose puts its
//! centre at `position` and its front facing +z (the viewer looks along -z onto it).

use super::xr::{Quat, Vec3, conjugate_quat, rotate_vector, v3};

/// A pose (OpenXR `XrPosef` layout: orientation then position).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub orientation: Quat,
    pub position: Vec3,
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    v3(a.x + b.x, a.y + b.y, a.z + b.z)
}
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    v3(a.x - b.x, a.y - b.y, a.z - b.z)
}
fn mul(a: Vec3, s: f32) -> Vec3 {
    v3(a.x * s, a.y * s, a.z * s)
}

/// Where a ray met a panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Canvas pixels, origin top-left.
    pub x: f32,
    pub y: f32,
    /// Metres along the ray.
    pub distance: f32,
    /// The hit in the ray's space.
    pub point: Vec3,
}

/// The farthest a pointer reaches a panel, metres.
pub const MAX_DISTANCE: f32 = 10.0;

/// Where a controller's aim ray meets the panel's front, in canvas pixels. A ray from behind the panel, along it, or
/// pointing away misses; so does a ray past [`MAX_DISTANCE`].
pub fn intersect(
    ray: &Pose,
    panel: &Pose,
    width: f32,
    height: f32,
    canvas_w: f32,
    canvas_h: f32,
) -> Option<Hit> {
    let inv = conjugate_quat(panel.orientation);
    let origin = rotate_vector(inv, sub(ray.position, panel.position));
    let ahead = rotate_vector(ray.orientation, v3(0.0, 0.0, -1.0));
    let direction = rotate_vector(inv, ahead);
    if !direction.z.is_finite() || direction.z >= -0.0001 || origin.z <= 0.0 {
        return None;
    }
    let t = -origin.z / direction.z;
    if !t.is_finite() || t <= 0.0 || t > MAX_DISTANCE || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let p = add(origin, mul(direction, t));
    if p.x.abs() > width * 0.5 || p.y.abs() > height * 0.5 {
        return None;
    }
    Some(Hit {
        x: (p.x / width + 0.5) * canvas_w,
        y: (0.5 - p.y / height) * canvas_h,
        distance: t,
        point: add(ray.position, mul(ahead, t)),
    })
}

/// Both sticks clicked and held: fires once per hold, after half a second (summons the menu or recentres).
#[derive(Clone, Copy, Debug, Default)]
pub struct HoldChord {
    pub held: f64,
    pub latched: bool,
}
impl HoldChord {
    pub fn update(&mut self, both: bool, dt: f32) -> bool {
        if !both {
            self.held = 0.0;
            self.latched = false;
            return false;
        }
        if self.latched {
            return false;
        }
        if dt.is_finite() && dt > 0.0 && dt <= 0.25 {
            self.held += dt as f64;
        } else {
            self.held = 0.0;
        }
        if self.held >= 0.5 {
            self.latched = true;
            return true;
        }
        false
    }
}

/// Edge of an analog press with hysteresis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    None,
    Down,
    Up,
}

/// An analog control (trigger, grip) read as a button: down at `on`, up under `off`; NaN reads as released.
#[derive(Clone, Copy, Debug)]
pub struct Click {
    pub on: f32,
    pub off: f32,
    pub down: bool,
}
impl Click {
    pub const TRIGGER: Click = Click {
        on: 0.55,
        off: 0.20,
        down: false,
    };
    pub const GRIP: Click = Click {
        on: 0.65,
        off: 0.45,
        down: false,
    };
    pub fn update(&mut self, v: f32) -> Edge {
        let v = if v.is_finite() { v } else { 0.0 };
        if !self.down && v >= self.on {
            self.down = true;
            Edge::Down
        } else if self.down && v < self.off {
            self.down = false;
            Edge::Up
        } else {
            Edge::None
        }
    }
}

/// A radial wheel (weapon or radio wheel): `n` sectors, sector 0 centred straight up, counted clockwise, chosen by a
/// stick past `enter` and kept until the stick goes back under `leave` (the selection survives the stick's return to
/// centre, as the title's wheel does) or swings into another sector by more than `margin` of a sector past the border.
#[derive(Clone, Copy, Debug)]
pub struct RadialPick {
    pub n: u32,
    pub enter: f32,
    pub leave: f32,
    pub margin: f32,
    pub selected: Option<u32>,
}
impl RadialPick {
    pub fn new(n: u32) -> RadialPick {
        RadialPick {
            n: n.max(1),
            enter: 0.55,
            leave: 0.25,
            margin: 0.15,
            selected: None,
        }
    }
    /// The sector a direction points into (x right, y up), and how far inside it from its nearer border (0 at the
    /// border, 0.5 at its middle).
    pub fn sector_of(&self, x: f32, y: f32) -> (u32, f32) {
        let tau = core::f32::consts::TAU;
        let a = x.atan2(y).rem_euclid(tau); // 0 up, clockwise
        let w = tau / self.n as f32;
        let f = (a / w + 0.5).rem_euclid(self.n as f32);
        let s = (f.floor() as u32).min(self.n - 1);
        let inside = 0.5 - (f - f.floor() - 0.5).abs();
        (s, inside)
    }
    /// Feeds a stick (or the pointer's offset from the wheel's centre, normalised to its radius).
    pub fn update(&mut self, x: f32, y: f32) -> Option<u32> {
        if !(x.is_finite() && y.is_finite()) {
            return self.selected;
        }
        let r = (x * x + y * y).sqrt();
        if r >= self.enter {
            let (s, inside) = self.sector_of(x, y);
            match self.selected {
                Some(cur) if cur != s && inside < self.margin => {}
                _ => self.selected = Some(s),
            }
        }
        self.selected
    }
    pub fn clear(&mut self) {
        self.selected = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(p: Vec3) -> Pose {
        Pose {
            orientation: Quat::IDENTITY,
            position: p,
        }
    }

    #[test]
    fn a_ray_straight_at_the_centre_hits_the_canvas_centre() {
        let panel = pose(v3(0.0, 1.5, -2.0));
        let h = intersect(&pose(v3(0.0, 1.5, 0.0)), &panel, 1.0, 0.5, 1000.0, 500.0).unwrap();
        assert!(
            (h.x - 500.0).abs() < 1e-3
                && (h.y - 250.0).abs() < 1e-3
                && (h.distance - 2.0).abs() < 1e-4
        );
    }

    #[test]
    fn up_and_left_map_to_the_top_left() {
        let panel = pose(v3(0.0, 0.0, -1.0));
        let h = intersect(
            &pose(v3(-0.25, 0.125, 0.0)),
            &panel,
            1.0,
            0.5,
            1000.0,
            500.0,
        )
        .unwrap();
        assert!(
            (h.x - 250.0).abs() < 1e-2 && (h.y - 125.0).abs() < 1e-2,
            "{h:?}"
        );
    }

    #[test]
    fn misses_off_the_edge_behind_and_away() {
        let panel = pose(v3(0.0, 0.0, -1.0));
        assert!(intersect(&pose(v3(0.6, 0.0, 0.0)), &panel, 1.0, 0.5, 1.0, 1.0).is_none());
        assert!(intersect(&pose(v3(0.0, 0.0, -2.0)), &panel, 1.0, 0.5, 1.0, 1.0).is_none());
        let away = Pose {
            orientation: Quat {
                x: 0.0,
                y: 1.0,
                z: 0.0,
                w: 0.0,
            },
            position: v3(0.0, 0.0, 0.0),
        };
        assert!(intersect(&away, &panel, 1.0, 0.5, 1.0, 1.0).is_none());
    }

    #[test]
    fn the_chord_fires_once_per_hold() {
        let mut c = HoldChord::default();
        let fired: u32 = (0..60).map(|_| c.update(true, 1.0 / 60.0) as u32).sum();
        assert_eq!(fired, 1);
        assert!(!c.update(false, 0.016));
        let fired: u32 = (0..40).map(|_| c.update(true, 1.0 / 60.0) as u32).sum();
        assert_eq!(fired, 1);
    }

    #[test]
    fn click_hysteresis() {
        let mut c = Click::TRIGGER;
        assert_eq!(c.update(0.5), Edge::None);
        assert_eq!(c.update(0.6), Edge::Down);
        assert_eq!(c.update(0.3), Edge::None);
        assert_eq!(c.update(f32::NAN), Edge::Up);
    }

    #[test]
    fn radial_pick_keeps_its_choice_and_resists_border_jitter() {
        let mut w = RadialPick::new(8);
        assert_eq!(w.update(0.1, 0.1), None);
        assert_eq!(w.update(0.0, 1.0), Some(0));
        assert_eq!(w.update(1.0, 0.0), Some(2));
        assert_eq!(w.update(0.0, 0.0), Some(2), "back to centre keeps it");
        // just past the 2/3 border (67.5 deg + a little from 90): stays 2
        let a = (90.0f32 + 22.5 + 3.0).to_radians();
        assert_eq!(w.update(a.cos(), a.sin()), Some(2));
        assert_eq!(w.update(0.0, -1.0), Some(4));
        assert_eq!(w.update(-1.0, 0.0), Some(6));
    }
}
