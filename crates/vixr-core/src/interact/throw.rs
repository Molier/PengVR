//! Rolling hand-pose history and the release velocity it produces.
//!
//! A fixed ring of the newest [`RING_CAPACITY`] poses covers roughly
//! [`WINDOW_SECONDS`] (80 ms) at a typical tracking rate. On release the
//! velocity is the *time-weighted* mean over the samples still inside the
//! window: each consecutive pair contributes its displacement (linear) or its
//! quaternion delta as an axis-angle step (angular), weighted by that pair's
//! `dt`. Uneven sample spacing and dropped frames therefore do not bias the
//! result towards whichever pair happened to be long.
//!
//! Everything is sanitized before it is used: a non-finite pose is refused by
//! the ring, non-positive `dt` pairs are skipped, and the final velocity is
//! rejected or clamped to the [`ThrowLimits`] magnitudes.

use super::vec3;

/// How many poses the ring keeps.
pub const RING_CAPACITY: usize = 16;
/// The history window used for the release velocity, in seconds.
pub const WINDOW_SECONDS: f32 = 0.080;

/// One tracked hand sample. `rotation` is a quaternion `[x, y, z, w]`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HandPose {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    /// Seconds, monotonic while tracking holds.
    pub time: f32,
}

impl HandPose {
    pub fn new(position: [f32; 3], rotation: [f32; 4], time: f32) -> Self {
        Self {
            position,
            rotation,
            time,
        }
    }

    /// Every component finite.
    pub fn is_finite(&self) -> bool {
        vec3::is_finite(self.position)
            && self.rotation.iter().all(|c| c.is_finite())
            && self.time.is_finite()
    }

    /// The rotation normalized, or identity if it is zero or non-finite.
    pub fn unit_rotation(&self) -> [f32; 4] {
        let [x, y, z, w] = self.rotation;
        let len = (x * x + y * y + z * z + w * w).sqrt();
        if len.is_finite() && len > 1e-6 {
            [x / len, y / len, z / len, w / len]
        } else {
            [0.0, 0.0, 0.0, 1.0]
        }
    }
}

/// The ring of recent poses, oldest first.
#[derive(Clone, Debug)]
pub struct PoseRing {
    samples: [HandPose; RING_CAPACITY],
    /// Index of the oldest sample.
    start: usize,
    len: usize,
}

impl Default for PoseRing {
    fn default() -> Self {
        Self {
            samples: [HandPose::default(); RING_CAPACITY],
            start: 0,
            len: 0,
        }
    }
}

impl PoseRing {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop the history.
    pub fn clear(&mut self) {
        self.start = 0;
        self.len = 0;
    }

    /// Samples held (at most [`RING_CAPACITY`]).
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The newest sample.
    pub fn newest(&self) -> Option<HandPose> {
        (self.len > 0).then(|| self.get(self.len - 1).expect("index in range"))
    }

    /// Sample `i`, `0` being the oldest.
    pub fn get(&self, i: usize) -> Option<HandPose> {
        (i < self.len).then(|| self.samples[(self.start + i) % RING_CAPACITY])
    }

    /// Samples from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = HandPose> + '_ {
        (0..self.len).map(|i| self.samples[(self.start + i) % RING_CAPACITY])
    }

    /// Push a pose, dropping the oldest when full.
    ///
    /// A pose with a non-finite component is refused (tracking glitch) and the
    /// history is unchanged; `false` is returned.
    pub fn push(&mut self, pose: HandPose) -> bool {
        if !pose.is_finite() {
            return false;
        }
        if self.len < RING_CAPACITY {
            self.samples[(self.start + self.len) % RING_CAPACITY] = pose;
            self.len += 1;
        } else {
            self.samples[self.start] = pose;
            self.start = (self.start + 1) % RING_CAPACITY;
        }
        true
    }

    /// The velocity over the samples inside the window before the newest
    /// sample. Zero for fewer than two usable samples.
    pub fn release_velocity(&self) -> ReleaseVelocity {
        let mut out = ReleaseVelocity::default();
        let Some(newest) = self.newest() else {
            return out;
        };
        let cutoff = newest.time - WINDOW_SECONDS;
        let in_window: Vec<HandPose> = self.iter().filter(|p| p.time >= cutoff).collect();
        out.samples = in_window.len();
        if in_window.len() < 2 {
            return out;
        }
        out.span = (in_window[in_window.len() - 1].time - in_window[0].time).max(0.0);

        let mut total_dt = 0.0f32;
        let mut linear = [0.0f32; 3];
        let mut angular = [0.0f32; 3];
        for pair in in_window.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let dt = b.time - a.time;
            if !dt.is_finite() || dt <= 0.0 {
                // Duplicate, out-of-order or non-monotonic timestamps.
                continue;
            }
            total_dt += dt;
            let delta = vec3::sub(b.position, a.position);
            linear = vec3::add(linear, delta);

            let step = quaternion_axis_angle_step(a.unit_rotation(), b.unit_rotation());
            angular = vec3::add(angular, step);
        }
        if total_dt > 0.0 {
            out.linear = vec3::scale(linear, 1.0 / total_dt);
            out.angular = vec3::scale(angular, 1.0 / total_dt);
        }
        out
    }
}

/// The rotation from `from` to `to` as an axis-angle vector (radians).
///
/// Inputs are normalized first. Handles quaternion double cover (`q` and `-q`
/// are the same rotation) and returns zero for an (almost) unchanged
/// rotation.
pub fn quaternion_axis_angle_step(from: [f32; 4], to: [f32; 4]) -> [f32; 3] {
    let normalize = |q: [f32; 4]| -> [f32; 4] {
        let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        if len.is_finite() && len > 1e-6 {
            [q[0] / len, q[1] / len, q[2] / len, q[3] / len]
        } else {
            [0.0, 0.0, 0.0, 1.0]
        }
    };
    let [fx, fy, fz, fw] = normalize(from);
    let [tx, ty, tz, tw] = normalize(to);
    let cx = -fx;
    let cy = -fy;
    let cz = -fz;
    let cw = fw;
    let mut dx = tw * cx + tx * cw + ty * cz - tz * cy;
    let mut dy = tw * cy - tx * cz + ty * cw + tz * cx;
    let mut dz = tw * cz + tx * cy - ty * cx + tz * cw;
    let mut dw = tw * cw - tx * cx - ty * cy - tz * cz;
    // Shortest arc: negate when the scalar part is negative.
    if dw < 0.0 {
        dx = -dx;
        dy = -dy;
        dz = -dz;
        dw = -dw;
    }
    let sin_half = (dx * dx + dy * dy + dz * dz).sqrt();
    if sin_half < 1e-6 {
        return [0.0; 3];
    }
    let angle = 2.0 * sin_half.atan2(dw);
    let axis = [dx / sin_half, dy / sin_half, dz / sin_half];
    vec3::scale(axis, angle)
}

/// A release velocity with the time span and sample count it came from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReleaseVelocity {
    /// Metres per second.
    pub linear: [f32; 3],
    /// Radians per second, axis-angle.
    pub angular: [f32; 3],
    /// Seconds between the first and last sample used.
    pub span: f32,
    /// Samples inside the window.
    pub samples: usize,
}

/// Magnitude caps for a throw, and what the history is allowed to produce.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThrowLimits {
    /// Maximum linear speed, m/s.
    pub max_linear_speed: f32,
    /// Maximum angular speed, rad/s.
    pub max_angular_speed: f32,
}

impl Default for ThrowLimits {
    fn default() -> Self {
        Self {
            max_linear_speed: 25.0,
            max_angular_speed: 40.0,
        }
    }
}

impl ThrowLimits {
    /// Every cap finite and non-negative.
    pub fn is_valid(&self) -> bool {
        [self.max_linear_speed, self.max_angular_speed]
            .iter()
            .all(|c| c.is_finite() && *c >= 0.0)
    }
}

/// Why a release velocity could not be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThrowError {
    /// A component was NaN or infinite.
    NonFinite,
    /// A limit was NaN, infinite or negative.
    BadLimits,
}

impl std::fmt::Display for ThrowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonFinite => write!(f, "throw velocity has a non-finite component"),
            Self::BadLimits => write!(f, "throw limits must be finite and non-negative"),
        }
    }
}

impl std::error::Error for ThrowError {}

impl ReleaseVelocity {
    /// Reject non-finite components and clamp each magnitude to `limits`.
    pub fn clamped(self, limits: &ThrowLimits) -> Result<Self, ThrowError> {
        if !limits.is_valid() {
            return Err(ThrowError::BadLimits);
        }
        if !vec3::is_finite(self.linear) || !vec3::is_finite(self.angular) {
            return Err(ThrowError::NonFinite);
        }
        Ok(Self {
            linear: vec3::clamp_length(self.linear, limits.max_linear_speed),
            angular: vec3::clamp_length(self.angular, limits.max_angular_speed),
            span: if self.span.is_finite() {
                self.span.max(0.0)
            } else {
                0.0
            },
            samples: self.samples,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f32::consts::FRAC_PI_2;

    fn pose(x: f32, t: f32) -> HandPose {
        HandPose::new([x, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], t)
    }

    fn yaw(angle: f32) -> [f32; 4] {
        let h = angle * 0.5;
        [0.0, 0.0, h.sin(), h.cos()]
    }

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn ring_wraps_and_keeps_the_newest_capacity() {
        let mut ring = PoseRing::new();
        for i in 0..(RING_CAPACITY + 4) {
            assert!(ring.push(pose(i as f32, i as f32 * 0.01)));
        }
        assert_eq!(ring.len(), RING_CAPACITY);
        assert_eq!(ring.get(0), Some(pose(4.0, 0.04)));
        assert_eq!(ring.newest(), Some(pose(19.0, 0.19)));
        assert_eq!(ring.iter().count(), RING_CAPACITY);
    }

    #[test]
    fn ring_refuses_non_finite_poses() {
        let mut ring = PoseRing::new();
        assert!(ring.push(pose(0.0, 0.0)));
        assert!(!ring.push(pose(f32::NAN, 0.01)));
        assert!(!ring.push(HandPose::new(
            [0.0; 3],
            [f32::INFINITY, 0.0, 0.0, 1.0],
            0.02
        )));
        assert_eq!(ring.len(), 1);
    }

    #[test]
    fn empty_and_single_sample_give_zero_velocity() {
        let mut ring = PoseRing::new();
        assert_eq!(ring.release_velocity(), ReleaseVelocity::default());
        ring.push(pose(0.0, 0.0));
        let v = ring.release_velocity();
        assert_eq!(v.linear, [0.0; 3]);
        assert_eq!(v.angular, [0.0; 3]);
        assert_eq!(v.samples, 1);
    }

    #[test]
    fn constant_velocity_is_recovered() {
        let mut ring = PoseRing::new();
        for i in 0..5 {
            ring.push(pose(i as f32 * 0.1, i as f32 * 0.01));
        }
        let v = ring.release_velocity();
        assert!(close(v.linear[0], 10.0, 1e-4), "{:?}", v.linear);
        assert!(close(v.span, 0.04, 1e-6));
        assert_eq!(v.samples, 5);
    }

    #[test]
    fn samples_outside_the_window_are_ignored() {
        let mut ring = PoseRing::new();
        ring.push(pose(0.0, 0.0));
        ring.push(pose(1.0, 1.0));
        ring.push(pose(1.2, 1.02));
        let v = ring.release_velocity();
        // Only the last two samples are within 80 ms of t = 1.02.
        assert!(close(v.linear[0], 10.0, 1e-3), "{:?}", v.linear);
        assert_eq!(v.samples, 2);
    }

    #[test]
    fn irregular_spacing_is_time_weighted() {
        let mut ring = PoseRing::new();
        // 0 m at t=0, 1 m at t=0.01, 4 m at t=0.05: endpoint / total time.
        ring.push(pose(0.0, 0.0));
        ring.push(pose(1.0, 0.01));
        ring.push(pose(4.0, 0.05));
        let v = ring.release_velocity();
        assert!(close(v.linear[0], 4.0 / 0.05, 1e-4), "{:?}", v.linear);
    }

    #[test]
    fn zero_and_backwards_dt_pairs_are_skipped() {
        let mut ring = PoseRing::new();
        ring.push(pose(0.0, 0.0));
        ring.push(pose(0.5, 0.01)); // the only valid pair: 0.5 m over 0.01 s
        ring.push(pose(100.0, 0.01)); // duplicate timestamp
        ring.push(pose(-100.0, 0.005)); // time went backwards
        let v = ring.release_velocity();
        assert!(close(v.linear[0], 50.0, 1e-4), "{:?}", v.linear);
    }

    #[test]
    fn angular_velocity_is_the_quaternion_delta() {
        let mut ring = PoseRing::new();
        ring.push(HandPose::new([0.0; 3], yaw(0.0), 0.0));
        ring.push(HandPose::new([0.0; 3], yaw(FRAC_PI_2), 0.05));
        let v = ring.release_velocity();
        assert!(
            close(v.angular[2], FRAC_PI_2 / 0.05, 1e-3),
            "{:?}",
            v.angular
        );
        assert!(close(v.angular[0], 0.0, 1e-6));
        assert!(close(v.angular[1], 0.0, 1e-6));
    }

    #[test]
    fn quaternion_double_cover_gives_the_same_step() {
        let a = yaw(0.3);
        let b = yaw(1.1);
        let negated_b = [-b[0], -b[1], -b[2], -b[3]];
        let step = quaternion_axis_angle_step(a, b);
        let step_neg = quaternion_axis_angle_step(a, negated_b);
        for axis in 0..3 {
            assert!(close(step[axis], step_neg[axis], 1e-6));
        }
        assert!(close(step[2], 0.8, 1e-5), "{step:?}");
    }

    #[test]
    fn identical_rotation_gives_no_angular_step() {
        let q = yaw(0.7);
        assert_eq!(quaternion_axis_angle_step(q, q), [0.0; 3]);
    }

    #[test]
    fn clamping_rejects_non_finite_velocity() {
        let limits = ThrowLimits::default();
        let nan = ReleaseVelocity {
            linear: [f32::NAN, 0.0, 0.0],
            ..ReleaseVelocity::default()
        };
        assert_eq!(nan.clamped(&limits), Err(ThrowError::NonFinite));
        let inf = ReleaseVelocity {
            angular: [0.0, f32::INFINITY, 0.0],
            ..ReleaseVelocity::default()
        };
        assert_eq!(inf.clamped(&limits), Err(ThrowError::NonFinite));
    }

    #[test]
    fn clamping_caps_both_magnitudes() {
        let limits = ThrowLimits {
            max_linear_speed: 10.0,
            max_angular_speed: 5.0,
        };
        let v = ReleaseVelocity {
            linear: [30.0, 40.0, 0.0], // magnitude 50
            angular: [0.0, 0.0, -100.0],
            span: 0.05,
            samples: 3,
        };
        let c = v.clamped(&limits).unwrap();
        assert!(close(vec3::length(c.linear), 10.0, 1e-4));
        assert!(close(c.linear[0], 6.0, 1e-4));
        assert!(close(vec3::length(c.angular), 5.0, 1e-4));
        assert!(c.angular[2] < 0.0, "direction is preserved");
        assert_eq!(c.span, 0.05);
        assert_eq!(c.samples, 3);
    }

    #[test]
    fn clamping_leaves_small_velocities_alone() {
        let v = ReleaseVelocity {
            linear: [1.0, 2.0, 2.0],
            angular: [0.0, 1.0, 0.0],
            span: 0.02,
            samples: 2,
        };
        assert_eq!(v.clamped(&ThrowLimits::default()), Ok(v));
    }

    #[test]
    fn bad_limits_are_rejected() {
        let v = ReleaseVelocity::default();
        for limits in [
            ThrowLimits {
                max_linear_speed: f32::NAN,
                max_angular_speed: 1.0,
            },
            ThrowLimits {
                max_linear_speed: 1.0,
                max_angular_speed: -1.0,
            },
            ThrowLimits {
                max_linear_speed: f32::INFINITY,
                max_angular_speed: 1.0,
            },
        ] {
            assert_eq!(v.clamped(&limits), Err(ThrowError::BadLimits));
            assert!(!limits.is_valid());
        }
    }

    #[test]
    fn unit_rotation_normalizes_or_falls_back_to_identity() {
        let p = HandPose::new([0.0; 3], [0.0, 0.0, 0.0, 2.0], 0.0);
        assert_eq!(p.unit_rotation(), [0.0, 0.0, 0.0, 1.0]);
        let zero = HandPose::new([0.0; 3], [0.0; 4], 0.0);
        assert_eq!(zero.unit_rotation(), [0.0, 0.0, 0.0, 1.0]);
        let nan = HandPose::new([0.0; 3], [f32::NAN, 0.0, 0.0, 1.0], 0.0);
        assert_eq!(nan.unit_rotation(), [0.0, 0.0, 0.0, 1.0]);
    }
}
