//! Stereo 3 motion at the FSR boundary. Title resources stay unmodified.
//! The same queue records a resolve, then saves the one-tick field for the next eye.
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use pengvin_xr::head;
use vixr_core::stereo::{late_split::depth_terms, plate::{View, step}};

use super::{Image, Upscale, FFX_R16G16_FLOAT, FFX_TEXTURE2D};
use super::late_split::{GROUP, Pipeline, build, made, projection_from, run};
use crate::d3d12x::{backend, sync};
use crate::vk::dlssg::{OwnImage, barrier};
use crate::vk::ffi::*;

const FLOW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/stereo3.raw.spv"));
const KEEP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/stereo3_keep.raw.spv"));

/// Driver estimate across the local heaps, including concurrent allocations.
pub fn local_bytes() -> Option<u64> {
    let ctx = backend::get()?.ctx;
    let (_, usage) = ctx.heap_budgets()?;
    let heaps = &ctx.memory_properties;
    Some((0..heaps.memoryHeapCount as usize)
        .filter(|&i| heaps.memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT != 0)
        .map(|i| usage[i]).sum())
}

#[derive(Clone, Copy)]
pub struct Frame {
    pub eye: usize,
    pub ordinal: u32,
    epoch: u32,
    sampled: Instant,
    view: View,
    size: [u32; 2],
    jitter: [f32; 2],
    scale: [f32; 2],
    focal: f32,
    a: f32,
    inverse: f32,
}

impl Frame {
    pub fn tagged(size: [u32; 2], jitter: [f32; 2], scale: [f32; 2], [near, far, fov, metres]: [f32; 4], flags: u32) -> Option<Self> {
        let (r, true) = head::seen(near, far)? else { return None };
        let turn = r.turn?;
        let (rows, position) = r.camera?;
        let p = projection_from(near, far, fov, metres, flags);
        let (a, b) = depth_terms(&p);
        let focal = 0.5 * size[1] as f32 / (0.5 * fov).tan();
        // Render-size, non-jittered motion only. See dlss::raw_frame for the convention.
        if r.theatre || flags & 6 != 0 || size.contains(&0) || !(b > 0.0 && focal.is_finite() && focal > 0.0)
            || !jitter.iter().all(|j| j.abs() <= 1.0) || !scale.iter().all(|s| s.is_finite())
        {
            return None;
        }
        let inverse = 1.0 / (b * if metres > 0.0 { metres } else { 1.0 });
        Some(Self { eye: usize::from(turn.right), ordinal: turn.ordinal, epoch: r.epoch, sampled: r.sampled,
            view: View { rows, position }, size, jitter, scale, focal, a, inverse })
    }

    pub fn follows(self, last: Self) -> bool {
        // The title can shorten flow in rapid turns. Discard both histories on a snap,
        // teleport or a jump of the 32 m origin instead of reusing unrelated samples.
        let dot = self.view.rows[1].iter().zip(last.view.rows[1]).map(|(a, b)| a * b).sum::<f32>();
        let travel2 = self.view.position.iter().zip(last.view.position).map(|(a, b)| (a - b).powi(2)).sum::<f32>();
        dot > 10_f32.to_radians().cos() && travel2 < 4.0
            && self.ordinal == last.ordinal.wrapping_add(1) && self.eye != last.eye && self.epoch == last.epoch
            && self.size == last.size && (self.focal - last.focal).abs() < 0.01
            && (self.inverse - last.inverse).abs() < 0.001 * self.inverse
            && self.sampled.checked_duration_since(last.sampled).is_some_and(|dt| dt.as_millis() < 250)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    to_eye: [[f32; 4]; 3],
    size: [u32; 2],
    scale: [f32; 2],
    jitter: [f32; 2],
    lookup: [f32; 2],
    focal: f32,
    a: f32,
    inverse: f32,
    valid: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Save {
    size: [u32; 2],
    scale: [f32; 2],
}

#[derive(Default)]
pub struct Motion {
    images: Option<[Arc<OwnImage>; 2]>,
    last: [Option<Frame>; 2],
}

impl Motion {
    pub fn reset(&mut self) {
        self.last = [None; 2];
    }

    fn push(&self, now: Frame) -> Push {
        let [last, same] = self.last;
        let last = last.filter(|&l| now.follows(l));
        let transform = last.zip(same).filter(|(l, s)| l.follows(*s)).and_then(|(_, s)| step(&now.view, &s.view));
        let lookup = last.map_or([0.0; 2], |l| std::array::from_fn(|i| l.jitter[i] - now.jitter[i]));
        Push { to_eye: transform.unwrap_or_default(), size: now.size, scale: now.scale, jitter: now.jitter, lookup,
            focal: now.focal, a: now.a, inverse: now.inverse, valid: u32::from(transform.is_some()) }
    }

    /// The returned view and FFX image stay live through this command buffer. False means reset this eye.
    pub fn record(&mut self, u: &Upscale, now: Frame) -> Result<(Image, VkImageView, bool), String> {
        let ctx = backend::get().ok_or("no Vulkan backend")?.ctx;
        let [_, motion, depth] = u.inputs.as_ref().ok_or("missing motion or depth")?;
        if [motion, depth].iter().any(|i| i.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0)
            || [u.motion, u.depth].iter().any(|i| i.description[2] < now.size[0] || i.description[3] < now.size[1])
        {
            return Err("unavailable stereo inputs".into());
        }
        static RESOLVE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
        static SAVE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
        let resolve = made(RESOLVE.get_or_init(|| build(FLOW, "XR stereo3 motion")))?;
        let save = made(SAVE.get_or_init(|| build(KEEP, "XR stereo3 history")))?;
        if self.images.as_ref().is_none_or(|images| images[0].size() != now.size) {
            let new = |format, name| OwnImage::new(ctx, now.size, format, VK_IMAGE_USAGE_STORAGE_BIT, VK_IMAGE_ASPECT_COLOR_BIT, name).map(Arc::new);
            self.images = Some([new(VK_FORMAT_R16G16_SFLOAT, "XR stereo3 flow")?, new(VK_FORMAT_R16G16B16A16_SFLOAT, "XR stereo3 tick")?]);
            self.reset();
        }
        let [out, old] = self.images.as_ref().ok_or("no stereo images")?;
        let push = self.push(now);
        let init: Vec<_> = [out, old].iter().filter_map(|i| i.to_general()).collect();
        barrier(ctx, u.cmd, &init);
        let m = motion.default_view;
        let d = depth.depth_view.unwrap_or(depth.default_view);
        let [w, h] = now.size;
        let bands = [[0, 0, w.div_ceil(GROUP), h.div_ceil(GROUP)]];
        sync::hold(u.cmd, (Arc::clone(out), Arc::clone(old), Arc::clone(motion), Arc::clone(depth)));
        run(u.cmd, resolve, [m, d, out.view, old.view, m], &push, &bands, |_, _| ())?;
        run(u.cmd, save, [m, d, old.view, m, m], &Save { size: now.size, scale: now.scale }, &bands, |_, _| ())?;
        sync::memory_barrier(u.cmd);
        self.last = [Some(now), self.last[0]];
        let image = Image { image: out.image, description: [FFX_TEXTURE2D, FFX_R16G16_FLOAT, w, h, 1, 1, 0, 0] };
        Ok((image, out.view, push.valid != 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_needs_two_consecutive_camera_steps_and_uses_same_eye() {
        assert_eq!((size_of::<Push>(), size_of::<Save>()), (96, 16));
        let mut motion = Motion::default();
        let left = Frame { eye: 0, ordinal: 4, epoch: 1, sampled: Instant::now(),
            view: View { rows: [[1.,0.,0.], [0.,1.,0.], [0.,0.,1.]], position: [-0.032, 0., 0.] },
            size: [2048, 1360], jitter: [0.25, 0.], scale: [1.; 2], focal: 680., a: 0., inverse: 6.67 };
        let right = Frame { eye: 1, ordinal: 5, view: View { position: [0.032, 0., 0.], ..left.view }, jitter: [-0.25, 0.], ..left };
        let next = Frame { ordinal: 6, ..left };
        motion.last = [Some(right), None];
        assert_eq!(motion.push(next).valid, 0);
        motion.last[1] = Some(left);
        let push = motion.push(next);
        assert_eq!((push.valid, push.to_eye[0], push.lookup), (1, [1.,0.,0.,0.], [-0.5, 0.]));
        assert_eq!(motion.push(Frame { ordinal: 8, ..next }).valid, 0);
        assert_eq!(motion.push(Frame { epoch: 2, ..next }).valid, 0);
        let cut = Frame { view: View { position: [32., 0., 0.], ..next.view }, ..next };
        assert_eq!(motion.push(cut).valid, 0);
        let snap = Frame { view: View { rows: [[0.,1.,0.], [-1.,0.,0.], [0.,0.,1.]], ..next.view }, ..next };
        assert_eq!(motion.push(snap).valid, 0);
        motion.reset();
        assert_eq!(motion.push(next).valid, 0);
    }
}
