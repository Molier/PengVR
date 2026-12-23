//! VI-XR gaze camera by turns (`[vr] gaze_cam`), the card's part: motion vectors to a view's own last frame, for its
//! upscaler ([`Maker::motion`]), and the newest narrow and wide picture laid on one before the eyes are made ([`merge`]).
//! Which tick draws what is `vixr_core::fovea::gazecam`'s, and goes with the frame's head pose. Ours.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use pengvin_loader::settings::settings;
use pengvin_xr::head::{Rendered, Turn};
use vixr_core::fovea::gazecam::{focal, packed, turned};
use vixr_core::stereo::late_split::{Projection, depth_terms};
use vixr_core::stereo::plate::View;

use super::late_split::{GROUP, Pipeline, build, made, run};
use super::{FFX_R16G16_FLOAT, FFX_TEXTURE2D, Image, Upscale};
use crate::d3d12x::sync;
use crate::vk::context::VkContext;
use crate::vk::dlssg::{OwnImage, barrier};
use crate::vk::ffi::*;
use crate::vk::swapchain::xr;

const DEPTH_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/turns_depth.raw.spv"));
const BASE_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/turns_base.raw.spv"));
const BOX_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/turns_box.raw.spv"));
const GRID_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/turns_tone_grid.raw.spv"));
const TONE_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/turns_tone.raw.spv"));
const MOTION_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/turns_motion.raw.spv"));

const OWN_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/turns_own.raw.spv"));
const CARRY_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/turns_carry.raw.spv"));

const WIDE_IS_NEW: u32 = 1;
const CARRIED: u32 = 2;
/// Things go on by themselves for at most so many ticks.
const CARRY_MOST: u32 = 5;
/// A thing that goes further than this share of the picture's height did not go, it was put elsewhere.
const CARRY_REACH: f32 = 0.25;
/// turns_carry.comp's tiles, texels a side, and its stages.
const CARRY_TILE: u32 = 16;
const CARRY_STAGES: [u32; 3] = [1, 2, 3];
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_DEPTH_INFINITE: u32 = 1 << 4;
/// A picture older than this is not laid under a new one.
const STALE: Duration = Duration::from_millis(400);
/// The finer cut is this much larger than the narrow picture seen straight on: turned aside it covers more of the plane.
const CUT_ROOM: f32 = 1.12;
/// The least pixels a degree the finer cut has.
const CUT_LEAST: f32 = 36.0;
/// The most pixels the finer cut has on a side.
const CUT_MOST: f32 = 3400.0;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Push {
    to_narrow: [[f32; 4]; 2],
    to_wide: [[f32; 4]; 2],
    narrow_away: f32,
    wide_away: f32,
    middle: [f32; 2],
    focal: f32,
    narrow_focal: f32,
    wide_focal: f32,
    depth_focal: f32,
    a: f32,
    inverse: f32,
    out_size: [u16; 2],
    source_size: [u16; 2],
    depth_size: [u16; 2],
    narrow_jitter: [i16; 2],
    wide_jitter: [i16; 2],
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct MotionPush {
    to_last: [[f32; 4]; 2],
    to_held: [[f32; 4]; 2],
    last_away: f32,
    held_away: f32,
    scale: [f32; 2],
    jitter: [f32; 2],
    focal: f32,
    last_focal: f32,
    held_focal: f32,
    a: f32,
    inverse: f32,
    ticks: f32,
    size: [u16; 2],
}

/// turns_tone.comp's.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct TonePush {
    to_wide: [[f32; 4]; 2],
    wide_away: f32,
    narrow_focal: f32,
    wide_focal: f32,
    a: f32,
    inverse: f32,
    follow: f32,
    source_size: [u16; 2],
    depth_size: [u16; 2],
    narrow_jitter: [i16; 2],
    wide_jitter: [i16; 2],
}

/// turns_carry.comp's.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CarryPush {
    size: [u16; 2],
    ticks: f32,
    limit: f32,
    stage: u32,
}

/// The tone grid's cells and its steps of brightness, as the shader has them.
const TONE_GRID: [u32; 3] = [24, 16, 8];
/// How much of the grid is new each tick.
const TONE_FOLLOWS: f32 = 0.25;

fn pair(both: [u32; 2]) -> [u16; 2] {
    both.map(|n| n.min(u32::from(u16::MAX)) as u16)
}

fn snorm(jitter: [f32; 2]) -> [i16; 2] {
    if jitter.iter().all(|j| j.abs() <= 1.0) { jitter.map(|j| (j * 32767.0).round() as i16) } else { [0; 2] }
}

/// Stored depth at infinity, and one over metres for a unit of it.
fn depth_scale(near: f32, far: f32, fov_y: f32, metres: f32, flags: u32) -> Option<(f32, f32)> {
    let inverted = flags & FFX_DEPTH_INVERTED != 0;
    let (near, far) = if inverted && near > far { (far, near) } else { (near, far) };
    let (a, b) = depth_terms(&Projection { near, far, fov_y, metres, inverted, infinite: flags & FFX_DEPTH_INFINITE != 0 });
    let metres = if metres.is_finite() && metres > 0.0 { metres } else { 1.0 };
    let inverse = 1.0 / (b * metres);
    // As the plate: only a depth that grows towards the eye is known here.
    (b > 0.0 && inverse.is_finite()).then_some((a, inverse))
}

fn pipeline(at: &'static OnceLock<Result<Pipeline, String>>, spv: &'static [u8], what: &'static str) -> Result<&'static Pipeline, String> {
    made(at.get_or_init(|| build(spv, what))).map_err(str::to_owned)
}

fn groups(size: [u32; 2]) -> [[u32; 4]; 1] {
    [[0, 0, size[0].div_ceil(GROUP), size[1].div_ceil(GROUP)]]
}

/// A frame as its upscaler saw it.
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    pub view: View,
    pub fov_y: f32,
}

impl Seen {
    pub fn of(rendered: &Rendered) -> Option<(Self, Turn)> {
        let (turn, (rows, position)) = (rendered.turn?, rendered.camera?);
        Some((Self { view: View { rows, position }, fov_y: turn.fov_y }, turn))
    }
}

/// What the frame with these camera planes was drawn with, and whether its own tag said so; only with the gaze camera on.
pub fn seen(near: f32, far: f32) -> Option<(Rendered, bool)> {
    settings().gaze_cam.then(|| pengvin_xr::head::seen(near, far)).flatten()
}

/// What a frame's upscaling is given besides the title's own.
#[derive(Clone, Copy)]
pub struct Moves {
    pub wide: bool,
    pub now: Seen,
    pub last: Seen,
    pub held: Seen,
    pub ticks: u32,
    pub render: [u32; 2],
    pub scale: [f32; 2],
    pub jitter: [f32; 2],
    /// Near, far and metres a unit, as the title gives them, and its context's flags.
    pub planes: [f32; 3],
    pub flags: u32,
}

/// The vectors, written anew every frame: the upscalings follow each other on one queue. Then each view's things' own ways.
#[derive(Default)]
pub struct Maker(Option<Arc<OwnImage>>, [Option<Arc<OwnImage>>; 2]);

/// The newest own ways of each view, and the camera they are seen with.
static OWN: Mutex<[Option<(Arc<OwnImage>, View)>; 2]> = Mutex::new([None, None]);

impl Maker {
    /// Motion vectors in rendered pixels to `held`. None when a cut lies between the frames.
    pub fn motion(&mut self, ctx: &'static VkContext, u: &Upscale, m: &Moves) -> Result<Option<Image>, String> {
        let (Some((to_last, last_away)), Some((to_held, held_away))) = (packed(&m.now.view, &m.last.view), packed(&m.now.view, &m.held.view)) else {
            return Ok(None);
        };
        let [near, far, metres] = m.planes;
        let (a, inverse) = depth_scale(near, far, m.now.fov_y, metres, m.flags).ok_or("a depth the vectors do not know")?;
        let [_, motion, depth] = u.inputs.as_ref().ok_or("no images of the upscaler's inputs")?;
        if [motion, depth].iter().any(|image| image.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0) {
            return Err("the upscaler's inputs cannot be sampled".into());
        }
        if self.0.as_ref().is_none_or(|image| image.size() != m.render) {
            let usage = VK_IMAGE_USAGE_STORAGE_BIT;
            self.0 = Some(Arc::new(OwnImage::new(ctx, m.render, VK_FORMAT_R16G16_SFLOAT, usage, VK_IMAGE_ASPECT_COLOR_BIT, "XR gaze camera's motion")?));
        }
        let out = Arc::clone(self.0.as_ref().ok_or("no image")?);
        barrier(ctx, u.cmd, out.to_general().as_slice());
        let focal = |seen: &Seen| focal(m.render[1], seen.fov_y);
        let push = MotionPush {
            to_last, to_held, last_away, held_away,
            scale: m.scale,
            jitter: if m.jitter.iter().all(|j| j.abs() <= 1.0) { m.jitter } else { [0.0; 2] },
            focal: focal(&m.now),
            last_focal: focal(&m.last),
            held_focal: focal(&m.held),
            a, inverse,
            ticks: m.ticks as f32,
            size: pair(m.render),
        };
        static MOTION: OnceLock<Result<Pipeline, String>> = OnceLock::new();
        let pass = pipeline(&MOTION, MOTION_SPV, "VI-XR gaze camera: vectors to the view's own last frame")?;
        let from = motion.default_view;
        run(u.cmd, pass, [from, depth.depth_view.unwrap_or(depth.default_view), out.view, from, from], &push, &groups(m.render), |_, _| ())?;
        let which = if m.wide { WIDE } else { NARROW };
        let own = if settings().gaze_cam_carry {
            let own = self::image(&mut self.1[which], ctx, m.render, VK_FORMAT_R16G16B16A16_SFLOAT, VK_IMAGE_USAGE_STORAGE_BIT, "XR gaze camera's things' ways")?;
            barrier(ctx, u.cmd, own.to_general().as_slice());
            static OWN_WAYS: OnceLock<Result<Pipeline, String>> = OnceLock::new();
            let pass = pipeline(&OWN_WAYS, OWN_SPV, "VI-XR gaze camera: the things' own ways")?;
            run(u.cmd, pass, [from, depth.depth_view.unwrap_or(depth.default_view), own.view, from, from], &push, &groups(m.render), |_, _| ())?;
            Some(own)
        } else {
            None
        };
        OWN.lock().unwrap_or_else(|e| e.into_inner())[which] = own.clone().map(|own| (own, m.now.view));
        sync::memory_barrier(u.cmd);
        let image = Image { image: out.image, description: [FFX_TEXTURE2D, FFX_R16G16_FLOAT, m.render[0], m.render[1], 1, 1, 0, 0] };
        sync::hold(u.cmd, (out, own, Arc::clone(motion), Arc::clone(depth)));
        Ok(Some(image))
    }
}

/// The newest picture of one of the two views, kept until its next.
struct Layer {
    picture: Arc<OwnImage>,
    depth: Arc<OwnImage>,
    values: xr::Prepare,
    seen: Seen,
    /// What its things did in its tick.
    own: Option<Arc<OwnImage>>,
    at: Instant,
    tick: u32,
}

#[derive(Default)]
struct State {
    layers: [Option<Layer>; 2],
    base: Option<Arc<OwnImage>>,
    depth: Option<Arc<OwnImage>>,
    cut: Option<Arc<OwnImage>>,
    tone: Option<Arc<OwnImage>>,
    toned: Option<Arc<OwnImage>>,
    /// turns_carry.comp's: tiles, where things land, and that with its gaps filled.
    carry: [Option<Arc<OwnImage>>; 3],
    tick: u32,
    /// Which way the narrow camera looked in the wide one's when the tone was last followed.
    tone_of: Option<[f32; 2]>,
    told: Option<(Instant, [u32; 3])>,
}

static STATE: Mutex<State> = Mutex::new(State { layers: [None, None], base: None, depth: None, cut: None, tone: None, toned: None, carry: [None, None, None], tick: 0, tone_of: None, told: None });

const NARROW: usize = 0;
const WIDE: usize = 1;

fn image(at: &mut Option<Arc<OwnImage>>, ctx: &'static VkContext, size: [u32; 2], format: VkFormat, usage: VkFlags, what: &str) -> Result<Arc<OwnImage>, String> {
    if at.as_ref().is_none_or(|image| image.size() != size) {
        // Frames on their way hold the old one.
        *at = Some(Arc::new(OwnImage::new(ctx, size, format, usage, VK_IMAGE_ASPECT_COLOR_BIT, what)?));
    }
    at.clone().ok_or_else(|| "no image".to_owned())
}

/// Keeps this frame's picture and lays the newest of both views on one. None where there is nothing to lay together:
/// no turns, or the other view is missing or old. Then the frame is shown as it is.
pub(super) fn merge(asked: xr::Turned<'_>) -> Result<Option<xr::Merged>, String> {
    let xr::Turned { ctx, cmd, scene, source: [x, y, wide, high], depth, values, head } = asked;
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((seen, turn)) = Seen::of(&head) else {
        (state.layers, state.tone_of) = ([None, None], None);
        return Ok(None);
    };
    let source = [wide, high];
    let from = scene.image;
    if from.effective_usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT == 0 {
        return Err("the title's picture cannot be copied".into());
    }
    let format = from.format_info.vk_format;
    let which = if turn.wide { WIDE } else { NARROW };
    let mut kept = state.layers[which].take().map(|layer| layer.picture).filter(|image| image.fits(source, format));
    let picture = image(&mut kept, ctx, source, format, VK_IMAGE_USAGE_TRANSFER_DST_BIT, "XR gaze camera's kept picture")?;
    barrier(ctx, cmd, picture.to_general().as_slice());
    super::inset::copy(ctx, cmd, from.image, [x, y], picture.image, VK_IMAGE_ASPECT_COLOR_BIT, source);
    let own = OWN.lock().unwrap_or_else(|e| e.into_inner())[which].as_ref()
        .filter(|(own, view)| own.size() == values.render && (view.rows, view.position) == (seen.view.rows, seen.view.position))
        .map(|(own, _)| Arc::clone(own));
    state.tick = state.tick.wrapping_add(1);
    state.layers[which] = Some(Layer { picture, depth, values, seen, own, at: Instant::now(), tick: state.tick });
    if state.layers.iter().flatten().any(|layer| layer.at.elapsed() > STALE || layer.values.render != values.render || layer.picture.size() != source) {
        state.layers[which ^ 1] = None;
    }
    let state = &mut *state;
    let [Some(narrow), Some(wide_layer)] = &state.layers else { return Ok(None) };

    // The camera the merged picture is seen with: where this tick's stood, the way the wide one looks now.
    let camera = View { rows: turned(&seen.view.rows, head.drawn, turn.wide_drawn), position: seen.view.position };
    let (Some((to_narrow, narrow_away)), Some((to_wide, wide_away))) = (packed(&camera, &narrow.seen.view), packed(&camera, &wide_layer.seen.view)) else {
        state.layers[which ^ 1] = None;
        return Ok(None);
    };
    let (a, inverse) = depth_scale(values.near, values.far, seen.fov_y, values.metres, values.upscaler_flags).ok_or("a depth the layers do not know")?;
    let render = values.render;
    let depth_focal = focal(render[1], turn.shown_fov_y);
    let base_focal = focal(source[1], turn.shown_fov_y);
    let push = Push {
        to_narrow, to_wide, narrow_away, wide_away,
        middle: render.map(|n| 0.5 * n as f32),
        focal: depth_focal,
        narrow_focal: focal(source[1], narrow.seen.fov_y),
        wide_focal: focal(source[1], wide_layer.seen.fov_y),
        depth_focal, a, inverse,
        out_size: pair(render),
        source_size: pair(source),
        depth_size: pair(render),
        narrow_jitter: snorm(narrow.values.jitter),
        wide_jitter: snorm(wide_layer.values.jitter),
        flags: if turn.wide { WIDE_IS_NEW } else { 0 },
    };

    let storage = VK_IMAGE_USAGE_STORAGE_BIT;
    let depth = image(&mut state.depth, ctx, render, VK_FORMAT_R32_SFLOAT, storage, "XR gaze camera's depth")?;
    let base = image(&mut state.base, ctx, source, VK_FORMAT_R16G16B16A16_SFLOAT, storage, "XR gaze camera's picture")?;
    let cfg = settings();
    // `inset_density` is chosen for a coarser picture: this one is upscaled to about 38 a degree, and a cut under that loses some.
    let box_focal = (cfg.inset_density.clamp(CUT_LEAST, 60.0).to_degrees()).max(base_focal);
    // All of the narrow picture, not only its middle: after most glances the eyes still are in the old one, and it is
    // sharp there before the camera has followed.
    let up = (0.5 * narrow.seen.fov_y).tan();
    let reach = [up * source[0] as f32 / source[1] as f32, up];
    let cut_size = reach.map(|half| ((2.0 * CUT_ROOM * half * box_focal).min(CUT_MOST) / 8.0).round() as u32 * 8);
    let cut = image(&mut state.cut, ctx, cut_size, VK_FORMAT_R16G16B16A16_SFLOAT, storage, "XR gaze camera's finer cut")?;
    let tone = image(&mut state.tone, ctx, [TONE_GRID[0] * TONE_GRID[2], TONE_GRID[1]], VK_FORMAT_R16G16B16A16_SFLOAT, storage, "XR gaze camera's tone")?;
    let toned = image(&mut state.toned, ctx, source, VK_FORMAT_R16G16B16A16_SFLOAT, storage, "XR gaze camera's toned picture")?;
    let fresh: Vec<_> = [&depth, &base, &cut, &tone, &toned].iter().filter_map(|image| image.to_general()).collect();
    barrier(ctx, cmd, &fresh);

    // The older picture's things where they are by now: its depth so, and how far aside their colour is.
    let old = if turn.wide { narrow } else { wide_layer };
    let ticks = state.tick.wrapping_sub(old.tick);
    let carried = match old.own.as_ref().filter(|_| cfg.gaze_cam_carry && (1..=CARRY_MOST).contains(&ticks)) {
        Some(own) => Some(carry(ctx, cmd, &mut state.carry, own, render, ticks)?),
        None => None,
    };
    let push = Push { flags: push.flags | if carried.is_some() { CARRIED } else { 0 }, ..push };
    let old_depth = carried.as_ref().map_or(old.depth.view, |image| image.view);

    static DEPTH: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    static BASE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    static BOX: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    let near_view = narrow.depth.view;
    let pass = pipeline(&DEPTH, DEPTH_SPV, "VI-XR gaze camera: both views' depth")?;
    let depths = if turn.wide { [old_depth, wide_layer.depth.view] } else { [near_view, old_depth] };
    run(cmd, pass, [depths[0], depths[1], depth.view, near_view, near_view], &push, &groups(render), |_, _| ())?;

    // The narrow picture in the wide one's tone, or its border shows.
    let (across, across_away) = packed(&narrow.seen.view, &wide_layer.seen.view).ok_or("a cut between the views")?;
    let looks = middle_of(&to_narrow);
    let follows = state.tone_of.replace(looks).is_some_and(|was| was.iter().zip(looks).all(|(a, b)| (a - b).abs() < 0.05));
    let tone_push = TonePush {
        to_wide: across,
        wide_away: across_away,
        narrow_focal: push.narrow_focal,
        wide_focal: push.wide_focal,
        a, inverse,
        follow: if follows { TONE_FOLLOWS } else { 1.0 },
        source_size: pair(source),
        depth_size: pair(render),
        narrow_jitter: push.narrow_jitter,
        wide_jitter: push.wide_jitter,
    };
    static GRID: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    static TONE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    let pass = pipeline(&GRID, GRID_SPV, "VI-XR gaze camera: the tone between the views")?;
    run(cmd, pass, [narrow.picture.view, near_view, tone.view, wide_layer.picture.view, wide_layer.depth.view], &tone_push, &[[0, 0, TONE_GRID[0], TONE_GRID[1]]], |_, _| ())?;
    let pass = pipeline(&TONE, TONE_SPV, "VI-XR gaze camera: the narrow picture toned")?;
    run(cmd, pass, [narrow.picture.view, tone.view, toned.view, tone.view, tone.view], &tone_push, &groups(source), |_, _| ())?;

    let views = |out| [toned.view, depth.view, out, wide_layer.picture.view, old_depth];
    let pass = pipeline(&BASE, BASE_SPV, "VI-XR gaze camera: both views' pictures")?;
    let base_push = Push { middle: source.map(|n| 0.5 * n as f32), focal: base_focal, out_size: pair(source), ..push };
    run(cmd, pass, views(base.view), &base_push, &groups(source), |_, _| ())?;

    // The finer cut lies where the narrow camera of its picture looked.
    let ahead = outline_middle(&to_narrow, reach);
    let half = cut_size.map(|n| 0.5 * n as f32);
    let pass = pipeline(&BOX, BOX_SPV, "VI-XR gaze camera: the finer cut")?;
    let cut_push = Push { middle: [half[0] - ahead[0] * box_focal, half[1] - ahead[1] * box_focal], focal: box_focal, out_size: pair(cut_size), ..push };
    run(cmd, pass, views(cut.view), &cut_push, &groups(cut_size), |_, _| ())?;
    sync::memory_barrier(cmd);

    let scale = box_focal / base_focal;
    let at = std::array::from_fn(|i| 0.5 * source[i] as f32 + ahead[i] * base_focal - half[i] / scale);
    let mut held = vec![
        Arc::clone(&narrow.picture), Arc::clone(&narrow.depth), Arc::clone(&wide_layer.picture), Arc::clone(&wide_layer.depth),
        Arc::clone(&base), Arc::clone(&cut), tone, Arc::clone(&toned),
    ];
    held.extend(old.own.iter().chain(&carried).chain(state.carry.iter().flatten()).map(Arc::clone));
    let age = [narrow, wide_layer][which ^ 1].at.elapsed().as_micros() as u32;
    tell(&mut state.told, turn.wide, age, || {
        let px = |focal: f32| focal.to_radians();
        (px(push.narrow_focal * render[1] as f32 / source[1] as f32), px(push.narrow_focal), px(push.wide_focal), px(box_focal), ahead)
    });
    Ok(Some(xr::Merged {
        picture: base,
        depth,
        values: xr::Prepare { fov: turn.shown_fov_y, jitter: [0.0; 2], ..values },
        head: Rendered { drawn: turn.wide_drawn, camera: Some((camera.rows, camera.position)), ..head },
        finer: xr::Finer { view: cut.view, size: cut_size, at, scale: [scale; 2] },
        held,
    }))
}

/// The older picture's moving things so many ticks on (turns_carry.comp): stored depth, and how far aside the colour is.
fn carry(ctx: &'static VkContext, cmd: VkCommandBuffer, kept: &mut [Option<Arc<OwnImage>>; 3], own: &OwnImage, render: [u32; 2], ticks: u32) -> Result<Arc<OwnImage>, String> {
    let [tiles, landed, filled] = kept;
    let tiled = render.map(|n| n.div_ceil(CARRY_TILE));
    let made = |at: &mut Option<Arc<OwnImage>>, size| image(at, ctx, size, VK_FORMAT_R16G16B16A16_SFLOAT, VK_IMAGE_USAGE_STORAGE_BIT, "XR gaze camera's moving things");
    let (tiles, landed, filled) = (made(tiles, tiled)?, made(landed, render)?, made(filled, render)?);
    let fresh: Vec<_> = [&tiles, &landed, &filled].iter().filter_map(|image| image.to_general()).collect();
    barrier(ctx, cmd, &fresh);
    static CARRY: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    let pass = pipeline(&CARRY, CARRY_SPV, "VI-XR gaze camera: the older picture's moving things")?;
    let steps = [(own.view, &tiles, tiled), (own.view, &landed, render), (landed.view, &filled, render)];
    for (stage, (from, out, size)) in CARRY_STAGES.into_iter().zip(steps) {
        let push = CarryPush { size: pair(render), ticks: ticks as f32, limit: CARRY_REACH * render[1] as f32, stage };
        // The tiles are read by the second stage only; the first writes them.
        let aside = if stage == CARRY_STAGES[1] { tiles.view } else { from };
        run(cmd, pass, [from, from, out.view, aside, from], &push, &groups(size), |_, _| ())?;
    }
    Ok(filled)
}

/// Where a layer's axis lies in the new camera, tangents right and down.
fn middle_of(to: &[[f32; 4]; 2]) -> [f32; 2] {
    let [a, b] = to;
    let c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    if c[2] > 0.1 { [c[0] / c[2], -c[1] / c[2]] } else { [0.0; 2] }
}

/// The middle of what a layer's picture covers in the new camera's plane, tangents right and down; `reach` is half the
/// picture, tangents of its own.
fn outline_middle(to: &[[f32; 4]; 2], reach: [f32; 2]) -> [f32; 2] {
    let [a, b] = to;
    let c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let corner: [f32; 3] = std::array::from_fn(|i| x * reach[0] * a[i] + y * reach[1] * b[i] + c[i]);
        if corner[2] < 0.1 {
            return middle_of(to);
        }
        for (i, at) in [corner[0] / corner[2], -corner[1] / corner[2]].into_iter().enumerate() {
            (low[i], high[i]) = (low[i].min(at), high[i].max(at));
        }
    }
    std::array::from_fn(|i| 0.5 * (low[i] + high[i]))
}

type Densities = (f32, f32, f32, f32, [f32; 2]);

fn tell(told: &mut Option<(Instant, [u32; 3])>, wide: bool, age_us: u32, now: impl FnOnce() -> Densities) {
    let (since, counts) = told.get_or_insert_with(|| (Instant::now(), [0; 3]));
    counts[usize::from(wide)] += 1;
    counts[2] += age_us / 100;
    let seconds = since.elapsed().as_secs_f32();
    if seconds < 1.0 {
        return;
    }
    let [narrow, wide, age] = *counts;
    let (drawn, upscaled, surround, cut, looks) = now();
    tracing::info!(narrow_per_s = narrow as f32 / seconds, wide_per_s = wide as f32 / seconds, other_age_ms = age as f32 / 10.0 / (narrow + wide) as f32,
        gaze_drawn_px_per_deg = drawn, gaze_upscaled_px_per_deg = upscaled, surround_upscaled_px_per_deg = surround, cut_px_per_deg = cut, ?looks,
        "vr.gaze_cam: per second");
    *told = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use vixr_core::fovea::gazecam::Aim;

    #[test]
    fn the_constants_are_as_the_shaders_have_them() {
        assert_eq!((size_of::<Push>(), size_of::<MotionPush>(), size_of::<TonePush>(), size_of::<CarryPush>()), (128, 116, 72, 16));
    }

    #[test]
    fn the_cut_lies_where_the_narrow_camera_looks() {
        let rows = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let ahead = [0.0, 0.0, 0.0, 1.0];
        let wide = View { rows, position: [0.0; 3] };
        let narrow = View { rows: turned(&rows, ahead, Aim { right: 20.0, up: 10.0 }.on(ahead)), ..wide };
        let [right, down] = middle_of(&packed(&wide, &narrow).unwrap().0);
        // Turned 20 right, then 10 up of that.
        assert!((right - 20f32.to_radians().tan()).abs() < 1e-4, "{right}");
        assert!((down + 10f32.to_radians().tan() / 20f32.to_radians().cos()).abs() < 1e-4, "{down}");
    }

    #[test]
    fn the_cut_covers_the_whole_narrow_picture() {
        let rows = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let ahead = [0.0, 0.0, 0.0, 1.0];
        let (wide, reach) = (View { rows, position: [0.0; 3] }, [0.7, 0.466]);
        let seen = |right, up| {
            let narrow = View { rows: turned(&rows, ahead, Aim { right, up }.on(ahead)), ..wide };
            outline_middle(&packed(&wide, &narrow).unwrap().0, reach)
        };
        assert!(seen(0.0, 0.0).iter().all(|v| v.abs() < 1e-5));
        // 35 degrees either side, turned 14: from tan(-21) to tan(49), wider away from the middle.
        let [right, down] = seen(14.0, 0.0);
        let half = 0.7f32.atan();
        let sides = [(14f32.to_radians() - half).tan(), (14f32.to_radians() + half).tan()];
        assert!((right - 0.5 * (sides[0] + sides[1])).abs() < 1e-3 && down.abs() < 1e-5, "{right} {down}");
        assert!(0.5 * (sides[1] - sides[0]) < 0.7 * CUT_ROOM, "{sides:?}");
    }

    #[test]
    fn a_stored_depth_is_one_over_metres() {
        // The title's: inverted, its planes the other way round.
        let (a, inverse) = depth_scale(10000.0, 0.15, 1.5, 0.0, FFX_DEPTH_INVERTED).unwrap();
        for metres in [0.15f32, 1.0, 40.0] {
            let stored = a + (1.0 / metres) / inverse;
            assert!((0.0..=1.0001).contains(&stored) && ((stored - a) * inverse * metres - 1.0).abs() < 1e-4, "{metres}: {stored}");
        }
        assert!(depth_scale(0.15, 10000.0, 1.5, 1.0, 0).is_none());
    }
}
