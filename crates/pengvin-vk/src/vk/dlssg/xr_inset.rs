//! The inset of a title frame, from the upscaler's record to the present that shows the frame: it goes with the frame's
//! depth copy, whose image names one frame ([`super::xr_depth`]).

use super::*;
use pengvin_loader::stereo::LateSplit;

/// A box of the frame's picture, made finer than the rest, before the title's post.
#[derive(Clone)]
pub struct Inset {
    pub image: Arc<OwnImage>,
    /// The title's own upscaled picture round the box, before its post, and its first pixel in that picture.
    pub before: Arc<OwnImage>,
    pub before_at: [u32; 2],
    /// The whole upscaled picture's size: the finished one must have it too.
    pub picture: [u32; 2],
    /// The box's corner in the picture, and its pixels to one of the picture's.
    pub at: [f32; 2],
    pub scale: [f32; 2],
}

static NEXT: Mutex<Option<Inset>> = Mutex::new(None);
static FRAMES: Mutex<Vec<(VkImage, Inset)>> = Mutex::new(Vec::new());

/// Uses the same tagged camera as the matching depth copy.
pub fn theatre(near: f32, far: f32) -> bool {
    pengvin_xr::head::seen(near, far).is_some_and(|(pose, _)| pose.theatre)
}

/// Whether the headset is shown a picture an inset could be in.
pub fn wanted() -> Option<&'static VkContext> {
    let settings = pengvin_loader::settings::settings();
    if !settings.openxr || settings.late_split != LateSplit::Sbs || !settings.inset {
        return None;
    }
    crate::console_side::made_context().filter(|ctx| ctx.xr.is_some())
}

/// For the frame whose upscaling is being recorded: its depth is copied next, on this thread, under the upscaler's lock.
pub fn offer(inset: Option<Inset>) {
    *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = inset;
}

pub(super) fn attach(depth: VkImage) {
    let next = NEXT.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut frames = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    frames.retain(|(image, _)| *image != depth);
    if frames.len() > 2 * RING {
        frames.remove(0);
    }
    frames.extend(next.map(|inset| (depth, inset)));
}

/// The frame's inset, which the caller then holds until its present is done.
pub(super) fn take(depth: VkImage) -> Option<Inset> {
    let mut frames = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    let at = frames.iter().position(|(image, _)| *image == depth)?;
    Some(frames.remove(at).1)
}

/// The place in the picture of the frame being recorded where the wearer looks, as tangents of the title's camera, and how
/// old that gaze is, milliseconds; the view's middle without a gaze. The planes name the frame.
pub fn looked_at(near: f32, far: f32) -> ([f32; 2], Option<f32>) {
    let settings = pengvin_loader::settings::settings();
    match pengvin_xr::head::seen(near, far).filter(|_| settings.head_pose.any()) {
        Some((frame, _)) => pengvin_xr::gaze::in_picture(&frame, settings.inset_gaze),
        None => ([0.0; 2], None),
    }
}

/// Images that frames on their way hold: one is used again when nothing holds it any more.
#[derive(Default)]
pub struct Pool(Vec<Arc<OwnImage>>);

impl Pool {
    pub fn get(&mut self, ctx: &'static VkContext, size: [u32; 2], format: VkFormat, usage: VkFlags, what: &str) -> Result<Arc<OwnImage>, String> {
        self.0.retain(|image| image.fits(size, format) || Arc::strong_count(image) > 1);
        if let Some(image) = self.0.iter().find(|image| image.fits(size, format) && Arc::strong_count(image) == 1) {
            return Ok(Arc::clone(image));
        }
        if self.0.len() >= 2 * RING {
            return Err(format!("{what}: every image is in use"));
        }
        let made = Arc::new(OwnImage::new(ctx, size, format, usage, VK_IMAGE_ASPECT_COLOR_BIT, what)?);
        self.0.push(Arc::clone(&made));
        Ok(made)
    }
}
