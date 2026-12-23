//! `vr.near_stereo`, the picture's side: what `d3d12x::list::near_eyes` drew of a frame's first-person things, made ready for
//! the eyes' warp (`late_split.comp`, NEAR). One pass where the title upscales, over the drawn picture.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use vixr_core::stereo::late_split as maths;

use super::Upscale;
use super::late_split::{Pipeline, build, made, run};
use crate::d3d12x::list::near_eyes;
use crate::d3d12x::sync;
use crate::vk::dlssg::xr_inset::Pool;
use crate::vk::dlssg::xr_near::{self, Near};
use crate::vk::dlssg::{barrier, image_barrier};
use crate::vk::ffi::*;

pub(super) use near_eyes::eyes_are;

const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/near_pack.raw.spv"));

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Push {
    size: [u32; 2],
    /// From the near layer's stored depth to the title's.
    scale: f32,
}

/// The title's stored depth times the distance, as bits; 0: not one the warp of near things knows.
static TITLE: AtomicU32 = AtomicU32::new(0);

/// The projection of the upscaling about to be recorded.
pub(super) fn projection(p: &maths::Projection) {
    let (_, b) = maths::depth_terms(p);
    let known = p.inverted && b.is_finite() && b > 0.0;
    TITLE.store(if known { b.to_bits() } else { 0 }, Relaxed);
}

/// Makes this frame's near layer ready and hands it to the present; none where the frame drew none.
pub(super) fn pack(u: &Upscale) {
    if !near_eyes::wanted() {
        return;
    }
    static POOL: OnceLock<Mutex<Pool>> = OnceLock::new();
    let near = near_eyes::drawn(crate::frame::current()).and_then(|layer| {
        let mut pool = POOL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
        record(u, &layer, &mut pool)
            .inspect_err(|error| {
                static ONCE: OnceLock<()> = OnceLock::new();
                if ONCE.set(()).is_ok() {
                    tracing::warn!(%error, "vr.near_stereo: not shown");
                }
            })
            .ok()
    });
    xr_near::offer(near);
}

fn record(u: &Upscale, layer: &near_eyes::Layer, pool: &mut Pool) -> Result<Near, String> {
    static MADE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    let pipeline = made(MADE.get_or_init(|| build(SPV, "VI-XR near things: apart from the rest of the depth")))?;
    let title = f32::from_bits(TITLE.load(Relaxed));
    if title == 0.0 {
        return Err("a depth it does not know".into());
    }
    let [_, _, depth] = u.inputs.as_ref().ok_or("no image of the depth")?;
    if depth.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
        return Err("the depth cannot be sampled".into());
    }
    let size = layer.size;
    if depth.desc.width < size[0] || depth.desc.height < size[1] || size[0] > 4096 {
        return Err(format!("a depth of {}x{} for {size:?} drawn", depth.desc.width, depth.desc.height));
    }
    let ctx = crate::d3d12x::backend::get().ok_or("no Vulkan backend")?.ctx;
    let image = pool.get(ctx, size, VK_FORMAT_R16G16B16A16_SFLOAT, VK_IMAGE_USAGE_STORAGE_BIT, "XR near things")?;
    barrier(ctx, u.cmd, &[image_barrier(image.image, image.range(), VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL)]);
    let push = Push { size, scale: title / layer.near };
    let views = [layer.image.view, depth.depth_view.unwrap_or(depth.default_view), image.view, layer.image.view, layer.image.view];
    // A group a row.
    run(u.cmd, pipeline, views, &push, &[[0, 0, 1, size[1]]], |_, _| ())?;
    barrier(ctx, u.cmd, &[]);
    sync::hold(u.cmd, (std::sync::Arc::clone(&layer.image), std::sync::Arc::clone(&image), std::sync::Arc::clone(depth)));
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        tracing::info!(?push, half = layer.half, "vr.near_stereo: the first frame with its near things apart");
    }
    Ok(Near { image })
}
