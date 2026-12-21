//! Turning a release velocity into an impulse, and an impulse at a contact
//! offset into a torque.
//!
//! `J = m * v` for the linear part and `L = I * w` for the angular part, each
//! magnitude clamped to the [`ImpulseLimits`] caps. Non-finite input or a
//! non-positive mass/inertia is refused rather than silently producing a NaN
//! that would poison the physics step.

use super::throw::ReleaseVelocity;
use super::vec3;

/// Magnitude caps for an impulse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpulseLimits {
    /// Maximum linear impulse, N·s.
    pub max_linear: f32,
    /// Maximum angular impulse, N·m·s.
    pub max_angular: f32,
}

impl Default for ImpulseLimits {
    fn default() -> Self {
        Self {
            max_linear: 50.0,
            max_angular: 10.0,
        }
    }
}

impl ImpulseLimits {
    /// Every cap finite and non-negative.
    pub fn is_valid(&self) -> bool {
        [self.max_linear, self.max_angular]
            .iter()
            .all(|c| c.is_finite() && *c >= 0.0)
    }
}

/// A linear and angular impulse.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Impulse {
    /// N·s.
    pub linear: [f32; 3],
    /// N·m·s.
    pub angular: [f32; 3],
}

/// Why an impulse could not be computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImpulseError {
    /// A velocity, mass, inertia or limit was NaN or infinite.
    NonFinite,
    /// Mass or inertia was zero or negative.
    BadMass,
    /// A limit was negative or non-finite.
    BadLimits,
}

impl std::fmt::Display for ImpulseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonFinite => write!(f, "impulse input has a non-finite component"),
            Self::BadMass => write!(f, "mass and inertia must be finite and positive"),
            Self::BadLimits => write!(f, "impulse limits must be finite and non-negative"),
        }
    }
}

impl std::error::Error for ImpulseError {}

/// `m * v`, clamped to `max` (N·s).
pub fn linear_impulse(velocity: [f32; 3], mass: f32, max: f32) -> Result<[f32; 3], ImpulseError> {
    if !vec3::is_finite(velocity) || !mass.is_finite() || !max.is_finite() {
        return Err(ImpulseError::NonFinite);
    }
    if mass <= 0.0 {
        return Err(ImpulseError::BadMass);
    }
    if max < 0.0 {
        return Err(ImpulseError::BadLimits);
    }
    Ok(vec3::clamp_length(vec3::scale(velocity, mass), max))
}

/// A release's linear and angular impulse: `m * linear` and `I * angular`.
pub fn from_release(
    release: ReleaseVelocity,
    mass: f32,
    inertia: f32,
    limits: &ImpulseLimits,
) -> Result<Impulse, ImpulseError> {
    if !inertia.is_finite() {
        return Err(ImpulseError::NonFinite);
    }
    if inertia <= 0.0 {
        return Err(ImpulseError::BadMass);
    }
    if !limits.is_valid() {
        return Err(ImpulseError::BadLimits);
    }
    Ok(Impulse {
        linear: linear_impulse(release.linear, mass, limits.max_linear)?,
        angular: linear_impulse(release.angular, inertia, limits.max_angular)?,
    })
}

/// Torque from a linear impulse applied at `contact_offset` from the centre of
/// mass: `r × J`. Non-finite input gives zero.
pub fn torque(linear_impulse: [f32; 3], contact_offset: [f32; 3]) -> [f32; 3] {
    if !vec3::is_finite(linear_impulse) || !vec3::is_finite(contact_offset) {
        return [0.0; 3];
    }
    vec3::cross(contact_offset, linear_impulse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn mass_scales_velocity() {
        let j = linear_impulse([1.0, -2.0, 3.0], 2.0, 100.0).unwrap();
        assert_eq!(j, [2.0, -4.0, 6.0]);
    }

    #[test]
    fn linear_impulse_is_clamped() {
        let j = linear_impulse([30.0, 40.0, 0.0], 1.0, 10.0).unwrap();
        assert!(close(vec3::length(j), 10.0));
        assert!(close(j[0], 6.0));
        assert!(close(j[1], 8.0));
    }

    #[test]
    fn bad_mass_is_rejected() {
        for mass in [0.0, -1.0] {
            assert_eq!(
                linear_impulse([1.0, 0.0, 0.0], mass, 10.0),
                Err(ImpulseError::BadMass)
            );
        }
        assert_eq!(
            linear_impulse([1.0, 0.0, 0.0], f32::NAN, 10.0),
            Err(ImpulseError::NonFinite)
        );
    }

    #[test]
    fn non_finite_velocity_is_rejected() {
        assert_eq!(
            linear_impulse([f32::INFINITY, 0.0, 0.0], 1.0, 10.0),
            Err(ImpulseError::NonFinite)
        );
        assert_eq!(
            linear_impulse([0.0, 0.0, 0.0], 1.0, f32::NAN),
            Err(ImpulseError::NonFinite)
        );
    }

    #[test]
    fn from_release_scales_both_parts_and_clamps() {
        let release = ReleaseVelocity {
            linear: [3.0, 0.0, 0.0],
            angular: [0.0, 4.0, 0.0],
            span: 0.05,
            samples: 3,
        };
        let limits = ImpulseLimits {
            max_linear: 100.0,
            max_angular: 100.0,
        };
        let j = from_release(release, 2.0, 0.5, &limits).unwrap();
        assert_eq!(j.linear, [6.0, 0.0, 0.0]);
        assert_eq!(j.angular, [0.0, 2.0, 0.0]);

        let tight = ImpulseLimits {
            max_linear: 1.0,
            max_angular: 1.0,
        };
        let j = from_release(release, 2.0, 0.5, &tight).unwrap();
        assert!(close(vec3::length(j.linear), 1.0));
        assert!(close(vec3::length(j.angular), 1.0));
    }

    #[test]
    fn from_release_rejects_bad_inputs() {
        let release = ReleaseVelocity::default();
        let limits = ImpulseLimits::default();
        assert_eq!(
            from_release(release, 0.0, 1.0, &limits),
            Err(ImpulseError::BadMass)
        );
        assert_eq!(
            from_release(release, 1.0, 0.0, &limits),
            Err(ImpulseError::BadMass)
        );
        assert_eq!(
            from_release(release, 1.0, f32::INFINITY, &limits),
            Err(ImpulseError::NonFinite)
        );
        assert_eq!(
            from_release(
                release,
                1.0,
                1.0,
                &ImpulseLimits {
                    max_linear: -1.0,
                    max_angular: 1.0
                }
            ),
            Err(ImpulseError::BadLimits)
        );
    }

    #[test]
    fn torque_is_the_cross_product() {
        // r = +x, J = +y  =>  torque = z.
        let t = torque([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]);
        assert_eq!(t, [0.0, 0.0, 1.0]);
    }

    #[test]
    fn torque_through_the_centre_is_zero() {
        assert_eq!(torque([5.0, 6.0, 7.0], [0.0; 3]), [0.0; 3]);
        assert_eq!(torque([f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0]), [0.0; 3]);
    }
}
