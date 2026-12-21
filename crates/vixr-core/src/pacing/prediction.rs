// Adapted from egaliTechnology/larp-vr crates/larp-gpu/src/vr/prediction.rs at 9ead949 (GPL-3.0)
//! Bounded game-camera extrapolation (upstream header: "inspired by Kestrel Next's vr/motion.rs").
//!
//! A short 5-coordinate history (position xyz + yaw + pitch) with a filtered speed; the offset
//! is capped in both translation and angle and the history resets on a generation change, a gap
//! over 100 ms, or a speed above the limits. Sample before applying physical head translation or
//! the alternating eye offset; apply the returned offset to the camera basis.
//!
//! Host-independent part only: the upstream `observe_camera` takes the host's `HeadDriveState`,
//! the AER flag and a global lock. Here [`CameraHistory::observe_view`] takes the plain head
//! yaw/pitch and recenter generation instead; the enable flag and global mutex stay in the host.
//! No clock, no I/O, no unsafe.

#![forbid(unsafe_code)]

/// 4x4 row-major camera matrix, as upstream's `type M = [[f32; 4]; 4]` (`prediction.rs:18`).
pub type Mat4 = [[f32; 4]; 4];

/// Minimum spacing between accepted samples, milliseconds (upstream `prediction.rs:45`).
const MIN_SAMPLE_MS: u64 = 5;
/// History gap / staleness limit, milliseconds (upstream `prediction.rs:55,76`).
const MAX_GAP_MS: u64 = 100;
/// Maximum speed over the 3 translation coordinates, m/s (upstream `prediction.rs:57`: `65. * 65.`).
const MAX_SPEED_POS: f32 = 65.0;
/// Maximum yaw rate, rad/s (upstream `prediction.rs:58`).
const MAX_YAW_RATE: f32 = 5.0;
/// Maximum pitch rate, rad/s (upstream `prediction.rs:59`).
const MAX_PITCH_RATE: f32 = 4.0;
/// Speed smoothing: previous weight (upstream `prediction.rs:69`: `* 0.48`).
const SPEED_KEEP: f32 = 0.48;
/// Speed smoothing: new-sample weight (upstream `prediction.rs:69`: `* 0.52`).
const SPEED_NEW: f32 = 0.52;
/// Extrapolation age cap, milliseconds (upstream `prediction.rs:79`: `age.min(45)`).
const MAX_AGE_MS: u64 = 45;
/// Position offset cap, metres (upstream `prediction.rs:84`: `clamp(-0.12, 0.12)`).
const MAX_POS_OFFSET_M: f32 = 0.12;
/// Yaw offset cap, radians (upstream `prediction.rs:92`: `clamp(-0.06, 0.06)`).
const MAX_YAW_OFFSET_RAD: f32 = 0.06;
/// Pitch offset cap, radians (upstream `prediction.rs:93`: `clamp(-0.05, 0.05)`).
const MAX_PITCH_OFFSET_RAD: f32 = 0.05;

/// One camera observation: time, the 5 extrapolated coordinates (x, y, z, yaw, pitch), the
/// recenter generation it belongs to, and the camera basis rows (upstream `prediction.rs:19-25`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSample {
    pub time_ms: u64,
    pub coords: [f32; 5],
    pub generation: u32,
    pub axes: Mat4,
}

/// Wraps an angle to `[-pi, pi]` (upstream `vr/mod.rs:2477-2485`).
fn wrap_pi(mut a: f32) -> f32 {
    while a > std::f32::consts::PI {
        a -= std::f32::consts::TAU;
    }
    while a < -std::f32::consts::PI {
        a += std::f32::consts::TAU;
    }
    a
}

/// Short history of camera samples with a smoothed speed per coordinate.
///
/// Upstream `prediction.rs:26-98` (`History`), `add` at `:39-73`, `offset` at `:74-97`.
#[derive(Clone, Debug)]
pub struct CameraHistory {
    last: Option<CameraSample>,
    speed: [f32; 5],
    ready: u8,
}

impl Default for CameraHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl CameraHistory {
    /// Upstream `History::new` (`prediction.rs:32-38`).
    pub const fn new() -> Self {
        Self {
            last: None,
            speed: [0.0; 5],
            ready: 0,
        }
    }

    /// Clears the history (upstream resets `HISTORY` to `History::new()` on toggle, `:15`).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Adds one sample.
    ///
    /// Upstream `prediction.rs:39-73`.
    pub fn add(&mut self, next: CameraSample) {
        let Some(old) = self.last else {
            self.last = Some(next);
            return;
        };
        let ms = next.time_ms.saturating_sub(old.time_ms);
        if ms < MIN_SAMPLE_MS && next.generation == old.generation {
            return;
        }
        self.last = Some(next);
        let mut v = [0.0f32; 5];
        for (i, vi) in v.iter_mut().enumerate() {
            let d = next.coords[i] - old.coords[i];
            *vi = if i < 3 { d } else { wrap_pi(d) } * 1000.0 / ms.max(1) as f32;
        }
        if old.generation != next.generation
            || ms > MAX_GAP_MS
            || v.iter().any(|x| !x.is_finite())
            || v[..3].iter().map(|x| x * x).sum::<f32>() > MAX_SPEED_POS * MAX_SPEED_POS
            || v[3].abs() > MAX_YAW_RATE
            || v[4].abs() > MAX_PITCH_RATE
        {
            self.speed = [0.0; 5];
            self.ready = 0;
            return;
        }
        for i in 0..5 {
            self.speed[i] = if self.ready == 0 || v[i] * self.speed[i] <= 0.0 {
                v[i]
            } else {
                self.speed[i] * SPEED_KEEP + v[i] * SPEED_NEW
            };
        }
        self.ready = self.ready.saturating_add(1);
    }

    /// Extrapolated `(position_offset_m, angles_rad)` for `age_ms` after the last sample at
    /// `now_ms`, or `None` when the history is too short, stale or the age is out of range.
    ///
    /// Upstream `prediction.rs:74-97`.
    pub fn offset(&self, now_ms: u64, age_ms: u64) -> Option<([f32; 3], [f32; 3])> {
        let last = self.last?;
        if self.ready < 2 || now_ms.saturating_sub(last.time_ms) > MAX_GAP_MS || age_ms > MAX_GAP_MS
        {
            return None;
        }
        let dt = age_ms.min(MAX_AGE_MS) as f32 * 0.001;
        let project = |row: [f32; 4]| {
            (0..3)
                .map(|i| row[i] * self.speed[i] * dt)
                .sum::<f32>()
                .clamp(-MAX_POS_OFFSET_M, MAX_POS_OFFSET_M)
        };
        let pos = [
            project(last.axes[0]),
            project(last.axes[2]),
            project(last.axes[1]),
        ];
        let angles = [
            (-self.speed[3] * dt).clamp(-MAX_YAW_OFFSET_RAD, MAX_YAW_OFFSET_RAD),
            (self.speed[4] * dt).clamp(-MAX_PITCH_OFFSET_RAD, MAX_PITCH_OFFSET_RAD),
            0.0,
        ];
        Some((pos, angles))
    }

    /// Builds a sample from the camera's 4x4 view matrix `m` and observes it.
    ///
    /// `head_yaw` / `head_pitch` are the head-drive subtraction (upstream `HeadDriveState::yaw`,
    /// `pitch`, `:109-110`); `base_forward` is upstream's optional latched forward vector (`:106-108`);
    /// `generation` is the recenter generation (`HeadDriveState::recenter_gen`, `:126`).
    /// Returns `true` when the sample was finite and observed.
    ///
    /// Upstream `observe_camera` (`prediction.rs:99-131`), without the enable flag, AER check and
    /// global mutex.
    pub fn observe_view(
        &mut self,
        m: Mat4,
        head_yaw: f32,
        head_pitch: f32,
        base_forward: Option<[f32; 4]>,
        generation: u32,
        time_ms: u64,
    ) -> bool {
        let sector = m[3][3].to_bits();
        // After a local head rotation, subtracting Euler angles misidentifies
        // head yaw as game pitch. Predict only motion of the original game view.
        let (yaw, pitch) = match base_forward {
            Some(f) => (f[1].atan2(f[0]), f[2].clamp(-1.0, 1.0).asin()),
            None => (
                wrap_pi(m[1][1].atan2(m[1][0]) - head_yaw),
                m[1][2].clamp(-1.0, 1.0).asin() - head_pitch,
            ),
        };
        let coords = [
            m[3][0] + 32.0 * (sector as i16 as f32),
            m[3][1] + 32.0 * ((sector >> 16) as i16 as f32),
            m[3][2],
            yaw,
            pitch,
        ];
        if !coords.iter().all(|x| x.is_finite()) {
            return false;
        }
        self.add(CameraSample {
            time_ms,
            coords,
            generation,
            axes: m,
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_sample(time: u64, x: f32, yaw: f32, generation: u32) -> CameraSample {
        CameraSample {
            time_ms: time,
            coords: [x, 0.0, 0.0, yaw, 0.0],
            generation,
            axes: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0; 4],
            ],
        }
    }

    /// Ported from upstream `prediction.rs:142-166` (`motion_limits_cuts_and_pause`).
    #[test]
    fn motion_limits_cuts_and_pause() {
        let mut h = CameraHistory::new();
        let sample = |time, x, yaw, generation| identity_sample(time, x, yaw, generation);
        h.add(sample(0, 0.0, 3.12, 0));
        h.add(sample(20, 0.04, 3.14, 0));
        h.add(sample(40, 0.08, -3.1231853, 0));
        let (p, a) = h.offset(50, 30).unwrap();
        assert!((p[0] - 0.06).abs() < 0.001 && (a[0] + 0.03).abs() < 0.001);
        assert!(h.offset(150, 12).is_none());
        h.add(sample(60, 42.0, 0.0, 0));
        assert!(h.offset(61, 20).is_none());
        h.add(sample(80, 42.0, 0.0, 1));
        assert!(h.offset(81, 20).is_none());
    }

    #[test]
    fn needs_two_samples_before_extrapolating() {
        let mut h = CameraHistory::new();
        assert!(h.offset(0, 10).is_none());
        h.add(identity_sample(0, 0.0, 0.0, 0));
        assert!(h.offset(10, 10).is_none());
        h.add(identity_sample(20, 0.02, 0.0, 0));
        // One speed sample only: `ready == 1 < 2`.
        assert!(h.offset(30, 10).is_none());
        h.add(identity_sample(40, 0.04, 0.0, 0));
        // 1 m/s over 10 ms.
        let (p, _) = h.offset(50, 10).unwrap();
        assert!((p[0] - 0.01).abs() < 0.001, "{p:?}");
    }

    #[test]
    fn samples_closer_than_five_ms_are_ignored_unless_generation_changes() {
        let mut h = CameraHistory::new();
        h.add(identity_sample(0, 0.0, 0.0, 0));
        // 4 ms apart, same generation: dropped.
        h.add(identity_sample(4, 5.0, 0.0, 0));
        h.add(identity_sample(20, 0.04, 0.0, 0));
        h.add(identity_sample(40, 0.08, 0.0, 0));
        let (p, _) = h.offset(50, 10).unwrap();
        assert!((p[0] - 0.02).abs() < 0.002, "{p:?}");

        // A generation change at 4 ms is accepted and resets the history.
        let mut h = CameraHistory::new();
        h.add(identity_sample(0, 0.0, 0.0, 0));
        h.add(identity_sample(4, 1.0, 0.0, 1));
        assert!(h.offset(10, 10).is_none());
    }

    #[test]
    fn gap_over_100ms_resets_history() {
        let mut h = CameraHistory::new();
        h.add(identity_sample(0, 0.0, 0.0, 0));
        h.add(identity_sample(20, 0.04, 0.0, 0));
        h.add(identity_sample(40, 0.08, 0.0, 0));
        assert!(h.offset(50, 10).is_some());
        // 101 ms gap between samples: speed cleared, needs two fresh samples again.
        h.add(identity_sample(141, 0.12, 0.0, 0));
        assert!(h.offset(150, 10).is_none());
        h.add(identity_sample(161, 0.16, 0.0, 0));
        h.add(identity_sample(181, 0.20, 0.0, 0));
        assert!(h.offset(190, 10).is_some());
        // A stale history (last sample > 100 ms ago) also yields None.
        assert!(h.offset(282, 10).is_none());
    }

    #[test]
    fn speed_limits_reset_on_each_limit_boundary() {
        // Position > 65 m/s: 1.4 m in 20 ms = 70 m/s.
        let mut h = CameraHistory::new();
        h.add(identity_sample(0, 0.0, 0.0, 0));
        h.add(identity_sample(20, 1.4, 0.0, 0));
        h.add(identity_sample(40, 1.42, 0.0, 0));
        assert!(h.offset(50, 10).is_none());

        // Yaw > 5 rad/s: 0.2 rad in 20 ms = 10 rad/s.
        let mut h = CameraHistory::new();
        h.add(identity_sample(0, 0.0, 0.0, 0));
        h.add(identity_sample(20, 0.0, 0.2, 0));
        h.add(identity_sample(40, 0.0, 0.22, 0));
        assert!(h.offset(50, 10).is_none());

        // Pitch > 4 rad/s: 0.1 rad in 20 ms = 5 rad/s.
        let mut h = CameraHistory::new();
        let mut s0 = identity_sample(0, 0.0, 0.0, 0);
        let mut s1 = identity_sample(20, 0.0, 0.0, 0);
        let mut s2 = identity_sample(40, 0.0, 0.0, 0);
        s0.coords[4] = 0.0;
        s1.coords[4] = 0.1;
        s2.coords[4] = 0.15;
        h.add(s0);
        h.add(s1);
        h.add(s2);
        assert!(h.offset(50, 10).is_none());

        // Non-finite sample coordinates reset the history too.
        let mut h = CameraHistory::new();
        h.add(identity_sample(0, 0.0, 0.0, 0));
        h.add(identity_sample(20, 0.04, 0.0, 0));
        h.add(identity_sample(40, f32::NAN, 0.0, 0));
        assert!(h.offset(50, 10).is_none());
    }

    #[test]
    fn offsets_are_bounded_and_finite_at_extreme_age() {
        let mut h = CameraHistory::new();
        h.add(identity_sample(0, 0.0, 0.0, 0));
        h.add(identity_sample(20, 0.2, 0.0, 0)); // 10 m/s
        h.add(identity_sample(40, 0.4, 0.0, 0));
        // Age over 100 ms is refused before any clamping.
        assert!(h.offset(45, 101).is_none());
        assert!(h.offset(45, 150).is_none());
        // 10 m/s * 45 ms (age capped at 45) = 0.45 m, clamped to 0.12 m.
        let (p, a) = h.offset(45, 100).unwrap();
        assert!(p.iter().all(|v| v.is_finite()));
        assert!(a.iter().all(|v| v.is_finite()));
        assert!((p[0] - 0.12).abs() < 1e-6, "{p:?}");
    }

    #[test]
    fn observe_view_coords_and_generation() {
        let mut h = CameraHistory::new();
        // `m[3][3]` is upstream's sector tag: zero bits here.
        let m = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 1.6, -3.0, 0.0],
        ];
        assert!(h.observe_view(m, 0.0, 0.0, None, 0, 0));
        let m2 = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.4, 1.6, -3.0, 0.0],
        ];
        let m3 = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.8, 1.6, -3.0, 0.0],
        ];
        assert!(h.observe_view(m2, 0.0, 0.0, None, 0, 20));
        assert!(h.observe_view(m3, 0.0, 0.0, None, 0, 40));
        let (p, _) = h.offset(45, 10).unwrap();
        assert!(p[0] > 0.0 && p[0].is_finite(), "{p:?}");
        // Non-finite matrix entry: rejected, not observed.
        let bad = [[f32::NAN; 4]; 4];
        assert!(!h.observe_view(bad, 0.0, 0.0, None, 0, 60));
        // A base_forward overrides the head-relative yaw/pitch and accepts a finite sample.
        let mut h = CameraHistory::new();
        assert!(h.observe_view(m, 0.0, 0.0, Some([0.0, 0.0, -1.0, 0.0]), 0, 0));
        h.reset();
        assert!(h.offset(0, 0).is_none());
    }
}
