//! M5 groundwork: the periphery mask replaced compute shaders read.
//!
//! VRS only reaches pixel shaders. The heaviest screen-space work of the title is compute
//! (lighting passes dispatched over the render target in 8x8 / 8x4
//! tiles, plus ray-traced passes), so it needs the same eccentricity information as a buffer.
//!
//! The mask is the shading-rate tile map the fovea already builds each frame (gaze-centred,
//! hidden-area aware), copied into one persistently mapped upload buffer that a single fixed
//! view-heap slot views as a `ByteAddressBuffer`. A replacement (`shaders/replace/`, SM 6.6)
//! reads it through `ResourceDescriptorHeap[FOVEA_MASK_SLOT]`, so no translation's binding
//! interface changes. Layout ([`MaskHeader`] then [`MASK_FRAMES`] tile maps):
//!
//! | dword | field |
//! |---|---|
//! | 0 | `magic` (`FOVEA_MASK_MAGIC`; 0 = no mask yet: shade everything at full rate) |
//! | 1 | `current`: which of the frames is the newest complete one |
//! | 2, 3 | `tiles_w`, `tiles_h` |
//! | 4 | `tile_size` in pixels |
//! | 5, 6 | `render_w`, `render_h` the map covers |
//! | 7 | `frame_bytes`: bytes per tile map (pitch `tiles_w` rounded up to 4) |
//! | 8, 9 | gaze `uv` (f32 bits) |
//! | 10..16 | reserved, 0 |
//!
//! A tile's byte is the D3D12 shading-rate encoding (`ShadingRate::to_u8`): `0` full rate,
//! `0x5` 2x2, `0xA` 4x4. The writer fills frame `(current + 1) % MASK_FRAMES` and then stores
//! `current` (one aligned dword); a dispatch that runs a frame later than recorded reads a
//! newer, complete map, never a torn one, as long as the CPU is fewer than
//! `MASK_FRAMES - 1` frames ahead of the GPU (the SRI ring's own bound).

use super::ShadingRate;

pub const FOVEA_MASK_MAGIC: u32 = u32::from_le_bytes(*b"FVM1");
pub const HEADER_BYTES: u32 = 64;
pub const MASK_FRAMES: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaskHeader {
    pub current: u32,
    pub tiles_w: u32,
    pub tiles_h: u32,
    pub tile_size: u32,
    pub render_w: u32,
    pub render_h: u32,
    pub gaze_uv: [f32; 2],
}

impl MaskHeader {
    /// Bytes of one tile map: rows of `tiles_w` bytes rounded up to whole dwords.
    pub const fn frame_bytes(&self) -> u32 {
        self.tiles_w.next_multiple_of(4) * self.tiles_h
    }

    /// Bytes of the whole buffer.
    pub const fn buffer_bytes(&self) -> u32 {
        HEADER_BYTES + MASK_FRAMES * self.frame_bytes()
    }

    /// Byte offset of frame `f`'s map.
    pub const fn frame_offset(&self, f: u32) -> u32 {
        HEADER_BYTES + (f % MASK_FRAMES) * self.frame_bytes()
    }

    pub fn to_words(&self) -> [u32; 16] {
        let mut w = [0u32; 16];
        w[0] = FOVEA_MASK_MAGIC;
        w[1] = self.current % MASK_FRAMES;
        w[2] = self.tiles_w;
        w[3] = self.tiles_h;
        w[4] = self.tile_size;
        w[5] = self.render_w;
        w[6] = self.render_h;
        w[7] = self.frame_bytes();
        w[8] = self.gaze_uv[0].to_bits();
        w[9] = self.gaze_uv[1].to_bits();
        w
    }
}

/// Copies a tile map (`tiles_w * tiles_h` rates, row-major) into frame `f` of `buf` (the
/// whole mask buffer), padded rows. Returns false when `buf` is too small.
pub fn write_frame(buf: &mut [u8], h: &MaskHeader, f: u32, rates: &[u8]) -> bool {
    let pitch = h.tiles_w.next_multiple_of(4) as usize;
    let at = h.frame_offset(f) as usize;
    let need = at + h.frame_bytes() as usize;
    if buf.len() < need || rates.len() < (h.tiles_w * h.tiles_h) as usize {
        return false;
    }
    for (y, row) in rates
        .chunks_exact(h.tiles_w as usize)
        .take(h.tiles_h as usize)
        .enumerate()
    {
        let dst = &mut buf[at + y * pitch..at + y * pitch + pitch];
        dst[..row.len()].copy_from_slice(row);
        dst[row.len()..].fill(0);
    }
    true
}

/// What a replaced compute shader does with a pixel (the CPU twin of `fovea_mask.hlsli`
/// `FoveaMaskRate`, for tests and the planner): the rate at pixel `(x, y)` of a target of
/// `target` size (scaled onto the map's render size, so half-size passes read it too).
pub fn rate_at(buf: &[u8], x: u32, y: u32, target: [u32; 2]) -> ShadingRate {
    let word = |i: usize| {
        buf.get(i * 4..i * 4 + 4)
            .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    if word(0) != FOVEA_MASK_MAGIC {
        return ShadingRate::Rate1x1;
    }
    let (tiles_w, tiles_h, tile, rw, rh, fb) =
        (word(2), word(3), word(4).max(1), word(5), word(6), word(7));
    let current = word(1) % MASK_FRAMES;
    let sx = (u64::from(x) * u64::from(rw) / u64::from(target[0].max(1))) as u32;
    let sy = (u64::from(y) * u64::from(rh) / u64::from(target[1].max(1))) as u32;
    let (tx, ty) = (
        (sx / tile).min(tiles_w.saturating_sub(1)),
        (sy / tile).min(tiles_h.saturating_sub(1)),
    );
    let at = HEADER_BYTES + current * fb + ty * tiles_w.next_multiple_of(4) + tx;
    buf.get(at as usize)
        .copied()
        .and_then(ShadingRate::from_u8)
        .unwrap_or(ShadingRate::Rate1x1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> MaskHeader {
        MaskHeader {
            current: 0,
            tiles_w: 5,
            tiles_h: 3,
            tile_size: 16,
            render_w: 80,
            render_h: 48,
            gaze_uv: [0.5, 0.5],
        }
    }

    #[test]
    fn layout_pads_rows_and_rings_frames() {
        let h = header();
        assert_eq!(h.frame_bytes(), 8 * 3);
        assert_eq!(h.buffer_bytes(), 64 + 3 * 24);
        assert_eq!(h.frame_offset(4), 64 + 24);
        let w = h.to_words();
        assert_eq!(
            (w[0], w[2], w[3], w[4], w[7]),
            (FOVEA_MASK_MAGIC, 5, 3, 16, 24)
        );
        assert_eq!(f32::from_bits(w[8]), 0.5);
    }

    #[test]
    fn shader_twin_reads_the_current_frame_at_any_target_size() {
        let mut h = header();
        let mut buf = vec![0u8; h.buffer_bytes() as usize];
        assert_eq!(
            rate_at(&buf, 0, 0, [80, 48]),
            ShadingRate::Rate1x1,
            "no magic: full rate"
        );
        let mut rates = [ShadingRate::Rate1x1.to_u8(); 15];
        rates[4] = ShadingRate::Rate2x2.to_u8(); // tile (4, 0)
        rates[10] = ShadingRate::Rate4x4.to_u8(); // tile (0, 2)
        assert!(write_frame(&mut buf, &h, 1, &rates));
        h.current = 1;
        buf[..64].copy_from_slice(
            &h.to_words()
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        );
        assert_eq!(rate_at(&buf, 79, 0, [80, 48]), ShadingRate::Rate2x2);
        assert_eq!(rate_at(&buf, 0, 47, [80, 48]), ShadingRate::Rate4x4);
        assert_eq!(rate_at(&buf, 40, 20, [80, 48]), ShadingRate::Rate1x1);
        // A half-size pass maps onto the same tiles; out-of-range clamps to the edge.
        assert_eq!(rate_at(&buf, 39, 0, [40, 24]), ShadingRate::Rate2x2);
        assert_eq!(rate_at(&buf, 999, 0, [80, 48]), ShadingRate::Rate2x2);
        // Too small a buffer is refused.
        assert!(!write_frame(&mut buf[..70], &h, 0, &rates));
    }
}
