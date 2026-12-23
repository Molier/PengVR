//! `[vr] tween`: the passes of `tween.comp`, which move the newest frame's depth on by its motion vectors for a picture
//! between two of the title's. `late_split.comp` takes the colour from where they say ([`super::late_split`]). Ours.

use std::sync::OnceLock;

use vixr_core::stereo::late_split::eye_homography;
use vixr_core::stereo::orient::dst_to_src;

use super::late_split::{GROUP, Pipeline, build, made, run};
use crate::vk::ffi::VkImageView;
use crate::vk::swapchain::xr::Way;

const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/tween.raw.spv"));
const TILE: u32 = 16;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
/// The longest way a thing may go in a frame, of the picture's height: more is a cut or a fault.
const LONGEST: f32 = 0.25;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Push {
    turn: [[f32; 4]; 3],
    size: [u32; 2],
    scale: [f32; 2],
    amount: f32,
    limit: f32,
    stage: u32,
    inverted: u32,
}

fn pipeline() -> Result<&'static Pipeline, &'static str> {
    static MADE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    made(MADE.get_or_init(|| build(SPV, "VI-XR in-between picture: where everything goes")))
}

fn constants(way: &Way) -> Result<Push, &'static str> {
    let v = &way.values;
    let [wide, high] = v.render.map(|n| n as f32);
    let up = (0.5 * v.fov).tan();
    let focal = 0.5 * high / up;
    if !(focal.is_finite() && focal > 0.0 && way.amount.is_finite()) {
        return Err("no field of view");
    }
    let aside = up * wide / high;
    // This frame's own texels as an "eye", the frame before as the picture it looks at.
    let [now, before] = way.drawn;
    let turn = eye_homography(v.render, focal, [-aside, aside, up, -up], v.render, dst_to_src(before, now)).ok_or("no turn")?;
    Ok(Push { turn, size: v.render, scale: v.motion_scale, amount: way.amount, limit: LONGEST * high, stage: 0, inverted: u32::from(v.upscaler_flags & FFX_DEPTH_INVERTED != 0) })
}

pub(super) fn record(way: Way) -> Result<(), &'static str> {
    let push = constants(&way)?;
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        tracing::info!(?push, "vr.tween: the first picture between");
    }
    let whole = push.size.map(|n| n.div_ceil(GROUP));
    let tiles = push.size.map(|n| n.div_ceil(TILE).div_ceil(GROUP));
    let stages: [(VkImageView, VkImageView, VkImageView, [u32; 2]); 4] = [
        (way.motion, way.flow, way.motion, whole),
        (way.flow, way.tiles, way.flow, tiles),
        (way.flow, way.solved, way.tiles, whole),
        (way.solved, way.field, way.solved, whole),
    ];
    for (stage, (from, to, more, [x, y])) in stages.into_iter().enumerate() {
        run(way.cmd, pipeline()?, [from, way.depth, to, more, more], &Push { stage: stage as u32, ..push }, &[[0, 0, x, y]], |_, _| ())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vk::swapchain::xr::Prepare;

    fn way(turn: [f32; 4]) -> Way {
        let values = Prepare {
            render: [2048, 1364], jitter: [0.0; 2], motion_scale: [1.0; 2], reset: false, near: 10000.0, far: 0.15, fov: 90f32.to_radians(),
            upscaler_flags: FFX_DEPTH_INVERTED, camera: None, frame_ms: 0.0, metres: 1.0,
        };
        Way { cmd: Default::default(), motion: Default::default(), depth: Default::default(), values, drawn: [turn, [0.0, 0.0, 0.0, 1.0]], amount: 0.5, flow: Default::default(), tiles: Default::default(), solved: Default::default(), field: Default::default() }
    }

    fn at(p: &Push, x: f32, y: f32) -> [f32; 2] {
        let [u, v, w] = [0, 1, 2].map(|r| p.turn[r][0] * x + p.turn[r][1] * y + p.turn[r][2]);
        [u / w, v / w]
    }

    #[test]
    fn a_still_head_leaves_every_texel_and_a_turn_moves_the_middle() {
        let still = constants(&way([0.0, 0.0, 0.0, 1.0])).unwrap();
        for (x, y) in [(0.5, 0.5), (1024.0, 682.0), (2047.5, 1000.5)] {
            let [u, v] = at(&still, x, y);
            assert!((u - x).abs() < 0.01 && (v - y).abs() < 0.01, "{u} {v}");
        }
        // The head turned one degree left since: what is in the middle now was left of it.
        let half = 0.5f32.to_radians();
        let turned = constants(&way([0.0, half.sin(), 0.0, half.cos()])).unwrap();
        let [u, v] = at(&turned, 1024.0, 682.0);
        assert!((u - (1024.0 - 682.0 * 1f32.to_radians().tan())).abs() < 0.05 && (v - 682.0).abs() < 0.01, "{u} {v}");
        assert_eq!(size_of::<Push>(), 80);
    }
}
