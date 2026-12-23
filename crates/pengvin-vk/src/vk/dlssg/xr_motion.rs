//! `[vr] tween`: a title frame's motion vectors and the head pose of the frame before it, from the upscaler's record to
//! the present that shows the frame. They go with the frame's depth copy, as the inset does ([`super::xr_inset`]).

use super::*;
use pengvin_loader::stereo::{LateSplit, Pacing};
use pengvin_xr::head::Rendered;

/// What a picture between this frame and the next is reckoned from, besides its depth.
#[derive(Clone)]
pub struct Motion {
    pub image: Arc<OwnImage>,
    /// What the title's frame before was drawn with: the vectors lead back to it.
    pub before: Rendered,
}

static POOL: Mutex<xr_inset::Pool> = Mutex::new(xr_inset::Pool::new());
static NEXT: Mutex<Option<Motion>> = Mutex::new(None);
static FRAMES: Mutex<Vec<(VkImage, Motion)>> = Mutex::new(Vec::new());
static BEFORE: Mutex<Option<Rendered>> = Mutex::new(None);

pub(super) fn wanted() -> bool {
    let s = pengvin_loader::settings::settings();
    s.tween && s.openxr && s.late_split == LateSplit::Sbs && s.pacing != Pacing::Refresh
}

/// Copies the vectors of the frame whose upscaling is being recorded; its depth is copied next, on this thread.
pub(super) fn offer(cmd: VkCommandBuffer, motion: &crate::upscaler::Image, values: &Prepare) {
    if !wanted() {
        lock(&NEXT).take();
        lock(&BEFORE).take();
        return;
    }
    // Only a frame's own tag names its camera.
    let now = pengvin_xr::head::seen(values.near, values.far).filter(|(_, exact)| *exact).map(|(seen, _)| seen);
    let before = std::mem::replace(&mut *lock(&BEFORE), now);
    let size = [motion.description[2], motion.description[3]];
    let made = before.zip(now).filter(|_| !values.reset && size == values.render).and_then(|(before, _)| {
        let ctx = crate::console_side::made_context().filter(|ctx| ctx.xr.is_some())?;
        let (format, aspect) = input_format(&motion.description)?;
        let image = lock(&POOL)
            .get(ctx, size, format, VK_IMAGE_USAGE_TRANSFER_DST_BIT, "XR motion vectors")
            .inspect_err(|error| {
                static ONCE: OnceLock<()> = OnceLock::new();
                if ONCE.set(()).is_ok() {
                    tracing::warn!(%error, "vr.tween: no copy of the motion vectors");
                }
            })
            .ok()?;
        barrier(ctx, cmd, &[image_barrier(image.image, image.range(), VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL)]);
        copy(ctx, cmd, motion.image, image.image, aspect, size);
        barrier(ctx, cmd, &[]);
        crate::console_side::hold(cmd, Arc::clone(&image));
        Some(Motion { image, before })
    });
    *lock(&NEXT) = made;
}

pub(super) fn attach(depth: VkImage) {
    let next = lock(&NEXT).take();
    let mut frames = lock(&FRAMES);
    frames.retain(|(image, _)| *image != depth);
    if frames.len() > 2 * RING {
        frames.remove(0);
    }
    frames.extend(next.map(|motion| (depth, motion)));
}

/// The frame's vectors, which the caller then holds until its present is done.
pub(super) fn take(depth: VkImage) -> Option<Motion> {
    let mut frames = lock(&FRAMES);
    let at = frames.iter().position(|(image, _)| *image == depth)?;
    Some(frames.remove(at).1)
}
