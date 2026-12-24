//! VI-XR inset: a box of the title's rendered picture upscaled a second time, finer than the rest, for where the
//! wearer looks (`[vr] inset`). [`Maker::cut`] makes the second upscaler's inputs from the title's, in the title's list;
//! [`finish`] gives the result the title's post at the present. The box is `vixr_core::fovea::inset`'s.
//!
//! Upscaling a crop through images of our own, with the box's move in the motion vectors, is how cyberpunk-vr-port does
//! it (f5a2684, MIT, Copyright (c) 2026 dariulone), rust/crates/cvr-gpu/src/foveated_gpu.rs; there the box is as fine as
//! the rest and comes before the post. Code is ours.

use std::sync::{Arc, OnceLock};

pub use vixr_core::fovea::inset as maths;

use super::late_split::{GROUP, Pipeline, build, made, run};
use super::{
    FFX_R11G11B10_FLOAT, FFX_R16G16_FLOAT, FFX_R16G16B16A16_FLOAT, FFX_R9G9B9E5_SHAREDEXP, FFX_TEXTURE2D, FFX_USAGE_DEPTHTARGET,
    FFX_USAGE_STENCILTARGET, FFX_USAGE_UAV, Image, Upscale,
};
use crate::d3d12x::sync;
use crate::vk::context::VkContext;
use crate::vk::dlssg::xr_inset::{Inset, Pool};
use crate::vk::dlssg::{OwnImage, barrier, image_barrier};
use crate::vk::ffi::*;
use crate::vk::swapchain::xr;

const MOTION_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/inset_motion.raw.spv"));
const POST_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/inset_post.raw.spv"));
/// Pixels of the title's picture kept round the box: the fit's widest reach, 9, and what a corner takes.
const ROUND: u32 = 12;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct MotionPush {
    size: [u32; 2],
    origin: [u32; 2],
    scale: [f32; 2],
    shift: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct PostPush {
    size: [u32; 2],
    before_size: [u32; 2],
    before_at: [u32; 2],
    origin: [i32; 2],
    source_size: [u32; 2],
    at: [f32; 2],
    scale: [f32; 2],
}

/// What the second upscaling reads and writes.
pub struct Cut {
    pub color: Image,
    pub depth: Image,
    pub motion: Image,
    pub reactive: Option<Image>,
    pub transparency: Option<Image>,
    pub output: Image,
    pub inset: Inset,
}

/// The crops, written anew every frame: the frames' upscalings follow each other on one queue. What leaves for the
/// present comes from pools.
#[derive(Default)]
pub struct Maker {
    crops: Vec<(&'static str, Arc<OwnImage>)>,
    made: Pool,
    before: Pool,
}

fn format_of(image: &Image) -> Result<(VkFormat, VkFlags), String> {
    let colour = |format| Ok((format, VK_IMAGE_ASPECT_COLOR_BIT));
    let [_, format, .., usage] = image.description;
    match format {
        FFX_R16G16B16A16_FLOAT => colour(VK_FORMAT_R16G16B16A16_SFLOAT),
        FFX_R11G11B10_FLOAT => colour(VK_FORMAT_B10G11R11_UFLOAT_PACK32),
        FFX_R9G9B9E5_SHAREDEXP => colour(VK_FORMAT_E5B9G9R9_UFLOAT_PACK32),
        super::FFX_R8_UNORM => colour(VK_FORMAT_R8_UNORM),
        super::FFX_R32_FLOAT if usage & FFX_USAGE_STENCILTARGET != 0 => Ok((VK_FORMAT_D32_SFLOAT_S8_UINT, VK_IMAGE_ASPECT_DEPTH_BIT)),
        super::FFX_R32_FLOAT if usage & FFX_USAGE_DEPTHTARGET != 0 => Ok((VK_FORMAT_D32_SFLOAT, VK_IMAGE_ASPECT_DEPTH_BIT)),
        super::FFX_R32_FLOAT => colour(VK_FORMAT_R32_SFLOAT),
        other => Err(format!("FidelityFX format {other}")),
    }
}

/// Moves an image to GENERAL whatever it held: it is written whole next.
fn anew(image: &OwnImage, format: VkFormat) -> VkImageMemoryBarrier2 {
    let mut range = image.range();
    if format == VK_FORMAT_D32_SFLOAT_S8_UINT {
        range.aspectMask |= VK_IMAGE_ASPECT_STENCIL_BIT;
    }
    image_barrier(image.image, range, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL)
}

/// `size` texels from `at` on, both images in GENERAL.
fn copy(ctx: &VkContext, cmd: VkCommandBuffer, from: VkImage, at: [u32; 2], to: VkImage, aspect: VkFlags, size: [u32; 2]) {
    let layers = VkImageSubresourceLayers { aspectMask: aspect, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 };
    let region = VkImageCopy2 {
        sType: VK_STRUCTURE_TYPE_IMAGE_COPY_2,
        pNext: std::ptr::null(),
        srcSubresource: layers,
        srcOffset: VkOffset3D { x: at[0] as i32, y: at[1] as i32, z: 0 },
        dstSubresource: layers,
        dstOffset: VkOffset3D::default(),
        extent: VkExtent3D { width: size[0], height: size[1], depth: 1 },
    };
    let info = VkCopyImageInfo2 {
        sType: VK_STRUCTURE_TYPE_COPY_IMAGE_INFO_2,
        pNext: std::ptr::null(),
        srcImage: from,
        srcImageLayout: VK_IMAGE_LAYOUT_GENERAL,
        dstImage: to,
        dstImageLayout: VK_IMAGE_LAYOUT_GENERAL,
        regionCount: 1,
        pRegions: &region,
    };
    // SAFETY: a recording command buffer outside a render pass; the callers keep `at + size` inside both images.
    unsafe { (ctx.dev.cmd_copy_image2)(cmd, &info) };
}

/// The title's pixels kept for the fit: the box in its picture and [`ROUND`] more, inside the picture.
fn round(at: [f32; 2], scale: [f32; 2], made: [u32; 2], picture: [u32; 2]) -> ([u32; 2], [u32; 2]) {
    let first: [u32; 2] = std::array::from_fn(|i| (at[i].max(0.0) as u32).saturating_sub(ROUND));
    let size = std::array::from_fn(|i| {
        let end = (at[i] + made[i] as f32 / scale[i]).ceil() as u32 + ROUND;
        // One size wherever the box is, or a new image would be made at each edge.
        let most = (made[i] as f32 / scale[i]).ceil() as u32 + 2 * ROUND + 1;
        most.min(picture[i]).min(picture[i] - first[i]).min(end.max(first[i] + most) - first[i])
    });
    (first, size)
}

impl Maker {
    fn crop(&mut self, ctx: &'static VkContext, what: &'static str, size: [u32; 2], format: VkFormat, aspect: VkFlags) -> Result<Arc<OwnImage>, String> {
        if let Some((_, image)) = self.crops.iter().find(|(name, image)| *name == what && image.size() == size) {
            return Ok(Arc::clone(image));
        }
        // A list on its way holds the old one.
        self.crops.retain(|(name, _)| *name != what);
        let usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | if format == VK_FORMAT_R16G16_SFLOAT { VK_IMAGE_USAGE_STORAGE_BIT } else { 0 };
        let image = Arc::new(OwnImage::new(ctx, size, format, usage, aspect, what)?);
        self.crops.push((what, Arc::clone(&image)));
        Ok(image)
    }

    /// Records the crops of `u`'s inputs and what the present needs later. The title's upscaling is recorded already.
    pub fn cut(
        &mut self,
        ctx: &'static VkContext,
        u: &Upscale,
        place: &maths::Inset,
        [render, picture]: [[u32; 2]; 2],
        motion_scale: [f32; 2],
        shift: [f32; 2],
        stereo_flow: Option<VkImageView>,
    ) -> Result<Cut, String> {
        let size = place.shape.crop;
        for (name, image) in [("colour", &u.color), ("depth", &u.depth), ("motion", &u.motion)] {
            let whole = [image.description[2], image.description[3]];
            if (0..2).any(|i| whole[i] < render[i]) {
                return Err(format!("the {name} is {whole:?}, less than the {render:?} drawn"));
            }
        }
        let written = [u.output.description[2], u.output.description[3]];
        if written != picture {
            return Err(format!("the title upscales to {picture:?} of {written:?}"));
        }
        let [_, motion_from, _] = u.inputs.as_ref().ok_or("no image of the motion vectors")?;
        let motion_from = Arc::clone(motion_from);
        if motion_from.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
            return Err("the motion vectors cannot be sampled".into());
        }

        let motion = self.crop(ctx, "XR inset motion", size, VK_FORMAT_R16G16_SFLOAT, VK_IMAGE_ASPECT_COLOR_BIT)?;
        let mut fresh = vec![anew(&motion, VK_FORMAT_R16G16_SFLOAT)];
        let mut copies = Vec::new();
        let mut held = vec![Arc::clone(&motion)];
        let mut take = |this: &mut Self, what, from: &Image| -> Result<Image, String> {
            let (format, aspect) = format_of(from)?;
            let to = this.crop(ctx, what, size, format, aspect)?;
            fresh.push(anew(&to, format));
            copies.push((from.image, place.origin, to.image, aspect, size));
            let mut description = from.description;
            [description[2], description[3]] = size;
            let image = Image { image: to.image, description };
            held.push(to);
            Ok(image)
        };
        let color = take(self, "XR inset colour", &u.color)?;
        let depth = take(self, "XR inset depth", &u.depth)?;
        let same = |image: &&Image| (0..2).all(|i| image.description[2 + i] >= render[i]);
        let reactive = u.reactive.as_ref().filter(same).map(|image| take(self, "XR inset reactive mask", image)).transpose()?;
        let transparency = u.transparency.as_ref().filter(same).map(|image| take(self, "XR inset transparency mask", image)).transpose()?;

        let made = place.shape.made();
        let (at, scale) = place.placed(render, picture);
        let image = self.made.get(ctx, made, VK_FORMAT_R16G16B16A16_SFLOAT, VK_IMAGE_USAGE_STORAGE_BIT, "XR inset")?;
        let (before_at, before_size) = round(at, scale, made, picture);
        let (format, aspect) = format_of(&u.output)?;
        let before = self.before.get(ctx, before_size, format, VK_IMAGE_USAGE_TRANSFER_DST_BIT, "XR inset's surroundings")?;
        fresh.extend([anew(&image, VK_FORMAT_R16G16B16A16_SFLOAT), anew(&before, format)]);
        copies.push((u.output.image, before_at, before.image, aspect, before_size));

        sync::memory_barrier(u.cmd);
        barrier(ctx, u.cmd, &fresh);
        for (from, at, to, aspect, size) in copies {
            copy(ctx, u.cmd, from, at, to, aspect, size);
        }
        static MOTION: OnceLock<Result<Pipeline, String>> = OnceLock::new();
        let pass = made_pipeline(&MOTION, MOTION_SPV, "VI-XR inset: the crop's motion vectors")?;
        // The stereo resolve already scaled its vectors to render pixels and holds this view on the same list.
        let scale = if stereo_flow.is_some() { [1.0; 2] } else { motion_scale };
        let push = MotionPush { size, origin: place.origin, scale, shift };
        let from = stereo_flow.unwrap_or(motion_from.default_view);
        run(u.cmd, pass, [from, from, motion.view, from, from], &push, &[[0, 0, size[0].div_ceil(GROUP), size[1].div_ceil(GROUP)]], |_, _| ())?;
        sync::memory_barrier(u.cmd);
        held.extend([Arc::clone(&image), Arc::clone(&before)]);
        sync::hold(u.cmd, (held, motion_from));

        let ours = |image: &OwnImage, format, usage| Image {
            image: image.image,
            description: [FFX_TEXTURE2D, format, image.size()[0], image.size()[1], 1, 1, 0, usage],
        };
        Ok(Cut {
            color,
            depth,
            motion: ours(&motion, FFX_R16G16_FLOAT, 0),
            reactive,
            transparency,
            output: ours(&image, FFX_R16G16B16A16_FLOAT, FFX_USAGE_UAV),
            inset: Inset { image, before, before_at, picture, at, scale },
        })
    }
}

fn made_pipeline(at: &'static OnceLock<Result<Pipeline, String>>, spv: &'static [u8], what: &'static str) -> Result<&'static Pipeline, &'static str> {
    made(at.get_or_init(|| build(spv, what)))
}

/// The frame's inset with the title's post, into `finish.output`.
pub(super) fn finish(finish: xr::Finish<'_>) -> Result<(), &'static str> {
    let xr::Finish { cmd, scene, inset, output } = finish;
    let image = scene.image;
    if image.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
        return Err("XR scene cannot be sampled");
    }
    let [x, y, ..] = scene.source.unwrap_or([0; 4]);
    let push = PostPush {
        size: inset.image.size(),
        before_size: inset.before.size(),
        before_at: inset.before_at,
        origin: [x, y],
        source_size: inset.picture,
        at: inset.at,
        scale: inset.scale,
    };
    static POST: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    let pass = made_pipeline(&POST, POST_SPV, "VI-XR inset: finished as the title finished the rest")?;
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        tracing::info!(?push, "vr.inset: the first shown");
    }
    let views = [image.default_view, inset.before.view, output, inset.image.view, inset.image.view];
    run(cmd, pass, views, &push, &[[0, 0, push.size[0].div_ceil(GROUP), push.size[1].div_ceil(GROUP)]], |_, _| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_round_the_box_is_inside_the_picture_and_holds_the_box() {
        let picture = [3840, 2560];
        for at in [[0.0, 0.0], [1416.0, 776.0], [2831.5, 1551.5], [2832.0, 1552.0], [5.0, 1540.0]] {
            let (first, size) = round(at, [1.5; 2], [1512; 2], picture);
            for i in 0..2 {
                assert!(first[i] + size[i] <= picture[i], "{at:?} {first:?} {size:?}");
                assert!(first[i] as f32 <= at[i] && (first[i] + size[i]) as f32 >= (at[i] + 1008.0).min(picture[i] as f32));
            }
        }
        // The same image serves wherever the box is, away from the far edges.
        assert_eq!(round([20.0, 20.0], [1.5; 2], [1512; 2], picture).1, round([1416.0, 776.0], [1.5; 2], [1512; 2], picture).1);
    }

    #[test]
    fn the_constants_are_as_the_shaders_have_them() {
        assert_eq!((size_of::<MotionPush>(), size_of::<PostPush>()), (32, 56));
    }
}
