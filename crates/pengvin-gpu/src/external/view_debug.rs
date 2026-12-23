//! `vr.debug_view`: how an eye's picture was made, painted over it. The tints and most outlines are in `late_split.comp`,
//! which has the reasons at hand; here is what it is told in the spare bits of its constants, and the one outline it
//! cannot know, that of the near things (`near_bounds.comp`). Off, none of it is recorded.

use std::sync::OnceLock;

use pengvin_loader::stereo::DebugView;

use super::late_split::{Pipeline, build, made, run};
use crate::vk::ffi::*;

/// Nearer than this a warped thing is tinted: there the eyes see its warp (REPORT.md of xr-census has the numbers).
pub(super) const NEAR_M: f32 = 2.5;

const DRAWS: u32 = 1024;
const BOUNDS: u32 = 2048;
const TRACKED: u32 = 1 << 15;
/// The gaze is a share of the picture in ten bits an axis; 0 is none.
const GAZE_MOST: f32 = 1023.0;
/// Sixteenths of a pixel, sixteen bits.
const PX: f32 = 16.0;

const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/near_bounds.raw.spv"));

/// The place of a gaze in a picture `height` pixels high, from its middle: right and down, pixels.
pub(super) fn gaze([right, up]: [f32; 2], fov_y: f32, height: u32) -> [f32; 2] {
    let focal = 0.5 * height as f32 / (0.5 * fov_y).tan();
    [right * focal, -up * focal]
}

/// What the constants' `mark` and `max_px` get besides their own. `eye`: a picture of the world and no panel. `gaze`:
/// [`gaze`]'s and whether the headset told it. `near_px`: how far the warp moves what is [`NEAR_M`] away.
pub(super) fn packed(view: DebugView, eye: bool, gaze: Option<([f32; 2], bool)>, source: [u32; 2], near_px: f32) -> (u32, u32) {
    let mut mark = 0;
    let mut most = 0;
    if view.draws() && eye {
        mark |= DRAWS;
        most |= ((near_px * PX).clamp(0.0, 65535.0) as u32) << 16;
    }
    if view.bounds() {
        mark |= BOUNDS;
        if let Some((from_middle, tracked)) = gaze.filter(|(at, _)| at.iter().all(|n| n.is_finite())) {
            let [x, y]: [f32; 2] = std::array::from_fn(|i| 0.5 + from_middle[i] / source[i].max(1) as f32);
            // Outside the picture there is nothing to put a cross on.
            if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
                let bits = |share: f32| (share * GAZE_MOST).round().clamp(1.0, GAZE_MOST) as u32;
                mark |= bits(x) << 12 | bits(y) << 22;
                most |= if tracked { TRACKED } else { 0 };
            }
        }
    }
    (mark, most)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Push {
    /// Source pixel to the eye's, homogeneous.
    from_source: [[f32; 4]; 3],
    out: [u32; 2],
    depth: [u32; 2],
    scale: [f32; 2],
    jitter: [f32; 2],
    right: u32,
}

/// What the warp of an eye with near things apart was made with.
pub(super) struct Near {
    pub to_source: [[f32; 4]; 3],
    pub out: [u32; 2],
    pub source: [u32; 2],
    pub depth: [u32; 2],
    pub jitter: [f32; 2],
    pub right: bool,
}

/// The inverse of the first three columns.
fn inverse(m: [[f32; 4]; 3]) -> Option<[[f32; 4]; 3]> {
    let m = m.map(|row| row.map(f64::from));
    let minor = |r: usize, c: usize| {
        let [a, b] = [(r + 1) % 3, (r + 2) % 3];
        let [d, e] = [(c + 1) % 3, (c + 2) % 3];
        m[a][d] * m[b][e] - m[a][e] * m[b][d]
    };
    let whole: f64 = (0..3).map(|c| m[0][c] * minor(0, c)).sum();
    let found: [[f32; 4]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| if c < 3 { (minor(c, r) / whole) as f32 } else { 0.0 }));
    (whole != 0.0 && found.iter().flatten().all(|n| n.is_finite())).then_some(found)
}

/// The box round the near things of one eye, over its finished picture.
pub(super) fn near_bounds(cmd: VkCommandBuffer, near: VkImageView, output: VkImageView, of: &Near) -> Result<(), &'static str> {
    static MADE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    let Some(from_source) = inverse(of.to_source) else { return Ok(()) };
    let push = Push {
        from_source,
        out: of.out,
        depth: of.depth,
        scale: std::array::from_fn(|i| of.source[i] as f32 / of.depth[i].max(1) as f32),
        jitter: of.jitter,
        right: u32::from(of.right),
    };
    let pipeline = made(MADE.get_or_init(|| build(SPV, "VI-XR debug view: the box round the near things")))?;
    run(cmd, pipeline, [near, near, output, near, near], &push, &[[0, 0, 1, 1]], |_, _| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `late_split.comp` reads it.
    fn read(mark: u32, source: [u32; 2]) -> Option<[f32; 2]> {
        let bits = [mark >> 12 & 1023, mark >> 22 & 1023];
        (bits[0] != 0 && bits[1] != 0).then(|| std::array::from_fn(|i| bits[i] as f32 / 1023.0 * source[i] as f32))
    }

    #[test]
    fn off_packs_nothing_and_the_rest_leaves_the_warps_own_bits() {
        let source = [3840, 2560];
        let gaze = Some(([100.0, -50.0], true));
        assert_eq!(packed(DebugView::Off, true, gaze, source, 9.0), (0, 0));
        for view in [DebugView::Draws, DebugView::Bounds, DebugView::Both] {
            let (mark, most) = packed(view, true, gaze, source, 9.0);
            assert_eq!((mark & 1023, most & 4095), (0, 0), "{view:?}");
            assert_eq!((mark & DRAWS != 0, mark & BOUNDS != 0), (view.draws(), view.bounds()));
            assert_eq!(most >> 16, if view.draws() { 144 } else { 0 });
            assert_eq!(read(mark, source).is_some(), view.bounds());
        }
        // A panel has its border and nothing else.
        assert_eq!(packed(DebugView::Both, false, None, source, 0.0), (BOUNDS, 0));
        assert_eq!(packed(DebugView::Draws, false, None, source, 0.0), (0, 0));
    }

    #[test]
    fn the_gaze_comes_out_where_it_went_in() {
        let source = [3840, 2560];
        for at in [[0.0, 0.0], [1500.0, -1100.0], [-1919.0, 1279.0]] {
            let (mark, most) = packed(DebugView::Bounds, true, Some((at, false)), source, 0.0);
            let found = read(mark, source).unwrap();
            assert!((0..2).all(|i| (found[i] - 0.5 * source[i] as f32 - at[i]).abs() < 4.0), "{at:?} {found:?}");
            assert_eq!(most & TRACKED, 0);
        }
        assert_eq!(packed(DebugView::Bounds, true, Some(([0.0; 2], true)), source, 0.0).1, TRACKED);
        for at in [[2000.0, 0.0], [0.0, -1300.0], [f32::NAN, 0.0]] {
            assert_eq!(packed(DebugView::Bounds, true, Some((at, true)), source, 0.0), (BOUNDS, 0), "{at:?}");
        }
        // Up is up: a smaller row.
        let [right, down] = gaze([0.5, 0.25], 90f32.to_radians(), 2000);
        assert!((right - 500.0).abs() < 0.1 && (down + 250.0).abs() < 0.1);
    }

    #[test]
    fn the_way_back_from_the_picture_to_the_eye() {
        let to = [[1.2, 0.1, 300.0, 0.0], [-0.05, 1.1, 200.0, 0.0], [1e-5, -2e-5, 1.0, 0.0]];
        let back = inverse(to).unwrap();
        let through = |m: [[f32; 4]; 3], [x, y]: [f32; 2]| {
            let [a, b, c] = m.map(|row| row[0] * x + row[1] * y + row[2]);
            [a / c, b / c]
        };
        for at in [[0.0, 0.0], [2400.0, 100.0], [700.0, 2500.0]] {
            let again = through(back, through(to, at));
            assert!((0..2).all(|i| (again[i] - at[i]).abs() < 0.05), "{at:?} {again:?}");
        }
        assert!(inverse([[0.0; 4]; 3]).is_none());
    }
}
