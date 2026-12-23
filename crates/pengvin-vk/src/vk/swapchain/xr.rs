//! Vulkan presenter adapter. Both eyes use one scratch image on the graphics queue.
//! Reuse the host's queue lock and slot fences, including when a window present fails.

use super::{FRAMES_IN_FLIGHT, Plane, VkContext};
use crate::vk::VkBufferAlloc;
use crate::vk::compose::Space;
use crate::vk::dlssg::{self, OwnImage, barrier, image_barrier, xr_depth};
pub use crate::vk::dlssg::Prepare;
use crate::vk::dlssg::xr_inset::Inset;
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
    /// A flat screen composites the premultiplied interface after the scene.
    pub ui: Option<Plane<'a>>,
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
    /// How far to the right of the middle between the eyes the picture's camera was, the title's metres.
    pub aside_m: f32,
    /// What is known behind near things: [`Plate::output`] of this frame.
    pub plate: Option<VkImageView>,
    pub finer: Option<Finer>,
    /// The frame's [`crate::vk::dlssg::xr_near::Near`], as large as the drawn picture.
    pub near: Option<(VkImageView, [u32; 2])>,
    /// Where the wearer looks as this is recorded, tangents of the picture's camera, and whether the headset told it;
    /// only for `vr.debug_view`.
    pub gaze: Option<([f32; 2], bool)>,
    /// `vr.fresh_background_s`: alpha is to tell the near things, for the next frame.
    pub keep: bool,
    /// This frame was drawn without them: this eye as last shown, and where that has them (pixels right and down).
    pub kept: Option<(VkImageView, [f32; 2])>,
}

/// A box of the picture there is more of, finished as the title finished the rest.
#[derive(Clone, Copy)]
pub struct Finer {
    pub view: VkImageView,
    pub size: [u32; 2],
    /// Its corner in the picture, and its pixels to one of the picture's.
    pub at: [f32; 2],
    pub scale: [f32; 2],
}

/// The finishing of a frame's inset.
pub struct Finish<'a> {
    pub cmd: VkCommandBuffer,
    pub scene: Plane<'a>,
    pub inset: &'a Inset,
    /// As large as the inset, four half floats.
    pub output: VkImageView,
}

/// A frame's depth and the camera it was drawn with (right, forward and up, and the place, in the title's world).
#[derive(Clone, Copy)]
pub struct Seen {
    pub values: Prepare,
    pub camera: ([[f32; 3]; 3], [f32; 3]),
}

/// The background plate to make from a frame and the plate before it.
pub struct Plate<'a> {
    pub cmd: VkCommandBuffer,
    pub scene: Plane<'a>,
    pub depth: VkImageView,
    pub now: Seen,
    pub before: Option<(Seen, VkImageView)>,
    /// The title's motion vectors from this frame to `before`, for `vr.still_background`.
    pub motion: Option<VkImageView>,
    /// As large as the depth, four half floats.
    pub output: VkImageView,
}

type Record = fn(Warp<'_>) -> Result<(), &'static str>;
type RecordPlate = fn(Plate<'_>) -> Result<(), &'static str>;
type RecordFinish = fn(Finish<'_>) -> Result<(), &'static str>;
static RECORD: OnceLock<Record> = OnceLock::new();
static RECORD_PLATE: OnceLock<RecordPlate> = OnceLock::new();
static RECORD_FINISH: OnceLock<RecordFinish> = OnceLock::new();
/// Where the submissions with the eyes' pictures end, for a session with a pace of its own; as long as the context, for ever.
static DONE: OnceLock<(VkSemaphore, AtomicU64)> = OnceLock::new();

/// Installed by the GPU crate, which owns the late-split shader.
pub fn install(record: Record, plate: RecordPlate, finish: RecordFinish) {
    let _ = RECORD.set(record);
    let _ = RECORD_PLATE.set(plate);
    let _ = RECORD_FINISH.set(finish);
}

/// The plates of this frame and the last, in turn, and what the last was made from.
#[derive(Default)]
struct Plates {
    images: Option<([Arc<OwnImage>; 2], [u32; 2])>,
    newest: usize,
    last: Option<(Seen, u64)>,
}

impl Plates {
    /// Makes this frame's plate; none when its camera is not known, and then the next one starts anew.
    fn make(
        &mut self,
        ctx: &'static VkContext,
        cmd: VkCommandBuffer,
        scene: Plane<'_>,
        taken: &xr_depth::Taken,
        title_frame: u64,
    ) -> Result<Option<[Arc<OwnImage>; 2]>, String> {
        let last = self.last.take();
        // Only the frame's own tag tells its camera: a guess would drag the background along.
        let camera = taken.head.and_then(|(rendered, exact)| rendered.camera.filter(|_| exact));
        let (Some(camera), Some(record)) = (camera, RECORD_PLATE.get()) else { return Ok(None) };
        let now = Seen { values: taken.values, camera };
        let size = now.values.render;
        if !self.images.as_ref().is_some_and(|(_, made)| *made == size) {
            let make = || {
                OwnImage::new(ctx, size, VK_FORMAT_R16G16B16A16_SFLOAT, VK_IMAGE_USAGE_STORAGE_BIT, VK_IMAGE_ASPECT_COLOR_BIT, "XR background plate").map(Arc::new)
            };
            self.images = Some(([make()?, make()?], size));
        }
        let Some((images, _)) = &self.images else { return Ok(None) };
        let fresh: Vec<_> = images.iter().filter_map(|image| image.to_general()).collect();
        let last = last.filter(|_| fresh.is_empty());
        // The vectors lead to the frame before this one, and to no other.
        let motion = last.filter(|(_, frame)| frame + 1 == title_frame).and(taken.near.as_ref()).and_then(|near| near.motion.as_ref()).map(|motion| motion.view);
        let before = last.map(|(seen, _)| (seen, images[self.newest].view));
        barrier(ctx, cmd, &fresh);
        self.newest ^= 1;
        let [output, other] = [self.newest, self.newest ^ 1].map(|n| Arc::clone(&images[n]));
        record(Plate { cmd, scene, depth: taken.depth.view, now, before, motion, output: output.view })?;
        self.last = Some((now, title_frame));
        Ok(Some([output, other]))
    }
}

/// How far away what the wearer aims at is: one texel of the frame's depth, read when the frame's slot comes round again.
#[derive(Default)]
struct Reach {
    /// Four bytes a slot; freed with the device.
    buffer: Option<VkBufferAlloc>,
    asked: [Option<(dlssg::Prepare, f32)>; FRAMES_IN_FLIGHT],
}

/// The title's upscaler flags: depth is 1 at the near plane.
const DEPTH_INVERTED: u32 = 1 << 3;

/// The distance along the camera's axis of a stored depth, view units.
fn distance(stored: f32, near: f32, far: f32, inverted: bool) -> f32 {
    let (near, far) = (near.min(far), near.max(far));
    let d = if inverted { stored } else { 1.0 - stored };
    near * far / (near + d.clamp(0.0, 1.0) * (far - near))
}

/// Metres in a view unit: a title that leaves its upscaler's field at zero counts in metres.
fn metres_of(given: f32) -> f32 {
    if given.is_finite() && given > 0.0 { given } else { 1.0 }
}

impl Reach {
    /// What the slot's last frame found; its fence has passed.
    fn read(&mut self, slot: usize) {
        let Some(((values, stretch), buffer)) = self.asked[slot].take().zip(self.buffer.as_ref()) else { return };
        // SAFETY: mapped and coherent, a float for every slot, and the card is done with this one.
        let stored = unsafe { buffer.mapped.cast::<f32>().add(slot).read_volatile() };
        if stored.is_finite() {
            let away = distance(stored, values.near, values.far, values.upscaler_flags & DEPTH_INVERTED != 0);
            pengvin_xr::overlay::found(away * stretch * metres_of(values.metres));
        }
    }

    fn ask(&mut self, ctx: &'static VkContext, cmd: VkCommandBuffer, slot: usize, taken: &xr_depth::Taken) {
        let [wide, high] = taken.values.render;
        let Some((rendered, true)) = taken.head else { return };
        let aspect = wide as f32 / high.max(1) as f32;
        let Some(([x, y], stretch)) = pengvin_xr::overlay::aim_in(&rendered, taken.values.fov, aspect) else { return };
        if self.buffer.is_none() {
            let kind = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
            let made = ctx.create_buffer(4 * FRAMES_IN_FLIGHT as u64, VK_BUFFER_USAGE_TRANSFER_DST_BIT, kind, false);
            self.buffer = made.ok().filter(|b| !b.mapped.is_null());
        }
        let Some(buffer) = &self.buffer else { return };
        let region = VkBufferImageCopy2 {
            sType: VK_STRUCTURE_TYPE_BUFFER_IMAGE_COPY_2,
            pNext: None,
            bufferOffset: 4 * slot as u64,
            bufferRowLength: 0,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers { aspectMask: taken.depth.range().aspectMask, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
            imageOffset: VkOffset3D { x: (x * wide as f32) as i32, y: (y * high as f32) as i32, z: 0 },
            imageExtent: VkExtent3D { width: 1, height: 1, depth: 1 },
        };
        let info = VkCopyImageToBufferInfo2 {
            sType: VK_STRUCTURE_TYPE_COPY_IMAGE_TO_BUFFER_INFO_2,
            pNext: std::ptr::null(),
            srcImage: taken.depth.image,
            srcImageLayout: VK_IMAGE_LAYOUT_GENERAL,
            dstBuffer: buffer.buffer,
            regionCount: 1,
            pRegions: &region,
        };
        // SAFETY: a recording command buffer; the image and the buffer live past its fence, the structures through the call.
        unsafe { (ctx.dev.cmd_copy_image_to_buffer2)(cmd, &info) };
        barrier(ctx, cmd, &[]);
        self.asked[slot] = Some((taken.values, stretch));
    }
}

#[derive(Default)]
pub(super) struct Resources {
    reach: Reach,
    /// Read only after this present slot's fence, never wait on a query.
    screen_times: [Option<(Arc<super::CompositionQuery>, bool)>; FRAMES_IN_FLIGHT],
    scratch: Option<OwnImage>,
    held: [Vec<Arc<OwnImage>>; FRAMES_IN_FLIGHT],
    plates: Plates,
    /// The finished inset: one is enough, the frames follow each other on one queue.
    finished: Option<Arc<OwnImage>>,
    /// The colour of a panel's border, for `vr.debug_view`; kept, as frames on their way may read it.
    paint: Option<OwnImage>,
    kept: Kept,
    looked: Option<[f32; 4]>,
}

/// Both eyes as shown just before a frame without the near things, alpha telling those.
#[derive(Default)]
struct Kept {
    images: Option<[Arc<OwnImage>; 2]>,
    /// The frame, the eyes and which way the title's camera looked.
    of: Option<(u64, [Target; 2], [f32; 4])>,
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
        self.held[slot].clear(); // previous use of this slot passed its fence
        self.reach.read(slot);
        let mut previous = self.screen_times[slot].take();
        if let Some((query, stereo)) = &previous
            && let Ok(Some(ns)) = query.duration_ns(1_000_000_000)
        {
            tracing::info!(stereo, gpu_ms = ns as f64 / 1e6, "vr.theatre: screen timing");
        }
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
        static EYES: AtomicU64 = AtomicU64::new(u64::MAX);
        display.eye_density = if in_turn(settings.eye_compare_s, &EYES, "vr.eye_density: compared") { settings.eye_density } else { 0.0 };
        display.view_deg = settings.view_deg;
        display.test_lens = settings.test_lens;
        display.steady = settings.steady;
        display.flat_deg = settings.flat_deg;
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
        let theatre = taken.as_ref().is_some_and(|t| t.head.is_some_and(|(pose, _)| pose.theatre));
        let scope = !theatre && settings.flat_quad && taken.as_ref().is_some_and(|taken| pengvin_xr::head::through_a_lens(taken.values.fov));
        pengvin_xr::head::show_lens(scope);
        let content = match (&taken, settings.late_split) {
            (Some(t), _) if theatre => {
                static FIRST: OnceLock<()> = OnceLock::new();
                if FIRST.set(()).is_ok() {
                    tracing::info!(?source, depth = ?t.values.render, fov = t.values.fov.to_degrees(), tagged = t.head.unwrap().1,
                        "vr.theatre: title depth");
                }
                Content::Theatre { size: source, stereo: settings.flat_depth && t.head.is_some_and(|(_, exact)| exact) }
            }
            // Through a scope: a lens in the world, or on the panel, where its zoom is one.
            (Some(_), _) if scope && settings.vr_play.scope_lens && settings.pacing != Pacing::Refresh => Content::Lens { size: source },
            (Some(_), _) if scope => {
                Content::Flat { size: source, lost: false }
            }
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
            sampled: p.image.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT != 0,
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
        if settings.vr_trace && matches!(work, Work::StereoScreen(_) | Work::Quad(_))
            && let Some(clock) = super::CompositionClock::for_queue(ctx, ctx.graphics_queue().family())
            && let Some(mut q) = previous.take().map(|(q, _)| q).or_else(|| clock.allocate())
            && let Some(pool) = Arc::get_mut(&mut q)
        {
            clock.reset(pool, 1);
            // SAFETY: this slot is idle and the command buffer is recording.
            unsafe { (ctx.dev.cmd_write_timestamp2)(cmd, VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT, q.pool(), 0) };
            self.screen_times[slot] = Some((q, matches!(work, Work::StereoScreen(_))));
        }
        let result = match (work, taken) {
            (Work::Eyes([left, right]), Some(taken)) => {
                self.held[slot].push(Arc::clone(&taken.depth));
                self.reach.ask(ctx, cmd, slot, &taken);
                let plate = if settings.late_split_holes.remembers() {
                    self.plates.make(ctx, cmd, scene, &taken, title_frame).unwrap_or_else(|error| {
                        static ONCE: OnceLock<()> = OnceLock::new();
                        if ONCE.set(()).is_ok() {
                            tracing::warn!(%error, "vr.openxr: no background plate; holes are filled from beside them");
                        }
                        None
                    })
                } else {
                    None
                };
                let known = plate.as_ref().map(|[made, _]| made.view);
                self.held[slot].extend(plate.into_iter().flatten());
                let finer = taken.inset.as_ref().filter(|_| {
                    static BOX: AtomicU64 = AtomicU64::new(u64::MAX);
                    in_turn(settings.inset_compare_s, &BOX, "vr.inset: compared")
                }).and_then(|inset| {
                    self.finish(ctx, cmd, slot, scene, source, inset)
                        .inspect_err(|error| {
                            static ONCE: OnceLock<()> = OnceLock::new();
                            if ONCE.set(()).is_ok() {
                                tracing::warn!(%error, "vr.inset: not shown");
                            }
                        })
                        .ok()
                });
                let aside_m = taken.head.map_or(0.0, |(rendered, _)| rendered.aside_m);
                self.held[slot].extend(taken.near.iter().flat_map(|near| near.image.iter().chain(&near.motion).cloned()));
                static NEAR: AtomicU64 = AtomicU64::new(u64::MAX);
                let show_near = settings.near_stereo && in_turn(settings.near_compare_s, &NEAR, "vr.near_stereo: compared");
                let near = taken.near.as_ref().filter(|_| show_near).and_then(|near| near.image.as_ref()).map(|near| (near.view, near.size()));
                let drawn = taken.head.filter(|_| show_near).map(|(rendered, _)| rendered.drawn);
                let keep = near.is_some() && drawn.is_some() && taken.near.as_ref().is_some_and(|near| near.keep);
                let without = taken.near.as_ref().is_some_and(|near| near.away);
                let kept = self.kept.of.take().zip(drawn).filter(|_| without).and_then(|((_, before, was), drawn)| {
                    let images = self.kept.images.as_ref()?;
                    self.held[slot].extend(images.iter().cloned());
                    let at = |n: usize, now: &Target| pengvin_xr::present::seen_before((now, drawn), (&before[n], was)).map(|at| (images[n].view, at));
                    Some([at(0, &left)?, at(1, &right)?])
                });
                if without && kept.is_none() {
                    tracing::info!("vr.fresh_background: a frame without gun and hands was shown as it is");
                }
                dlssg::xr_near::say_steady(drawn.is_some_and(|drawn| self.steady(drawn)));
                let gaze = taken.head.filter(|_| settings.debug_view.bounds()).map(|(rendered, _)| {
                    let (at, age_ms) = pengvin_xr::gaze::in_picture(&rendered, true);
                    (at, age_ms.is_some())
                });
                let eye = |sign| Some(Eye { depth: taken.depth.view, values: taken.values, sign, aside_m, plate: known, finer, near, gaze, keep, kept: kept.map(|kept| kept[usize::from(sign > 0.0)]) });
                let targets = [(left, eye(-1.0)), (right, eye(1.0))];
                let keep = drawn.filter(|_| keep).and_then(|drawn| {
                    let made = self.kept.ready(ctx, cmd, left.size);
                    made.inspect_err(|error| warn_once(error)).ok().map(|images| {
                        self.held[slot].extend(images.iter().cloned());
                        self.kept.of = Some((title_frame, [left, right], drawn));
                        images
                    })
                });
                self.draw(ctx, cmd, &targets, keep.as_ref(), |target, eye, output| {
                    record(Warp { cmd, scene, ui: None, eye, output, target })
                })
            }
            (Work::Quad(target), taken) => {
                self.held[slot].extend(taken.map(|taken| Arc::clone(&taken.depth)));
                let ui = over.copied().filter(|_| !target.lens && interface.is_none());
                self.draw(ctx, cmd, &[(target, None)], None, |target, eye, output| {
                    record(Warp { cmd, scene, ui, eye, output, target })
                })
            }
            (Work::StereoScreen([left, right]), Some(taken)) => {
                self.held[slot].push(Arc::clone(&taken.depth));
                let at = |sign| Some(Eye {
                    depth: taken.depth.view, values: taken.values, sign, aside_m: 0.0, plate: None, finer: None, near: None, gaze: None, keep: false, kept: None,
                });
                self.draw(ctx, cmd, &[(left, at(-1.0)), (right, at(1.0))], None, |target, eye, output| {
                    record(Warp { cmd, scene, ui: over.copied().filter(|_| interface.is_none()), eye, output, target })
                })
            }
            (Work::Eyes(_) | Work::StereoScreen(_), None) => Err("eyes without a 3D picture".to_owned()),
        };
        if let Some((q, _)) = &self.screen_times[slot] {
            // SAFETY: the matching pool lives on the slot until its next fence.
            unsafe { (ctx.dev.cmd_write_timestamp2)(cmd, VK_PIPELINE_STAGE_2_BOTTOM_OF_PIPE_BIT, q.pool(), 1) };
        }
        if let Some((plane, target)) = interface {
            copy(ctx, cmd, plane.image.image, &target);
            if settings.debug_view.bounds() {
                border(ctx, cmd, &mut self.paint, &target);
            }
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

    /// Whether the title's camera turned less than half a degree since the last frame, looked at in the room.
    fn steady(&mut self, drawn: [f32; 4]) -> bool {
        let last = self.looked.replace(drawn);
        last.is_some_and(|last| last.iter().zip(drawn).map(|(a, b)| a * b).sum::<f32>().abs() > 0.25f32.to_radians().cos())
    }

    /// The frame's inset as the title would have finished it; none where the finished picture has another size.
    fn finish(&mut self, ctx: &'static VkContext, cmd: VkCommandBuffer, slot: usize, scene: Plane<'_>, picture: [u32; 2], inset: &Inset) -> Result<Finer, String> {
        if picture != inset.picture {
            return Err(format!("the finished picture is {picture:?}, the upscaled one {:?}", inset.picture));
        }
        let record = RECORD_FINISH.get().ok_or("no pass for it")?;
        let size = inset.image.size();
        if !self.finished.as_ref().is_some_and(|image| image.size() == size) {
            // Frames on their way hold the old one.
            self.finished = Some(Arc::new(OwnImage::new(ctx, size, VK_FORMAT_R16G16B16A16_SFLOAT, VK_IMAGE_USAGE_STORAGE_BIT, VK_IMAGE_ASPECT_COLOR_BIT, "XR finished inset")?));
        }
        let output = Arc::clone(self.finished.as_ref().unwrap());
        barrier(ctx, cmd, output.to_general().as_slice());
        self.held[slot].extend([Arc::clone(&inset.image), Arc::clone(&inset.before), Arc::clone(&output)]);
        record(Finish { cmd, scene, inset, output: output.view })?;
        Ok(Finer { view: output.view, size, at: inset.at, scale: inset.scale })
    }

    fn draw(
        &mut self,
        ctx: &'static VkContext,
        cmd: VkCommandBuffer,
        targets: &[(Target, Option<Eye>)],
        keep: Option<&[Arc<OwnImage>; 2]>,
        record: impl Fn(Target, Option<Eye>, VkImageView) -> Result<(), &'static str>,
    ) -> Result<(), String> {
        let made = self.scratch.is_none();
        if made {
            // Any target fits: a frame in flight may still read the image, so it is never replaced.
            let size = pengvin_xr::present::MAX_EYE;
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
                (ctx.dev.cmd_clear_color_image)(cmd, scratch.image, VK_IMAGE_LAYOUT_GENERAL, &VkClearColorValue { float32: [0.0, 0.0, 0.0, 1.0] }, 1, &scratch.range());
            }
            barrier(ctx, cmd, &[]);
        }
        for (n, &(target, eye)) in targets.iter().enumerate() {
            record(target, eye, scratch.view)?;
            if let Some(keep) = keep.and_then(|keep| keep.get(n)) {
                barrier(ctx, cmd, &[]);
                dlssg::blit(ctx, cmd, (scratch.image, VK_IMAGE_LAYOUT_GENERAL), (keep.image, VK_IMAGE_LAYOUT_GENERAL), target.size);
            }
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

fn warn_once(error: &str) {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        tracing::warn!(%error, "vr.fresh_background: the eyes cannot be kept");
    }
}

impl Kept {
    fn ready(&mut self, ctx: &'static VkContext, cmd: VkCommandBuffer, size: [u32; 2]) -> Result<[Arc<OwnImage>; 2], String> {
        if !self.images.as_ref().is_some_and(|images| images[0].size() == size) {
            // Frames on their way hold the old ones.
            let make = || OwnImage::new(ctx, size, VK_FORMAT_R8G8B8A8_SRGB, VK_IMAGE_USAGE_TRANSFER_DST_BIT, VK_IMAGE_ASPECT_COLOR_BIT, "XR kept eye").map(Arc::new);
            self.images = Some([make()?, make()?]);
        }
        let images = self.images.clone().unwrap();
        let fresh: Vec<_> = images.iter().filter_map(|image| image.to_general()).collect();
        barrier(ctx, cmd, &fresh);
        Ok(images)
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

/// The four sides of a picture as rectangles (left, top, right, bottom), `wide` pixels.
fn sides([w, h]: [u32; 2], wide: u32) -> [[i32; 4]; 4] {
    let wide = wide.min(w / 2).min(h / 2);
    [[0, 0, w, wide], [0, h - wide, w, h], [0, wide, wide, h - wide], [w - wide, wide, w, h - wide]].map(|side| side.map(|n| n as i32))
}

/// `vr.debug_view`: a blue border on the panel with the title's interface.
fn border(ctx: &'static VkContext, cmd: VkCommandBuffer, paint: &mut Option<OwnImage>, target: &Target) {
    if paint.is_none() {
        let usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
        *paint = OwnImage::new(ctx, [8, 8], VK_FORMAT_R8G8B8A8_UNORM, usage, VK_IMAGE_ASPECT_COLOR_BIT, "XR debug paint").ok();
        let Some(made) = &*paint else { return };
        barrier(ctx, cmd, made.to_general().as_slice());
        // SAFETY: the command buffer records outside a render pass, and the image is in GENERAL.
        unsafe {
            (ctx.dev.cmd_clear_color_image)(cmd, made.image, VK_IMAGE_LAYOUT_GENERAL, &VkClearColorValue { float32: [0.0, 0.3, 1.0, 1.0] }, 1, &made.range());
        }
    }
    let Some(paint) = &*paint else { return };
    let layout = |old, new| image_barrier(target.image, dlssg::COLOUR, old, new);
    barrier(ctx, cmd, &[layout(VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL)]);
    let layers = VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 };
    for [left, top, right, bottom] in sides(target.size, (target.size[1] / 270).max(4)) {
        if left >= right || top >= bottom {
            continue;
        }
        let region = VkImageBlit2 {
            sType: VK_STRUCTURE_TYPE_IMAGE_BLIT_2,
            pNext: std::ptr::null(),
            srcSubresource: layers,
            srcOffsets: [VkOffset3D::default(), VkOffset3D { x: 8, y: 8, z: 1 }],
            dstSubresource: layers,
            dstOffsets: [VkOffset3D { x: left, y: top, z: 0 }, VkOffset3D { x: right, y: bottom, z: 1 }],
        };
        // SAFETY: a recording command buffer; both images live past its fence and the region through the call.
        unsafe {
            ctx.blit_image(cmd, (paint.image, VK_IMAGE_LAYOUT_GENERAL), (target.image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL), &region, VK_FILTER_NEAREST);
        }
    }
    barrier(ctx, cmd, &[layout(VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL)]);
}

/// Whether the inset is shown now: always, or every other `seconds` to compare.
fn in_turn(seconds: f32, shown: &AtomicU64, what: &str) -> bool {
    if !(seconds > 0.0) {
        return true;
    }
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let turn = (START.get_or_init(std::time::Instant::now).elapsed().as_secs_f32() / seconds) as u64;
    if shown.swap(turn, Ordering::Relaxed) != turn {
        tracing::info!(shown = turn.is_multiple_of(2), "{what}");
    }
    turn.is_multiple_of(2)
}

impl Frame {
    pub(super) fn add_wait(&self, waits: &mut Waits) {
        if let Some(ready) = self.ready {
            wait_for_depth(waits, ready);
        }
    }

    pub(super) fn add_signal(&self, signals: &mut Signals) {
        if let Some((clock, _)) = DONE.get().filter(|_| self.point > 0) {
            signals.push(VkSemaphoreSubmitInfo::point(*clock, self.point));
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

type Waits = smallvec::SmallVec<[VkSemaphoreSubmitInfo; 4]>;
type Signals = smallvec::SmallVec<[VkSemaphoreSubmitInfo; 2]>;

fn wait_for_depth(waits: &mut Waits, (semaphore, value): (VkSemaphore, u64)) {
    if let Some(wait) = waits.iter_mut().find(|w| w.semaphore == semaphore) {
        wait.value = wait.value.max(value);
        wait.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
    } else {
        waits.push(VkSemaphoreSubmitInfo::point(semaphore, value));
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
        let mut waits = Waits::from_slice(&[acquire]);
        for value in [4, 8, 6] {
            wait_for_depth(&mut waits, (9, value));
        }
        assert_eq!(waits.len(), 2);
        assert_eq!((waits[0].semaphore, waits[0].value), (7, 0));
        assert_eq!((waits[1].semaphore, waits[1].value), (9, 8));
        assert_eq!(waits[1].stageMask, VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT);
    }

    #[test]
    fn a_border_is_the_whole_edge_once() {
        for size in [[64, 40], [5, 3], [1, 1]] {
            let sides = sides(size, 4);
            let mut times = vec![0; (size[0] * size[1]) as usize];
            for [left, top, right, bottom] in sides {
                for y in top..bottom {
                    for x in left..right {
                        times[(y * size[0] as i32 + x) as usize] += 1;
                    }
                }
            }
            assert!(times.iter().all(|n| *n <= 1), "{sides:?}");
        }
        assert_eq!(sides([64, 40], 4), [[0, 0, 64, 4], [0, 36, 64, 40], [0, 4, 4, 36], [60, 4, 64, 36]]);
    }

    #[test]
    fn a_stored_depth_is_a_distance() {
        for (near, far, inverted, at_near) in [(10000.0, 0.15, true, 1.0), (0.15, 10000.0, false, 0.0)] {
            assert!((distance(at_near, near, far, inverted) - 0.15).abs() < 1e-4);
            assert!(distance(1.0 - at_near, near, far, inverted) > 9000.0);
        }
        assert!((distance(0.15 / 12.0, 10000.0, 0.15, true) - 12.0).abs() < 0.05);
        assert_eq!([0.0, f32::NAN, 0.01].map(metres_of), [1.0, 1.0, 0.01]);
    }
}
