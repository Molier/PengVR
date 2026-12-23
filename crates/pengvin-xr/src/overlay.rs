//! Small layers of our own over the title's picture: the dot where the title aims, and the dark edge while turning.
//!
//! The dot lies on the title's real line of aim, not on the hand's: what it shows is where a shot goes. As a layer in
//! LOCAL it stays put in the world between the title's frames, and the depth warp does not touch it. All pictures are
//! cells of one image, filled once when the session starts.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use ash::vk::{self, Handle};
use openxr as xr;
use vixr_core::motion::steer;
use vixr_core::stereo::orient::{qconj, qmul, qrot};

use crate::{G, XrError, head, swapchain};

const CELL: u32 = 256;
/// The dot, then three dark edges, the widest hole first.
const HOLES: [f32; 3] = [0.62, 0.48, 0.34];
/// Then an empty battery, and what fills it.
const BATTERY: usize = 1 + HOLES.len();
const CHARGE: usize = BATTERY + 1;
/// Then black, from nearly clear on the left to whole on the right, in steps.
const BLACK: usize = CHARGE + 1;
const STEPS: u32 = 16;
/// Then the red dot of a sight's glass.
const RED: usize = BLACK + 1;
const CELLS: u32 = RED as u32 + 1;
/// A battery on the panel: metres wide, how high by its width, and the share of its width and height the charge fills.
const BATTERY_WIDE: f32 = 0.10;
const BATTERY_HIGH: f32 = 0.45;
const CHARGE_IN: [f32; 2] = [0.76, 0.56];
/// The dot's cell is this wide seen from the eye, radians.
const DOT_WIDE: f32 = 0.009;
/// The red dot's, whose light is 0.15 degrees wide in it: real ones have 2 to 6 minutes, and the panel 25 pixels a degree.
const RED_WIDE: f32 = 0.0065;
/// The edge's layer: metres ahead, and wide enough for every headset's view.
const EDGE_AWAY: f32 = 1.0;
const EDGE_WIDE: f32 = 5.0;
/// An aim older than this is a paused title's.
const STALE: Duration = Duration::from_millis(250);

/// What shows where the title aims: one thing, or the sights alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Our dot; the title's crosshair is left out.
    Dot,
    /// The crosshair the title draws in the middle of its interface.
    Title,
    /// Neither: the gun's own sights are at an eye. A scope's picture has the dot all the same.
    Sights,
}

#[derive(Clone, Copy, Debug)]
struct Dot {
    /// Yaw and pitch from the recentred origin's heading.
    look: [f32; 2],
    eye: [f32; 3],
    away: f32,
    mark: Mark,
    at: Instant,
}

struct Marks {
    dot: Option<Dot>,
    edge: f32,
    batteries: [Option<f32>; 2],
    /// When the view went black, and how long it takes to come back.
    black: Option<(Instant, Duration)>,
}

static MARKS: Mutex<Marks> = Mutex::new(Marks {
    dot: None,
    edge: 0.0,
    batteries: [None; 2],
    black: None,
});

/// The dot's size, 1 whole, as f32 bits.
static DOT_SIZE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3F80_0000);

/// How large the dot is from now on, of its whole size; a scope's own keeps that.
pub fn dot_size(share: f32) {
    DOT_SIZE.store(share.clamp(0.0, 1.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// Which eyes are behind the glass of a red-dot sight, left 1 and right 2.
static GLASS: AtomicU32 = AtomicU32::new(0);

/// The eyes (left, right) that see the red dot of the gun's sight from now on, where the title aims.
pub fn glass([left, right]: [bool; 2]) {
    GLASS.store(u32::from(left) | u32::from(right) << 1, Ordering::Relaxed);
}

fn marks() -> std::sync::MutexGuard<'static, Marks> {
    MARKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The title aims at what is `away` metres from `eye` along `look` (yaw, pitch; left and up positive), from the
/// recentred origin. The interface's middle, with the title's crosshair, goes there too when that is the mark.
pub fn aim(look: [f32; 2], eye: [f32; 3], away: f32, mark: Mark) {
    marks().dot = Some(Dot { look, eye, away, mark, at: Instant::now() });
}

/// How far from the eye what is aimed at is, metres, by the picture's own depth.
static REACH: Mutex<Option<(f32, Instant)>> = Mutex::new(None);
/// Nearer things are the gun and the hands; beyond the last both eyes see the same.
const REACHES: [f32; 2] = [0.9, 60.0];

/// The distance found for a frame; it comes over some frames, or an edge under the aim makes the mark jump.
pub fn found(metres: f32) {
    if !metres.is_finite() || metres < REACHES[0] {
        return;
    }
    let mut reach = REACH.lock().unwrap_or_else(|e| e.into_inner());
    let new = metres.min(REACHES[1]);
    let last = reach.filter(|(_, at)| at.elapsed() < STALE).map_or(new, |(last, _)| last);
    *reach = Some((last * (new / last).powf(0.35), Instant::now()));
}

/// How far away the mark belongs.
pub fn reach() -> Option<f32> {
    let reach = *REACH.lock().unwrap_or_else(|e| e.into_inner());
    reach.filter(|(_, at)| at.elapsed() < 2 * STALE).map(|(metres, _)| metres)
}

/// Where in a frame's picture the aim is, `0..1` from its upper left corner, and how much longer the way there is than
/// its depth. `None` outside the picture.
pub fn aim_in(rendered: &head::Rendered, fov_y: f32, aspect: f32) -> Option<([f32; 2], f32)> {
    let dot = marks().dot.filter(|dot| dot.at.elapsed() < STALE)?;
    let (_, at) = dot_pose(&dot, &head::center()?);
    let off = std::array::from_fn(|i| at[i] - rendered.head.position[i]);
    in_picture(qrot(qconj(rendered.drawn), off), fov_y, aspect)
}

fn in_picture([x, y, z]: [f32; 3], fov_y: f32, aspect: f32) -> Option<([f32; 2], f32)> {
    let half = (fov_y * 0.5).tan();
    let at = [0.5 - x / z / (2.0 * half * aspect), 0.5 + y / z / (2.0 * half)];
    (z < -1e-3 && at.iter().all(|v| (0.0..1.0).contains(v))).then(|| (at, (x * x + y * y + z * z).sqrt() / -z))
}

/// The title does not aim apart from the head.
pub fn no_aim() {
    marks().dot = None;
}

/// Where the aim is in LOCAL, turned to the eye, and how far away; and whether the title's crosshair goes there.
pub(crate) fn aimed() -> Option<(([f32; 4], [f32; 3]), f32, bool)> {
    let dot = marks().dot.filter(|dot| dot.at.elapsed() < STALE)?;
    Some((dot_pose(&dot, &head::center()?), dot.away, dot.mark == Mark::Title))
}

/// A scope's lens hangs on the line of aim, this many metres from the eye and [`LENS_DEG`] across. Nearer than what is
/// looked at, the eyes cross for it: a real scope's image is far away.
static LENS_AWAY: AtomicU32 = AtomicU32::new(6.0f32.to_bits());

pub fn set_lens_away(metres: f32) {
    LENS_AWAY.store(metres.clamp(0.3, 60.0).to_bits(), Ordering::Relaxed);
}
pub(crate) fn lens_away() -> f32 {
    f32::from_bits(LENS_AWAY.load(Ordering::Relaxed))
}
const LENS_DEG: f32 = 40.0;

/// Where a scope's lens hangs in LOCAL, turned to the eye; ahead of the head while nothing says where the title aims.
pub(crate) fn lens_pose() -> Option<([f32; 4], [f32; 3])> {
    let center = head::center()?;
    let dot = marks().dot.filter(|dot| dot.at.elapsed() < STALE);
    Some(dot_pose(&Dot { away: lens_away(), ..dot? }, &center))
}

/// The middle of a scope's picture, as wide as it is high: the shader has cut it round.
pub(crate) fn lens<'a>(
    chain: &'a xr::Swapchain<G>,
    extent: xr::Extent2Di,
    space: &'a xr::Space,
    ([x, y, z, w], position): ([f32; 4], [f32; 3]),
) -> xr::CompositionLayerQuad<'a, G> {
    let side = extent.height.min(extent.width);
    let image = xr::SwapchainSubImage::new().swapchain(chain).image_array_index(0).image_rect(xr::Rect2Di {
        offset: xr::Offset2Di { x: (extent.width - side) / 2, y: (extent.height - side) / 2 },
        extent: xr::Extent2Di { width: side, height: side },
    });
    let across = 2.0 * lens_away() * (LENS_DEG * 0.5).to_radians().tan();
    xr::CompositionLayerQuad::new()
        .layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA)
        .space(space)
        .eye_visibility(xr::EyeVisibility::BOTH)
        .sub_image(image)
        .pose(xr::Posef {
            orientation: xr::Quaternionf { x, y, z, w },
            position: xr::Vector3f { x: position[0], y: position[1], z: position[2] },
        })
        .size(xr::Extent2Df { width: across, height: across })
}

/// How far the edge of the view is darkened, `0..=1`.
pub fn dark_edge(amount: f32) {
    marks().edge = amount;
}

/// The view is black now and comes back over `back`.
pub fn from_black(back: Duration) {
    marks().black = Some((Instant::now(), back));
}

/// A change to a flat screen ends any fade over the old scene.
pub fn clear_black() {
    marks().black = None;
}

/// Which step of [`BLACK`] covers the view this long after it went black; `None` when it is back.
fn black_step(since: Duration, back: Duration) -> Option<u32> {
    let left = 1.0 - since.as_secs_f32() / back.as_secs_f32().max(1e-3);
    // Slow at the end, where a step is seen most.
    let step = (left.max(0.0).powf(1.5) * STEPS as f32).ceil() as u32;
    step.min(STEPS).checked_sub(1)
}

/// The controllers' batteries (left, right), `0..=1`, below the panel on their sides; `None` shows none.
pub fn batteries(levels: [Option<f32>; 2]) {
    marks().batteries = levels;
}

/// A cell's texel: linear light times cover, and cover.
fn texel(cell: usize, x: f32, y: f32) -> (f32, f32) {
    let r = x.hypot(y);
    let inside = |edge: f32, soft: f32| ((edge - r) / soft + 0.5).clamp(0.0, 1.0);
    if cell == 0 {
        // A light point in a dark ring: seen on snow and at night.
        let (light, all) = (inside(0.42, 0.10), inside(0.72, 0.14) * 0.75);
        return (light, light.max(all));
    }
    if cell == BATTERY {
        // A light frame on a dark ground, and a knob on its right.
        let body = x.abs() < 0.92 && y.abs() < 0.92 && x < 0.86;
        let frame = body && (x > 0.80 || x < -0.86 || y.abs() > 0.74);
        let knob = x >= 0.86 && y.abs() < 0.36;
        return if frame || knob {
            (0.8, 1.0)
        } else {
            (0.0, if body { 0.6 } else { 0.0 })
        };
    }
    if cell == RED {
        let light = inside(0.40, 0.10);
        return (light, light);
    }
    if cell == CHARGE {
        return (0.8, 1.0);
    }
    if cell == BLACK {
        let step = ((x + 1.0) * 0.5 * STEPS as f32).floor();
        return (0.0, (step + 1.0) / STEPS as f32);
    }
    (0.0, 1.0 - inside(HOLES[cell - 1], 0.16))
}

/// `blue_first`: the order of the channels.
fn picture(blue_first: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity((CELL * CELL * CELLS * 4) as usize);
    let at = |i: u32| (i as f32 + 0.5) / CELL as f32 * 2.0 - 1.0;
    for y in 0..CELL {
        for x in 0..CELL * CELLS {
            let (light, cover) = texel((x / CELL) as usize, at(x % CELL), at(y));
            // sRGB.
            let grey = (light.powf(1.0 / 2.2) * 255.0).round() as u8;
            let other = if (x / CELL) as usize == RED { grey / 6 } else { grey };
            let [first, last] = if blue_first { [other, grey] } else { [grey, other] };
            out.extend([first, other, last, (cover * 255.0).round() as u8]);
        }
    }
    out
}

pub(crate) struct Overlay {
    chain: xr::Swapchain<G>,
}

/// The host's Vulkan, for the one upload.
pub(crate) struct Host {
    pub gipa: vk::PFN_vkGetInstanceProcAddr,
    pub instance: usize,
    pub physical: usize,
    pub device: usize,
    pub queue: (u32, u32),
}

impl Overlay {
    /// # Safety
    /// `host`'s handles are live and nothing else uses its queue meanwhile.
    pub unsafe fn new(session: &xr::Session<G>, host: &Host, format: u32) -> Result<Self, XrError> {
        let (width, height) = (CELL * CELLS, CELL);
        let blue_first = matches!(vk::Format::from_raw(format as i32), vk::Format::B8G8R8A8_SRGB | vk::Format::B8G8R8A8_UNORM);
        let usage = xr::SwapchainUsageFlags::TRANSFER_DST | xr::SwapchainUsageFlags::COLOR_ATTACHMENT
            | xr::SwapchainUsageFlags::SAMPLED;
        let mut chain = swapchain::create_single_eye(session, format, width, height, usage)?;
        let images = chain.enumerate_images().map_err(|r| XrError::from_call("xrEnumerateSwapchainImages", r))?;
        let index = chain.acquire_image().map_err(|r| XrError::from_call("xrAcquireSwapchainImage", r))?;
        chain.wait_image(xr::Duration::INFINITE).map_err(|r| XrError::from_call("xrWaitSwapchainImage", r))?;
        // SAFETY: by contract; the image is ours between the wait and the release.
        let filled = unsafe { fill(host, vk::Image::from_raw(images[index as usize]), width, height, &picture(blue_first)) };
        chain.release_image().map_err(|r| XrError::from_call("xrReleaseSwapchainImage", r))?;
        filled.map_err(|r| XrError::VulkanSide { call: "overlay upload", vk_result: r.as_raw() })?;
        Ok(Self { chain })
    }

    fn quad<'a>(
        &'a self,
        cell: usize,
        space: &'a xr::Space,
        (orientation, position): ([f32; 4], [f32; 3]),
        [width, height]: [f32; 2],
    ) -> xr::CompositionLayerQuad<'a, G> {
        let side = CELL as i32;
        self.part([cell as i32 * side, 0, side, side], space, (orientation, position), [width, height])
    }

    /// `rect` of the image: x, y, width, height.
    fn part<'a>(
        &'a self,
        [left, top, wide, high]: [i32; 4],
        space: &'a xr::Space,
        (orientation, position): ([f32; 4], [f32; 3]),
        [width, height]: [f32; 2],
    ) -> xr::CompositionLayerQuad<'a, G> {
        let [x, y, z, w] = orientation;
        let image = xr::SwapchainSubImage::new().swapchain(&self.chain).image_array_index(0).image_rect(xr::Rect2Di {
            offset: xr::Offset2Di { x: left, y: top },
            extent: xr::Extent2Di { width: wide, height: high },
        });
        xr::CompositionLayerQuad::new()
            .layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA)
            .space(space)
            .eye_visibility(xr::EyeVisibility::BOTH)
            .sub_image(image)
            .pose(xr::Posef {
                orientation: xr::Quaternionf { x, y, z, w },
                position: xr::Vector3f {
                    x: position[0],
                    y: position[1],
                    z: position[2],
                },
            })
            .size(xr::Extent2Df { width, height })
    }

    /// The layers to go over the title's picture now; the dot only `with_dot`, a lens has its own.
    pub fn layers<'a>(&'a self, local: &'a xr::Space, view: &'a xr::Space, with_dot: bool) -> Vec<xr::CompositionLayerQuad<'a, G>> {
        let (dot, red, edge, black) = {
            let marks = marks();
            let black = marks.black.and_then(|(at, back)| black_step(at.elapsed(), back));
            let dot = marks.dot.filter(|dot| with_dot && dot.at.elapsed() < STALE);
            (dot.filter(|dot| dot.mark == Mark::Dot), dot, marks.edge, black)
        };
        let mut layers = Vec::new();
        if edge > 0.05 {
            let cell = 1 + ((edge.min(1.0) * HOLES.len() as f32) as usize).min(HOLES.len() - 1);
            layers.push(self.quad(
                cell,
                view,
                ([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, -EDGE_AWAY]),
                [EDGE_WIDE; 2],
            ));
        }
        if let (Some(dot), Some(center)) = (dot, head::center()) {
            layers.push(self.quad(0, local, dot_pose(&dot, &center), [dot.away * DOT_WIDE * f32::from_bits(DOT_SIZE.load(std::sync::atomic::Ordering::Relaxed)); 2]));
        }
        let eye = match GLASS.load(Ordering::Relaxed) {
            0 => None,
            1 => Some(xr::EyeVisibility::LEFT),
            2 => Some(xr::EyeVisibility::RIGHT),
            _ => Some(xr::EyeVisibility::BOTH),
        };
        if let (Some(dot), Some(center), Some(eye)) = (red, head::center(), eye) {
            layers.push(self.quad(RED, local, dot_pose(&dot, &center), [dot.away * RED_WIDE; 2]).eye_visibility(eye));
        }
        if let Some(step) = black {
            // The middle of the step's column: filtering reaches no neighbour.
            let column = (CELL / STEPS) as i32;
            let left = BLACK as i32 * CELL as i32 + step as i32 * column + column / 4;
            layers.push(self.part(
                [left, CELL as i32 / 2, column / 2, column / 2],
                view,
                ([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, -EDGE_AWAY]),
                [EDGE_WIDE; 2],
            ));
        }
        layers
    }

    /// The dot in the middle of a scope's picture at `panel`: that is where the title aims through one, and it draws
    /// no crosshair there. As long as the dot is asked for and the hand aims, as over a 3D picture.
    pub fn in_scope<'a>(
        &'a self,
        space: &'a xr::Space,
        panel: ([f32; 4], [f32; 3]),
        away: f32,
    ) -> Option<xr::CompositionLayerQuad<'a, G>> {
        marks().dot.filter(|dot| dot.mark != Mark::Title && dot.at.elapsed() < STALE)?;
        Some(self.quad(0, space, panel, [away * DOT_WIDE; 2]))
    }

    /// The batteries that are asked for, at the lower corners of the interface's panel at `panel`, `wide` by `high` metres.
    pub fn on_panel<'a>(
        &'a self,
        local: &'a xr::Space,
        panel: ([f32; 4], [f32; 3]),
        size: [f32; 2],
    ) -> Vec<xr::CompositionLayerQuad<'a, G>> {
        let levels = marks().batteries;
        let mut layers = Vec::new();
        for (side, level) in levels.into_iter().enumerate() {
            let Some(level) = level else { continue };
            for (cell, at, size) in battery(side, level, size) {
                let offset = qrot(panel.0, at);
                layers.push(self.quad(
                    cell,
                    local,
                    (panel.0, std::array::from_fn(|i| panel.1[i] + offset[i])),
                    size,
                ));
            }
        }
        layers
    }
}

/// A battery's two pictures: cell, place from the panel's middle, size.
fn battery(side: usize, level: f32, [wide, high]: [f32; 2]) -> [(usize, [f32; 3], [f32; 2]); 2] {
    let tall = BATTERY_WIDE * BATTERY_HIGH;
    let x = (wide * 0.5 - BATTERY_WIDE) * if side == 0 { -1.0 } else { 1.0 };
    let y = -(high * 0.5 + tall);
    // Filled from the left; the frame is a little left of its cell's middle, for the knob.
    let full = BATTERY_WIDE * CHARGE_IN[0];
    let charge = full * level.clamp(0.04, 1.0);
    let left = x - BATTERY_WIDE * 0.015 - full * 0.5;
    [
        (BATTERY, [x, y, 0.0], [BATTERY_WIDE, tall]),
        (
            CHARGE,
            [left + charge * 0.5, y, 0.002],
            [charge, tall * CHARGE_IN[1]],
        ),
    ]
}

/// The dot's place in LOCAL, turned to the eye.
fn dot_pose(dot: &Dot, center: &head::Pose) -> ([f32; 4], [f32; 3]) {
    let dir = steer::direction(dot.look);
    let from_origin = std::array::from_fn(|i| dot.eye[i] + dir[i] * dot.away);
    let placed = qrot(center.orientation, from_origin);
    let half = |a: f32| (a * 0.5).sin_cos();
    let ((sy, cy), (sp, cp)) = (half(dot.look[0]), half(dot.look[1]));
    let faces = qmul([0.0, sy, 0.0, cy], [sp, 0.0, 0.0, cp]);
    (qmul(center.orientation, faces), std::array::from_fn(|i| placed[i] + center.position[i]))
}

/// Copies `texels` (four bytes each) into `image` and leaves it as a colour attachment.
///
/// # Safety
/// As [`Overlay::new`]; `image` is `width` by `height`, one level and layer, and free to write.
unsafe fn fill(host: &Host, image: vk::Image, width: u32, height: u32, texels: &[u8]) -> Result<(), vk::Result> {
    // SAFETY: the function tables are of the live handles given; every object made here is destroyed after the wait.
    unsafe {
        let entry = ash::StaticFn { get_instance_proc_addr: host.gipa };
        let instance = ash::Instance::load(&entry, vk::Instance::from_raw(host.instance as u64));
        let device = ash::Device::load(instance.fp_v1_0(), vk::Device::from_raw(host.device as u64));
        let queue = device.get_device_queue(host.queue.0, host.queue.1);
        let buffer = device.create_buffer(
            &vk::BufferCreateInfo::default().size(texels.len() as u64).usage(vk::BufferUsageFlags::TRANSFER_SRC),
            None,
        )?;
        let needs = device.get_buffer_memory_requirements(buffer);
        let kinds = instance.get_physical_device_memory_properties(vk::PhysicalDevice::from_raw(host.physical as u64));
        let want = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let kind = (0..kinds.memory_type_count).find(|&i| {
            needs.memory_type_bits >> i & 1 == 1 && kinds.memory_types[i as usize].property_flags.contains(want)
        });
        let result = (|| {
            let memory = device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(kind.ok_or(vk::Result::ERROR_FEATURE_NOT_PRESENT)?),
                None,
            )?;
            let pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(host.queue.0),
                None,
            );
            let sent = pool.and_then(|pool| {
                let sent = (|| {
                    device.bind_buffer_memory(buffer, memory, 0)?;
                    let at = device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?;
                    std::ptr::copy_nonoverlapping(texels.as_ptr(), at.cast(), texels.len());
                    device.unmap_memory(memory);
                    let cmd = device.allocate_command_buffers(
                        &vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1),
                    )?[0];
                    device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
                    let whole = vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .level_count(1)
                        .layer_count(1);
                    let turn = |from, to| {
                        let barrier = vk::ImageMemoryBarrier::default()
                            .old_layout(from)
                            .new_layout(to)
                            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                            .dst_access_mask(vk::AccessFlags::MEMORY_WRITE | vk::AccessFlags::MEMORY_READ)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .image(image)
                            .subresource_range(whole);
                        let all = vk::PipelineStageFlags::ALL_COMMANDS;
                        device.cmd_pipeline_barrier(cmd, all, all, vk::DependencyFlags::empty(), &[], &[], &[barrier]);
                    };
                    turn(vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL);
                    let region = vk::BufferImageCopy::default()
                        .image_subresource(
                            vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1),
                        )
                        .image_extent(vk::Extent3D { width, height, depth: 1 });
                    let to = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
                    device.cmd_copy_buffer_to_image(cmd, buffer, image, to, &[region]);
                    turn(to, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
                    device.end_command_buffer(cmd)?;
                    let cmds = [cmd];
                    device.queue_submit(queue, &[vk::SubmitInfo::default().command_buffers(&cmds)], vk::Fence::null())?;
                    device.queue_wait_idle(queue)
                })();
                device.destroy_command_pool(pool, None);
                sent
            });
            device.destroy_buffer(buffer, None);
            device.free_memory(memory, None);
            sent
        })();
        if kind.is_none() {
            device.destroy_buffer(buffer, None);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dot_is_light_in_a_dark_ring_and_the_edges_leave_the_middle_free() {
        assert_eq!(texel(0, 0.0, 0.0), (1.0, 1.0));
        assert!(texel(0, 0.55, 0.0).0 == 0.0 && texel(0, 0.55, 0.0).1 > 0.5);
        assert_eq!(texel(0, 0.95, 0.0), (0.0, 0.0));
        for cell in 1..BATTERY {
            assert_eq!(
                (texel(cell, 0.0, 0.1).1, texel(cell, 0.9, 0.9)),
                (0.0, (0.0, 1.0))
            );
        }
        let [blue_first, red_first] = [true, false].map(picture);
        assert_eq!(blue_first.len(), (CELL * CELLS * CELL * 4) as usize);
        let middle = |cell: usize| ((CELL / 2 * CELL * CELLS + cell as u32 * CELL + CELL / 2) * 4) as usize;
        assert_eq!((&blue_first[middle(RED)..][..4], &red_first[middle(RED)..][..4]), (&[42, 42, 255, 255][..], &[255, 42, 42, 255][..]));
        assert_eq!(blue_first[middle(0)..][..4], [255; 4]);
    }

    #[test]
    fn black_comes_back_step_by_step_and_ends() {
        let back = Duration::from_millis(240);
        let at = |ms: u64| black_step(Duration::from_millis(ms), back);
        assert_eq!((at(0), at(240), at(9000)), (Some(STEPS - 1), None, None));
        assert!((1..24).all(|n| at(10 * n) <= at(10 * (n - 1))));
        // Each step's cover is its place in the row, the last one whole.
        let cover = |step: u32| texel(BLACK, (step as f32 + 0.5) / STEPS as f32 * 2.0 - 1.0, 0.0).1;
        assert!((0..STEPS).all(|n| (cover(n) - (n + 1) as f32 / STEPS as f32).abs() < 1e-6) && cover(STEPS - 1) == 1.0);
    }

    #[test]
    fn a_battery_is_below_its_side_of_the_panel_and_filled_from_the_left() {
        let [(_, frame, size), (_, half, charge)] = battery(0, 0.5, [2.4, 1.6]);
        assert!(frame[0] < -1.0 && frame[1] + size[1] * 0.5 < -0.8 && charge[0] < size[0] * 0.5);
        let (_, full, all) = battery(0, 1.0, [2.4, 1.6])[1];
        assert!((half[0] - charge[0] * 0.5 - (full[0] - all[0] * 0.5)).abs() < 1e-6);
        assert!(full[0] + all[0] * 0.5 < frame[0] + size[0] * 0.5);
        assert!(
            battery(1, 0.0, [2.4, 1.6])[1].2[0] > 0.0 && battery(1, 1.0, [2.4, 1.6])[0].1[0] > 1.0
        );
    }

    #[test]
    fn the_dot_is_on_the_line_of_aim_and_faces_the_eye() {
        let dot = Dot { look: [0.4, -0.2], eye: [0.0, 0.1, 0.0], away: 12.0, mark: Mark::Dot, at: Instant::now() };
        let turned = [0.0, std::f32::consts::FRAC_1_SQRT_2, 0.0, std::f32::consts::FRAC_1_SQRT_2];
        let center = head::Pose { orientation: turned, position: [1.0, 1.6, 2.0] };
        let (q, p) = dot_pose(&dot, &center);
        // Back from the dot along its own +Z is the eye.
        let back = qrot(q, [0.0, 0.0, 12.0]);
        let eye = qrot(turned, dot.eye);
        for i in 0..3 {
            assert!((p[i] + back[i] - (eye[i] + center.position[i])).abs() < 1e-3, "{p:?} {back:?}");
        }
    }

    #[test]
    fn the_aim_is_found_in_the_picture() {
        let ([x, y], stretch) = in_picture([0.0, 0.0, -5.0], 1.5, 1.5).unwrap();
        assert!((x - 0.5).abs() < 1e-6 && (y - 0.5).abs() < 1e-6 && (stretch - 1.0).abs() < 1e-6);
        // To the right and up is right and up in the picture, whose upper edge is half the angle away.
        let up = (0.75f32).tan() * 5.0;
        let ([x, y], stretch) = in_picture([1.0, 0.99 * up, -5.0], 1.5, 1.5).unwrap();
        assert!(x > 0.5 && (0.0..0.01).contains(&y) && stretch > 1.3);
        assert!(in_picture([0.0, 1.01 * up, -5.0], 1.5, 1.5).is_none() && in_picture([0.0, 0.0, 5.0], 1.5, 1.5).is_none());
    }
}
