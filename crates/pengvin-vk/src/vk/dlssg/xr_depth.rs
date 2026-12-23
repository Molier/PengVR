//! Reuse the present-order ring for depth alone. Independent of frame generation.
//! The consumer holds its Arc through the present fence, the producer through list retirement.

use super::*;
use pengvin_loader::stereo::LateSplit;

static DEPTH: Mutex<Ring<OwnImage>> = Mutex::new(Ring::new());
static COPYING: AtomicBool = AtomicBool::new(false);
/// The head pose each copy's frame was drawn with, by the copy's image. A copy is written again only once its frame
/// is taken or lost, so an image names one frame.
static HEADS: Mutex<Vec<(VkImage, Head)>> = Mutex::new(Vec::new());
static STOPPED: AtomicBool = AtomicBool::new(false);

/// A frame's head pose, and whether the frame's own tag named it.
pub(crate) type Head = (pengvin_xr::head::Rendered, bool);

pub(crate) fn stop() {
    STOPPED.store(true, Ordering::Release);
}

pub(super) fn prepare(cmd: VkCommandBuffer, depth: &crate::upscaler::Image, values: Prepare) {
    let settings = pengvin_loader::settings::settings();
    if !settings.openxr || settings.late_split != LateSplit::Sbs || STOPPED.load(Ordering::Acquire)
    {
        return;
    }
    let Some(ctx) = crate::console_side::made_context().filter(|ctx| ctx.xr.is_some()) else {
        return;
    };
    let Some((format, aspect)) = input_format(&depth.description) else {
        return;
    };
    let size = [depth.description[2], depth.description[3]];
    let turn = crate::console_side::turn(cmd);
    if turn == 0 {
        return;
    }
    let mut ring = DEPTH.lock().unwrap_or_else(|e| e.into_inner());
    let saved = ring.prepare(
        crate::frame::current(),
        values,
        |image| image.fits(size, format),
        || {
            OwnImage::new(
                ctx,
                size,
                format,
                VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
                aspect,
                "XR depth",
            )
        },
        drop,
    );
    let saved = match saved {
        Ok(image) => image,
        Err(error) => {
            stop();
            tracing::warn!(%error, "vr.openxr: depth copy unavailable");
            return;
        }
    };
    ring.frames.last_mut().unwrap().producer = Some((cmd, turn));
    {
        let head = settings.head_pose.any().then(|| pengvin_xr::head::rendered(values.near, values.far)).flatten();
        let mut heads = HEADS.lock().unwrap_or_else(|e| e.into_inner());
        heads.retain(|(image, _)| *image != saved.image);
        if heads.len() > 2 * RING {
            heads.remove(0);
        }
        heads.extend(head.map(|head| (saved.image, head)));
    }
    super::xr_inset::attach(saved.image);
    super::xr_motion::attach(saved.image);
    COPYING.store(true, Ordering::Release);
    drop(ring);
    let mut range = saved.range();
    if format == VK_FORMAT_D32_SFLOAT_S8_UINT {
        range.aspectMask |= VK_IMAGE_ASPECT_STENCIL_BIT;
    }
    barrier(
        ctx,
        cmd,
        &[image_barrier(
            saved.image,
            range,
            VK_IMAGE_LAYOUT_UNDEFINED,
            VK_IMAGE_LAYOUT_GENERAL,
        )],
    );
    copy(ctx, cmd, depth.image, saved.image, aspect, size);
    barrier(ctx, cmd, &[]);
    crate::console_side::hold(cmd, saved);
}

pub(super) fn enqueued(queue: usize, cmds: &[VkCommandBuffer]) {
    if COPYING.load(Ordering::Acquire) {
        DEPTH
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .enqueued(queue, cmds, |cmd, turn| {
                crate::console_side::turn(cmd) == turn
            });
    }
}

pub(super) fn presented(queue: usize, title_frame: u64) {
    if COPYING.load(Ordering::Acquire) {
        DEPTH
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .presented_on(queue, title_frame);
    }
}

pub(super) fn submitted(cmds: &[VkCommandBuffer], point: (VkSemaphore, u64)) {
    if !cmds.is_empty() && COPYING.load(Ordering::Acquire) {
        let mut ring = DEPTH.lock().unwrap_or_else(|e| e.into_inner());
        for frame in &mut ring.frames {
            if let Some((cmd, turn)) = frame.producer
                && cmds.contains(&cmd)
                && crate::console_side::turn(cmd) == turn
            {
                frame.ready = Some(point);
                frame.producer = None;
            }
        }
    }
}

pub(crate) struct Taken {
    pub depth: Arc<OwnImage>,
    pub values: Prepare,
    pub ready: (VkSemaphore, u64),
    pub head: Option<Head>,
    pub inset: Option<super::xr_inset::Inset>,
    pub motion: Option<super::xr_motion::Motion>,
}

/// The depth `frame` was drawn with, or whether one was copied for it and did not arrive: without, the title drew no 3D.
pub(crate) fn take(frame: u64) -> Result<Taken, bool> {
    let mut ring = DEPTH.lock().unwrap_or_else(|e| e.into_inner());
    let copied = ring.frames.iter().any(|p| p.title_frame <= frame);
    let (depth, values, ready) = ring.take(frame).ok_or(copied)?;
    drop(ring);
    let heads = HEADS.lock().unwrap_or_else(|e| e.into_inner());
    let head = heads.iter().find(|(image, _)| *image == depth.image).map(|(_, head)| *head);
    drop(heads);
    let inset = super::xr_inset::take(depth.image);
    let motion = super::xr_motion::take(depth.image);
    Ok(Taken { depth, values, ready, head, inset, motion })
}
