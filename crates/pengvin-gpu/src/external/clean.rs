//! VI-XR: the title's drawn colour, cleaned before any upscaler reads it (`[vr] clean_colour`, `[vr] spark_limit`), and
//! counted once a second. The shader has the reasons.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use super::{DXGI_R16G16B16A16_FLOAT, FFX_R16G16B16A16_FLOAT, Image, handle, image, new_image};
use crate::d3d12x::{backend, sync};
use crate::vk::NativeImage;
use crate::vk::compute::Storage;
use crate::vk::context::VkBufferAlloc;
use crate::vk::ffi::*;

const GROUP: u32 = 8;
const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/clean.raw.spv"));

struct Counts {
    /// Three words the shader only ever adds to; read while it runs, so a second's end may be a frame off.
    buffer: VkBufferAlloc,
    last: [u32; 3],
    frames: u32,
    since: Instant,
}

static COUNTS: Mutex<Option<Counts>> = Mutex::new(None);
static IMAGE: Mutex<Option<Arc<NativeImage>>> = Mutex::new(None);

fn count(ctx: &'static crate::vk::context::VkContext) -> Result<VkBuffer, String> {
    let mut held = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_none() {
        let host = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        let buffer = ctx.create_buffer(12, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, host, false).map_err(|e| e.to_string())?;
        if buffer.mapped.is_null() {
            return Err("the counts are not mapped".into());
        }
        // SAFETY: mapped, twelve bytes long, and no card work knows it yet.
        unsafe { buffer.mapped.cast::<[u32; 3]>().write_volatile([0; 3]) };
        *held = Some(Counts { buffer, last: [0; 3], frames: 0, since: Instant::now() });
    }
    let counts = held.as_mut().unwrap();
    let seconds = counts.since.elapsed().as_secs_f32();
    if seconds >= 1.0 {
        // SAFETY: mapped and coherent; the card adds to aligned words.
        let now = unsafe { counts.buffer.mapped.cast::<[u32; 3]>().read_volatile() };
        let [broken, below, sparks] = [0, 1, 2].map(|i| now[i].wrapping_sub(counts.last[i]) as f32 / counts.frames.max(1) as f32);
        tracing::info!(frames = counts.frames, broken, below, sparks, "vr.clean_colour: per second, pixels a frame");
        counts.last = now;
        counts.frames = 0;
        counts.since = Instant::now();
    }
    counts.frames += 1;
    Ok(counts.buffer.buffer)
}

/// Records the cleaning of `source`; the image to read in its place, or `None` when it is off or not of the one format.
pub(super) fn record(cmd: VkCommandBuffer, source: &Arc<NativeImage>, colour: &Image) -> Result<Option<Image>, String> {
    let cfg = pengvin_loader::settings::settings();
    if !cfg.openxr || !cfg.clean_colour || !crate::vk::swapchain::xr::newer() {
        return Ok(None);
    }
    let [_, format, width, height, ..] = colour.description;
    if format != FFX_R16G16B16A16_FLOAT || source.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
        return Ok(None);
    }
    let ctx = backend::get().ok_or("no Vulkan backend")?.ctx;
    let target = {
        let mut held = IMAGE.lock().unwrap_or_else(|e| e.into_inner());
        if !held.as_ref().is_some_and(|i| [i.desc.width, i.desc.height] == [width, height]) {
            // Lists on their way hold the old one.
            *held = new_image(width, height, DXGI_R16G16B16A16_FLOAT, "the cleaned colour");
        }
        held.clone().ok_or("no image for it")?
    };
    let view = target.typed_storage_view().map_err(|e| format!("view: {e}"))?;
    static PASS: OnceLock<Result<Storage<2, 1, 1, 1>, String>> = OnceLock::new();
    let pass = PASS.get_or_init(|| Storage::new(ctx, SPV, "VI-XR: the drawn colour cleaned").map_err(|e| e.to_string()))
        .as_ref().map_err(Clone::clone)?;
    let counts = count(ctx)?;
    let limit = if cfg.spark_limit.is_finite() { cfg.spark_limit.max(0.0) } else { 0.0 };
    sync::memory_barrier(cmd);
    // SAFETY: a recording command buffer; the images are in GENERAL and held, the counts live as long as the device.
    unsafe {
        pass.dispatch(cmd, [source.default_view, view], [counts], [limit.to_bits()], [width.div_ceil(GROUP), height.div_ceil(GROUP), 1]);
    }
    sync::memory_barrier(cmd);
    sync::hold(cmd, (Arc::clone(source), Arc::clone(&target)));
    Ok(Some(image(&handle(&target), FFX_R16G16B16A16_FLOAT, 0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vk::VkContext;
    use crate::vk::dlssg::{OwnImage, barrier};

    #[test]
    #[ignore = "hardware: a Vulkan GPU"]
    fn broken_pixels_take_their_neighbours_and_sparks_are_held() {
        const ONE: u16 = 0x3c00;
        let ctx = VkContext::global().expect("Vulkan");
        let host = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        let colour = VK_IMAGE_ASPECT_COLOR_BIT;
        let size = [16u32, 16];
        let mut texels = vec![[ONE; 4]; 256];
        texels[16 * 2 + 2] = [0x7e00, ONE, ONE, ONE]; // no number
        texels[16 * 2 + 10] = [0x7c00, 0, 0, ONE]; // infinite
        texels[16 * 10 + 2] = [0xbc00, ONE, ONE, 0x7e00]; // red below nothing, alpha no number
        texels[16 * 10 + 10] = [0x6400, 0x6400, 0x6400, ONE]; // 1024: a spark
        let bytes: Vec<u8> = texels.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        let usage = VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        let [from, to] = [(), ()].map(|()| OwnImage::new(ctx, size, VK_FORMAT_R16G16B16A16_SFLOAT, usage, colour, "test").unwrap());
        let upload = ctx.create_buffer(bytes.len() as u64, VK_BUFFER_USAGE_TRANSFER_SRC_BIT, host, false).unwrap();
        // SAFETY: mapped and as long as `bytes`.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), upload.mapped, bytes.len()) };
        let read = ctx.create_buffer(bytes.len() as u64, VK_BUFFER_USAGE_TRANSFER_DST_BIT, host, false).unwrap();
        let counts = ctx.create_buffer(12, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, host, false).unwrap();
        // SAFETY: mapped, twelve bytes.
        unsafe { counts.mapped.cast::<[u32; 3]>().write_volatile([0; 3]) };
        let whole = VkBufferImageCopy2::packed(0, VkImageSubresourceLayers::single(colour, 0, 0), [size[0], size[1], 1]);
        let pass = Storage::<2, 1, 1, 1>::new(ctx, SPV, "test").unwrap();
        ctx.submit_one_shot(ctx.compute_queue(), |cmd| {
            barrier(ctx, cmd, &[&from, &to].into_iter().filter_map(OwnImage::to_general).collect::<Vec<_>>());
            unsafe { ctx.buffer_to_image(cmd, upload.buffer, (from.image, VK_IMAGE_LAYOUT_GENERAL), &[whole]) };
            barrier(ctx, cmd, &[]);
            unsafe { pass.dispatch(cmd, [from.view, to.view], [counts.buffer], [8f32.to_bits()], [2, 2, 1]) };
            barrier(ctx, cmd, &[]);
            unsafe { ctx.image_to_buffer(cmd, (to.image, VK_IMAGE_LAYOUT_GENERAL), read.buffer, &[whole]) };
            barrier(ctx, cmd, &[]);
            Ok(())
        })
        .unwrap();
        // SAFETY: the submission is done; both buffers are mapped and as long as read here.
        let (got, counted) = unsafe { (std::slice::from_raw_parts(read.mapped.cast::<[u16; 4]>(), 256), counts.mapped.cast::<[u32; 3]>().read_volatile()) };
        assert_eq!(counted, [2, 1, 1]);
        assert_eq!(got[16 * 2 + 2][..3], [ONE; 3]);
        assert_eq!(got[16 * 2 + 10][..3], [ONE; 3]);
        assert_eq!(got[16 * 10 + 2], [0, ONE, ONE, 0]);
        // Eight times its neighbours, to the last bit or so of a half.
        assert!(got[16 * 10 + 10][..3].iter().all(|v| v.abs_diff(0x4800) <= 1), "{:x?}", got[16 * 10 + 10]);
        assert_eq!(got[0], [ONE; 4]);
    }
}
