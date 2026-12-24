//! The second upscaler of `[vr] inset`: AMD's own again, over a box of what the title gave the first.

use std::time::Instant;

use pengvin_gpu::external::inset::{Maker, maths, maths::Inset};
use pengvin_gpu::external::{Image, Upscale};
use pengvin_gpu::vk::dlssg::xr_inset;

use super::*;

const DISPLAY_RESOLUTION_MOTION: u32 = 1 << 1;

#[derive(Default)]
pub(super) struct Second {
    amd: Option<(Amd, Key)>,
    maker: Maker,
    /// Last frame's box, whose history the context holds.
    last: Option<Inset>,
    stats: Stats,
}

/// What a context is made for.
#[derive(Clone, Copy, PartialEq)]
struct Key {
    shape: maths::Shape,
    fsr3: bool,
    generation: u32,
}

#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    frames: u32,
    moves: u32,
    resets: u32,
    gaze: u32,
    age_ms: f32,
}

impl Second {
    /// Gives up the context; the caller keeps it until no list holds it.
    pub(super) fn retire(&mut self) -> Option<Retired> {
        self.last = None;
        self.amd.take().map(|(amd, _)| Retired::Amd(amd))
    }

    /// Records the box's upscaling behind the title's and hands it to the present. `settings` are what the title's was given.
    pub(super) fn record(&mut self, host: &Host, u: &Upscale, title: &DispatchUpscale, settings: [u32; 10], create: CreateUpscale, fsr3: bool, retired: &mut Vec<Retired>, flow: Option<u64>) {
        let made = match xr_inset::wanted() {
            Some(ctx) => self.make(host, ctx, u, title, settings, create, fsr3, retired, flow),
            None => {
                retired.extend(self.retire());
                Ok(None)
            }
        };
        if !matches!(made, Ok(Some(_))) {
            self.last = None;
        }
        xr_inset::offer(made.unwrap_or_else(|why| {
            once!(warn, why, "vr.inset: none");
            None
        }));
    }

    fn make(
        &mut self,
        host: &Host,
        ctx: &'static pengvin_gpu::vk::context::VkContext,
        u: &Upscale,
        title: &DispatchUpscale,
        settings: [u32; 10],
        create: CreateUpscale,
        fsr3: bool,
        retired: &mut Vec<Retired>,
        flow: Option<u64>,
    ) -> Result<Option<xr_inset::Inset>, String> {
        if create.flags & DISPLAY_RESOLUTION_MOTION != 0 {
            return Err("the motion vectors are the output's size".into());
        }
        let f = |i: usize| f32::from_bits(settings[i]);
        if xr_inset::theatre(f(5), f(6)) {
            return Ok(None);
        }
        let (render, picture, fov_y) = (title.render_size, title.upscale_size, f(7));
        let wanted = pengvin_loader::settings::settings();
        // A scene's narrow lens is fine as it is. The context stays for the picture after it: making one takes a frame.
        let Some(shape) = maths::shape(render, picture, fov_y, wanted.inset_deg, wanted.inset_density) else {
            return Ok(None);
        };
        let key = Key { shape, fsr3, generation: models::generation() };
        if self.amd.as_ref().is_none_or(|(_, made)| *made != key) {
            retired.extend(self.retire());
            let amd = make_amd(host, CreateUpscale { max_render: shape.crop, max_output: shape.made(), ..create }, fsr3, Vec::new())
                .map_err(|code| format!("AMD's upscaler DLL refused the box's context (code {code})"))?;
            let degree = maths::px_per_deg(maths::focal(render, fov_y));
            tracing::info!(?shape, made = ?shape.made(), drawn_px_per_deg = degree, title_px_per_deg = degree * picture[1] as f32 / render[1] as f32,
                inset_px_per_deg = degree * shape.quarters as f32 / 4.0, "vr.inset: an upscaler for the box");
            self.amd = Some((amd, key));
        }
        let (amd, _) = self.amd.as_ref().ok_or("no context")?;
        let (looked, age_ms) = xr_inset::looked_at(f(5), f(6));
        let place = Inset::at(shape, render, fov_y, looked, self.last);
        let step = place.step(self.last);
        let reset = step.reset || settings[4] & 0xff != 0;
        self.stats.add(self.last.is_some_and(|last| last != place), reset, age_ms, place, looked);

        let cut = self.maker.cut(ctx, u, &place, [render, picture], title.motion_scale, step.shift, flow)?;
        let input = |i: &Image| Resource { resource: i.image as usize as *mut c_void, description: i.description, state: COMMON };
        let none = Resource { resource: null_mut(), description: [0; 8], state: COMMON };
        let mut dispatch = DispatchUpscale {
            list: pengvin_gpu::vk::tape::driver(u.cmd) as *mut c_void,
            resources: [
                input(&cut.color),
                input(&cut.depth),
                input(&cut.motion),
                u.exposure.as_ref().map_or(none, input),
                cut.reactive.as_ref().map_or(none, input),
                cut.transparency.as_ref().map_or(none, input),
                Resource { state: UNORDERED_ACCESS, ..input(&cut.output) },
            ],
            // The crop's vectors are in rendered pixels.
            motion_scale: [1.0; 2],
            render_size: shape.crop,
            upscale_size: shape.made(),
            settings,
            ..*title
        };
        dispatch.header.next = null_mut();
        dispatch.settings[4] = settings[4] & !0xff | u32::from(reset);
        dispatch.settings[7] = place.fov_y(render, fov_y).to_bits();
        pengvin_gpu::external::hold_upscaler(u.cmd, &amd.lifetime);
        let mut handle = amd.handle as *mut c_void;
        // SAFETY: the library's dispatch on images of ours and the title's exposure, in the title's recording command
        // buffer; the context is live and held.
        let code = unsafe { (host.dispatch)(&mut handle, &raw mut dispatch.header) };
        if code != OK {
            return Err(format!("AMD's upscaler DLL refused the box (code {code})"));
        }
        self.last = Some(place);
        Ok(Some(cut.inset))
    }
}

impl Stats {
    fn add(&mut self, moved: bool, reset: bool, age_ms: Option<f32>, place: Inset, looked: [f32; 2]) {
        self.frames += 1;
        self.moves += u32::from(moved);
        self.resets += u32::from(reset);
        self.gaze += u32::from(age_ms.is_some());
        self.age_ms += age_ms.unwrap_or(0.0);
        let now = Instant::now();
        let seconds = now.duration_since(*self.since.get_or_insert(now)).as_secs_f32();
        if seconds >= 1.0 {
            // The gaze is taken where the title's frame begins: from there to here, and then to the panel, is its age.
            tracing::info!(per_s = self.frames as f32 / seconds, moves = self.moves, resets = self.resets, by_gaze = self.gaze,
                gaze_age_ms = self.age_ms / self.gaze.max(1) as f32, origin = ?place.origin, ?looked, "vr.inset: per second");
            *self = Self { since: Some(now), ..Self::default() };
        }
    }
}
