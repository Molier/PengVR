//! A title frame's near things as each eye sees them (`vr.near_stereo`), from the upscaler's record to the present that shows
//! the frame, with the frame's depth copy like [`super::xr_inset`].

use super::*;

/// Four half floats a pixel of the drawn picture: how near the first-person thing is that the left eye sees there, the
/// right eye, and the picture itself (negative: only beside one), all as stored depth above its value at infinity; and the
/// picture's stored depth with those things taken out.
#[derive(Clone, Default)]
pub struct Near {
    /// None in a frame that was drawn without them, or where nobody asked.
    pub image: Option<Arc<OwnImage>>,
    /// The next frame goes without them: what the eyes show of them now is to be kept.
    pub keep: bool,
    /// This one was drawn without them.
    pub away: bool,
    /// The title's motion vectors, for `vr.still_background`.
    pub motion: Option<Arc<OwnImage>>,
}

/// The present shows near things apart, and the head is still enough for a frame to show the last one's.
static STEADY: AtomicBool = AtomicBool::new(false);

pub(crate) fn say_steady(steady: bool) {
    STEADY.store(steady, Ordering::Relaxed);
}

pub fn steady() -> bool {
    STEADY.load(Ordering::Relaxed)
}

static NEXT: Mutex<Option<Near>> = Mutex::new(None);
static FRAMES: Mutex<Vec<(VkImage, Near)>> = Mutex::new(Vec::new());

/// For the frame whose upscaling is being recorded: its depth is copied next, on this thread, under the upscaler's lock.
pub fn offer(near: Option<Near>) {
    *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = near;
}

pub(super) fn attach(depth: VkImage) {
    let next = NEXT.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut frames = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    frames.retain(|(image, _)| *image != depth);
    if frames.len() > 2 * RING {
        frames.remove(0);
    }
    frames.extend(next.map(|near| (depth, near)));
}

/// The frame's, which the caller then holds until its present is done.
pub(super) fn take(depth: VkImage) -> Option<Near> {
    let mut frames = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    let at = frames.iter().position(|(image, _)| *image == depth)?;
    Some(frames.remove(at).1)
}
