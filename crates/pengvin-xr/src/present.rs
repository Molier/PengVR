//! One head-locked projection per host present. The host submits to the bound queue
//! before returning the images and serializes runtime queue use with its own submissions.

use std::time::Instant;

use ash::vk;
use openxr as xr;

use crate::{G, SessionStateMachine, XrError, frame, host::Binding, session, swapchain, views};

const MAX_SIDE: u32 = 2048;

fn size(width: u32, height: u32) -> [u32; 2] {
    let divisor = width.max(height).max(MAX_SIDE);
    [width, height]
        .map(|n| ((u64::from(n) * u64::from(MAX_SIDE)) / u64::from(divisor)).max(1) as u32)
}

struct Eye {
    chain: xr::Swapchain<G>,
    images: Vec<u64>,
    extent: xr::Extent2Di,
    waited: bool,
}

impl Eye {
    fn new(
        session: &xr::Session<G>,
        format: u32,
        config: xr::ViewConfigurationView,
    ) -> Result<Self, XrError> {
        let [width, height] = size(
            config.recommended_image_rect_width,
            config.recommended_image_rect_height,
        );
        let chain = swapchain::create_single_eye(
            session,
            format,
            width,
            height,
            xr::SwapchainUsageFlags::TRANSFER_DST | xr::SwapchainUsageFlags::COLOR_ATTACHMENT,
        )?;
        let images = chain
            .enumerate_images()
            .map_err(|r| XrError::from_call("xrEnumerateSwapchainImages", r))?;
        let extent = xr::Extent2Di {
            width: width as i32,
            height: height as i32,
        };
        tracing::info!(
            width,
            height,
            format,
            images = images.len(),
            "vr.openxr: eye swapchain"
        );
        Ok(Self {
            chain,
            images,
            extent,
            waited: false,
        })
    }

    fn acquire(&mut self, view: &xr::View) -> Result<Target, XrError> {
        let index = self
            .chain
            .acquire_image()
            .map_err(|r| XrError::from_call("xrAcquireSwapchainImage", r))?;
        self.chain
            .wait_image(xr::Duration::INFINITE)
            .map_err(|r| XrError::from_call("xrWaitSwapchainImage", r))?;
        self.waited = true;
        let fov = view.fov;
        Ok(Target {
            image: self.images[index as usize],
            size: [self.extent.width as u32, self.extent.height as u32],
            tangents: [
                fov.angle_left,
                fov.angle_right,
                fov.angle_up,
                fov.angle_down,
            ]
            .map(f32::tan),
        })
    }

    fn release(&mut self) -> Result<(), XrError> {
        if std::mem::take(&mut self.waited) {
            self.chain
                .release_image()
                .map_err(|r| XrError::from_call("xrReleaseSwapchainImage", r))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub image: u64,
    pub size: [u32; 2],
    /// Signed tangents in left, right, up, down order.
    pub tangents: [f32; 4],
}

#[derive(Default)]
struct Counts {
    presents: u32,
    waits: u32,
    wait_us: u64,
    empty: u32,
    missing: u32,
    invalid: u32,
    pairs: u32,
    period_ns: i64,
}

pub struct Display {
    eyes: Option<[Eye; 2]>,
    configs: [xr::ViewConfigurationView; 2],
    space: xr::Space,
    waiter: xr::FrameWaiter,
    stream: xr::FrameStream<G>,
    session: xr::Session<G>,
    machine: SessionStateMachine,
    blend: xr::EnvironmentBlendMode,
    since: Instant,
    counts: Counts,
    disabled: bool,
    idle_since: Option<Instant>,
}

pub struct Pair {
    pub targets: [Target; 2],
    views: Vec<xr::View>,
    state: xr::FrameState,
}

impl Binding {
    /// # Safety
    /// All handles must be live, paired with this binding and outlive the display.
    /// The queue must be a graphics queue and externally synchronized.
    pub unsafe fn bind(
        self,
        instance: usize,
        physical: usize,
        device: usize,
        queue: (u32, u32),
    ) -> Result<Display, XrError> {
        let Ok(configs) = views::configuration_views(&self.instance, self.system)?.try_into() else {
            return Err(XrError::Unsupported("expected two stereo views"));
        };
        let blend = self
            .instance
            .enumerate_environment_blend_modes(self.system, views::VIEW_TYPE)?
            .into_iter()
            .next()
            .ok_or(XrError::Unsupported("no blend mode"))?;
        let (session, waiter, stream) = session::create::<G>(
            &self.instance,
            self.system,
            &xr::vulkan::SessionCreateInfo {
                instance: instance as _,
                physical_device: physical as _,
                device: device as _,
                queue_family_index: queue.0,
                queue_index: queue.1,
            },
        )?;
        let space = session::create_reference_space(&session, xr::ReferenceSpaceType::VIEW)?;
        tracing::info!(?queue, "vr.openxr: session created on host Vulkan device");
        Ok(Display {
            eyes: None,
            configs,
            space,
            waiter,
            stream,
            session,
            machine: SessionStateMachine::new(),
            blend,
            since: Instant::now(),
            counts: Counts::default(),
            disabled: false,
            idle_since: None,
        })
    }
}

impl Display {
    pub fn active(&self) -> bool {
        !self.disabled
    }

    // Keep resources until the host drains its queue, even on a runtime error.
    pub fn disable(&mut self, error: impl std::fmt::Display) {
        if !self.disabled {
            crate::host::fallback(error);
            self.disabled = true;
        }
    }

    fn poll<L>(&mut self, lock: &impl Fn() -> L) -> Result<(), XrError> {
        let mut buffer = xr::EventDataBuffer::new();
        while let Some(event) = self
            .session
            .instance()
            .poll_event(&mut buffer)
            .map_err(|r| XrError::from_call("xrPollEvent", r))?
        {
            match event {
                xr::Event::SessionStateChanged(e) => {
                    let state = e.state().into();
                    tracing::info!(?state, "vr.openxr: state");
                    let _queue = lock();
                    match self.machine.on_state_changed(state) {
                        session::Action::BeginSession => {
                            self.session
                                .begin(views::VIEW_TYPE)
                                .map_err(|r| XrError::from_call("xrBeginSession", r))?;
                        }
                        session::Action::EndSession => {
                            self.session
                                .end()
                                .map_err(|r| XrError::from_call("xrEndSession", r))?;
                        }
                        session::Action::Exit => {
                            return Err(XrError::Unsupported("session exited"));
                        }
                        session::Action::None => {}
                    }
                }
                xr::Event::InstanceLossPending(_) => {
                    return Err(XrError::Unsupported("instance loss pending"));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn acquire(
        &mut self,
        state: &xr::FrameState,
    ) -> Result<Option<([Target; 2], Vec<xr::View>)>, XrError> {
        let (flags, views) =
            views::locate(&self.session, state.predicted_display_time, &self.space)?;
        if views.len() != 2
            || !flags.contains(
                xr::ViewStateFlags::ORIENTATION_VALID | xr::ViewStateFlags::POSITION_VALID,
            )
        {
            self.counts.invalid += 1;
            return Ok(None);
        }
        if self.eyes.is_none() {
            let formats = swapchain::formats(&self.session)?;
            let format = [vk::Format::R8G8B8A8_SRGB, vk::Format::B8G8R8A8_SRGB]
                .map(|f| f.as_raw() as u32)
                .into_iter()
                .find(|f| formats.contains(f))
                .ok_or(XrError::Unsupported("no RGBA/BGRA sRGB swapchain"))?;
            let [left, right] = self.configs;
            self.eyes = Some([
                Eye::new(&self.session, format, left)?,
                Eye::new(&self.session, format, right)?,
            ]);
        }
        let [left, right] = self.eyes.as_mut().unwrap();
        Ok(Some((
            [left.acquire(&views[0])?, right.acquire(&views[1])?],
            views,
        )))
    }

    fn release(&mut self) -> Result<(), XrError> {
        if let Some([left, right]) = &mut self.eyes {
            left.release().and(right.release())?;
        }
        Ok(())
    }

    /// The wait is on the host present worker, outside the queue lock. A returned
    /// pair must be finished once, even when recording or submission fails.
    pub fn start<L>(
        &mut self,
        stereo: bool,
        ready: bool,
        lock: impl Fn() -> L,
    ) -> Result<Option<Pair>, XrError> {
        if self.disabled {
            return Ok(None);
        }
        self.poll(&lock)?;
        self.report();
        self.counts.presents += 1;
        if !self.machine.should_render() {
            if self
                .idle_since
                .get_or_insert_with(Instant::now)
                .elapsed()
                .as_secs()
                >= 15
            {
                return Err(XrError::Unsupported(
                    "session did not become ready in 15 seconds",
                ));
            }
            return Ok(None);
        }
        self.idle_since = None;
        let start = Instant::now();
        let state = frame::wait(&mut self.waiter)?;
        self.counts.waits += 1;
        self.counts.wait_us += start.elapsed().as_micros() as u64;
        self.counts.period_ns = state.predicted_display_period.as_nanos();
        {
            let _queue = lock();
            frame::begin(&mut self.stream)?;
        }
        if state.should_render && stereo {
            if ready {
                match self.acquire(&state) {
                    Ok(Some((targets, views))) => {
                        return Ok(Some(Pair {
                            targets,
                            views,
                            state,
                        }));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _queue = lock();
                        let _ = self.release();
                        let _ = frame::end_empty(&mut self.stream, &state, self.blend);
                        return Err(error);
                    }
                }
            } else {
                self.counts.missing += 1;
            }
        }
        let _queue = lock();
        frame::end_empty(&mut self.stream, &state, self.blend)?;
        self.counts.empty += 1;
        Ok(None)
    }

    /// Called under the host graphics queue lock after submission, before window present.
    pub fn finish(&mut self, pair: Pair, submitted: bool) -> Result<(), XrError> {
        let release = self.release();
        if !submitted || release.is_err() {
            frame::end_empty(&mut self.stream, &pair.state, self.blend)?;
            self.counts.empty += 1;
            return release;
        }
        let [left, right] = self.eyes.as_ref().unwrap();
        frame::end_projection(
            &mut self.stream,
            &pair.state,
            self.blend,
            &self.space,
            &pair.views,
            &[&left.chain, &right.chain],
            &[left.extent, right.extent],
        )?;
        self.counts.pairs += 1;
        Ok(())
    }

    fn report(&mut self) {
        let seconds = self.since.elapsed().as_secs_f64();
        if seconds < 1.0 {
            return;
        }
        let c = std::mem::take(&mut self.counts);
        tracing::info!(state = ?self.machine.state(), presents = c.presents, waits = c.waits,
            wait_ms = c.wait_us as f64 / 1000.0 / f64::from(c.waits.max(1)),
            period_ms = c.period_ns as f64 / 1e6, empty = c.empty, missing = c.missing,
            invalid = c.invalid, pairs = c.pairs, pairs_per_s = f64::from(c.pairs) / seconds,
            "vr.openxr: per second");
        self.since = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cap_preserves_aspect_and_small_views() {
        assert_eq!(size(3036, 3036), [2048, 2048]);
        assert_eq!(size(1500, 1200), [1500, 1200]);
        assert_eq!(size(2400, 3000), [1638, 2048]);
    }
}
