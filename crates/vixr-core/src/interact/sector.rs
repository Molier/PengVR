//! 32 m sector-tile entity positions.
//!
//! The title stores a position as a small local offset inside a 32 m square
//! sector tile plus the tile's signed 16-bit coordinates:
//!
//! ```text
//! world = [local_x + sector_x * 32, local_y + sector_y * 32, world_z]
//! ```
//!
//! The raw form is 16 bytes, `#[repr(C)]`:
//!
//! ```text
//! offset 0  local_x  f32
//! offset 4  local_y  f32
//! offset 8  world_z  f32
//! offset 12 sector_x i16
//! offset 14 sector_y i16
//! ```
//!
//! Encoding picks the sector with `floor(world / 32)` so the local offset is
//! always in `[0, 32)`; negative worlds therefore land in the negative sector
//! with a positive local offset (`-1.0` is sector `-1`, local `31.0`).

use core::mem::{offset_of, size_of};

/// Side length of one sector tile, in metres.
pub const SECTOR_METERS: f32 = 32.0;

/// The 16-byte raw entity position the title stores.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RawEntityPosition {
    /// Offset inside the tile, `[0, 32)` after encoding.
    pub local_x: f32,
    /// Offset inside the tile, `[0, 32)` after encoding.
    pub local_y: f32,
    /// Height, not tiled.
    pub world_z: f32,
    /// Signed tile coordinate along x.
    pub sector_x: i16,
    /// Signed tile coordinate along y.
    pub sector_y: i16,
}

const _: () = assert!(size_of::<RawEntityPosition>() == 16);
const _: () = assert!(offset_of!(RawEntityPosition, local_x) == 0);
const _: () = assert!(offset_of!(RawEntityPosition, local_y) == 4);
const _: () = assert!(offset_of!(RawEntityPosition, world_z) == 8);
const _: () = assert!(offset_of!(RawEntityPosition, sector_x) == 12);
const _: () = assert!(offset_of!(RawEntityPosition, sector_y) == 14);

impl RawEntityPosition {
    /// Unpack a 16-byte little-endian entity position block into a [`RawEntityPosition`].
    pub fn from_le_bytes(bytes: [u8; 16]) -> Self {
        Self {
            local_x: f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            local_y: f32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            world_z: f32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            sector_x: i16::from_le_bytes([bytes[12], bytes[13]]),
            sector_y: i16::from_le_bytes([bytes[14], bytes[15]]),
        }
    }

    /// Pack this position back into its 16-byte little-endian layout.
    pub fn to_le_bytes(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&self.local_x.to_le_bytes());
        out[4..8].copy_from_slice(&self.local_y.to_le_bytes());
        out[8..12].copy_from_slice(&self.world_z.to_le_bytes());
        out[12..14].copy_from_slice(&self.sector_x.to_le_bytes());
        out[14..16].copy_from_slice(&self.sector_y.to_le_bytes());
        out
    }

    /// Decode this raw position to world metres.
    pub fn decode(self) -> [f32; 3] {
        decode(self)
    }
}

/// A candidate's index and distance from the query origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Neighbor {
    pub index: usize,
    pub distance: f32,
}

/// Decode a raw position to world metres.
pub fn decode(raw: RawEntityPosition) -> [f32; 3] {
    [
        raw.local_x + f32::from(raw.sector_x) * SECTOR_METERS,
        raw.local_y + f32::from(raw.sector_y) * SECTOR_METERS,
        raw.world_z,
    ]
}

/// Split one world coordinate into `(sector, local)`.
///
/// Non-finite input maps to `(0, 0.0)`. The sector saturates at the `i16`
/// range, and the local offset is wrapped into `[0, 32)` (so a position
/// beyond the representable range keeps its in-tile offset but decodes to the
/// saturated tile).
fn split(world: f32) -> (i16, f32) {
    if !world.is_finite() {
        return (0, 0.0);
    }
    let tile = (world / SECTOR_METERS).floor();
    let tile = tile.clamp(f32::from(i16::MIN), f32::from(i16::MAX));
    let sector = tile as i16;
    let local = (world - f32::from(sector) * SECTOR_METERS).rem_euclid(SECTOR_METERS);
    (sector, local)
}

/// Encode a world position into the raw 16-byte form.
///
/// Non-finite components are sanitized to zero; see [`split`].
pub fn encode(world: [f32; 3]) -> RawEntityPosition {
    let (sector_x, local_x) = split(world[0]);
    let (sector_y, local_y) = split(world[1]);
    RawEntityPosition {
        local_x,
        local_y,
        world_z: if world[2].is_finite() { world[2] } else { 0.0 },
        sector_x,
        sector_y,
    }
}

/// The world-space corner of a sector tile's `[x, y]`.
pub fn sector_origin(sector_x: i16, sector_y: i16) -> [f32; 2] {
    [
        f32::from(sector_x) * SECTOR_METERS,
        f32::from(sector_y) * SECTOR_METERS,
    ]
}

fn distance(origin: [f32; 3], p: [f32; 3]) -> f32 {
    let dx = p[0] - origin[0];
    let dy = p[1] - origin[1];
    let dz = p[2] - origin[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// The `k` nearest candidates within `radius` metres of `origin`, nearest
/// first.
///
/// Candidates with non-finite coordinates are skipped; ties break by index so
/// the result is deterministic. A non-finite origin or radius, a negative
/// radius, or `k == 0` gives an empty result. The radius is inclusive.
pub fn nearest_k(
    origin: [f32; 3],
    candidates: &[[f32; 3]],
    radius: f32,
    k: usize,
) -> Vec<Neighbor> {
    if k == 0 || !origin.iter().all(|c| c.is_finite()) || !radius.is_finite() || radius < 0.0 {
        return Vec::new();
    }
    let mut out: Vec<Neighbor> = candidates
        .iter()
        .enumerate()
        .filter(|(_, p)| p.iter().all(|c| c.is_finite()))
        .filter_map(|(index, p)| {
            let distance = distance(origin, *p);
            (distance.is_finite() && distance <= radius).then_some(Neighbor { index, distance })
        })
        .collect();
    out.sort_by(|a, b| {
        a.distance
            .partial_cmp(&b.distance)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then_with(|| a.index.cmp(&b.index))
    });
    out.truncate(k);
    out
}

/// [`nearest_k`] over raw sector-encoded candidates.
pub fn nearest_k_raw(
    origin: [f32; 3],
    candidates: &[RawEntityPosition],
    radius: f32,
    k: usize,
) -> Vec<Neighbor> {
    let decoded: Vec<[f32; 3]> = candidates.iter().copied().map(decode).collect();
    nearest_k(origin, &decoded, radius, k)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn raw_position_is_16_bytes_with_the_documented_offsets() {
        assert_eq!(size_of::<RawEntityPosition>(), 16);
        assert_eq!(offset_of!(RawEntityPosition, local_x), 0);
        assert_eq!(offset_of!(RawEntityPosition, local_y), 4);
        assert_eq!(offset_of!(RawEntityPosition, world_z), 8);
        assert_eq!(offset_of!(RawEntityPosition, sector_x), 12);
        assert_eq!(offset_of!(RawEntityPosition, sector_y), 14);
    }

    #[test]
    fn decode_adds_the_sector_offset() {
        let raw = RawEntityPosition {
            local_x: 1.5,
            local_y: 2.5,
            world_z: 3.0,
            sector_x: 2,
            sector_y: -1,
        };
        let world = decode(raw);
        assert_eq!(world, [65.5, -29.5, 3.0]);
    }

    #[test]
    fn sector_origin_is_the_tile_corner() {
        assert_eq!(sector_origin(0, 0), [0.0, 0.0]);
        assert_eq!(sector_origin(1, -2), [32.0, -64.0]);
    }

    #[test]
    fn encode_splits_positive_worlds() {
        let raw = encode([40.0, 8.0, -1.5]);
        assert_eq!(raw.sector_x, 1);
        assert_eq!(raw.sector_y, 0);
        assert!(close(raw.local_x, 8.0));
        assert!(close(raw.local_y, 8.0));
        assert_eq!(raw.world_z, -1.5);
    }

    #[test]
    fn encode_wraps_exactly_on_tile_edges() {
        // Exactly on an edge belongs to the next tile with a zero local.
        for (world, sector, local) in [
            (32.0, 1, 0.0),
            (-32.0, -1, 0.0),
            (64.0, 2, 0.0),
            (0.0, 0, 0.0),
        ] {
            let raw = encode([world, world, 0.0]);
            assert_eq!(raw.sector_x, sector, "x sector of {world}");
            assert_eq!(raw.sector_y, sector, "y sector of {world}");
            assert!(close(raw.local_x, local), "x local of {world}");
            assert!(close(raw.local_y, local), "y local of {world}");
            assert!((0.0..SECTOR_METERS).contains(&raw.local_x));
        }
    }

    #[test]
    fn encode_negative_boundary_wraps_to_the_previous_tile() {
        let raw = encode([-0.001, -31.999, 0.0]);
        assert_eq!(raw.sector_x, -1);
        assert_eq!(raw.sector_y, -1);
        assert!(close(raw.local_x, 31.999));
        assert!(close(raw.local_y, 0.001));
        assert!(raw.local_x < SECTOR_METERS);

        let raw = encode([31.999, -1.0, 0.0]);
        assert_eq!(raw.sector_x, 0);
        assert_eq!(raw.sector_y, -1);
        assert!(close(raw.local_x, 31.999));
        assert!(close(raw.local_y, 31.0));
    }

    #[test]
    fn encode_decode_roundtrips_across_tiles() {
        for world in [
            [0.0, 0.0, 0.0],
            [1.25, -2.5, 3.75],
            [31.999, 32.001, -9.0],
            [-100.25, 100.5, 42.0],
            [1024.5, -1024.5, 0.0],
            [-32768.0 * 32.0 + 1.5, 32767.0 * 32.0 - 1.5, 7.0],
        ] {
            let back = decode(encode(world));
            for axis in 0..3 {
                assert!(
                    close(back[axis], world[axis]),
                    "axis {axis}: {} != {} for {world:?}",
                    back[axis],
                    world[axis]
                );
            }
        }
    }

    #[test]
    fn encode_saturates_at_the_i16_sector_range() {
        let far = encode([1.0e9, -1.0e9, 0.0]);
        assert_eq!(far.sector_x, i16::MAX);
        assert_eq!(far.sector_y, i16::MIN);
        assert!((0.0..SECTOR_METERS).contains(&far.local_x));
    }

    #[test]
    fn encode_sanitizes_non_finite_components() {
        let raw = encode([f32::NAN, f32::INFINITY, f32::NEG_INFINITY]);
        assert_eq!(raw.sector_x, 0);
        assert_eq!(raw.sector_y, 0);
        assert_eq!(raw.local_x, 0.0);
        assert_eq!(raw.local_y, 0.0);
        assert_eq!(raw.world_z, 0.0);
    }

    #[test]
    fn nearest_k_filters_by_radius() {
        let origin = [0.0, 0.0, 0.0];
        let candidates = [
            [1.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, 20.0],
        ];
        let hits = nearest_k(origin, &candidates, 5.0, 8);
        assert_eq!(
            hits,
            vec![
                Neighbor {
                    index: 0,
                    distance: 1.0
                },
                Neighbor {
                    index: 2,
                    distance: 2.0
                },
            ]
        );
        // The radius is inclusive.
        let hits = nearest_k(origin, &candidates, 10.0, 8);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[2].index, 1);
    }

    #[test]
    fn nearest_k_sorts_and_truncates() {
        let origin = [0.0, 0.0, 0.0];
        let candidates = [[3.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        let hits = nearest_k(origin, &candidates, 100.0, 2);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].index, 1);
        assert_eq!(hits[1].index, 2);
    }

    #[test]
    fn nearest_k_breaks_ties_by_index() {
        let origin = [0.0, 0.0, 0.0];
        let candidates = [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]];
        let hits = nearest_k(origin, &candidates, 10.0, 3);
        assert_eq!(
            hits.iter().map(|n| n.index).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn nearest_k_rejects_bad_inputs_and_skips_nan_candidates() {
        let origin = [0.0, 0.0, 0.0];
        assert!(nearest_k(origin, &[[1.0, 0.0, 0.0]], 5.0, 0).is_empty());
        assert!(nearest_k(origin, &[[1.0, 0.0, 0.0]], -1.0, 4).is_empty());
        assert!(nearest_k(origin, &[[1.0, 0.0, 0.0]], f32::NAN, 4).is_empty());
        assert!(nearest_k([f32::NAN, 0.0, 0.0], &[[1.0, 0.0, 0.0]], 5.0, 4).is_empty());
        let hits = nearest_k(
            origin,
            &[
                [f32::NAN, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [f32::INFINITY, 0.0, 0.0],
            ],
            5.0,
            4,
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].index, 1);
    }

    #[test]
    fn nearest_k_raw_decodes_candidates_first() {
        let candidates = [
            RawEntityPosition {
                local_x: 2.0,
                local_y: 0.0,
                world_z: 0.0,
                sector_x: 0,
                sector_y: 0,
            },
            RawEntityPosition {
                local_x: 1.0,
                local_y: 0.0,
                world_z: 0.0,
                sector_x: -1,
                sector_y: 0,
            },
        ];
        let hits = nearest_k_raw([0.0, 0.0, 0.0], &candidates, 100.0, 2);
        // The second candidate decodes to x = -31, the first to x = 2.
        assert_eq!(hits[0].index, 0);
        assert_eq!(hits[1].index, 1);
    }

    #[test]
    fn from_le_bytes_roundtrips_and_decodes_negative_sectors() {
        let raw = RawEntityPosition {
            local_x: 12.25,
            local_y: 28.5,
            world_z: -4.75,
            sector_x: -14,
            sector_y: 37,
        };
        let bytes = raw.to_le_bytes();
        let parsed = RawEntityPosition::from_le_bytes(bytes);
        assert_eq!(parsed, raw);
        let world = decode(parsed);
        assert!(close(world[0], 12.25 - 14.0 * 32.0));
        assert!(close(world[1], 28.5 + 37.0 * 32.0));
        assert!(close(world[2], -4.75));
    }
}
