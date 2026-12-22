//! What a thrown thing leaves the hand with: the one rule for everything the player throws. The measuring is
//! [`crate::motion::throw_velocity`] (the fastest interval and its two neighbours); this adds Alyx's scale, the
//! speed under which a release is a set-down, and an optional lean of the throw toward where the player looks.
//! Positions in metres in a world-aligned frame that does not turn or move with the player's stick.
//!
//! Sources: the Half-Life: Alyx developer commentary and settings as kept in the devkit reference outside the tree
//! (`interactions/README.md` section 3: last ten frames, `vr_throw_velocity_scale` 1.6, `vr_throw_ang_scale` 1);
//! HIGGS 93bf67b `include/config.h` (`throwVelocityThreshold` 1.0 m/s: only faster releases are boosted; GPL-3.0, the number only).
//! [`aim_toward_gaze`] is translated from cyberpunk-vr-port f5a2684
//! `rust/crates/cvr-ffi/src/mechanics/weapon_combat.rs` (`aimed`, MIT License, Copyright (c) 2026 dariulone).

use crate::motion::throw_velocity::release;
use crate::motion::vec64::{Q, V3, len, scale};

/// Ten frames at 90 Hz.
pub const WINDOW_S: f64 = 10.0 / 90.0;

/// Player-settable throw numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThrowSettings {
    pub velocity_scale: f64,
    pub spin_scale: f64,
    /// Releases slower than this are not scaled (a thing set down stays where it is put).
    pub threshold_mps: f64,
    pub max_speed_mps: f64,
    pub max_spin: f64,
}

impl Default for ThrowSettings {
    fn default() -> Self {
        Self {
            velocity_scale: 1.6,
            spin_scale: 1.0,
            threshold_mps: 1.0,
            // Sanity caps of ours against tracking spikes.
            max_speed_mps: 30.0,
            max_spin: 50.0,
        }
    }
}

fn cap(v: V3, max: f64) -> V3 {
    let l = len(v);
    if !l.is_finite() {
        [0.0; 3]
    } else if l > max {
        scale(v, max / l)
    } else {
        v
    }
}

/// Linear (m/s) and angular (rad/s) velocity from (time, position, orientation) samples, oldest first.
pub fn throw_velocity(samples: &[(f64, V3, Q)], now: f64, settings: &ThrowSettings) -> (V3, V3) {
    let (v, w) = release(samples, now, WINDOW_S);
    let k = if len(v) > settings.threshold_mps {
        settings.velocity_scale
    } else {
        1.0
    };
    (
        cap(scale(v, k), settings.max_speed_mps),
        cap(scale(w, settings.spin_scale), settings.max_spin),
    )
}

const AIM_PITCH_HAND: f64 = 0.2;
const AIM_YAW_HAND: f64 = 0.35;

/// The throw direction leaned toward the gaze (from the moment the hand was last still): pitch mostly the head's,
/// heading mostly the head's inside 30 degrees of it and all the hand's past 60. Y up, -Z ahead. Keeps the speed.
pub fn aim_toward_gaze(velocity: V3, gaze: V3) -> V3 {
    let (speed, g) = (len(velocity), len(gaze));
    if !(speed > 1e-6 && speed.is_finite() && g >= 0.5 && g.is_finite()) {
        return velocity;
    }
    let heading = |v: V3| v[0].atan2(-v[2]);
    let pitch = |v: V3| (v[1] / len(v).max(1e-6)).clamp(-1.0, 1.0).asin();
    let flat = |v: V3| (v[0] * v[0] + v[2] * v[2]).sqrt() / len(v).max(1e-6);
    let wrap = |a: f64| {
        (a + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
    };
    let gaze_yaw = if flat(gaze) > 0.2 {
        heading(gaze)
    } else {
        heading(velocity)
    };
    let own = if flat(velocity) > 0.35 {
        heading(velocity)
    } else {
        gaze_yaw
    };
    let off = wrap(own - gaze_yaw).abs();
    let (window, fade) = (30f64.to_radians(), 60f64.to_radians());
    let share = if off <= window {
        AIM_YAW_HAND
    } else {
        AIM_YAW_HAND + (1.0 - AIM_YAW_HAND) * ((off - window) / (fade - window)).min(1.0)
    };
    let p = pitch(gaze) + AIM_PITCH_HAND * (pitch(velocity) - pitch(gaze));
    let yaw = gaze_yaw + wrap(own - gaze_yaw) * share;
    scale(
        [yaw.sin() * p.cos(), p.sin(), -yaw.cos() * p.cos()],
        speed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swing(speeds: &[f64]) -> (Vec<(f64, V3, Q)>, f64) {
        let (mut t, mut x) = (0.0, 0.0);
        let mut s = vec![(t, [0.0; 3], [0.0, 0.0, 0.0, 1.0])];
        for v in speeds {
            t += 1.0 / 90.0;
            x += v / 90.0;
            s.push((t, [x, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]));
        }
        (s, t)
    }

    #[test]
    fn the_peak_three_times_one_point_six() {
        let (s, t) = swing(&[1.0, 3.0, 5.0, 3.0, 0.5, 0.5]);
        let (v, _) = throw_velocity(&s, t, &ThrowSettings::default());
        assert!((v[0] - (11.0 / 3.0) * 1.6).abs() < 1e-6, "{v:?}");
    }

    #[test]
    fn a_set_down_is_not_boosted() {
        let (s, t) = swing(&[0.5, 0.5, 0.5]);
        let (v, _) = throw_velocity(&s, t, &ThrowSettings::default());
        assert!((v[0] - 0.5).abs() < 1e-6, "{v:?}");
    }

    #[test]
    fn a_peak_older_than_ten_frames_is_forgotten() {
        let mut speeds = vec![8.0, 8.0, 8.0];
        speeds.extend([0.0; 13]);
        let (s, t) = swing(&speeds);
        let (v, _) = throw_velocity(&s, t, &ThrowSettings::default());
        assert!(len(v) < 1e-6, "{v:?}");
    }

    #[test]
    fn the_aim_leans_to_the_gaze_and_keeps_the_speed() {
        let yaw = 20f64.to_radians();
        let v = [10.0 * yaw.sin(), 0.0, -10.0 * yaw.cos()];
        let out = aim_toward_gaze(v, [0.0, 0.0, -1.0]);
        assert!((out[0].atan2(-out[2]) - yaw * 0.35).abs() < 1e-9);
        assert!((len(out) - 10.0).abs() < 1e-9);
        // A throw far off the gaze is left alone.
        let side = [10.0, 0.0, 0.0];
        assert!((aim_toward_gaze(side, [0.0, 0.0, -1.0])[0] - 10.0).abs() < 1e-9);
        assert_eq!(aim_toward_gaze(v, [0.0; 3]), v);
    }
}
