//! `vr.still_background`: the title's own motion vectors, kept with a frame's depth, so that what is remembered behind near
//! things (`plate.comp`) is what stands still, and no person who walked by. Ours.

use std::sync::{Arc, Mutex, OnceLock};

use pengvin_loader::settings::Settings;
use pengvin_loader::stereo::LateSplit;

use super::Upscale;
use crate::d3d12x::sync;
use crate::vk::dlssg::xr_inset::Pool;
use crate::vk::dlssg::{OwnImage, barrier, image_barrier};
use crate::vk::ffi::*;

fn wanted(settings: &Settings) -> bool {
    settings.still_background && settings.openxr && settings.late_split == LateSplit::Sbs && settings.late_split_holes.remembers()
}

/// A copy of what the upscaling was given: the title writes its own anew before the frame is shown.
pub(super) fn copy(u: &Upscale) -> Option<Arc<OwnImage>> {
    if !wanted(&pengvin_loader::settings::settings()) {
        return None;
    }
    record(u)
        .inspect_err(|error| {
            static ONCE: OnceLock<()> = OnceLock::new();
            if ONCE.set(()).is_ok() {
                tracing::warn!(%error, "vr.still_background: what moves is not known");
            }
        })
        .ok()
}

fn record(u: &Upscale) -> Result<Arc<OwnImage>, String> {
    let [_, motion, _] = u.inputs.as_ref().ok_or("no image of the motion")?;
    if motion.effective_usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT == 0 {
        return Err("the motion cannot be copied".into());
    }
    let ctx = crate::d3d12x::backend::get().ok_or("no Vulkan backend")?.ctx;
    let size = [motion.desc.width as u32, motion.desc.height as u32];
    static POOL: OnceLock<Mutex<Pool>> = OnceLock::new();
    let mut pool = POOL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
    let kept = pool.get(ctx, size, motion.format_info.vk_format, VK_IMAGE_USAGE_TRANSFER_DST_BIT, "XR motion")?;
    barrier(ctx, u.cmd, &[image_barrier(kept.image, kept.range(), VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL)]);
    super::inset::copy(ctx, u.cmd, motion.image, [0; 2], kept.image, VK_IMAGE_ASPECT_COLOR_BIT, size);
    barrier(ctx, u.cmd, &[]);
    sync::hold(u.cmd, (Arc::clone(&kept), Arc::clone(motion)));
    Ok(kept)
}
