//! A ray-to-object ranged "gravity glove" pull: a critically-damped spring
//! motor that draws a distant object toward the hand along the aim ray, before
//! contact, plus the ray-sphere pick that decides what is being pulled.
//!
//! The spring follows the critically-damped spring-damper model
//! (`a = omega^2 * e - 2 * omega * v`, damping ratio 1.0) with the position
//! error and the output acceleration each magnitude-clamped, and the resulting
//! acceleration is turned into a force through `F = m * a` with its own cap.
//! Non-finite input is refused as zero rather than silently producing a NaN
//! that would poison the physics step, matching the crate-wide convention in
//! [`super::impulse`].
//!
//! The default limits are idea-sourced constants, no code: they reproduce the
//! tracked-physics grab motor numbers noted from GTAVXR (critically damped
//! spring, response ~15/s, force ceiling ~240 N, acceleration ceiling
//! ~40 m/s², position-error clamp 0.30 m). No source code was consulted or
//! reused; only the numeric shape of the idea.
//!
//! All lengths are metres, forces are newtons, accelerations are m/s².

use super::vec3;

/// Tuning for the pull spring motor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PullSpring {
    /// Natural angular frequency `omega` of the critically-damped spring, rad/s
    /// (the response rate; not Hz, there is no 2*pi factor).
    pub omega_per_s: f32,
    /// Maximum pull force magnitude, N.
    pub force_ceiling_n: f32,
    /// Maximum acceleration magnitude the spring may command, m/s².
    pub accel_ceiling_mps2: f32,
    /// Position error is clamped to this magnitude before solving, m.
    pub error_clamp_m: f32,
}

impl Default for PullSpring {
    /// Idea-sourced constants, no code (GTAVXR tracked grab motor numbers).
    fn default() -> Self {
        Self {
            omega_per_s: 15.0,
            force_ceiling_n: 240.0,
            accel_ceiling_mps2: 40.0,
            error_clamp_m: 0.30,
        }
    }
}

/// Critically-damped spring acceleration pulling `current_pos` toward
/// `target_pos`, starting from `current_vel`.
///
/// The position error is magnitude-clamped to `spring.error_clamp_m` before
/// solving, and the output acceleration is magnitude-clamped to
/// `spring.accel_ceiling_mps2`. Any non-finite input (positions, velocity, or
/// a non-positive/non-finite `omega_per_s`) yields `[0, 0, 0]`.
pub fn critically_damped_accel(
    current_pos: [f32; 3],
    target_pos: [f32; 3],
    current_vel: [f32; 3],
    spring: PullSpring,
) -> [f32; 3] {
    if !vec3::is_finite(current_pos)
        || !vec3::is_finite(target_pos)
        || !vec3::is_finite(current_vel)
        || !spring.omega_per_s.is_finite()
        || spring.omega_per_s <= 0.0
        || !spring.accel_ceiling_mps2.is_finite()
        || !spring.error_clamp_m.is_finite()
    {
        return [0.0; 3];
    }

    // Clamp the error magnitude before solving so a far object cannot command
    // an unbounded kick; the clamped error keeps the direction of the true
    // error.
    let error = vec3::clamp_length(vec3::sub(target_pos, current_pos), spring.error_clamp_m);

    let omega = spring.omega_per_s;
    // a = omega^2 * e - 2 * omega * v   (damping ratio 1.0)
    let spring_term = vec3::scale(error, omega * omega);
    let damp_term = vec3::scale(current_vel, -2.0 * omega);
    vec3::clamp_length(vec3::add(spring_term, damp_term), spring.accel_ceiling_mps2)
}

/// Pull force from a commanded acceleration: `F = m * a`, magnitude-clamped to
/// `force_ceiling_n`.
///
/// A non-positive or non-finite mass yields `[0, 0, 0]`, as does non-finite
/// acceleration or a non-finite/negative ceiling.
pub fn force_from_accel(accel: [f32; 3], mass_kg: f32, force_ceiling_n: f32) -> [f32; 3] {
    if !mass_kg.is_finite()
        || mass_kg <= 0.0
        || !force_ceiling_n.is_finite()
        || force_ceiling_n < 0.0
    {
        return [0.0; 3];
    }
    vec3::clamp_length(vec3::scale(accel, mass_kg), force_ceiling_n)
}

/// Whether the pull should break: the object is farther from the hand than
/// `arm_length_m + break_margin_m`.
///
/// A non-finite hand/object position or distance counts as lost tracking and
/// breaks the pull (a NaN comparison would otherwise silently keep it alive).
pub fn should_break(
    hand_pos: [f32; 3],
    object_pos: [f32; 3],
    arm_length_m: f32,
    break_margin_m: f32,
) -> bool {
    if !vec3::is_finite(hand_pos) || !vec3::is_finite(object_pos) {
        return true;
    }
    let dist = vec3::length(vec3::sub(object_pos, hand_pos));
    let limit = arm_length_m + break_margin_m;
    if !dist.is_finite() || !limit.is_finite() {
        return true;
    }
    dist > limit
}

/// Ray-sphere pick for the aim ray: the distance along the ray (from
/// `origin`, in `dir` units) to the closest hit on the sphere at `center`
/// with `radius_m`, or `None` on a miss.
///
/// Rejects a non-finite or zero-length `dir`, a negative/non-finite radius,
/// a non-finite origin/center/range, a sphere entirely behind the ray, and
/// hits beyond `max_range_m`. An origin inside the sphere returns the exit
/// distance.
pub fn ray_hits_sphere(
    origin: [f32; 3],
    dir: [f32; 3],
    center: [f32; 3],
    radius_m: f32,
    max_range_m: f32,
) -> Option<f32> {
    if !vec3::is_finite(origin)
        || !vec3::is_finite(center)
        || !radius_m.is_finite()
        || !max_range_m.is_finite()
        || radius_m < 0.0
    {
        return None;
    }
    let dir = vec3::normalize(dir)?;
    if dir.iter().any(|c| !c.is_finite()) {
        return None;
    }

    let oc = vec3::sub(origin, center);
    let b = vec3::dot(oc, dir); // half-b of the standard quadratic
    let c = vec3::length_sq(oc) - radius_m * radius_m;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let root = disc.sqrt();
    let t_near = -b - root;
    let t_far = -b + root;
    let t = if t_near >= 0.0 {
        t_near
    } else if t_far >= 0.0 {
        t_far
    } else {
        return None; // sphere entirely behind the ray origin
    };
    if t > max_range_m {
        return None;
    }
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| close(*x, y))
    }

    #[test]
    fn default_spring_matches_the_idea_numbers() {
        let s = PullSpring::default();
        assert_eq!(s.omega_per_s, 15.0);
        assert_eq!(s.force_ceiling_n, 240.0);
        assert_eq!(s.accel_ceiling_mps2, 40.0);
        assert_eq!(s.error_clamp_m, 0.30);
    }

    #[test]
    fn spring_converges_toward_target_over_steps() {
        let spring = PullSpring::default();
        let mut pos = [10.0, 0.0, 0.0];
        let mut vel = [0.0; 3];
        let target = [0.5, 0.0, 0.0]; // within the error clamp
        let dt = 1.0 / 90.0;
        for _ in 0..2000 {
            let a = critically_damped_accel(pos, target, vel, spring);
            vel = vec3::add(vel, vec3::scale(a, dt));
            pos = vec3::add(pos, vec3::scale(vel, dt));
        }
        assert!(close(vec3::length(vec3::sub(pos, target)), 0.0));
        assert!(close(vec3::length(vel), 0.0));
    }

    #[test]
    fn spring_does_not_overshoot_the_target() {
        let spring = PullSpring::default();
        let mut pos = [2.0, 0.0, 0.0];
        let mut vel = [0.0; 3];
        let target = [0.0, 0.0, 0.0];
        let dt = 1.0 / 90.0;
        let mut worst = 0.0f32;
        let mut lowest_x = f32::INFINITY;
        for _ in 0..2000 {
            let a = critically_damped_accel(pos, target, vel, spring);
            vel = vec3::add(vel, vec3::scale(a, dt));
            pos = vec3::add(pos, vec3::scale(vel, dt));
            worst = worst.max(vec3::length(vec3::sub(pos, target)));
            lowest_x = lowest_x.min(pos[0]);
        }
        // Critically damped: never farther than the start, never past the target (x < 0), and it lands.
        assert!(worst <= 2.0 + 1e-4);
        assert!(lowest_x > -1e-3, "overshot to x = {lowest_x}");
        assert!(close(vec3::length(vec3::sub(pos, target)), 0.0));
    }

    #[test]
    fn at_target_at_rest_is_zero_accel() {
        let spring = PullSpring::default();
        assert_eq!(
            critically_damped_accel([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], [0.0; 3], spring),
            [0.0; 3]
        );
    }

    #[test]
    fn error_clamp_engages_beyond_the_clamp_distance() {
        // A tighter error clamp keeps the spring term below the default
        // accel ceiling so the clamp itself is what is under test.
        let spring = PullSpring {
            error_clamp_m: 0.10,
            ..PullSpring::default()
        };
        // 2 m of error along +x clamps to the 0.10 m cap, so the spring term
        // is omega^2 * 0.10, identical to an exactly-clamped error.
        let far = critically_damped_accel([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0; 3], spring);
        let clamped = critically_damped_accel([0.0, 0.0, 0.0], [0.10, 0.0, 0.0], [0.0; 3], spring);
        assert!(close3(far, clamped));
        assert!(close(far[0], 15.0 * 15.0 * 0.10));
        assert_eq!(far[1], 0.0);
        assert_eq!(far[2], 0.0);
    }

    #[test]
    fn error_clamp_preserves_error_direction() {
        let spring = PullSpring {
            error_clamp_m: 0.10,
            ..PullSpring::default()
        };
        // 10 m of diagonal error clamps to 0.10 m along the same direction.
        let a = critically_damped_accel([0.0, 0.0, 0.0], [6.0, 8.0, 0.0], [0.0; 3], spring);
        let len = vec3::length(a);
        assert!(close(len, 15.0 * 15.0 * 0.10));
        let unit = vec3::normalize(a).unwrap();
        let want = vec3::normalize([6.0, 8.0, 0.0]).unwrap();
        assert!(close3(unit, want));
    }

    #[test]
    fn accel_ceiling_clamps_and_preserves_direction() {
        let spring = PullSpring {
            omega_per_s: 50.0, // huge gain: omega^2 * 0.30 >> 40
            ..PullSpring::default()
        };
        let a = critically_damped_accel([0.0, 0.0, 0.0], [0.30, 0.0, 0.0], [0.0; 3], spring);
        assert!(close(vec3::length(a), 40.0));
        assert!(close(a[0], 40.0));
        assert_eq!(a[1], 0.0);
    }

    #[test]
    fn damping_opposes_velocity_toward_the_target() {
        // A lower gain keeps the result under the accel ceiling so the
        // damping term itself is what is under test.
        let spring = PullSpring {
            omega_per_s: 5.0,
            ..PullSpring::default()
        };
        // Static case at 0.30 m error: omega^2 * 0.30 along +x.
        let rest = critically_damped_accel([0.0, 0.0, 0.0], [0.30, 0.0, 0.0], [0.0; 3], spring);
        assert!(close(rest[0], 5.0 * 5.0 * 0.30));
        // A small velocity toward the target cuts the accel by 2*omega*v.
        let moving =
            critically_damped_accel([0.0, 0.0, 0.0], [0.30, 0.0, 0.0], [0.20, 0.0, 0.0], spring);
        assert!(close(moving[0], 7.5 - 2.0 * 5.0 * 0.20));
        // Fast enough and the damping term dominates: accel reverses to pull
        // back against the motion (still ceiling-clamped at -40 here).
        let fast =
            critically_damped_accel([0.0, 0.0, 0.0], [0.30, 0.0, 0.0], [30.0, 0.0, 0.0], spring);
        assert!(close(fast[0], -40.0));
    }

    #[test]
    fn non_finite_spring_inputs_sanitize_to_zero() {
        let spring = PullSpring::default();
        assert_eq!(
            critically_damped_accel([f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0; 3], spring),
            [0.0; 3]
        );
        assert_eq!(
            critically_damped_accel([0.0; 3], [f32::INFINITY, 0.0, 0.0], [0.0; 3], spring),
            [0.0; 3]
        );
        assert_eq!(
            critically_damped_accel([0.0; 3], [1.0, 0.0, 0.0], [f32::NAN; 3], spring),
            [0.0; 3]
        );
        let bad_hz = PullSpring {
            omega_per_s: f32::NAN,
            ..spring
        };
        assert_eq!(
            critically_damped_accel([0.0; 3], [1.0, 0.0, 0.0], [0.0; 3], bad_hz),
            [0.0; 3]
        );
        let zero_hz = PullSpring {
            omega_per_s: 0.0,
            ..spring
        };
        assert_eq!(
            critically_damped_accel([0.0; 3], [1.0, 0.0, 0.0], [0.0; 3], zero_hz),
            [0.0; 3]
        );
        let neg_hz = PullSpring {
            omega_per_s: -5.0,
            ..spring
        };
        assert_eq!(
            critically_damped_accel([0.0; 3], [1.0, 0.0, 0.0], [0.0; 3], neg_hz),
            [0.0; 3]
        );
    }

    #[test]
    fn force_scales_accel_by_mass() {
        assert_eq!(
            force_from_accel([3.0, -2.0, 1.0], 2.0, 1e6),
            [6.0, -4.0, 2.0]
        );
    }

    #[test]
    fn force_ceiling_clamps_magnitude() {
        let f = force_from_accel([30.0, 40.0, 0.0], 10.0, 240.0); // 500 N demanded
        assert!(close(vec3::length(f), 240.0));
        // Direction preserved: the unclamped direction is [0.6, 0.8, 0].
        assert!(close(f[0], 144.0));
        assert!(close(f[1], 192.0));
    }

    #[test]
    fn force_below_ceiling_is_untouched() {
        let f = force_from_accel([10.0, 0.0, 0.0], 2.0, 240.0);
        assert_eq!(f, [20.0, 0.0, 0.0]);
    }

    #[test]
    fn force_rejects_bad_mass() {
        for mass in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(force_from_accel([1.0, 0.0, 0.0], mass, 240.0), [0.0; 3]);
        }
    }

    #[test]
    fn force_rejects_non_finite_accel_and_ceiling() {
        assert_eq!(force_from_accel([f32::NAN, 0.0, 0.0], 1.0, 240.0), [0.0; 3]);
        assert_eq!(force_from_accel([1.0, 0.0, 0.0], 1.0, f32::NAN), [0.0; 3]);
        assert_eq!(
            force_from_accel([f32::INFINITY, 0.0, 0.0], 1.0, -1.0),
            [0.0; 3]
        );
    }

    #[test]
    fn break_within_arm_length_is_false() {
        // Arm 0.7 m + margin 0.1 m = 0.8 m; object at 0.5 m.
        assert!(!should_break([0.0; 3], [0.5, 0.0, 0.0], 0.7, 0.1));
    }

    #[test]
    fn break_past_arm_length_plus_margin_is_true() {
        assert!(should_break([0.0; 3], [0.95, 0.0, 0.0], 0.7, 0.1));
        assert!(should_break([0.0; 3], [2.0, 0.0, 0.0], 0.7, 0.1));
    }

    #[test]
    fn break_at_the_exact_limit_is_false() {
        // Exactly at the limit is not past it.
        assert!(!should_break([0.0; 3], [0.8, 0.0, 0.0], 0.7, 0.1));
    }

    #[test]
    fn break_sanity_checks_non_finite_as_lost() {
        assert!(should_break([f32::NAN; 3], [0.5, 0.0, 0.0], 0.7, 0.1));
        assert!(should_break([0.0; 3], [f32::INFINITY, 0.0, 0.0], 0.7, 0.1));
    }

    #[test]
    fn ray_hits_sphere_returns_the_near_root() {
        // Ray from origin along +x, sphere of radius 1 at (5,0,0): hit at 4 m.
        let t = ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, 100.0);
        assert!(t.is_some());
        assert!(close(t.unwrap(), 4.0));
    }

    #[test]
    fn ray_misses_a_offset_sphere() {
        assert_eq!(
            ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [5.0, 5.0, 0.0], 1.0, 100.0),
            None
        );
    }

    #[test]
    fn ray_tangent_hit_is_exact() {
        // Grazing the sphere at (5,1,0), r=1: discriminant is exactly 0.
        let t = ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [5.0, 1.0, 0.0], 1.0, 100.0);
        assert!(t.is_some());
        assert!(close(t.unwrap(), 5.0));
    }

    #[test]
    fn ray_origin_inside_returns_the_exit_distance() {
        // Origin inside the sphere at (5,0,0), r=1: near root is negative,
        // so the far root (6 m) is returned.
        let t = ray_hits_sphere(
            [5.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            1.0,
            100.0,
        );
        assert!(t.is_some());
        assert!(close(t.unwrap(), 1.0));
    }

    #[test]
    fn ray_sphere_behind_the_origin_misses() {
        assert_eq!(
            ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [-5.0, 0.0, 0.0], 1.0, 100.0),
            None
        );
    }

    #[test]
    fn ray_beyond_max_range_misses() {
        // Hit at 4 m but range capped at 3 m.
        assert_eq!(
            ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, 3.0),
            None
        );
        // Just inside the cap still hits.
        let t = ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, 4.5);
        assert!(t.is_some_and(|t| close(t, 4.0)));
    }

    #[test]
    fn ray_rejects_zero_and_non_finite_dir() {
        assert_eq!(
            ray_hits_sphere([0.0; 3], [0.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, 100.0),
            None
        );
        assert_eq!(
            ray_hits_sphere([0.0; 3], [f32::NAN, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, 100.0),
            None
        );
        assert_eq!(
            ray_hits_sphere(
                [0.0; 3],
                [f32::INFINITY, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                1.0,
                100.0
            ),
            None
        );
    }

    #[test]
    fn ray_rejects_non_finite_origin_center_range_and_bad_radius() {
        assert_eq!(
            ray_hits_sphere([f32::NAN; 3], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, 100.0),
            None
        );
        assert_eq!(
            ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [f32::INFINITY; 3], 1.0, 100.0),
            None
        );
        assert_eq!(
            ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, f32::NAN),
            None
        );
        assert_eq!(
            ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0], -1.0, 100.0),
            None
        );
    }

    #[test]
    fn ray_dir_length_does_not_change_the_distance() {
        // A non-unit direction is normalized, so the hit distance is in
        // metres regardless of the direction's length.
        let unit = ray_hits_sphere([0.0; 3], [1.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, 100.0);
        let scaled = ray_hits_sphere([0.0; 3], [7.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0, 100.0);
        assert!(close(unit.unwrap(), scaled.unwrap()));
    }
}
