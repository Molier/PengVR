//! Pure entity-scanner decoders: packed 32-bit pool handles, entity kinds,
//! IEEE-754 binary16 door ratios, and local-offset transform composition.
//!
//! No platform APIs, no `unsafe`, and no title addresses live here.

use super::vec3 as v3;

/// Sentinel slot index representing an empty/invalid pool reference.
pub const INVALID_POOL_SLOT: u32 = 0x1_ffff;
/// Bitmask for the slot index in a packed 32-bit entity handle / pool ref.
pub const POOL_SLOT_MASK: u32 = 0x1_ffff;
/// Generation bits stored inside a pool slot flag word (`bits 17..=26`).
pub const POOL_FLAG_GEN_MASK: u32 = 0x07fe_0000;
/// Generation bits stored inside a 32-bit pool reference (`bits 17..=31`).
pub const POOL_REF_GEN_MASK: u32 = 0xfffe_0000;

/// Unpacked components of a 32-bit entity handle (`entity + 0x9c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedHandle {
    /// Pool slot index (`bits 0..=16`).
    pub slot: u32,
    /// Engine entity-type tag (`bits 17..=21`).
    pub entity_type: u8,
    /// Generation counter (`bits 22..=31`).
    pub generation: u16,
}

impl PackedHandle {
    /// Unpack a raw 32-bit entity handle.
    pub const fn decode(handle: u32) -> Self {
        Self {
            slot: handle & POOL_SLOT_MASK,
            entity_type: ((handle >> 17) & 0x1f) as u8,
            generation: (handle >> 22) as u16,
        }
    }

    /// True when the slot index is valid (not [`INVALID_POOL_SLOT`]).
    pub const fn is_valid(self) -> bool {
        self.slot != INVALID_POOL_SLOT
    }
}

/// Check whether a pool slot's `flag` word indicates an occupied slot matching
/// the generation bits of a 32-bit pool reference (`ref_u32`).
pub const fn pool_ref_matches(ref_u32: u32, flag: u32, occ_mask: u32) -> bool {
    let slot = ref_u32 & POOL_SLOT_MASK;
    if slot == INVALID_POOL_SLOT || occ_mask == 0 {
        return false;
    }
    (flag & occ_mask) == occ_mask && (flag & POOL_FLAG_GEN_MASK) == (ref_u32 & POOL_REF_GEN_MASK)
}

/// Logical category of a scanned world entity or native entity query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntityKind {
    Vehicle,
    Ped,
    Object,
    Door,
    Pickup,
    PickupPlacement,
    Unknown(u8),
}

impl EntityKind {
    /// Map the engine entity type byte (`entity + 0x30`).
    pub const fn from_engine_byte(b: u8) -> Self {
        match b {
            2 => Self::Vehicle,
            3 => Self::Ped,
            4 => Self::Object,
            other => Self::Unknown(other),
        }
    }

    /// Map the script `GET_ENTITY_TYPE` integer return (`0=none, 1=ped, 2=veh, 3=obj`).
    pub const fn from_script_type(v: u32) -> Self {
        match v {
            1 => Self::Ped,
            2 => Self::Vehicle,
            3 => Self::Object,
            other => Self::Unknown(other as u8),
        }
    }

    /// Short stable label for logs and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vehicle => "vehicle",
            Self::Ped => "ped",
            Self::Object => "object",
            Self::Door => "door",
            Self::Pickup => "pickup",
            Self::PickupPlacement => "pickup_placement",
            Self::Unknown(_) => "unknown",
        }
    }
}

/// Convert an IEEE-754 binary16 half-precision float to `f32` (used for
/// `CDoorSystemData` open ratios).
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);

    let out_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal: normalize mantissa.
            let mut m = mant;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            let f_exp = (e + 127) as u32;
            sign | (f_exp << 23) | (m << 13)
        }
    } else if exp == 0x1f {
        // Inf or NaN.
        sign | (0xff << 23) | (mant << 13)
    } else {
        let f_exp = exp + (127 - 15);
        sign | (f_exp << 23) | (mant << 13)
    };
    f32::from_bits(out_bits)
}

/// Transform a local-space offset through an entity's 3x3 row basis (`[right,
/// forward, up]`) and add its decoded world origin.
///
/// Matches the title's attached pickup placement position formula:
/// `origin + offset.x * right + offset.y * forward + offset.z * up`.
pub fn transform_local_offset(
    basis_rows: [[f32; 3]; 3],
    origin: [f32; 3],
    local_offset: [f32; 3],
) -> [f32; 3] {
    let rx = v3::scale(basis_rows[0], local_offset[0]);
    let ry = v3::scale(basis_rows[1], local_offset[1]);
    let rz = v3::scale(basis_rows[2], local_offset[2]);
    v3::add(origin, v3::add(rx, v3::add(ry, rz)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interact::sector::{RawEntityPosition, decode, encode};

    #[test]
    fn packed_handle_decodes_slot_type_and_generation() {
        // Vehicle (type 2), slot 0x123, gen 0x5 -> (5 << 22) | (2 << 17) | 0x123
        let h = (5u32 << 22) | (2u32 << 17) | 0x123;
        let p = PackedHandle::decode(h);
        assert_eq!(p.slot, 0x123);
        assert_eq!(p.entity_type, 2);
        assert_eq!(p.generation, 5);
        assert!(p.is_valid());

        assert!(!PackedHandle::decode(INVALID_POOL_SLOT).is_valid());
    }

    #[test]
    fn pool_ref_validation_checks_occupancy_and_generation() {
        let occ_mask = 0x1_ffff;
        let ref_ok = (3u32 << 17) | 42;
        let flag_ok = (3u32 << 17) | occ_mask;
        assert!(pool_ref_matches(ref_ok, flag_ok, occ_mask));

        // Wrong generation fails.
        let flag_bad_gen = (4u32 << 17) | occ_mask;
        assert!(!pool_ref_matches(ref_ok, flag_bad_gen, occ_mask));

        // Unoccupied slot fails.
        let flag_free = 3u32 << 17;
        assert!(!pool_ref_matches(ref_ok, flag_free, occ_mask));

        // Sentinel slot fails.
        assert!(!pool_ref_matches(INVALID_POOL_SLOT, flag_ok, occ_mask));
    }

    #[test]
    fn entity_kind_maps_engine_and_script_codes() {
        assert_eq!(EntityKind::from_engine_byte(2), EntityKind::Vehicle);
        assert_eq!(EntityKind::from_engine_byte(3), EntityKind::Ped);
        assert_eq!(EntityKind::from_engine_byte(4), EntityKind::Object);
        assert_eq!(EntityKind::from_engine_byte(9), EntityKind::Unknown(9));

        assert_eq!(EntityKind::from_script_type(1), EntityKind::Ped);
        assert_eq!(EntityKind::from_script_type(2), EntityKind::Vehicle);
        assert_eq!(EntityKind::from_script_type(3), EntityKind::Object);
        assert_eq!(EntityKind::from_script_type(0), EntityKind::Unknown(0));
    }

    #[test]
    fn f16_to_f32_decodes_normals_subnormals_zero_and_specials() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert!(f16_to_f32(0x8000).is_sign_negative() && f16_to_f32(0x8000) == 0.0);
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xbc00), -1.0);
        assert_eq!(f16_to_f32(0x3800), 0.5);
        assert_eq!(f16_to_f32(0xb800), -0.5);
        assert!((f16_to_f32(0x3555) - (1.0 / 3.0)).abs() < 1e-3);
        // Smallest positive subnormal: 2^-24
        assert!((f16_to_f32(0x0001) - 2.0f32.powi(-24)).abs() < 1e-10);
        assert!(f16_to_f32(0x7c00).is_infinite() && f16_to_f32(0x7c00).is_sign_positive());
        assert!(f16_to_f32(0xfc00).is_infinite() && f16_to_f32(0xfc00).is_sign_negative());
        assert!(f16_to_f32(0x7e00).is_nan());
    }

    #[test]
    fn transform_local_offset_rotates_and_translates() {
        // 90 deg CCW around Z: right=(0,1,0), fwd=(-1,0,0), up=(0,0,1)
        let basis = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let out = transform_local_offset(basis, [10.0, 20.0, 5.0], [2.0, 3.0, 1.0]);
        assert_eq!(out, [7.0, 22.0, 6.0]);
    }

    #[test]
    fn raw_entity_position_bytes_roundtrip_across_sector_edge() {
        let p = encode([-32.25, 31.75, 4.5]);
        let bytes = p.to_le_bytes();
        let back = RawEntityPosition::from_le_bytes(bytes);
        assert_eq!(back, p);
        let w = decode(back);
        assert!((w[0] - (-32.25)).abs() < 1e-4);
        assert!((w[1] - 31.75).abs() < 1e-4);
        assert!((w[2] - 4.5).abs() < 1e-4);
    }
}
