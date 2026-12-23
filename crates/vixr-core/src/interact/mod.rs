//! Pure world-interaction math and ABI marshalling shared by the VR runtime's
//! interaction layer.
//!
//! Everything here is plain arithmetic over `f32`/`u64` values and fixed-size
//! buffers: no platform APIs, no graphics device, no `unsafe`. That keeps the
//! whole crate host-testable with `cargo test -p vixr-core` on any target.
//!
//! * [`abi`]: the 24-byte native-call header and the slot buffers that carry
//!   arguments in and results out across the interaction ABI.
//! * [`sector`]: 32 m sector-tile decoding/encoding of entity positions and
//!   nearest-K radius filtering.
//! * [`throw`]: a fixed-size rolling hand-pose ring buffer and the weighted
//!   linear/angular velocity it produces on release, with finite-value and
//!   magnitude clamping.
//! * [`impulse`]: turning a release velocity into a clamped linear/angular
//!   impulse and the torque at a contact offset.
//! * [`door`]: hinged-arc and sliding-track projection of a hand into a
//!   normalized open ratio, with a handle deadband and lock rejection.
//! * [`melee`]: swept-segment/capsule intersection, swing-speed gating, a
//!   velocity-to-damage curve, a shove cone and per-entity cooldowns.
//! * [`pull`]: a ray-to-object gravity-glove pull driven by a critically
//!   damped spring with force/acceleration ceilings, a break distance and the
//!   ray-sphere pick that aims it.
//! * [`handedness`]: left-handed mode mirroring (dominant/off-hand role
//!   remapping and sagittal-plane pose mirroring) and single-controller
//!   role switching.
//! * [`gesture`]: kneeling that crouches, a swing that hits.
//! * [`bindings`]: which control of the controllers sends which of the title's
//!   pad, per mode of play.
//!
//! All lengths are metres, times are seconds, angles are radians unless a
//! function's name says otherwise.

pub mod abi;
pub mod ads;
pub mod arbiter;
pub mod bindings;
pub mod bridge;
pub mod door;
pub mod feel;
pub mod gesture;
pub mod gloves;
pub mod grab;
pub mod handedness;
pub mod handoff;
pub mod hold;
pub mod impulse;
pub mod melee;
pub mod pull;
pub mod release;
pub mod reload;
pub mod scanner;
pub mod sector;
pub mod strike;
pub mod throw;
pub mod vr_pad;
pub mod works;

/// Small vector helpers shared by the modules (plain `[f32; 3]` arrays keep
/// the crate dependency-free and the layout explicit).
pub(crate) mod vec3 {
    /// Dot product.
    pub fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }

    /// Squared length.
    pub fn length_sq(v: [f32; 3]) -> f32 {
        dot(v, v)
    }

    /// Length.
    pub fn length(v: [f32; 3]) -> f32 {
        length_sq(v).sqrt()
    }

    /// `a - b`.
    pub fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
    }

    /// `a + b`.
    pub fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
    }

    /// `v * s`.
    pub fn scale(v: [f32; 3], s: f32) -> [f32; 3] {
        [v[0] * s, v[1] * s, v[2] * s]
    }

    /// Cross product.
    pub fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }

    /// Unit vector, or `None` for a zero, NaN or infinite input.
    pub fn normalize(v: [f32; 3]) -> Option<[f32; 3]> {
        let len = length(v);
        if len.is_finite() && len > 1e-9 {
            Some(scale(v, 1.0 / len))
        } else {
            None
        }
    }

    /// Every component finite.
    pub fn is_finite(v: [f32; 3]) -> bool {
        v.iter().all(|c| c.is_finite())
    }

    /// Clamp the length of `v` to at most `max` (non-finite input rejected as
    /// zero; a non-finite or negative `max` clamps to zero).
    pub fn clamp_length(v: [f32; 3], max: f32) -> [f32; 3] {
        if !is_finite(v) {
            return [0.0; 3];
        }
        let limit = if max.is_finite() { max.max(0.0) } else { 0.0 };
        let len = length(v);
        if len > limit && len > 0.0 {
            scale(v, limit / len)
        } else {
            v
        }
    }
}
