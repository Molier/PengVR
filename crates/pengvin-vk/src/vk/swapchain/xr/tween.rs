//! `[vr] tween`: the passes that reckon where everything of the newest picture is one refresh on, and the images they use.
//! The eyes are then drawn from that picture by the usual warp ([`Eye::moved`]).

use super::*;
use pengvin_xr::present::Between;

/// Texels a tile is wide and high; the shader's TILE.
const TILE: u32 = 16;

/// What the passes are given and write, all at the depth's size but `tiles`.
pub struct Way {
    pub cmd: VkCommandBuffer,
    pub motion: VkImageView,
    pub depth: VkImageView,
    pub values: Prepare,
    /// Which way the camera looked in the room, for this frame and the one before: the wearer's own turn alone.
    pub drawn: [[f32; 4]; 2],
    /// How much of the step from the frame before to go on.
    pub amount: f32,
    pub flow: VkImageView,
    pub tiles: VkImageView,
    pub solved: VkImageView,
    /// Moved depth, how far off the colour lies (depth texels), and whether it is made up.
    pub field: VkImageView,
}

type Record = fn(Way) -> Result<(), &'static str>;
static RECORD: OnceLock<Record> = OnceLock::new();

/// Installed by the GPU crate, which owns the shader.
pub fn install_between(record: Record) {
    let _ = RECORD.set(record);
}

/// One set is enough: the frames follow each other on one queue.
#[derive(Default)]
pub(super) struct Tween {
    images: Option<([Arc<OwnImage>; 4], [u32; 2])>,
}

impl Tween {
    /// The headset's images for the picture after this pair, when there is to be one.
    pub(super) fn ask(display: &mut Display, pair: &Pair, taken: &xr_depth::Taken) -> Option<Between> {
        let settings = pengvin_loader::settings::settings();
        if !settings.tween || RECORD.get().is_none() || !in_turn(settings.tween_compare_s) {
            return None;
        }
        let motion = taken.motion.as_ref()?;
        let (rendered, _) = taken.head.as_ref().filter(|(_, exact)| *exact)?;
        display
            .between(pair, rendered, &motion.before)
            .inspect_err(|error| {
                static ONCE: OnceLock<()> = OnceLock::new();
                if ONCE.set(()).is_ok() {
                    tracing::warn!(%error, "vr.tween: no images of the headset");
                }
            })
            .ok()?
    }

    /// Records the passes; the field's image is the caller's to hold.
    pub(super) fn make(&mut self, ctx: &'static VkContext, cmd: VkCommandBuffer, taken: &xr_depth::Taken, amount: f32) -> Result<[Arc<OwnImage>; 5], String> {
        let (motion, (rendered, _)) = taken.motion.as_ref().zip(taken.head.as_ref()).ok_or("no motion")?;
        let record = RECORD.get().ok_or("no pass")?;
        let size = taken.values.render;
        if !self.images.as_ref().is_some_and(|(_, made)| *made == size) {
            let make = |size, what| {
                OwnImage::new(ctx, size, VK_FORMAT_R16G16B16A16_SFLOAT, VK_IMAGE_USAGE_STORAGE_BIT, VK_IMAGE_ASPECT_COLOR_BIT, what).map(Arc::new)
            };
            let tiles = size.map(|n| n.div_ceil(TILE));
            self.images = Some(([make(size, "XR between: flow")?, make(tiles, "XR between: tiles")?, make(size, "XR between: solved")?, make(size, "XR between: field")?], size));
        }
        let ([flow, tiles, solved, field], _) = self.images.as_ref().expect("made above");
        let fresh: Vec<_> = [flow, tiles, solved, field].iter().filter_map(|image| image.to_general()).collect();
        barrier(ctx, cmd, &fresh);
        record(Way {
            cmd,
            motion: motion.image.view,
            depth: taken.depth.view,
            values: taken.values,
            drawn: [rendered.drawn, motion.before.drawn],
            amount,
            flow: flow.view,
            tiles: tiles.view,
            solved: solved.view,
            field: field.view,
        })?;
        Ok([flow, tiles, solved, field, &motion.image].map(Arc::clone))
    }
}

/// Whether it is shown now: always, or to compare every other `seconds`, by turns right behind the title's picture and a
/// good part of a refresh after it.
fn in_turn(seconds: f32) -> bool {
    if !(seconds > 0.0) {
        return true;
    }
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    static SHOWN: AtomicU64 = AtomicU64::new(u64::MAX);
    let turn = (START.get_or_init(std::time::Instant::now).elapsed().as_secs_f32() / seconds) as u64;
    if SHOWN.swap(turn, Ordering::Relaxed) != turn {
        let apart = turn % 4 == 2;
        pengvin_xr::present::space_between(apart);
        tracing::info!(shown = turn.is_multiple_of(2), apart, "vr.tween: compared");
    }
    turn.is_multiple_of(2)
}
