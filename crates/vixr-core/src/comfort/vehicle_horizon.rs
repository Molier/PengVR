// Ported from reqlay's fp-drivecam (commit 648513e, MIT License, Copyright (c) 2026 reqlay), `src/physics.rs`: the
// per-class horizon and lean terms, the travel and ground slope of a two-wheeler, with `src/config.rs`'s defaults and
// `src/game.rs`'s classes. Changes: only these comfort terms (no g-force, impact, look or FOV effects, no wheelie
// peek); exponential smoothing at the donor's time constants.
//! How much of a vehicle's pitch and roll to take out of the eyes, and how far the head leans with it, by kind.
//!
//! Degrees: pitch positive nose up, roll positive right side down. The outputs are **added** to the camera's own.

#![forbid(unsafe_code)]

const G: f32 = 9.81;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VehicleKind {
    Car,
    Motorbike,
    Bicycle,
    Quad,
    Watercraft,
    Plane,
    Helicopter,
}

/// One frame of the vehicle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VehicleSample {
    pub pitch_deg: f32,
    pub roll_deg: f32,
    /// The camera's own roll (the vehicle's, if it is rigid on it).
    pub camera_roll_deg: f32,
    /// The z of the vehicle's up: 1 level, 0 on its side.
    pub up_z: f32,
    /// Velocity along the vehicle's forward and right, and the world's up, m/s.
    pub forward_mps: f32,
    pub right_mps: f32,
    pub climb_mps: f32,
    /// Acceleration in g: the world's up (0 at rest) and the vehicle's right.
    pub up_accel_g: f32,
    pub right_accel_g: f32,
    /// Radians a second.
    pub yaw_rate: f32,
    pub pitch_rate: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Level {
    pub pitch_deg: f32,
    pub roll_deg: f32,
    /// The head's lean: to the right and up (down is negative), metres, and a roll of its own.
    pub lean_x_m: f32,
    pub lean_z_m: f32,
    pub lean_roll_deg: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Horizon {
    kind: Option<VehicleKind>,
    ground_pitch: Option<f32>,
    now: Level,
}

fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// What is over `dead`, keeping the sign.
fn over(v: f32, dead: f32) -> f32 {
    (v.abs() - dead).max(0.0) * v.signum()
}

impl Horizon {
    /// `kind`: `None` on foot, which forgets everything.
    pub fn step(&mut self, kind: Option<VehicleKind>, s: &VehicleSample, dt: f32) -> Level {
        let values = [
            s.pitch_deg, s.roll_deg, s.camera_roll_deg, s.up_z, s.forward_mps, s.right_mps, s.climb_mps,
            s.up_accel_g, s.right_accel_g, s.yaw_rate, s.pitch_rate,
        ];
        let Some(kind) = kind.filter(|_| values.iter().all(|v| v.is_finite())) else {
            *self = Self::default();
            return self.now;
        };
        if self.kind != Some(kind) {
            *self = Self { kind: Some(kind), ..Self::default() };
        }
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        let t = self.target(kind, s, dt);
        let step = |now: &mut f32, to: f32, tau: f32| *now += (to - *now) * (1.0 - (-dt / tau).exp());
        let (pitch_tau, roll_tau) = match kind {
            VehicleKind::Car | VehicleKind::Quad => (0.06, 0.10),
            VehicleKind::Watercraft => (0.10, 0.10),
            VehicleKind::Plane | VehicleKind::Helicopter => (0.10, 0.08),
            VehicleKind::Motorbike | VehicleKind::Bicycle => (0.06, 0.07),
        };
        let lean_tau = if kind == VehicleKind::Quad { 0.11 } else { 0.16 };
        step(&mut self.now.pitch_deg, t.pitch_deg, pitch_tau);
        step(&mut self.now.roll_deg, t.roll_deg, roll_tau);
        step(&mut self.now.lean_x_m, t.lean_x_m, lean_tau);
        step(&mut self.now.lean_z_m, t.lean_z_m, lean_tau);
        step(&mut self.now.lean_roll_deg, t.lean_roll_deg, lean_tau);
        self.now
    }

    fn target(&mut self, kind: VehicleKind, s: &VehicleSample, dt: f32) -> Level {
        let upright = smoothstep(0.0, 0.30, s.up_z);
        let speed = s.forward_mps.hypot(s.right_mps);
        let camber = |share: f32| (-over(s.roll_deg, 2.0) * share * upright).clamp(-8.0, 8.0);
        let mut out = Level::default();
        match kind {
            VehicleKind::Car => out.roll_deg = camber(0.25),
            VehicleKind::Quad => {
                let lat = 0.65 * (s.forward_mps.max(0.0) * s.yaw_rate / G) + 0.35 * s.right_accel_g;
                let lean = (lat / 1.1).clamp(-1.2, 1.2) * upright;
                out = Level {
                    pitch_deg: 0.0,
                    roll_deg: camber(0.25 * 1.4),
                    lean_x_m: lean * 0.065,
                    lean_z_m: -lean.abs() * 0.020,
                    lean_roll_deg: lean * 4.5,
                };
            }
            VehicleKind::Motorbike | VehicleKind::Bicycle => {
                // A hill climbed must not read as a wheelie, nor one parked on: the ground's slope comes off first.
                let speed_3d = speed.hypot(s.climb_mps);
                let along = smoothstep(0.3, 0.7, s.forward_mps.abs() / (s.forward_mps.abs() + s.right_mps.abs()).max(1e-3));
                let travel = if speed_3d > 0.5 && s.forward_mps.abs() > 0.5 {
                    (s.climb_mps / speed_3d * s.forward_mps.signum()).clamp(-0.98, 0.98).asin().to_degrees().clamp(-25.0, 25.0)
                } else {
                    0.0
                };
                let grounded = smoothstep(0.25, 0.65, s.up_accel_g + 1.0);
                let slope = smoothstep(1.5, 4.0, s.forward_mps.abs()) * along * grounded;
                let parked = (1.0 - smoothstep(0.3, 1.0, speed)) * grounded * (1.0 - smoothstep(0.10, 0.25, s.pitch_rate.abs()));
                let a = 1.0 - (-dt / 0.3).exp();
                let mut ground = self.ground_pitch.unwrap_or(s.pitch_deg);
                ground += (travel - ground) * a * slope;
                ground += (s.pitch_deg - ground) * a * parked;
                self.ground_pitch = Some(ground);
                let rel = s.pitch_deg - travel * slope - ground * (grounded - slope);
                let level = if rel >= 0.0 { 0.72 } else { 0.35 };
                out.pitch_deg = (-over(rel, 6.0) * level * upright).clamp(-32.0, 32.0);
                out.roll_deg = (-s.camera_roll_deg * 0.55 * upright).clamp(-22.0, 22.0);
                let scale = if kind == VehicleKind::Bicycle { 0.5 } else { 1.0 };
                let lean = (s.roll_deg / 40.0).clamp(-1.0, 1.0) * upright * scale * smoothstep(0.5, 3.0, speed);
                out.lean_x_m = lean * 0.055;
                out.lean_z_m = -lean.abs() * 0.020;
            }
            VehicleKind::Watercraft => {
                out.pitch_deg = (-over(s.pitch_deg, 2.0) * 0.45 * upright).clamp(-14.0, 14.0);
                out.roll_deg = (-s.camera_roll_deg * 0.50 * upright).clamp(-16.0, 16.0);
                out.lean_x_m = (s.roll_deg / 25.0).clamp(-1.0, 1.0) * upright * smoothstep(2.0, 8.0, speed) * 0.040;
            }
            VehicleKind::Plane => {
                out.roll_deg = (-s.roll_deg * 0.16 * smoothstep(0.05, 0.50, s.up_z)).clamp(-7.0, 7.0);
            }
            VehicleKind::Helicopter => {
                out.pitch_deg = (-s.pitch_deg * 0.20 * upright).clamp(-6.0, 6.0);
                out.roll_deg = (-s.camera_roll_deg * 0.20 * upright).clamp(-8.0, 8.0);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(kind: VehicleKind, s: VehicleSample) -> Level {
        let mut h = Horizon::default();
        let mut out = Level::default();
        for _ in 0..300 {
            out = h.step(Some(kind), &s, 1.0 / 90.0);
        }
        out
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.05
    }

    #[test]
    fn each_kind_takes_out_the_donors_share() {
        let s = VehicleSample { pitch_deg: 12.0, roll_deg: 12.0, camera_roll_deg: 12.0, up_z: 0.97, ..Default::default() };
        let car = run(VehicleKind::Car, s);
        assert!(near(car.roll_deg, -2.5) && car.pitch_deg == 0.0);
        let boat = run(VehicleKind::Watercraft, s);
        assert!(near(boat.pitch_deg, -4.5) && near(boat.roll_deg, -6.0));
        assert!(near(run(VehicleKind::Plane, s).roll_deg, -1.92));
        let heli = run(VehicleKind::Helicopter, s);
        assert!(near(heli.pitch_deg, -2.4) && near(heli.roll_deg, -2.4));
        assert!(near(run(VehicleKind::Motorbike, s).roll_deg, -6.6));
    }

    #[test]
    fn a_wheelie_is_levelled_and_a_hill_ridden_up_is_not() {
        let base = VehicleSample { pitch_deg: 26.0, up_z: 0.9, forward_mps: 10.0, ..Default::default() };
        let hill = VehicleSample { climb_mps: 10.0 * 26f32.to_radians().tan(), ..base };
        assert!(near(run(VehicleKind::Motorbike, hill).pitch_deg, 0.0));
        // Level road: the ground is learnt level, then the front comes up.
        let mut h = Horizon::default();
        for _ in 0..200 {
            h.step(Some(VehicleKind::Motorbike), &VehicleSample { pitch_deg: 0.0, ..base }, 1.0 / 90.0);
        }
        let mut out = Level::default();
        for _ in 0..45 {
            out = h.step(Some(VehicleKind::Motorbike), &base, 1.0 / 90.0);
        }
        assert!(out.pitch_deg < -8.0, "{out:?}");
    }

    #[test]
    fn on_foot_on_its_side_or_broken_input_changes_nothing() {
        let s = VehicleSample { roll_deg: 90.0, camera_roll_deg: 90.0, up_z: 0.0, ..Default::default() };
        assert_eq!(run(VehicleKind::Watercraft, s).roll_deg, 0.0);
        let mut h = Horizon::default();
        h.step(Some(VehicleKind::Car), &VehicleSample { roll_deg: 20.0, up_z: 1.0, ..s }, 0.1);
        assert_eq!(h.step(None, &s, 0.1), Level::default());
        assert_eq!(h.step(Some(VehicleKind::Car), &VehicleSample { pitch_deg: f32::NAN, ..s }, 0.1), Level::default());
    }
}
