//! One projection per host present: in LOCAL when the frame's own head pose is known
//! ([`crate::head`]), head-locked otherwise, or a flat quad when there is no 3D frame. The
//! host submits to the bound queue before returning the images and serializes runtime
//! queue use with its own submissions.

use std::sync::Arc;
use std::time::Instant;

use ash::vk;
use openxr as xr;
use vixr_core::stereo::orient::{angle_deg, dst_to_src};

use crate::head::{self, Pose, Rendered};
use crate::pacer::{self, Backdrop, Frames, Host, Pacer, QueueLock, Shown, Spaces};
use crate::{G, SessionStateMachine, XrError, frame, host::Binding, input, interface, leave, overlay, session, swapchain, views};

/// The longest side of any image drawn into: the headset's recommended 3036 fits, and a lower view as wide.
pub const MAX_SIDE: u32 = 3840;
/// The widest and the highest an eye's picture gets with `[vr] eye_density`.
pub const MAX_EYE: [u32; 2] = [4608, MAX_SIDE];
/// What a Steam Frame's panel holds straight ahead, pixels a degree.
const PANEL_DENSITY: f32 = 27.5;
/// `[vr] test_lens`: a Steam Frame's eyes (left, right, up, down; tangents) and the size it asks for, from its runs.
const TEST_LENS: ([[f32; 4]; 2], u32) = ([[-1.672, 1.208, 1.1767, -1.7258], [-1.208, 1.672, 1.1767, -1.7258]], 3036);
/// The flat picture without the interface over it, metres wide (62 degrees).
const QUAD_WIDE: f32 = 2.4;
/// Width in metres of the flat screen, `deg` degrees wide. 0 matches central source samples to the panel
/// (about 101 degrees for 3840 pixels). At the edges a plane has more samples per degree.
fn screen_width(pixels: u32, deg: f32) -> f32 {
    if deg > 0.0 {
        2.0 * interface::AWAY * (deg.clamp(40.0, 110.0).to_radians() / 2.0).tan()
    } else {
        interface::AWAY * (pixels as f32).to_radians() / PANEL_DENSITY
    }
}

/// Presents without a 3D frame that still show the last one, so that a lone miss is no flash of the quad.
const HELD_PRESENTS: u32 = 6;
const AHEAD: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

fn size(width: u32, height: u32) -> [u32; 2] {
    let divisor = width.max(height).max(MAX_SIDE);
    [width, height]
        .map(|n| ((u64::from(n) * u64::from(MAX_SIDE)) / u64::from(divisor)).max(1) as u32)
}

pub(crate) struct Eye {
    pub(crate) chain: Arc<xr::Swapchain<G>>,
    images: Vec<u64>,
    /// The one taken last.
    index: u32,
    /// What of the images is drawn and shown; `whole` at most.
    extent: xr::Extent2Di,
    whole: xr::Extent2Di,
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
            chain: Arc::new(chain),
            images,
            index: 0,
            extent,
            whole: extent,
            waited: false,
        })
    }

    pub(crate) fn size(&self) -> [u32; 2] {
        [self.extent.width as u32, self.extent.height as u32]
    }

    /// Draws and shows only a corner of the images from now on.
    fn show_part(&mut self, [width, height]: [u32; 2]) {
        self.extent = xr::Extent2Di { width: self.whole.width.min(width as i32), height: self.whole.height.min(height as i32) };
    }

    /// `tangents`, `turn` and `ipd_mm` as in [`Target`]. `queue` when another thread ends the frames.
    pub(crate) fn acquire(&mut self, tangents: [f32; 4], turn: [f32; 4], ipd_mm: f32, queue: Option<&QueueLock>) -> Result<Target, XrError> {
        // An eye's picture that waits for the other eye's (`[vr] reference`) is still ours, and is drawn again.
        if !self.waited {
            self.index = {
                let _queue = queue.map(|lock| lock());
                swapchain::acquire(&self.chain)?
            };
            swapchain::wait(&self.chain)?;
            self.waited = true;
        }
        Ok(Target {
            image: self.images[self.index as usize],
            size: [self.extent.width as u32, self.extent.height as u32],
            tangents,
            turn,
            ipd_mm,
            lens: false,
            own: false,
        })
    }

    /// Whoever shows the image releases it.
    pub(crate) fn give(&mut self) {
        self.waited = false;
    }

    pub(crate) fn release(&mut self) -> Result<(), XrError> {
        if std::mem::take(&mut self.waited) {
            swapchain::release(&self.chain)?;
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
    /// A scope's picture, cut round.
    pub lens: bool,
    /// The picture's camera stood at this very eye: there is nothing to move by depth.
    pub own: bool,
}

/// The lenses' outlines (XR_KHR_visibility_mask), empty without.
pub(crate) fn outlines(session: &xr::Session<G>) -> [Vec<[f32; 2]>; 2] {
    if session.instance().exts().khr_visibility_mask.is_none() {
        return Default::default();
    }
    for kind in [xr::VisibilityMaskTypeKHR::HIDDEN_TRIANGLE_MESH, xr::VisibilityMaskTypeKHR::VISIBLE_TRIANGLE_MESH, xr::VisibilityMaskTypeKHR::LINE_LOOP] {
        let mask = session.get_visibility_mask_khr(views::VIEW_TYPE, 0, kind).map(|m| (m.vertices.len(), m.indices.len()));
        tracing::info!(?kind, ?mask, "vr.openxr: a lens mesh of the runtime, points and corners");
    }
    let found = [0, 1].map(|eye| {
        session
            .get_visibility_mask_khr(views::VIEW_TYPE, eye, xr::VisibilityMaskTypeKHR::LINE_LOOP)
            .map(|mask| mask.indices.iter().filter_map(|&i| mask.vertices.get(i as usize)).map(|v| [v.x, v.y]).collect::<Vec<_>>())
            .unwrap_or_default()
    });
    for (eye, outline) in found.iter().enumerate() {
        let edge = |i: usize| outline.iter().fold([f32::MAX, f32::MIN], |[lo, hi], p| [lo.min(p[i]), hi.max(p[i])]);
        tracing::info!(eye, points = outline.len(), across = ?edge(0), up = ?edge(1), "vr.openxr: what the lens shows, tangents");
    }
    found
}

fn ipd_mm(views: &[xr::View; 2]) -> f32 {
    let [left, right] = views.map(|v| Pose::from(v.pose).position);
    let apart: [f32; 3] = std::array::from_fn(|i| right[i] - left[i]);
    apart.iter().map(|d| d * d).sum::<f32>().sqrt() * 1000.0
}

/// Which of [`Counts::steps`] a pair shown this long after the last one is.
pub(crate) fn step(after_ns: i64, refresh_ns: i64) -> usize {
    ((after_ns + refresh_ns / 2) / refresh_ns.max(1)).clamp(1, 4) as usize - 1
}

/// When a pair begun now can be seen, `state` being the pacer's newest frame, which is already ended: the next one takes
/// the pair, and the card may need until the one after that.
fn ahead(state: &xr::FrameState) -> xr::Time {
    xr::Time::from_nanos(state.predicted_display_time.as_nanos() + 2 * state.predicted_display_period.as_nanos())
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

/// A scope's last picture stays this long over the world.
const LENS_STAYS: std::time::Duration = std::time::Duration::from_millis(250);

/// What the title's present has for the headset.
#[derive(Clone, Copy, Debug)]
pub enum Content {
    /// The session is kept alive without a layer.
    Nothing,
    /// A 3D picture with its depth, drawn with this vertical field of view (radians) and, when the camera hook
    /// wrote its camera, head pose; the flag says that the frame's own tag named it.
    Scene { fov_y: f32, head: Option<(Rendered, bool)> },
    /// A picture of this size without depth. An empty size shows nothing for it. `lost` tells a 3D frame whose depth did
    /// not reach its present from a menu or a loading screen, where the title draws no 3D.
    Flat { size: [u32; 2], lost: bool },
    /// A scope's picture of this size: a lens over the last 3D picture, or flat when there is none.
    Lens { size: [u32; 2] },
    /// A confirmed scripted shot. No grace period for missing depth.
    Theatre { size: [u32; 2], stereo: bool },
}

/// What to draw for a frame, into images that are ours until [`Display::finish`].
#[derive(Clone, Copy, Debug)]
pub enum Work {
    Eyes([Target; 2]),
    /// `[vr] reference`: the left eye (0) or the right (1) alone.
    Eye(usize, Target),
    /// `[vr] reference`: nothing of the 3D picture; the last pair is shown again.
    Keep,
    Quad(Target),
    /// Scripted picture and its depth, with the original framing for each eye.
    StereoScreen([Target; 2]),
}

enum Layer {
    Views { views: Vec<xr::View>, local: bool },
    /// Metres; `panel`: where the interface hangs instead of fixed to the head.
    Quad { wide: f32, height: f32, panel: bool, stereo: bool },
    Lens,
    /// `[vr] reference`: one eye's picture, whole when it is the right eye's and the left one's is there.
    Eye { view: xr::View, right: bool },
    Keep,
}

/// Keeps pairs two refreshes apart while the title makes a little more than half the headset's rate. Without it every
/// few pairs one is shown for a single refresh, and what moves by hand jumps there.
#[derive(Default)]
struct Even {
    /// Refreshes a pair, smoothed.
    mean: f32,
    /// Milliseconds a pair, really, smoothed.
    gap_ms: f32,
}

impl Even {
    fn shown(&mut self, refreshes: usize) {
        self.mean += (refreshes as f32 - self.mean) / 16.0;
    }

    /// Whether a pair one refresh after the last should wait for the next. Not for a title that nearly keeps the full rate.
    /// `early` is [`Self::early`]'s.
    fn holds(&self, refreshes: usize, early: bool) -> bool {
        (refreshes == 1 || early) && self.mean > 1.5
    }

    /// A runtime that finds the title behind returns from its wait at once, and may still name a time two refreshes on: a
    /// title a little faster than two refreshes then runs free, 50 pairs a second on a 90 Hz display (seen on a simulated
    /// headset). The last pair shown once more takes the refresh that is missing, and the wait is a wait again. Only
    /// where the title keeps it up: a single early pair makes up for a late one. `gap`: since the pair before.
    fn early(&mut self, gap: std::time::Duration, refresh_ns: i64) -> bool {
        let gap = gap.as_secs_f32() * 1e3;
        self.gap_ms += (gap.min(100.0) - self.gap_ms) / 16.0;
        let two = refresh_ns as f32 * 2e-6;
        // The refresh is unknown until the runtime has named it.
        two < 100.0 && gap < two - 1.5 && self.gap_ms < two - 1.0
    }
}

#[derive(Default)]
struct Counts {
    /// `[vr] reference`: frames of the title at the left eye and the right, and those shown of them.
    turns: [[u32; 2]; 2],
    /// From the left eye's shown frame to the right's, the longest, milliseconds.
    apart_ms: f32,
    /// Refreshes at which the last pair was shown again to keep the pairs even.
    evened: u32,
    presents: u32,
    waits: u32,
    wait_us: u64,
    empty: u32,
    flat: u32,
    lost: u32,
    invalid: u32,
    pairs: u32,
    quads: u32,
    held: u32,
    period_ns: i64,
    /// Pairs by how many refreshes after the one before they are to be shown: 1, 2, 3, more.
    steps: [u32; 4],
    /// The same by the time that really passed between their ends, and the longest of it.
    gaps: [u32; 4],
    gap_most_ns: i64,
    /// From the wait's return to the pair's end.
    work_us: u64,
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
    /// Shown at another refresh than drawn for: a step in everything that moves by hand.
    off_time: u32,
    turn_deg: f64,
    turn_max_deg: f32,
    fov_y: f32,
}

pub struct Display {
    /// Swapchains for as many pairs as the card may be drawing at once, and the one in use.
    eyes: Vec<[Eye; 2]>,
    /// All of the headset's eyes, tangents, as they were when the images were made.
    whole: [[f32; 4]; 2],
    set: usize,
    quad: Option<Eye>,
    screen_right: Option<Eye>,
    // A previous size can still be in a submitted command buffer.
    old_screens: Vec<Eye>,
    /// The last projection sent, whose images the runtime still has.
    last: Option<(Vec<xr::View>, bool)>,
    /// When a scope's picture last went into the quad's images as a lens.
    lens: Option<Instant>,
    misses: u32,
    configs: [xr::ViewConfigurationView; 2],
    interface: interface::Interface,
    spaces: Arc<Spaces>,
    /// The frame loop while the title's presents run it; the pacer's thread has it otherwise.
    frames: Option<Frames>,
    pacer: Option<Pacer>,
    session: xr::Session<G>,
    blend: xr::EnvironmentBlendMode,
    since: Instant,
    counts: Counts,
    disabled: bool,
    idle_since: Option<Instant>,
    /// The display time of the last pair, and the shortest period the runtime has named: the refresh.
    shown_ns: i64,
    refresh_ns: i64,
    ended: Option<Instant>,
    /// `[vr] frame_trace`: where every frame's time went, in one line a second.
    pub trace: bool,
    /// `[vr] steady`: see [`Even`].
    pub steady: bool,
    even: Even,
    /// When the runtime let the last pair begin.
    paired: Instant,
    steps: Vec<Step>,
    came: Instant,
    /// Of the size the runtime asks for; read when the eyes' images are made.
    pub eye_scale: f32,
    /// `[vr] eye_density`: pixels a degree straight ahead; 0 is what the runtime asks for.
    pub eye_density: f32,
    /// `[vr] view_deg`: how much of the eyes' height is shown; 0 is all.
    pub view_deg: f32,
    /// `[vr] flat_deg`: see [`screen_width`].
    pub flat_deg: f32,
    /// `[vr] test_lens`: see [`TEST_LENS`].
    pub test_lens: bool,
    /// `[vr] reference`.
    pub reference: bool,
    /// The left eye's next picture, drawn and not shown until the right's is, and when its head was sampled.
    half: Option<(xr::View, Instant, u32)>,
    /// The frame's camera stood at the left eye.
    left_now: bool,
}

/// A frame for `frame_trace`, tenths of a millisecond: from the frame before to our start, in xrWaitFrame, up to the
/// images being ours, up to the submission, in xrEndFrame; the runtime's period, and how far its display time moved.
#[derive(Clone, Copy, Default)]
struct Step([i32; 7]);

impl std::fmt::Debug for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [others, wait, images, record, end, period, moved] = self.0;
        write!(f, "{others}+{wait}+{images}+{record}+{end}/{period}/{moved}")
    }
}

fn tenths(from: Instant, to: Instant) -> i32 {
    (to.duration_since(from).as_micros() / 100) as i32
}

pub struct Pair {
    pub work: Work,
    /// Where the title's interface goes, copied as it is.
    pub interface: Option<Target>,
    layer: Layer,
    state: xr::FrameState,
    begun: Instant,
    ready: Instant,
    step: Step,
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
        head::set_outlines(outlines(&session));
        // Only with the controllers: nothing else asks for a layer over the picture.
        let over = input::start(&session).then(|| {
            let host = overlay::Host { gipa: self.gipa, instance, physical, device, queue };
            // SAFETY: by contract; the host has not begun to use its queue.
            swapchain_format(&session).and_then(|format| unsafe { overlay::Overlay::new(&session, &host, format) })
        });
        let over = over.and_then(|made| made.inspect_err(|error| tracing::warn!(%error, "vr.overlay: none")).ok());
        tracing::info!(?queue, "vr.openxr: session created on host Vulkan device");
        leave::opened();
        Ok(Display {
            eyes: Vec::new(),
            whole: [[-1.0, 1.0, 1.0, -1.0]; 2],
            set: 0,
            quad: None,
            screen_right: None,
            old_screens: Vec::new(),
            last: None,
            lens: None,
            misses: 0,
            configs,
            interface: interface::Interface::new(),
            spaces: Arc::new(Spaces { head: space, room: local }),
            frames: Some(Frames { waiter, stream, machine: SessionStateMachine::new(), over, place: interface::Place::new() }),
            pacer: None,
            session,
            blend,
            since: Instant::now(),
            counts: Counts::default(),
            disabled: false,
            idle_since: None,
            shown_ns: 0,
            refresh_ns: i64::MAX,
            ended: None,
            trace: false,
            steady: false,
            even: Even::default(),
            paired: Instant::now(),
            steps: Vec::new(),
            came: Instant::now(),
            eye_scale: 1.0,
            eye_density: 0.0,
            view_deg: 0.0,
            flat_deg: 0.0,
            test_lens: false,
            reference: false,
            half: None,
            left_now: false,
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
            if let Some(pacer) = &self.pacer {
                pacer.stop();
            }
            self.disabled = true;
            leave::closed();
        }
    }

    /// Gives the frame loop to a thread of its own, which runs it at the headset's rate. For good, once asked.
    pub fn pace(&mut self, host: impl FnOnce() -> Host) -> Result<(), XrError> {
        if let Some(frames) = self.frames.take_if(|_| self.pacer.is_none() && !self.disabled) {
            self.pacer = Some(Pacer::start(frames, self.session.clone(), Arc::clone(&self.spaces), self.blend, host())?);
        }
        Ok(())
    }

    pub fn paced(&self) -> bool {
        self.pacer.is_some()
    }

    /// Both eyes at `state`'s display time, or `None` without valid poses.
    fn locate(&self, state: &xr::FrameState, space: &xr::Space) -> Result<Option<[xr::View; 2]>, XrError> {
        let (flags, views) = views::locate(&self.session, state.predicted_display_time, space)?;
        let valid = flags.contains(
            xr::ViewStateFlags::ORIENTATION_VALID | xr::ViewStateFlags::POSITION_VALID,
        );
        let views: Option<[xr::View; 2]> = views.try_into().ok().filter(|_| valid);
        let Some(mut views) = views else { return Ok(None) };
        let shown = self.trimmed(views.map(|v| tangents(v.fov)));
        for (view, eye) in views.iter_mut().zip(shown) {
            let [angle_left, angle_right, angle_up, angle_down] = eye.map(f32::atan);
            view.fov = xr::Fovf { angle_left, angle_right, angle_up, angle_down };
        }
        Ok(Some(views))
    }

    /// What is shown of the headset's eyes.
    fn trimmed(&self, eyes: [[f32; 4]; 2]) -> [[f32; 4]; 2] {
        let eyes = if self.test_lens { TEST_LENS.0 } else { eyes };
        vixr_core::stereo::camera::trimmed(eyes, head::aspect(), self.view_deg)
    }

    /// The eyes' pictures at `density` pixels a degree straight ahead; 0 is as fine as the runtime asks for.
    fn eye_sizes(&self, density: f32) -> [[u32; 2]; 2] {
        let scale = if self.eye_scale.is_finite() { self.eye_scale.clamp(0.5, 1.0) } else { 1.0 };
        let shown = self.trimmed(self.whole);
        [0, 1].map(|i| {
            let c = &self.configs[i];
            let (asked, most) = if self.test_lens {
                ([TEST_LENS.1; 2], MAX_EYE)
            } else {
                (size(c.recommended_image_rect_width, c.recommended_image_rect_height),
                    [MAX_EYE[0].min(c.max_image_rect_width), MAX_EYE[1].min(c.max_image_rect_height)])
            };
            let full = vixr_core::stereo::camera::trimmed_size(asked, self.whole[i], shown[i], MAX_SIDE.min(most[0]).min(most[1]));
            let full = vixr_core::stereo::camera::dense_size(full, shown[i], density, most);
            if scale < 1.0 { full.map(|n| (n as f32 * scale / 4.0).round() as u32 * 4) } else { full }
        })
    }

    fn acquire(
        &mut self,
        state: &xr::FrameState,
        fixed: [xr::View; 2],
        fov_y: f32,
        drawn: Option<(Rendered, bool)>,
    ) -> Result<(Work, Layer), XrError> {
        let sets = if self.pacer.is_some() { pacer::PENDING } else { 1 };
        while self.eyes.len() < sets {
            let format = swapchain_format(&self.session)?;
            let (_, whole) = views::locate(&self.session, state.predicted_display_time, &self.spaces.head)?;
            let whole: [xr::View; 2] = whole.try_into().map_err(|_| XrError::Unsupported("not two views"))?;
            self.whole = if self.test_lens { TEST_LENS.0 } else { whole.map(|v| tangents(v.fov)) };
            // Room for the menu to go up to the panel's density without a new start.
            let [left, right] = self.eye_sizes(self.eye_density.max(PANEL_DENSITY));
            let shown = self.eye_sizes(self.eye_density);
            tracing::info!(whole = ?self.whole, shown = ?self.trimmed(self.whole), ?left, ?right, ?shown, "vr.openxr: the eyes, tangents, and their pictures");
            self.eyes.push([
                Eye::new(&self.session, format, left)?,
                Eye::new(&self.session, format, right)?,
            ]);
        }
        if self.reference {
            return self.acquire_turn(state, fixed, fov_y, drawn);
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
            Some(_) => self.locate(state, &self.spaces.room)?,
            None => None,
        };
        let heads = &mut self.counts.heads;
        let (views, from, local) = match (drawn, world) {
            (Some((rendered, exact)), Some(world)) => {
                *(if exact { &mut heads.tagged } else { &mut heads.guessed }) += 1;
                heads.age_ms += rendered.sampled.elapsed().as_secs_f64() * 1e3;
                heads.late_ms += (display_ns - rendered.target_ns) as f64 / 1e6;
                heads.off_time += u32::from((display_ns - rendered.target_ns).abs() > 1_500_000);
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
        let queue = self.pacer.as_ref().map(|p| &p.host.queue);
        self.set = (self.set + 1) % self.eyes.len();
        let parts = self.eye_sizes(self.eye_density);
        let [left, right] = &mut self.eyes[self.set];
        left.show_part(parts[0]);
        right.show_part(parts[1]);
        Ok((
            Work::Eyes([
                left.acquire(tangents(views[0].fov), turns[0], ipd, queue)?,
                right.acquire(tangents(views[1].fov), turns[1], ipd, queue)?,
            ]),
            Layer::Views { views: views.to_vec(), local },
        ))
    }

    /// `[vr] reference`: the image of the one eye the title's camera stood at, submitted as it was drawn: the runtime
    /// alone turns it to the newest head. Frames that are not to be shown get none, nor those without their own tag.
    fn acquire_turn(&mut self, state: &xr::FrameState, fixed: [xr::View; 2], fov_y: f32, drawn: Option<(Rendered, bool)>) -> Result<(Work, Layer), XrError> {
        self.left_now = matches!(&drawn, Some((Rendered { turn: Some(head::Turn { right: false, .. }), .. }, true)));
        let heads = &mut self.counts.heads;
        heads.fov_y = fov_y;
        let Some((rendered, true)) = drawn else {
            heads.without += 1;
            return Ok((Work::Keep, Layer::Keep));
        };
        if !head::shown(&rendered, state.predicted_display_time.as_nanos()) {
            heads.old_space += 1;
            self.half = None;
            return Ok((Work::Keep, Layer::Keep));
        }
        heads.tagged += 1;
        heads.age_ms += rendered.sampled.elapsed().as_secs_f64() * 1e3;
        let Some(turn) = rendered.turn else { return Ok((Work::Keep, Layer::Keep)) };
        let i = usize::from(turn.right);
        self.counts.turns[i][0] += 1;
        if !turn.show || turn.right && self.half.as_ref().is_none_or(|(_, _, n)| turn.pair != *n) {
            return Ok((Work::Keep, Layer::Keep));
        }
        self.counts.turns[i][1] += 1;
        let part = self.eye_sizes(self.eye_density)[i];
        let view = as_drawn(&fixed, i, &rendered);
        let turned = dst_to_src(rendered.drawn, Pose::from(view.pose).orientation);
        let eye = &mut self.eyes[self.set][i];
        eye.show_part(part);
        let target = Target { own: true, ..eye.acquire(tangents(view.fov), turned, ipd_mm(&fixed), None)? };
        if let (true, Some((_, left, _))) = (turn.right, &self.half) {
            self.counts.apart_ms = self.counts.apart_ms.max(rendered.sampled.duration_since(*left).as_secs_f32() * 1e3);
        } else {
            self.half = Some((view, rendered.sampled, turn.pair));
        }
        Ok((Work::Eye(i, target), Layer::Eye { view, right: turn.right }))
    }

    fn acquire_quad(&mut self, source: [u32; 2], panel: bool, stereo: bool) -> Result<(Work, Layer), XrError> {
        let pixels = size(source[0], source[1]);
        let wide = if panel { screen_width(pixels[0], self.flat_deg) } else { QUAD_WIDE };
        let height = wide * source[1] as f32 / source[0].max(1) as f32;
        for slot in [&mut self.quad, &mut self.screen_right].into_iter().take(if stereo { 2 } else { 1 }) {
            if slot.as_ref().is_none_or(|eye| eye.whole.width < pixels[0] as i32 || eye.whole.height < pixels[1] as i32) {
                let format = swapchain_format(&self.session)?;
                // Grow both dimensions monotonically, even across aspect changes.
                let whole = slot.as_ref().map_or(pixels, |eye| [
                    pixels[0].max(eye.whole.width as u32), pixels[1].max(eye.whole.height as u32),
                ]);
                self.old_screens.extend(slot.replace(Eye::new(&self.session, format, whole)?));
            }
            slot.as_mut().unwrap().show_part(pixels);
        }
        let queue = self.pacer.as_ref().map(|p| &p.host.queue);
        let left = self.quad.as_mut().unwrap().acquire([0.0; 4], AHEAD, 0.0, queue)?;
        let work = if stereo {
            let right = self.screen_right.as_mut().unwrap().acquire([0.0; 4], AHEAD, 0.0, queue)?;
            Work::StereoScreen([left, right])
        } else {
            Work::Quad(left)
        };
        Ok((work, Layer::Quad { wide, height, panel, stereo }))
    }

    fn release(&mut self) -> Result<(), XrError> {
        if let Some([left, right]) = self.eyes.get_mut(self.set) {
            left.release().and(right.release())?;
        }
        if let Some(quad) = &mut self.quad {
            quad.release()?;
        }
        if let Some(right) = &mut self.screen_right {
            right.release()?;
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
        if leave::asked() {
            self.disabled = true;
            // The pacer's thread does it otherwise.
            if let Some(mut frames) = self.frames.take() {
                leave::run(&mut frames, &self.session, self.blend, &lock);
            }
            return Ok(None);
        }
        self.report();
        self.counts.presents += 1;
        if let Some(pacer) = &self.pacer {
            let state = pacer.state()?;
            self.ready(state.is_some())?;
            return match state {
                Some(state) => self.start_paced(state, content, interface),
                None => Ok(None),
            };
        }
        let frames = self.frames.as_mut().ok_or(XrError::Unsupported("no frame loop"))?;
        if frames.poll(&self.session, &lock)? {
            self.last = None;
        }
        let running = frames.machine.should_render();
        self.ready(running)?;
        if !running {
            return Ok(None);
        }
        let start = Instant::now();
        let mut state = frame::wait(&mut self.frames.as_mut().expect("asked for above").waiter)?;
        let since = state.predicted_display_time.as_nanos() - self.shown_ns;
        let early = self.even.early(self.paired.elapsed(), self.refresh_ns);
        if self.steady && !self.reference && state.should_render && matches!(content, Content::Scene { .. }) && self.even.holds(step(since, self.refresh_ns) + 1, early)
            && let Some((views, local)) = self.last.take()
        {
            let _queue = lock();
            frame::begin(&mut self.frames.as_mut().expect("asked for above").stream)?;
            self.project(&state, views, local, 0)?;
            drop(_queue);
            self.counts.evened += 1;
            state = frame::wait(&mut self.frames.as_mut().expect("asked for above").waiter)?;
        }
        self.paired = Instant::now();
        let frames = self.frames.as_mut().expect("asked for above");
        let mut step = Step([tenths(self.came, start), tenths(start, Instant::now()), 0, 0, 0,
            (state.predicted_display_period.as_nanos() / 100_000) as i32, 0]);
        self.counts.waits += 1;
        self.counts.wait_us += start.elapsed().as_micros() as u64;
        self.counts.period_ns = state.predicted_display_period.as_nanos();
        if self.counts.period_ns > 0 {
            self.refresh_ns = self.refresh_ns.min(self.counts.period_ns);
        }
        let begun = Instant::now();
        {
            let _queue = lock();
            frame::begin(&mut frames.stream)?;
        }
        head::waited(state.predicted_display_time.as_nanos(), state.predicted_display_period.as_nanos());
        if state.should_render {
            match self.prepare(&state, content).and_then(|made| self.with_interface(made, interface)) {
                Ok(Some((work, layer, interface))) => {
                    let ready = Instant::now();
                    step.0[2] = tenths(begun, ready);
                    return Ok(Some(Pair { work, interface, layer, state, begun, ready, step }));
                }
                Ok(None) => {}
                Err(error) => {
                    let _queue = lock();
                    let _ = self.release();
                    let _ = self.end_empty(&state);
                    return Err(error);
                }
            }
        }
        let _queue = lock();
        // Only a frame that brought nothing may show the last picture again.
        let held = matches!(content, Content::Flat { size: [width, _], .. } if width > 0) && self.misses <= HELD_PRESENTS && state.should_render;
        if let Some((views, local)) = self.last.take_if(|_| held) {
            self.counts.held += 1;
            return self.project(&state, views, local, 0).map(|()| None);
        }
        self.end_empty(&state)?;
        self.counts.empty += 1;
        Ok(None)
    }

    /// Fails when the session has not run for long.
    fn ready(&mut self, running: bool) -> Result<(), XrError> {
        if running {
            self.idle_since = None;
        } else if self.idle_since.get_or_insert_with(Instant::now).elapsed().as_secs() >= 15 {
            return Err(XrError::Unsupported("session did not become ready in 15 seconds"));
        }
        Ok(())
    }

    /// [`Self::start`] while the pacer runs the frames, whose newest is `state`: nothing here waits for the headset.
    fn start_paced(
        &mut self,
        state: xr::FrameState,
        content: Content,
        interface: Option<interface::Picture>,
    ) -> Result<Option<Pair>, XrError> {
        let begun = Instant::now();
        let period = state.predicted_display_period;
        self.counts.period_ns = period.as_nanos();
        if period.as_nanos() > 0 {
            self.refresh_ns = self.refresh_ns.min(period.as_nanos());
        }
        if !state.should_render {
            self.counts.empty += 1;
            return Ok(None);
        }
        let state = xr::FrameState { predicted_display_time: ahead(&state), ..state };
        let mut step = Step([tenths(self.came, begun), 0, 0, 0, 0, (period.as_nanos() / 100_000) as i32, 0]);
        let prepared = match (&self.pacer, content) {
            (Some(pacer), Content::Scene { .. }) => pacer.make_room(pacer::PENDING),
            (Some(pacer), Content::Flat { size: [width, _], .. } | Content::Theatre { size: [width, _], .. }) if width > 0 => pacer.make_room(1),
            _ => Ok(()),
        }
        .and_then(|()| self.prepare(&state, content))
        .and_then(|made| self.with_interface(made, interface));
        if let Ok(Some((work, layer, interface))) = prepared {
            let ready = Instant::now();
            step.0[2] = tenths(begun, ready);
            return Ok(Some(Pair { work, interface, layer, state, begun, ready, step }));
        }
        // What is shown stays, but not in place of a menu or a loading screen.
        let stays = matches!(content, Content::Flat { size: [width, _], .. } if width > 0) || self.misses <= HELD_PRESENTS;
        if matches!(content, Content::Nothing) || !stays {
            self.last = None;
            if let Some(pacer) = &self.pacer {
                pacer.clear();
            }
        }
        if let Err(error) = prepared {
            let _queue = self.pacer.as_ref().map(|p| (p.host.queue)());
            let _ = self.release();
            return Err(error);
        }
        self.counts.empty += 1;
        Ok(None)
    }

    fn end_empty(&mut self, state: &xr::FrameState) -> Result<(), XrError> {
        match &mut self.frames {
            Some(frames) => frame::end_empty(&mut frames.stream, state, self.blend),
            None => Ok(()),
        }
    }

    /// The images to draw into for `content`; `None` for a frame without a new picture.
    fn prepare(&mut self, state: &xr::FrameState, content: Content) -> Result<Option<(Work, Layer)>, XrError> {
        let source = match content {
            Content::Nothing => return Ok(None),
            Content::Scene { .. } => None,
            Content::Flat { size, .. } | Content::Theatre { size, .. } | Content::Lens { size } => Some(size),
        };
        let Some(fixed) = self.locate(state, &self.spaces.head)? else {
            self.counts.invalid += 1;
            return Ok(None);
        };
        head::set_eyes(fixed.map(|v| tangents(v.fov)));
        head::set_ipd(ipd_mm(&fixed));
        if let Content::Scene { fov_y, head } = content {
            self.misses = 0;
            return self.acquire(state, fixed, fov_y, head).map(Some);
        }
        if let (Content::Lens { size }, true, None) = (content, self.last.is_some(), &self.pacer) {
            self.misses = 0;
            let (work, _) = self.acquire_quad(size, false, false)?;
            let work = match work {
                Work::Quad(target) => Work::Quad(Target { lens: true, ..target }),
                eyes => eyes,
            };
            return Ok(Some((work, Layer::Lens)));
        }
        self.lens = None;
        let lost = matches!(content, Content::Flat { lost: true, .. });
        *(if lost { &mut self.counts.lost } else { &mut self.counts.flat }) += 1;
        self.misses = self.misses.saturating_add(1);
        match source {
            Some(size) if size[0] > 0 && (self.last.is_none() || matches!(content, Content::Theatre { .. } | Content::Lens { .. }) || self.misses > HELD_PRESENTS) => {
                self.last = None;
                let panel = !matches!(content, Content::Lens { .. });
                let stereo = matches!(content, Content::Theatre { stereo: true, .. });
                self.acquire_quad(size, panel, stereo).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// The interface's image beside the frame's own, of the same set of swapchains.
    #[allow(clippy::type_complexity)]
    fn with_interface(
        &mut self,
        made: Option<(Work, Layer)>,
        picture: Option<interface::Picture>,
    ) -> Result<Option<(Work, Layer, Option<Target>)>, XrError> {
        let Some((work, layer)) = made else { return Ok(None) };
        // One panel for both eyes: marks tied to the world would jump with the camera, so it is the left eye's all the time.
        if matches!(layer, Layer::Keep | Layer::Eye { .. }) && !self.left_now {
            return Ok(Some((work, layer, None)));
        }
        let Some(mut picture) = picture else {
            self.interface.hide();
            return Ok(Some((work, layer, None)));
        };
        if let Layer::Quad { panel: true, wide, .. } = &layer {
            if picture.sampled {
                // Already composited into the flat picture.
                self.interface.hide();
                return Ok(Some((work, layer, None)));
            }
            // A transfer-only title UI must still be copied as a separate layer.
            picture.wide_deg = 2.0 * (wide / (2.0 * interface::AWAY)).atan().to_degrees();
        }
        let queue = self.pacer.as_ref().map(|p| &p.host.queue);
        let target = self.interface.acquire(&self.session, &picture, self.set, queue)?;
        let layer = match layer {
            // The flat picture is the interface's background: both hang in the same place.
            Layer::Quad { height, panel: false, .. } if target.is_some() => {
                let wide = interface::metres(picture.wide_deg);
                Layer::Quad { wide, height: height * wide / QUAD_WIDE, panel: true, stereo: false }
            }
            layer => layer,
        };
        Ok(Some((work, layer, target)))
    }

    /// Ends the frame with the eyes' images as last released.
    fn project(&mut self, state: &xr::FrameState, views: Vec<xr::View>, local: bool, point: u64) -> Result<(), XrError> {
        let eyes = &self.eyes[self.set];
        let backdrop = Backdrop::Views {
            views: views.clone(),
            local,
            chains: [0, 1].map(|i| Arc::clone(&eyes[i].chain)),
            extents: [0, 1].map(|i| eyes[i].extent),
        };
        let lens = self.quad.as_ref().filter(|_| self.lens.is_some_and(|at| at.elapsed() < LENS_STAYS));
        let lens = lens.map(|quad| (Arc::clone(&quad.chain), quad.extent));
        self.show(state, Shown { backdrop, panel: self.interface.panel(), lens }, point)?;
        self.last = Some((views, local));
        Ok(())
    }

    /// Ends the frame with a picture, or has the pacer show it once the card has reached `point`.
    fn show(&mut self, state: &xr::FrameState, shown: Shown, point: u64) -> Result<(), XrError> {
        if let Some(pacer) = &self.pacer {
            pacer.show(shown, point);
        } else if let Some(frames) = &mut self.frames {
            frames.show(&self.session, state, self.blend, &self.spaces, &shown)?;
        }
        Ok(())
    }

    /// Called after submission, before window present, and under the lock of the session's queue unless [`Self::paced`].
    /// `point` is where the submission ends on the clock of [`Host::reached`].
    pub fn finish(&mut self, mut pair: Pair, submitted: bool, point: u64) -> Result<(), XrError> {
        let ending = Instant::now();
        if submitted && matches!(pair.layer, Layer::Keep | Layer::Eye { right: false, .. }) {
            // The left eye's image stays ours: released, the next frame would show it beside the old right one.
            self.interface.release()?;
            match self.last.take() {
                Some((views, local)) => self.project(&pair.state, views, local, point)?,
                None => self.end_empty(&pair.state)?,
            }
            return Ok(());
        }
        let release = if self.pacer.is_some() && submitted {
            // The pacer releases them, when the card has drawn them.
            self.eyes.iter_mut().flatten().chain(&mut self.quad).chain(&mut self.screen_right).for_each(Eye::give);
            self.interface.give();
            Ok(())
        } else {
            let _queue = self.pacer.as_ref().map(|p| (p.host.queue)());
            self.release()
        };
        if !submitted || release.is_err() {
            if let Some(pacer) = &self.pacer {
                // The images went back without a new picture in them.
                pacer.clear();
            }
            self.last = None;
            self.half = None;
            self.end_empty(&pair.state)?;
            self.counts.empty += 1;
            return release;
        }
        let half = self.half.take();
        // A whole pair of the reference mode is one like any other.
        let layer = match (pair.layer, half) {
            (Layer::Eye { view, right: true }, Some((left, _, _))) => Layer::Views { views: vec![left, view], local: true },
            (layer, _) => layer,
        };
        match layer {
            Layer::Eye { .. } | Layer::Keep => self.end_empty(&pair.state)?,
            Layer::Views { views, local } => {
                self.project(&pair.state, views, local, point)?;
                self.counts.pairs += 1;
                self.counts.work_us += pair.begun.elapsed().as_micros() as u64;
                let shown = pair.state.predicted_display_time.as_nanos();
                if self.shown_ns > 0 {
                    let at = step(shown - self.shown_ns, self.refresh_ns);
                    self.counts.steps[at] += 1;
                    self.even.shown(at + 1);
                }
                let now = Instant::now();
                if self.trace {
                    pair.step.0[3] = tenths(pair.ready, ending);
                    pair.step.0[4] = tenths(ending, now);
                    pair.step.0[6] = ((shown - self.shown_ns) / 100_000) as i32;
                    self.steps.push(pair.step);
                    self.came = now;
                }
                self.shown_ns = shown;
                if let Some(before) = self.ended.replace(now) {
                    let gap = now.duration_since(before).as_nanos() as i64;
                    self.counts.gaps[step(gap, self.refresh_ns)] += 1;
                    self.counts.gap_most_ns = self.counts.gap_most_ns.max(gap);
                }
            }
            Layer::Lens => {
                self.lens = Some(Instant::now());
                self.counts.quads += 1;
                match self.last.take() {
                    Some((views, local)) => self.project(&pair.state, views, local, point)?,
                    None => self.end_empty(&pair.state)?,
                }
            }
            Layer::Quad { wide, height, panel, stereo } => {
                let quad = self.quad.as_ref().unwrap();
                let backdrop = Backdrop::Quad {
                    chain: Arc::clone(&quad.chain),
                    right: stereo.then(|| Arc::clone(&self.screen_right.as_ref().unwrap().chain)),
                    extent: quad.extent,
                    size: xr::Extent2Df { width: wide, height },
                    on_panel: panel,
                };
                self.show(&pair.state, Shown { backdrop, panel: self.interface.panel(), lens: None }, point)?;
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
        let state = match (&self.frames, &self.pacer) {
            (Some(frames), _) => frames.machine.state(),
            (None, Some(pacer)) => pacer.session(),
            (None, None) => session::SessionState::Unknown,
        };
        tracing::info!(?state, presents = c.presents, waits = c.waits,
            wait_ms = c.wait_us as f64 / 1000.0 / f64::from(c.waits.max(1)),
            period_ms = c.period_ns as f64 / 1e6, empty = c.empty, flat = c.flat, lost = c.lost,
            invalid = c.invalid, quads = c.quads, held = c.held,
            pairs = c.pairs, pairs_per_s = f64::from(c.pairs) / seconds, refreshes = ?c.steps, evened = c.evened,
            gaps = ?c.gaps, gap_most_ms = c.gap_most_ns as f64 / 1e6,
            work_ms = c.work_us as f64 / 1000.0 / f64::from(c.pairs.max(1)),
            "vr.openxr: per second");
        if let Some(pacer) = &self.pacer {
            let e = pacer.ends();
            let mean = |us: u64| us as f64 / 1e3 / f64::from(e.frames.max(1));
            tracing::info!(frames_per_s = f64::from(e.frames) / seconds, empty = e.empty, wait_ms = mean(e.wait_us),
                queue_ms = mean(e.queue_us), slept_ms = mean(e.slept_us), begin_ms = mean(e.begin_us), end_ms = mean(e.end_us), end_most_ms = e.end_most_us as f64 / 1e3,
                gap_most_ms = e.gap_most_us as f64 / 1e3, shown_per_s = f64::from(e.pairs) / seconds, passed = e.passed,
                shown_gaps = ?e.pair_gaps, shown_gap_most_ms = e.pair_gap_most_us as f64 / 1e3, "vr.pacer: per second");
        }
        if !self.steps.is_empty() {
            tracing::info!(frames = ?std::mem::take(&mut self.steps),
                "vr.trace: others+wait+images+record+end/period/moved, 0.1 ms");
        }
        if self.reference && c.turns != [[0; 2]; 2] {
            let [w, h] = head::source().unwrap_or([0; 2]);
            let degree = |high: f32, up_down: f32| (high / up_down).to_radians();
            let (outer, eye) = (2.0 * (c.heads.fov_y * 0.5).tan(), self.eyes.first().map_or([0; 2], |e| e[0].size()));
            let shown = self.trimmed(self.whole)[0];
            tracing::info!(left = ?c.turns[0], right = ?c.turns[1], pairs_per_s = f64::from(c.pairs) / seconds, eyes_apart_ms = c.apart_ms,
                output = ?[w, h], upscaled_px_per_deg = degree(h as f32, outer), eye_px_per_deg = degree(eye[1] as f32, shown[2] - shown[3]),
                eye_image = ?eye, ipd_mm = ?head::ipd_mm(), "vr.reference: per second");
        }
        let h = c.heads;
        if h.tagged + h.guessed + h.without > 0 {
            let posed = f64::from((h.tagged + h.guessed).max(1));
            tracing::info!(tagged = h.tagged, guessed = h.guessed, without = h.without, old_space = h.old_space,
                drawn_vfov_deg = h.fov_y.to_degrees(), pose_age_ms = h.age_ms / posed,
                late_ms = h.late_ms / posed, off_time = h.off_time, lead_ms = head::lead_ms(),
                late_turn_deg = h.turn_deg / posed, late_turn_max_deg = h.turn_max_deg,
                "vr.head: per second");
        }
        self.since = Instant::now();
    }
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

/// `[vr] reference`: eye `i` where the title's camera stood for it: `fixed` are the eyes from the head.
fn as_drawn(fixed: &[xr::View; 2], i: usize, rendered: &Rendered) -> xr::View {
    use vixr_core::stereo::orient::{qmul, qrot};
    let at = fixed.map(|v| Pose::from(v.pose).position);
    let head = rendered.head;
    // From the middle between the eyes, which is where the title's camera has the head.
    let aside = qrot(head.orientation, std::array::from_fn(|n| at[i][n] - (at[0][n] + at[1][n]) * 0.5));
    let [x, y, z, w] = qmul(head.orientation, Pose::from(fixed[i].pose).orientation);
    let [px, py, pz] = std::array::from_fn(|n| head.position[n] + aside[n]);
    xr::View {
        pose: xr::Posef { orientation: xr::Quaternionf { x, y, z, w }, position: xr::Vector3f { x: px, y: py, z: pz } },
        fov: fixed[i].fov,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cap_preserves_aspect_and_small_views() {
        assert_eq!(size(3036, 3036), [3036, 3036]);
        assert_eq!(size(1500, 1200), [1500, 1200]);
        assert_eq!(size(4800, 6000), [3072, 3840]);
        assert_eq!(size(3840, 2560), [3840, 2560]);
        assert_eq!(size(7680, 5120), [3840, 2560]);
    }

    #[test]
    fn pairs_are_sorted_by_the_refreshes_between_them() {
        let ms = |n: f64| (n * 1e6) as i64;
        for (after, want) in [(11.0, 0), (22.3, 1), (30.0, 2), (44.4, 3), (900.0, 3), (0.0, 0)] {
            assert_eq!(step(ms(after), ms(11.111)), want, "{after}");
        }
    }

    #[test]
    fn pairs_are_held_even_only_at_about_half_rate() {
        let mut even = Even::default();
        (0..60).for_each(|n| even.shown(if n % 6 == 0 { 1 } else { 2 }));
        assert!(even.holds(1, false) && !even.holds(2, false) && even.holds(2, true));
        let refresh = 11_111_111;
        let mut of = |us: &[u64]| (0..96).map(|n| even.early(std::time::Duration::from_micros(us[n % us.len()]), refresh)).skip(64).filter(|&e| e).count();
        assert_eq!(of(&[19_700]), 32, "a title that runs free");
        assert_eq!(of(&[22_200]), 0);
        assert_eq!(of(&[19_000, 28_000]), 0, "one behind, now and then early");
        assert!(!even.early(std::time::Duration::ZERO, i64::MAX));
        (0..60).for_each(|_| even.shown(1));
        assert!(!even.holds(1, false) && !even.holds(2, true));
    }

    #[test]
    fn flat_pixel_pitch_matches_the_panel_at_the_centre() {
        for width in [1920, 3072, 3840] {
            let degrees = (screen_width(width, 0.0) / (interface::AWAY * width as f32)).atan().to_degrees();
            assert!((1.0 / degrees - PANEL_DENSITY).abs() < 0.001);
            let set = 2.0 * (screen_width(width, 72.0) / (2.0 * interface::AWAY)).atan().to_degrees();
            assert!((set - 72.0).abs() < 0.001);
        }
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
            Rendered { theatre: false, head, drawn: AHEAD, moved: true, epoch: 0, target_ns: 0, wanted_ns: 0, sampled: Instant::now(), camera: None, aside_m: 0.0, turn: None };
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
