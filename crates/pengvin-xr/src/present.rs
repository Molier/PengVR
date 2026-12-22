//! One projection per host present: in LOCAL when the frame's own head pose is known
//! ([`crate::head`]), head-locked otherwise, or a flat quad when there is no 3D frame. The
//! host submits to the bound queue before returning the images and serializes runtime
//! queue use with its own submissions.

use std::time::Instant;

use ash::vk;
use openxr as xr;
use vixr_core::stereo::orient::{angle_deg, dst_to_src};

use crate::head::{self, Pose, Rendered};
use crate::{G, SessionStateMachine, XrError, frame, host::Binding, input, interface, overlay, session, swapchain, views};

/// The longest side of any image drawn into: the headset's recommended 3036 fits.
pub const MAX_SIDE: u32 = 3072;
/// The flat picture: metres ahead, and wide (62 degrees).
const QUAD_AWAY: f32 = interface::AWAY;
const QUAD_WIDE: f32 = 2.4;
/// Presents without a 3D frame that still show the last one, so that a lone miss is no flash of the quad.
const HELD_PRESENTS: u32 = 6;
const AHEAD: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

fn size(width: u32, height: u32) -> [u32; 2] {
    let divisor = width.max(height).max(MAX_SIDE);
    [width, height]
        .map(|n| ((u64::from(n) * u64::from(MAX_SIDE)) / u64::from(divisor)).max(1) as u32)
}

pub(crate) struct Eye {
    chain: xr::Swapchain<G>,
    images: Vec<u64>,
    extent: xr::Extent2Di,
    waited: bool,
}

impl Eye {
    pub(crate) fn new(
        session: &xr::Session<G>,
        format: u32,
        [width, height]: [u32; 2],
    ) -> Result<Self, XrError> {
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

    pub(crate) fn size(&self) -> [u32; 2] {
        [self.extent.width as u32, self.extent.height as u32]
    }

    /// `rect`: x, y, wide, high.
    pub(crate) fn part(&self, rect: [u32; 4]) -> xr::SwapchainSubImage<'_, G> {
        let [x, y, width, height] = rect.map(|n| n as i32);
        xr::SwapchainSubImage::new()
            .swapchain(&self.chain)
            .image_array_index(0)
            .image_rect(xr::Rect2Di { offset: xr::Offset2Di { x, y }, extent: xr::Extent2Di { width, height } })
    }

    /// `tangents`, `turn` and `ipd_mm` as in [`Target`].
    pub(crate) fn acquire(&mut self, tangents: [f32; 4], turn: [f32; 4], ipd_mm: f32) -> Result<Target, XrError> {
        let index = self
            .chain
            .acquire_image()
            .map_err(|r| XrError::from_call("xrAcquireSwapchainImage", r))?;
        self.chain
            .wait_image(xr::Duration::INFINITE)
            .map_err(|r| XrError::from_call("xrWaitSwapchainImage", r))?;
        self.waited = true;
        Ok(Target {
            image: self.images[index as usize],
            size: [self.extent.width as u32, self.extent.height as u32],
            tangents,
            turn,
            ipd_mm,
        })
    }

    pub(crate) fn release(&mut self) -> Result<(), XrError> {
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
    /// Rotates a ray of this eye into the camera the title's picture was drawn with.
    pub turn: [f32; 4],
    /// The distance between the eyes as the headset is set, millimetres; 0 for a flat picture.
    pub ipd_mm: f32,
}

fn ipd_mm(views: &[xr::View; 2]) -> f32 {
    let [left, right] = views.map(|v| Pose::from(v.pose).position);
    let apart: [f32; 3] = std::array::from_fn(|i| right[i] - left[i]);
    apart.iter().map(|d| d * d).sum::<f32>().sqrt() * 1000.0
}

fn tangents(fov: xr::Fovf) -> [f32; 4] {
    [fov.angle_left, fov.angle_right, fov.angle_up, fov.angle_down].map(f32::tan)
}

fn swapchain_format(session: &xr::Session<G>) -> Result<u32, XrError> {
    let formats = swapchain::formats(session)?;
    [vk::Format::R8G8B8A8_SRGB, vk::Format::B8G8R8A8_SRGB]
        .map(|f| f.as_raw() as u32)
        .into_iter()
        .find(|f| formats.contains(f))
        .ok_or(XrError::Unsupported("no RGBA/BGRA sRGB swapchain"))
}

/// What the title's present has for the headset.
#[derive(Clone, Copy, Debug)]
pub enum Content {
    /// The session is kept alive without a layer.
    Nothing,
    /// A 3D picture with its depth, drawn with this vertical field of view (radians) and, when the camera hook
    /// wrote its camera, head pose; the flag says that the frame's own tag named it.
    Scene { fov_y: f32, head: Option<(Rendered, bool)> },
    /// A picture of this size without depth: a menu or a loading screen. An empty size shows nothing for it.
    Flat([u32; 2]),
}

/// What to draw for a frame, into images that are ours until [`Display::finish`].
#[derive(Clone, Copy, Debug)]
pub enum Work {
    Eyes([Target; 2]),
    Quad(Target),
}

enum Layer {
    Views { views: Vec<xr::View>, local: bool },
    /// Metres; `panel`: where the interface hangs instead of fixed to the head.
    Quad { wide: f32, height: f32, panel: bool },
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
    quads: u32,
    held: u32,
    period_ns: i64,
    heads: Heads,
}

/// The frames shown with a head pose, summed for the log.
#[derive(Default)]
struct Heads {
    tagged: u32,
    guessed: u32,
    without: u32,
    old_space: u32,
    age_ms: f64,
    late_ms: f64,
    turn_deg: f64,
    turn_max_deg: f32,
    fov_y: f32,
}

pub struct Display {
    eyes: Option<[Eye; 2]>,
    quad: Option<Eye>,
    /// The last projection sent, whose images the runtime still has.
    last: Option<(Vec<xr::View>, bool)>,
    misses: u32,
    configs: [xr::ViewConfigurationView; 2],
    over: Option<overlay::Overlay>,
    interface: interface::Interface,
    space: xr::Space,
    local: xr::Space,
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
    pub work: Work,
    /// Where the title's interface goes, copied as it is.
    pub interface: Option<Target>,
    layer: Layer,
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
        let local = session::create_reference_space(&session, xr::ReferenceSpaceType::LOCAL)?;
        head::start(&session)?;
        // Only with the controllers: nothing else asks for a layer over the picture.
        let over = input::start(&session).then(|| {
            let host = overlay::Host { gipa: self.gipa, instance, physical, device, queue };
            // SAFETY: by contract; the host has not begun to use its queue.
            swapchain_format(&session).and_then(|format| unsafe { overlay::Overlay::new(&session, &host, format) })
        });
        let over = over.and_then(|made| made.inspect_err(|error| tracing::warn!(%error, "vr.overlay: none")).ok());
        tracing::info!(?queue, "vr.openxr: session created on host Vulkan device");
        Ok(Display {
            eyes: None,
            quad: None,
            last: None,
            misses: 0,
            configs,
            over,
            interface: interface::Interface::new(),
            space,
            local,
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
            input::stop();
            head::stop();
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
                xr::Event::ReferenceSpaceChangePending(e)
                    if e.reference_space_type() == xr::ReferenceSpaceType::LOCAL =>
                {
                    head::space_changed();
                    self.interface.reset();
                    self.last = None;
                }
                xr::Event::InteractionProfileChanged(_) => input::profile_changed(),
                xr::Event::InstanceLossPending(_) => {
                    return Err(XrError::Unsupported("instance loss pending"));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Both eyes at `state`'s display time, or `None` without valid poses.
    fn locate(&self, state: &xr::FrameState, space: &xr::Space) -> Result<Option<[xr::View; 2]>, XrError> {
        let (flags, views) = views::locate(&self.session, state.predicted_display_time, space)?;
        let valid = flags.contains(
            xr::ViewStateFlags::ORIENTATION_VALID | xr::ViewStateFlags::POSITION_VALID,
        );
        Ok(views.try_into().ok().filter(|_| valid))
    }

    fn acquire(
        &mut self,
        state: &xr::FrameState,
        fixed: [xr::View; 2],
        fov_y: f32,
        drawn: Option<(Rendered, bool)>,
    ) -> Result<(Work, Layer), XrError> {
        if self.eyes.is_none() {
            let format = swapchain_format(&self.session)?;
            let [left, right] = self.configs.map(|c| {
                size(c.recommended_image_rect_width, c.recommended_image_rect_height)
            });
            self.eyes = Some([
                Eye::new(&self.session, format, left)?,
                Eye::new(&self.session, format, right)?,
            ]);
        }
        let heads = &mut self.counts.heads;
        heads.fov_y = fov_y;
        let display_ns = state.predicted_display_time.as_nanos();
        let drawn = drawn.filter(|(rendered, _)| {
            let fits = head::shown(rendered, display_ns);
            heads.old_space += u32::from(!fits);
            fits
        });
        let world = match drawn {
            Some(_) => self.locate(state, &self.local)?,
            None => None,
        };
        let heads = &mut self.counts.heads;
        let (views, from, local) = match (drawn, world) {
            (Some((rendered, exact)), Some(world)) => {
                *(if exact { &mut heads.tagged } else { &mut heads.guessed }) += 1;
                heads.age_ms += rendered.sampled.elapsed().as_secs_f64() * 1e3;
                heads.late_ms += (display_ns - rendered.target_ns) as f64 / 1e6;
                let now = Pose::from(world[0].pose).orientation;
                let turned = angle_deg(dst_to_src(rendered.head.orientation, now));
                heads.turn_deg += f64::from(turned);
                heads.turn_max_deg = heads.turn_max_deg.max(turned);
                (submitted(world, &rendered), rendered.drawn, true)
            }
            _ => {
                heads.without += 1;
                (fixed, AHEAD, false)
            }
        };
        let turns = views.map(|v| dst_to_src(from, Pose::from(v.pose).orientation));
        let ipd = ipd_mm(&views);
        let [left, right] = self.eyes.as_mut().unwrap();
        Ok((
            Work::Eyes([
                left.acquire(tangents(views[0].fov), turns[0], ipd)?,
                right.acquire(tangents(views[1].fov), turns[1], ipd)?,
            ]),
            Layer::Views { views: views.to_vec(), local },
        ))
    }

    fn acquire_quad(&mut self, source: [u32; 2]) -> Result<(Work, Layer), XrError> {
        if self.quad.is_none() {
            let format = swapchain_format(&self.session)?;
            self.quad = Some(Eye::new(&self.session, format, size(source[0], source[1]))?);
        }
        let quad = self.quad.as_mut().unwrap();
        let height = QUAD_WIDE * source[1] as f32 / source[0].max(1) as f32;
        Ok((Work::Quad(quad.acquire([0.0; 4], AHEAD, 0.0)?), Layer::Quad { wide: QUAD_WIDE, height, panel: false }))
    }

    fn release(&mut self) -> Result<(), XrError> {
        if let Some([left, right]) = &mut self.eyes {
            left.release().and(right.release())?;
        }
        if let Some(quad) = &mut self.quad {
            quad.release()?;
        }
        self.interface.release()
    }

    /// The wait is on the host present worker, outside the queue lock. A returned
    /// pair must be finished once, even when recording or submission fails.
    pub fn start<L>(
        &mut self,
        content: Content,
        interface: Option<interface::Picture>,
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
        head::waited(state.predicted_display_time.as_nanos());
        if state.should_render {
            match self.prepare(&state, content).and_then(|made| self.with_interface(&state, made, interface)) {
                Ok(Some((work, layer, interface))) => return Ok(Some(Pair { work, interface, layer, state })),
                Ok(None) => {}
                Err(error) => {
                    let _queue = lock();
                    let _ = self.release();
                    let _ = frame::end_empty(&mut self.stream, &state, self.blend);
                    return Err(error);
                }
            }
        }
        let _queue = lock();
        // Only a frame that brought nothing may show the last picture again.
        let held = matches!(content, Content::Flat([width, _]) if width > 0) && self.misses <= HELD_PRESENTS && state.should_render;
        if let Some((views, local)) = self.last.take_if(|_| held) {
            self.counts.held += 1;
            return self.project(&state, views, local).map(|()| None);
        }
        frame::end_empty(&mut self.stream, &state, self.blend)?;
        self.counts.empty += 1;
        Ok(None)
    }

    /// The images to draw into for `content`; `None` for a frame without a new picture.
    fn prepare(&mut self, state: &xr::FrameState, content: Content) -> Result<Option<(Work, Layer)>, XrError> {
        let source = match content {
            Content::Nothing => return Ok(None),
            Content::Scene { .. } => None,
            Content::Flat(source) => Some(source),
        };
        let Some(fixed) = self.locate(state, &self.space)? else {
            self.counts.invalid += 1;
            return Ok(None);
        };
        head::set_eyes(fixed.map(|v| tangents(v.fov)));
        if let Content::Scene { fov_y, head } = content {
            self.misses = 0;
            return self.acquire(state, fixed, fov_y, head).map(Some);
        }
        self.counts.missing += 1;
        self.misses = self.misses.saturating_add(1);
        match source {
            Some(size) if size[0] > 0 && (self.last.is_none() || self.misses > HELD_PRESENTS) => {
                self.last = None;
                self.acquire_quad(size).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// The interface's image beside the frame's own, and the panel's place for this frame.
    #[allow(clippy::type_complexity)]
    fn with_interface(
        &mut self,
        state: &xr::FrameState,
        made: Option<(Work, Layer)>,
        picture: Option<interface::Picture>,
    ) -> Result<Option<(Work, Layer, Option<Target>)>, XrError> {
        let Some((work, layer)) = made else { return Ok(None) };
        let Some(picture) = picture else {
            self.interface.hide();
            return Ok(Some((work, layer, None)));
        };
        if let Some(views) = self.locate(state, &self.local)? {
            let [left, right] = views.map(|v| Pose::from(v.pose));
            let position = std::array::from_fn(|i| (left.position[i] + right.position[i]) * 0.5);
            self.interface.follow(Pose { orientation: left.orientation, position });
        }
        let target = self.interface.acquire(&self.session, &picture)?;
        let layer = match layer {
            // The flat picture is the interface's background: both hang in the same place.
            Layer::Quad { height, .. } if target.is_some() => {
                let wide = interface::metres(picture.wide_deg);
                Layer::Quad { wide, height: height * wide / QUAD_WIDE, panel: true }
            }
            layer => layer,
        };
        Ok(Some((work, layer, target)))
    }

    /// Ends the frame with the eyes' images as last released.
    fn project(&mut self, state: &xr::FrameState, views: Vec<xr::View>, local: bool) -> Result<(), XrError> {
        let [left, right] = self.eyes.as_ref().unwrap();
        let mut layers = self.interface.layers(&self.local, overlay::aimed());
        if let Some(over) = &self.over {
            layers.extend(over.layers(&self.local, &self.space));
            layers.extend(batteries(over, &self.interface, &self.local));
        }
        frame::end_projection(
            &mut self.stream,
            state,
            self.blend,
            if local { &self.local } else { &self.space },
            &views,
            &[&left.chain, &right.chain],
            &[left.extent, right.extent],
            &layers,
        )?;
        self.last = Some((views, local));
        Ok(())
    }

    /// Called under the host graphics queue lock after submission, before window present.
    pub fn finish(&mut self, pair: Pair, submitted: bool) -> Result<(), XrError> {
        let release = self.release();
        if !submitted || release.is_err() {
            frame::end_empty(&mut self.stream, &pair.state, self.blend)?;
            self.counts.empty += 1;
            return release;
        }
        match pair.layer {
            Layer::Views { views, local } => {
                self.project(&pair.state, views, local)?;
                self.counts.pairs += 1;
            }
            Layer::Quad { wide, height, panel } => {
                let quad = self.quad.as_ref().unwrap();
                let mut pose = xr::Posef::IDENTITY;
                pose.position.z = -QUAD_AWAY;
                let mut layers = self.interface.layers(&self.local, None);
                layers.extend(
                    self.over
                        .iter()
                        .flat_map(|over| batteries(over, &self.interface, &self.local)),
                );
                let (space, pose) = if panel {
                    (&self.local, self.interface.pose())
                } else {
                    (&self.space, pose)
                };
                frame::end_quad(
                    &mut self.stream,
                    &pair.state,
                    self.blend,
                    space,
                    &quad.chain,
                    quad.extent,
                    pose,
                    xr::Extent2Df {
                        width: wide,
                        height,
                    },
                    &layers,
                )?;
                self.counts.quads += 1;
            }
        }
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
            invalid = c.invalid, quads = c.quads, held = c.held,
            pairs = c.pairs, pairs_per_s = f64::from(c.pairs) / seconds,
            "vr.openxr: per second");
        let h = c.heads;
        if h.tagged + h.guessed + h.without > 0 {
            let posed = f64::from((h.tagged + h.guessed).max(1));
            tracing::info!(tagged = h.tagged, guessed = h.guessed, without = h.without, old_space = h.old_space,
                drawn_vfov_deg = h.fov_y.to_degrees(), pose_age_ms = h.age_ms / posed,
                late_ms = h.late_ms / posed, lead_ms = head::lead_ms(),
                late_turn_deg = h.turn_deg / posed, late_turn_max_deg = h.turn_max_deg,
                "vr.head: per second");
        }
        self.since = Instant::now();
    }
}

/// The controllers' batteries that are asked for, on the interface's panel.
fn batteries<'a>(
    over: &'a overlay::Overlay,
    panel: &interface::Interface,
    local: &'a xr::Space,
) -> Vec<xr::CompositionLayerQuad<'a, G>> {
    let Some(size) = panel.size() else {
        return Vec::new();
    };
    let xr::Posef {
        orientation: q,
        position: p,
    } = panel.pose();
    over.on_panel(local, ([q.x, q.y, q.z, q.w], [p.x, p.y, p.z]), size)
}

impl Drop for Display {
    fn drop(&mut self) {
        // Their spaces keep the session, which must go before the host's Vulkan device.
        input::stop();
        head::stop();
    }
}

/// The views a warped frame is submitted with. The warp turns the picture to the newest orientation, but its parallax
/// is still that of the place it was drawn from, so with a moving camera the eyes are put back there.
fn submitted(mut views: [xr::View; 2], rendered: &Rendered) -> [xr::View; 2] {
    if rendered.moved {
        let [left, right] = views.map(|v| Pose::from(v.pose).position);
        let back: [f32; 3] =
            std::array::from_fn(|i| rendered.head.position[i] - (left[i] + right[i]) * 0.5);
        for view in &mut views {
            view.pose.position.x += back[0];
            view.pose.position.y += back[1];
            view.pose.position.z += back[2];
        }
    }
    views
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cap_preserves_aspect_and_small_views() {
        assert_eq!(size(3036, 3036), [3036, 3036]);
        assert_eq!(size(1500, 1200), [1500, 1200]);
        assert_eq!(size(4800, 6000), [2457, 3072]);
        assert_eq!(size(3840, 2560), [3072, 2048]);
    }

    #[test]
    fn eyes_go_back_to_the_place_the_frame_was_drawn_from() {
        let view = |x: f32| {
            let mut pose = xr::Posef::IDENTITY;
            pose.position = xr::Vector3f { x, y: 1.7, z: 0.4 };
            xr::View { pose, fov: xr::Fovf::default() }
        };
        let head = Pose { orientation: AHEAD, position: [0.0, 1.6, 0.0] };
        let mut rendered =
            Rendered { head, drawn: AHEAD, moved: true, epoch: 0, target_ns: 0, sampled: Instant::now() };
        let at = |r: &Rendered| submitted([view(0.07), view(0.13)], r).map(|v| Pose::from(v.pose).position);
        assert!((ipd_mm(&[view(0.07), view(0.13)]) - 60.0).abs() < 1e-3);
        for (got, want) in at(&rendered).iter().zip([[-0.03, 1.6, 0.0], [0.03, 1.6, 0.0]]) {
            for i in 0..3 {
                assert!((got[i] - want[i]).abs() < 1e-6, "{got:?}");
            }
        }
        rendered.moved = false;
        assert_eq!(at(&rendered)[0], [0.07, 1.7, 0.4]);
    }
}
