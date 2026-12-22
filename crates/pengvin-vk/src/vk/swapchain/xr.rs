//! Vulkan presenter adapter. Both eyes use one scratch image on the graphics queue.
//! Reuse the host's queue lock and slot fences, including when a window present fails.

use super::{FRAMES_IN_FLIGHT, Plane, VkContext};
use crate::vk::compose::Space;
use crate::vk::dlssg::{self, OwnImage, Prepare, barrier, image_barrier, xr_depth};
use crate::vk::ffi::*;
use pengvin_loader::stereo::{LateSplit, Pacing};
use pengvin_probe::MutexGuard;
pub use pengvin_xr::head::with_outlines;
pub use pengvin_xr::present::Target;
use pengvin_xr::interface::Picture;
use pengvin_xr::pacer::Host;
use pengvin_xr::present::{Content, Display, Pair, Work};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

pub struct Warp<'a> {
    pub cmd: VkCommandBuffer,
    pub scene: Plane<'a>,
    /// Which eye and from what; none fills the target with the whole picture as it is.
    pub eye: Option<Eye>,
    pub output: VkImageView,
    pub target: Target,
}

#[derive(Clone, Copy)]
pub struct Eye {
    pub depth: VkImageView,
    pub values: Prepare,
    /// -1 the left eye, 1 the right.
    pub sign: f32,
}

type Record = fn(Warp<'_>) -> Result<(), &'static str>;
static RECORD: OnceLock<Record> = OnceLock::new();
/// Where the submissions with the eyes' pictures end, for a session with a pace of its own; as long as the context, for ever.
static DONE: OnceLock<(VkSemaphore, AtomicU64)> = OnceLock::new();

/// Installed by the GPU crate, which owns the late-split shader.
pub fn install(record: Record) {
    let _ = RECORD.set(record);
}

#[derive(Default)]
pub(super) struct Resources {
    scratch: Option<OwnImage>,
    held: [Option<Arc<OwnImage>>; FRAMES_IN_FLIGHT],
}

pub(super) struct Frame {
    ctx: &'static VkContext,
    display: MutexGuard<'static, Display>,
    pair: Option<Pair>,
    /// The depth copy's timeline point; a flat picture waits for nothing of ours.
    ready: Option<(VkSemaphore, u64)>,
    recorded: bool,
    /// Our point on [`DONE`], 0 without a session of its own pace.
    point: u64,
}

impl Resources {
    pub(super) fn record(
        &mut self,
        ctx: &'static VkContext,
        cmd: VkCommandBuffer,
        slot: usize,
        title_frame: u64,
        planes: &[Plane<'_>],
    ) -> Option<Frame> {
        let &scene = planes.first()?;
        let mut display = ctx.xr.as_ref()?.lock().unwrap_or_else(|e| e.into_inner());
        self.held[slot] = None; // previous use of this slot passed its fence
        if !display.active() {
            return None;
        }
        let settings = pengvin_loader::settings::settings();
        let image = scene.image;
        let [x, y, end_x, end_y] =
            scene.source.unwrap_or([0, 0, image.desc.width as i32, image.desc.height as i32]);
        let source = [end_x - x, end_y - y].map(|n| n.max(0) as u32);
        let record = RECORD.get().filter(|_| settings.late_split == LateSplit::Sbs);
        let (taken, lost) = match record.map(|_| xr_depth::take(title_frame)) {
            Some(Ok(taken)) => (Some(taken), false),
            Some(Err(lost)) => (None, lost),
            None => (None, false),
        };
        display.eye_scale = settings.eye_scale;
        display.trace = settings.vr_trace;
        if settings.pacing == Pacing::Refresh {
            let host = || Host {
                queue: Arc::new(move || Box::new(ctx.graphics_queue().lock()) as Box<dyn std::any::Any>),
                reached: Arc::new(move || {
                    // A lost device reaches nothing: the presenter ends the session then.
                    DONE.get().and_then(|(clock, _)| ctx.get_timeline_value(*clock).ok()).unwrap_or(0)
                }),
            };
            let clock = match DONE.get() {
                Some(_) => Ok(()),
                None => ctx.create_timeline_semaphore(0).map(|clock| {
                    let _ = DONE.set((clock, AtomicU64::new(0)));
                }),
            };
            let paced = clock.map_err(|e| e.to_string()).and_then(|()| display.pace(host).map_err(|e| e.to_string()));
            if let Err(error) = paced {
                display.disable(error);
                return None;
            }
        }
        let content = match (&taken, settings.late_split) {
            (Some(taken), _) => {
                pengvin_xr::head::set_source(source);
                Content::Scene { fov_y: taken.values.fov, head: taken.head }
            }
            (None, LateSplit::Sbs) if settings.flat_quad && record.is_some() => Content::Flat { size: source, lost },
            (None, LateSplit::Sbs) => Content::Flat { size: [0; 2], lost },
            (None, _) => Content::Nothing,
        };
        let shown = settings.vr_play.interface_deg;
        let over = planes[1..].iter().find(|p| shown > 0.0 && p.space == Space::Srgb);
        let picture = over.map(|p| Picture {
            size: [p.image.desc.width, p.image.desc.height],
            format: p.image.format_info.vk_format as u32,
            wide_deg: shown,
            placement: p.placement.unwrap_or([0.0, 0.0, 1.0, 1.0]),
            aspect: source[0] as f32 / source[1].max(1) as f32,
        });
        let pair = match display.start(content, picture, || ctx.graphics_queue().lock()) {
            Ok(pair) => pair?,
            Err(error) => {
                xr_depth::stop();
                display.disable(error);
                return None;
            }
        };
        let record = record.expect("only a recorder's content gets images");
        let point = match DONE.get().filter(|_| display.paced()) {
            Some((_, last)) => last.fetch_add(1, Ordering::Relaxed) + 1,
            None => 0,
        };
        let work = pair.work;
        let interface = over.zip(pair.interface);
        let mut frame = Frame {
            ctx,
            display,
            pair: Some(pair),
            ready: taken.as_ref().map(|taken| taken.ready),
            recorded: false,
            point,
        };
        let result = match (work, taken) {
            (Work::Eyes([left, right]), Some(taken)) => {
                self.held[slot] = Some(Arc::clone(&taken.depth));
                let eye = |sign| Some(Eye { depth: taken.depth.view, values: taken.values, sign });
                self.draw(ctx, cmd, &[(left, eye(-1.0)), (right, eye(1.0))], |target, eye, output| {
                    record(Warp { cmd, scene, eye, output, target })
                })
            }
            (Work::Quad(target), _) => self.draw(ctx, cmd, &[(target, None)], |target, eye, output| {
                record(Warp { cmd, scene, eye, output, target })
            }),
            (Work::Eyes(_), None) => Err("eyes without a 3D picture".to_owned()),
        };
        if let Some((plane, target)) = interface {
            copy(ctx, cmd, plane.image.image, &target);
        }
        match result {
            Ok(()) => frame.recorded = true,
            Err(error) => {
                xr_depth::stop();
                frame.display.disable(error);
            }
        }
        Some(frame)
    }

    fn draw(
        &mut self,
        ctx: &'static VkContext,
        cmd: VkCommandBuffer,
        targets: &[(Target, Option<Eye>)],
        record: impl Fn(Target, Option<Eye>, VkImageView) -> Result<(), &'static str>,
    ) -> Result<(), String> {
        let made = self.scratch.is_none();
        if made {
            // Any target fits: a frame in flight may still read the image, so it is never replaced.
            let size = [pengvin_xr::present::MAX_SIDE; 2];
            self.scratch = Some(OwnImage::new(
                ctx,
                size,
                VK_FORMAT_R16G16B16A16_SFLOAT,
                VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
                VK_IMAGE_ASPECT_COLOR_BIT,
                "XR eye",
            )?);
        }
        let scratch = self.scratch.as_ref().unwrap();
        barrier(ctx, cmd, scratch.to_general().as_slice());
        if made {
            // What no warp writes, the corners the lenses hide, is black.
            // SAFETY: the command buffer records outside a render pass, and the image is in GENERAL.
            unsafe {
                (ctx.dev.cmd_clear_color_image)(cmd, scratch.image, VK_IMAGE_LAYOUT_GENERAL, &[0.0, 0.0, 0.0, 1.0], 1, &scratch.range());
            }
            barrier(ctx, cmd, &[]);
        }
        for &(target, eye) in targets {
            record(target, eye, scratch.view)?;
            let layout = |from, to| image_barrier(target.image, dlssg::COLOUR, from, to);
            barrier(
                ctx,
                cmd,
                &[layout(
                    VK_IMAGE_LAYOUT_UNDEFINED,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                )],
            );
            dlssg::blit(
                ctx,
                cmd,
                (scratch.image, VK_IMAGE_LAYOUT_GENERAL),
                (target.image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL),
                target.size,
            );
            barrier(
                ctx,
                cmd,
                &[layout(
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                )],
            );
        }
        Ok(())
    }
}

/// The bytes of `from`, which rests in GENERAL, into the runtime's image of the same size.
fn copy(ctx: &VkContext, cmd: VkCommandBuffer, from: VkImage, target: &Target) {
    let layout = |old, new| image_barrier(target.image, dlssg::COLOUR, old, new);
    barrier(ctx, cmd, &[layout(VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL)]);
    let layers = VkImageSubresourceLayers {
        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
        mipLevel: 0,
        baseArrayLayer: 0,
        layerCount: 1,
    };
    let region = VkImageCopy2 {
        sType: VK_STRUCTURE_TYPE_IMAGE_COPY_2,
        pNext: std::ptr::null(),
        srcSubresource: layers,
        srcOffset: VkOffset3D::default(),
        dstSubresource: layers,
        dstOffset: VkOffset3D::default(),
        extent: VkExtent3D { width: target.size[0], height: target.size[1], depth: 1 },
    };
    let info = VkCopyImageInfo2 {
        sType: VK_STRUCTURE_TYPE_COPY_IMAGE_INFO_2,
        pNext: std::ptr::null(),
        srcImage: from,
        srcImageLayout: VK_IMAGE_LAYOUT_GENERAL,
        dstImage: target.image,
        dstImageLayout: VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        regionCount: 1,
        pRegions: &region,
    };
    // SAFETY: a recording command buffer; both images live past its fence and the structures through the call.
    unsafe { (ctx.dev.cmd_copy_image2)(cmd, &info) };
    barrier(ctx, cmd, &[layout(VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL)]);
}

impl Frame {
    pub(super) fn add_wait(
        &self,
        waits: &mut Vec<VkSemaphoreSubmitInfo>,
        window: VkSemaphoreSubmitInfo,
    ) {
        if let Some(ready) = self.ready {
            wait_for_depth(waits, window, ready);
        }
    }

    pub(super) fn add_signal(&self, signals: &mut Vec<VkSemaphoreSubmitInfo>, window: VkSemaphoreSubmitInfo) {
        if let Some((clock, _)) = DONE.get().filter(|_| self.point > 0) {
            if signals.is_empty() {
                signals.push(window);
            }
            signals.push(VkSemaphoreSubmitInfo {
                semaphore: *clock,
                value: self.point,
                stageMask: VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
                ..window
            });
        }
    }

    pub(super) fn finish(mut self) {
        self.end(self.recorded);
    }

    fn end(&mut self, submitted: bool) {
        if let Some(pair) = self.pair.take() {
            let _queue = (!self.display.paced()).then(|| self.ctx.graphics_queue().lock());
            if let Err(error) = self.display.finish(pair, submitted, self.point) {
                xr_depth::stop();
                self.display.disable(error);
            }
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // vkEndCommandBuffer or the queue submission failed.
        self.end(false);
    }
}

fn wait_for_depth(
    waits: &mut Vec<VkSemaphoreSubmitInfo>,
    window: VkSemaphoreSubmitInfo,
    ready: (VkSemaphore, u64),
) {
    if waits.is_empty() {
        waits.push(window);
    }
    let (semaphore, value) = ready;
    if let Some(wait) = waits.iter_mut().find(|w| w.semaphore == semaphore) {
        wait.value = wait.value.max(value);
        wait.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
    } else {
        waits.push(VkSemaphoreSubmitInfo {
            semaphore,
            value,
            stageMask: VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
            ..window
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_wait_preserves_acquire_and_merges_timeline_points() {
        let acquire = VkSemaphoreSubmitInfo {
            sType: VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO,
            pNext: std::ptr::null(),
            semaphore: 7,
            value: 0,
            stageMask: VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
            deviceIndex: 0,
        };
        let mut waits = Vec::new();
        for value in [4, 8, 6] {
            wait_for_depth(&mut waits, acquire, (9, value));
        }
        assert_eq!(waits.len(), 2);
        assert_eq!((waits[0].semaphore, waits[0].value), (7, 0));
        assert_eq!((waits[1].semaphore, waits[1].value), (9, 8));
        assert_eq!(waits[1].stageMask, VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT);
    }
}
