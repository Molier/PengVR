//! Vulkan presenter adapter. Both eyes use one scratch image on the graphics queue.
//! Reuse the host's queue lock and slot fences, including when a window present fails.

use super::{FRAMES_IN_FLIGHT, Plane, VkContext};
use crate::vk::dlssg::{self, OwnImage, Prepare, barrier, image_barrier, xr_depth};
use crate::vk::ffi::*;
use pengvin_loader::stereo::LateSplit;
use pengvin_probe::MutexGuard;
use pengvin_xr::present::{Display, Pair, Target};
use std::sync::{Arc, OnceLock};

pub struct Warp<'a> {
    pub cmd: VkCommandBuffer,
    pub scene: Plane<'a>,
    pub depth: VkImageView,
    pub values: Prepare,
    pub output: VkImageView,
    pub target: Target,
    pub sign: f32,
}

type Record = fn(Warp<'_>) -> Result<(), &'static str>;
static RECORD: OnceLock<Record> = OnceLock::new();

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
    ready: (VkSemaphore, u64),
    recorded: bool,
}

impl Resources {
    pub(super) fn record(
        &mut self,
        ctx: &'static VkContext,
        cmd: VkCommandBuffer,
        slot: usize,
        title_frame: u64,
        scene: Plane<'_>,
    ) -> Option<Frame> {
        let mut display = ctx.xr.as_ref()?.lock().unwrap_or_else(|e| e.into_inner());
        self.held[slot] = None; // previous use of this slot passed its fence
        if !display.active() {
            return None;
        }
        let stereo = pengvin_loader::settings::settings().late_split == LateSplit::Sbs;
        let inputs = stereo
            .then(|| xr_depth::take(title_frame))
            .flatten()
            .zip(RECORD.get());
        let pair = match display.start(stereo, inputs.is_some(), || ctx.graphics_queue().lock()) {
            Ok(pair) => pair?,
            Err(error) => {
                xr_depth::stop();
                display.disable(error);
                return None;
            }
        };
        let ((depth, values, ready), record) = inputs.expect("pair requires prepared inputs");
        self.held[slot] = Some(Arc::clone(&depth));
        let targets = pair.targets;
        let mut frame = Frame {
            ctx,
            display,
            pair: Some(pair),
            ready,
            recorded: false,
        };
        let result = self.draw(ctx, cmd, targets, |target, sign, output| {
            record(Warp {
                cmd,
                scene,
                depth: depth.view,
                values,
                output,
                target,
                sign,
            })
        });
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
        [left, right]: [Target; 2],
        record: impl Fn(Target, f32, VkImageView) -> Result<(), &'static str>,
    ) -> Result<(), String> {
        if self.scratch.is_none() {
            let size = [
                left.size[0].max(right.size[0]),
                left.size[1].max(right.size[1]),
            ];
            self.scratch = Some(OwnImage::new(
                ctx,
                size,
                VK_FORMAT_R16G16B16A16_SFLOAT,
                VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
                VK_IMAGE_ASPECT_COLOR_BIT,
                "XR eye",
            )?);
        }
        let scratch = self.scratch.as_ref().unwrap();
        barrier(ctx, cmd, scratch.to_general().as_slice());
        for (target, sign) in [(left, -1.0), (right, 1.0)] {
            record(target, sign, scratch.view)?;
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

impl Frame {
    pub(super) fn add_wait(
        &self,
        waits: &mut Vec<VkSemaphoreSubmitInfo>,
        window: VkSemaphoreSubmitInfo,
    ) {
        wait_for_depth(waits, window, self.ready);
    }

    pub(super) fn finish(mut self) {
        self.end(self.recorded);
    }

    fn end(&mut self, submitted: bool) {
        if let Some(pair) = self.pair.take() {
            let _queue = self.ctx.graphics_queue().lock();
            if let Err(error) = self.display.finish(pair, submitted) {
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
