//! `vr.near_stereo`, the picture's side: what `d3d12x::list::near_eyes` drew of a frame's first-person things, made ready for
//! the eyes' warp (`late_split.comp`, NEAR). One pass where the title upscales, over the drawn picture.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use vixr_core::stereo::late_split as maths;

use super::Upscale;
use super::late_split::{Pipeline, build, made, run};
use crate::d3d12x::list::near_eyes;
use crate::d3d12x::sync;
use crate::vk::dlssg::xr_inset::Pool;
use crate::vk::dlssg::xr_near::{self, Near};
use crate::vk::dlssg::{OwnImage, barrier, image_barrier};
use crate::vk::ffi::*;

pub(super) use near_eyes::eyes_are;

const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/near_pack.raw.spv"));

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Push {
    size: [u32; 2],
    /// From the near layer's stored depth to the title's.
    scale: f32,
}

/// The title's stored depth times the distance, as bits; 0: not one the warp of near things knows.
static TITLE: AtomicU32 = AtomicU32::new(0);

/// The projection of the upscaling about to be recorded.
pub(super) fn projection(p: &maths::Projection) {
    let (_, b) = maths::depth_terms(p);
    let known = p.inverted && b.is_finite() && b > 0.0;
    TITLE.store(if known { b.to_bits() } else { 0 }, Relaxed);
}

/// Which frames go without the near things (`vr.fresh_background_s`).
#[derive(Debug, Default, PartialEq)]
struct Turns {
    away: bool,
    last: Option<Instant>,
}

/// What a frame is in that.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Turn {
    /// As ever.
    Plain,
    /// The last one before a frame without.
    Keep,
    Away,
}

impl Turns {
    /// The frame that is upscaled now: `drawn` its near layer was, `steady` as [`xr_near::steady`].
    fn next(&mut self, seconds: f32, drawn: bool, steady: bool, now: Instant) -> Turn {
        if std::mem::take(&mut self.away) {
            self.last = Some(now);
            return Turn::Away;
        }
        let due = self.last.is_none_or(|last| now.saturating_duration_since(last).as_secs_f32() >= seconds);
        self.away = seconds > 0.0 && drawn && steady && due;
        if self.away { Turn::Keep } else { Turn::Plain }
    }
}

/// Says now and then how it goes.
fn tell(turn: Turn, left_out: u32) {
    static TOLD: Mutex<(Option<Instant>, [u32; 3], u32, [u64; 2])> = Mutex::new((None, [0; 3], 0, [0; 2]));
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    told.1[turn as usize] += 1;
    told.2 += left_out;
    let now = Instant::now();
    if now.duration_since(*told.0.get_or_insert(now)).as_secs() >= 10 {
        let counts = near_eyes::counts();
        let [plain, keep, away] = told.1;
        tracing::info!(frames = plain + keep + away, away, left_out = told.2, draws = counts[0] - told.3[0], lost = counts[1] - told.3[1], "vr.near_stereo: ten seconds");
        *told = (Some(now), [0; 3], 0, counts);
    }
}

/// Makes this frame's near layer ready and hands it to the present; none where the frame drew none.
pub(super) fn pack(u: &Upscale) {
    let motion = super::moving::copy(u);
    if !near_eyes::wanted() {
        near_eyes::leave_out(false);
        xr_near::offer(motion.is_some().then_some(Near { motion, ..Near::default() }));
        return;
    }
    static POOL: OnceLock<Mutex<Pool>> = OnceLock::new();
    let image = near_eyes::drawn().and_then(|layer| {
        let mut pool = POOL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
        record(u, &layer, &mut pool)
            .inspect_err(|error| {
                static ONCE: OnceLock<()> = OnceLock::new();
                if ONCE.set(()).is_ok() {
                    tracing::warn!(%error, "vr.near_stereo: not shown");
                }
            })
            .ok()
    });
    static TURNS: Mutex<Turns> = Mutex::new(Turns { away: false, last: None });
    let seconds = pengvin_loader::settings::settings().fresh_background_s;
    let mut turns = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    let turn = turns.next(seconds, image.is_some(), xr_near::steady(), Instant::now());
    let left_out = near_eyes::leave_out(turn == Turn::Keep);
    drop(turns);
    tell(turn, left_out);
    let some = image.is_some() || motion.is_some() || turn != Turn::Plain;
    xr_near::offer(some.then_some(Near { image, keep: turn == Turn::Keep, away: turn == Turn::Away, motion }));
}

fn record(u: &Upscale, layer: &near_eyes::Layer, pool: &mut Pool) -> Result<Arc<OwnImage>, String> {
    static MADE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    let pipeline = made(MADE.get_or_init(|| build(SPV, "VI-XR near things: apart from the rest of the depth")))?;
    let title = f32::from_bits(TITLE.load(Relaxed));
    if title == 0.0 {
        return Err("a depth it does not know".into());
    }
    let [_, _, depth] = u.inputs.as_ref().ok_or("no image of the depth")?;
    if depth.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
        return Err("the depth cannot be sampled".into());
    }
    let size = layer.size;
    if depth.desc.width < size[0] || depth.desc.height < size[1] || size[0] > 4096 {
        return Err(format!("a depth of {}x{} for {size:?} drawn", depth.desc.width, depth.desc.height));
    }
    let ctx = crate::d3d12x::backend::get().ok_or("no Vulkan backend")?.ctx;
    let image = pool.get(ctx, size, VK_FORMAT_R16G16B16A16_SFLOAT, VK_IMAGE_USAGE_STORAGE_BIT, "XR near things")?;
    barrier(ctx, u.cmd, &[image_barrier(image.image, image.range(), VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL)]);
    let push = Push { size, scale: title / layer.near };
    let views = [layer.image.view, depth.depth_view.unwrap_or(depth.default_view), image.view, layer.image.view, layer.image.view];
    // A group a row.
    run(u.cmd, pipeline, views, &push, &[[0, 0, 1, size[1]]], |_, _| ())?;
    barrier(ctx, u.cmd, &[]);
    sync::hold(u.cmd, (std::sync::Arc::clone(&layer.image), std::sync::Arc::clone(&image), std::sync::Arc::clone(depth)));
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        tracing::info!(?push, half = layer.half, "vr.near_stereo: the first frame with its near things apart");
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_frame_goes_without_when_it_is_time_and_the_head_is_still() {
        let start = Instant::now();
        let at = |ms: u64| start + std::time::Duration::from_millis(ms);
        let mut turns = Turns::default();
        assert_eq!(turns.next(0.0, true, true, at(0)), Turn::Plain, "off");
        assert_eq!(turns.next(2.0, true, false, at(10)), Turn::Plain, "the head turns");
        assert_eq!(turns.next(2.0, false, true, at(20)), Turn::Plain, "nothing near");
        assert_eq!(turns.next(2.0, true, true, at(30)), Turn::Keep);
        assert_eq!(turns.next(2.0, false, true, at(50)), Turn::Away);
        assert_eq!(turns.next(2.0, true, true, at(70)), Turn::Plain);
        assert_eq!(turns.next(2.0, true, true, at(2040)), Turn::Plain);
        assert_eq!(turns.next(2.0, true, true, at(2051)), Turn::Keep);
        // Turned off in between, the frame already begun still counts.
        assert_eq!(turns.next(0.0, true, true, at(2070)), Turn::Away);
        assert_eq!(turns.next(0.0, true, true, at(9000)), Turn::Plain);
    }
}
