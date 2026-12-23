//! The title's interface (menus, HUD, prompts), which it presents as a picture of its own over the scene: a
//! see-through panel two metres ahead that glides after the head ([`Follow`]). The host copies the picture's bytes as
//! they are; the swapchain names them sRGB.

use std::sync::Arc;
use std::time::Instant;

use ash::vk;
use openxr as xr;
use vixr_core::comfort::follow::Follow;
use vixr_core::motion::steer;
use vixr_core::stereo::orient::qrot;

use crate::head::Pose;
use crate::pacer::QueueLock;
use crate::present::{Eye, Target};
use crate::{G, XrError, swapchain};

/// Metres ahead.
pub(crate) const AWAY: f32 = 2.0;

/// The interface of this present: its size, its Vulkan format, and how wide to show it, degrees.
#[derive(Clone, Copy, Debug)]
pub struct Picture {
    /// The presenter can sample this plane when composing a flat picture.
    pub sampled: bool,
    pub size: [u32; 2],
    pub format: u32,
    pub wide_deg: f32,
    /// Its place on the title's screen: left, top, right, bottom, 0 to 1.
    pub placement: [f32; 4],
    /// The screen's width by its height.
    pub aspect: f32,
}

/// The swapchains the interface goes into: one for each set of the eyes', made when that set is first used.
pub(crate) struct Interface {
    chains: Vec<Eye>,
    /// Their size and format.
    made: Option<([u32; 2], u32)>,
    /// Of other sizes; frames in flight may still write them.
    old: Vec<Eye>,
    /// While the last frame had an interface.
    panel: Option<Panel>,
    refused: bool,
}

/// One picture of the interface.
#[derive(Clone)]
pub(crate) struct Panel {
    pub chain: Arc<xr::Swapchain<G>>,
    extent: [u32; 2],
    /// Its size in metres and its centre from the panel's, right and up.
    size: [f32; 2],
    at: [f32; 2],
}

/// Where the panel hangs; stepped by whoever ends the headset's frames.
pub(crate) struct Place {
    follow: Follow,
    stepped: Option<Instant>,
    pose: xr::Posef,
}

/// The format whose bytes are `format`'s, read as sRGB.
fn as_srgb(format: u32) -> Option<u32> {
    let same = match vk::Format::from_raw(format as i32) {
        vk::Format::R8G8B8A8_UNORM | vk::Format::R8G8B8A8_SRGB => vk::Format::R8G8B8A8_SRGB,
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => vk::Format::B8G8R8A8_SRGB,
        _ => return None,
    };
    Some(same.as_raw() as u32)
}

pub(crate) fn metres(wide_deg: f32) -> f32 {
    2.0 * AWAY * (wide_deg.clamp(20.0, 110.0).to_radians() * 0.5).tan()
}

/// The picture's size on the panel in metres, and its centre from the panel's, right and up.
fn on_panel(picture: &Picture) -> ([f32; 2], [f32; 2]) {
    let wide = metres(picture.wide_deg);
    let high = wide / picture.aspect.clamp(0.5, 4.0);
    let [left, top, right, bottom] = picture.placement;
    ([(right - left) * wide, (bottom - top) * high], [((left + right) * 0.5 - 0.5) * wide, (0.5 - (top + bottom) * 0.5) * high])
}

impl Interface {
    pub fn new() -> Self {
        Self { chains: Vec::new(), made: None, old: Vec::new(), panel: None, refused: false }
    }

    /// An image of `set` to copy `picture` into; `None` when its bytes are not ones the headset takes. `queue` as in
    /// [`Eye::acquire`].
    pub fn acquire(
        &mut self,
        session: &xr::Session<G>,
        picture: &Picture,
        set: usize,
        queue: Option<&QueueLock>,
    ) -> Result<Option<Target>, XrError> {
        self.panel = None;
        let format = as_srgb(picture.format).filter(|_| picture.size.iter().all(|&n| n > 0));
        let Some(format) = format.filter(|_| !self.refused) else {
            return Ok(None);
        };
        if self.made != Some((picture.size, format)) {
            if !swapchain::formats(session)?.contains(&format) {
                tracing::warn!(?picture, "vr.interface: the headset takes no such picture; none is shown");
                self.refused = true;
                return Ok(None);
            }
            self.old.append(&mut self.chains);
            self.made = Some((picture.size, format));
        }
        while self.chains.len() <= set {
            self.chains.push(Eye::new(session, format, picture.size)?);
        }
        let eye = &mut self.chains[set];
        let target = eye.acquire([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0.0, queue)?;
        let (size, at) = on_panel(picture);
        self.panel = Some(Panel { chain: Arc::clone(&eye.chain), extent: eye.size(), size, at });
        Ok(Some(target))
    }

    /// Nothing to show from this frame on.
    pub fn hide(&mut self) {
        self.panel = None;
    }

    pub fn panel(&self) -> Option<Panel> {
        self.panel.clone()
    }

    pub fn release(&mut self) -> Result<(), XrError> {
        self.chains.iter_mut().try_for_each(Eye::release)
    }

    /// Whoever shows the image releases it.
    pub fn give(&mut self) {
        self.chains.iter_mut().for_each(Eye::give);
    }
}

impl Place {
    pub fn new() -> Self {
        Self { follow: Follow::default(), stepped: None, pose: xr::Posef::IDENTITY }
    }

    /// Where the panel is for a head at `head`, in the head's space.
    pub fn follow(&mut self, head: Pose) {
        let now = Instant::now();
        let dt = self.stepped.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32());
        let Some([yaw, _]) = steer::angles(qrot(head.orientation, [0.0, 0.0, -1.0])) else { return };
        let (from, yaw) = self.follow.step(head.position, yaw, dt);
        let ahead = steer::direction([yaw, 0.0]);
        let (s, c) = (yaw * 0.5).sin_cos();
        self.pose = xr::Posef {
            orientation: xr::Quaternionf { x: 0.0, y: s, z: 0.0, w: c },
            position: xr::Vector3f {
                x: from[0] + ahead[0] * AWAY,
                y: from[1] + ahead[1] * AWAY,
                z: from[2] + ahead[2] * AWAY,
            },
        };
    }

    /// The space jumped or the player asked for a new centre.
    pub fn reset(&mut self) {
        self.follow.reset();
    }

    pub fn pose(&self) -> xr::Posef {
        self.pose
    }
}

impl Panel {
    /// Its size in metres, when it is the whole screen's.
    pub fn whole(&self) -> Option<[f32; 2]> {
        (self.at == [0.0; 2]).then_some(self.size)
    }

    /// The panel at `hangs`; while the title's aim is elsewhere (`aim`: its place, turned to the eye, and metres away),
    /// with the middle cut out and, when its crosshair is asked for, hung there as large as it looked on the panel.
    pub fn layers<'a>(
        &'a self,
        hangs: xr::Posef,
        space: &'a xr::Space,
        aim: Option<(([f32; 4], [f32; 3]), f32, bool)>,
    ) -> Vec<xr::CompositionLayerQuad<'a, G>> {
        let Self { size, at, extent: [wide, high], .. } = *self;
        let part = |[x, y, width, height]: [i32; 4]| {
            xr::SwapchainSubImage::new()
                .swapchain(&self.chain)
                .image_array_index(0)
                .image_rect(xr::Rect2Di { offset: xr::Offset2Di { x, y }, extent: xr::Extent2Di { width, height } })
        };
        let quad = |[x, y, w, h]: [u32; 4], pose: xr::Posef, [width, height]: [f32; 2]| {
            // Its colours are already multiplied by its alpha.
            xr::CompositionLayerQuad::new()
                .layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA)
                .space(space)
                .eye_visibility(xr::EyeVisibility::BOTH)
                .sub_image(part([x, y, w, h].map(|n| n as i32)))
                .pose(pose)
                .size(xr::Extent2Df { width, height })
        };
        let metre = [size[0] / wide as f32, size[1] / high as f32];
        let on_panel = |rect: [u32; 4]| {
            let [x, y, w, h] = rect.map(|n| n as f32);
            let right = at[0] + (x + w * 0.5) * metre[0] - size[0] * 0.5;
            let up = at[1] + size[1] * 0.5 - (y + h * 0.5) * metre[1];
            quad(rect, beside(hangs, right, up), [w * metre[0], h * metre[1]])
        };
        // Only the whole screen's picture has the crosshair in its middle.
        let Some(((orientation, position), away, crosshair)) = aim.filter(|_| at == [0.0; 2] && wide > high) else {
            return vec![on_panel([0, 0, wide, high])];
        };
        let [around @ .., middle] = cut(wide, high);
        let mut layers: Vec<_> = around.into_iter().map(on_panel).collect();
        if !crosshair {
            return layers;
        }
        let [x, y, z, w] = orientation;
        let pose = xr::Posef {
            orientation: xr::Quaternionf { x, y, z, w },
            position: xr::Vector3f { x: position[0], y: position[1], z: position[2] },
        };
        let as_seen = away / AWAY;
        layers.push(quad(middle, pose, [middle[2] as f32 * metre[0] * as_seen, middle[3] as f32 * metre[1] * as_seen]));
        layers
    }
}

/// `pose` moved to its right and up; the panel only turns about the vertical.
fn beside(mut pose: xr::Posef, right: f32, up: f32) -> xr::Posef {
    let (y, w) = (pose.orientation.y, pose.orientation.w);
    pose.position.x += right * (1.0 - 2.0 * y * y);
    pose.position.z -= right * 2.0 * y * w;
    pose.position.y += up;
    pose
}

/// Above, below, left of and right of the middle, and the middle: a square a tenth of the height; x, y, wide, high.
fn cut(wide: u32, high: u32) -> [[u32; 4]; 5] {
    let side = high / 10 / 2 * 2;
    let (x, y) = ((wide - side) / 2, (high - side) / 2);
    [
        [0, 0, wide, y],
        [0, y + side, wide, high - y - side],
        [0, y, x, side],
        [x + side, y, wide - x - side, side],
        [x, y, side, side],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_bytes_are_named_srgb() {
        assert_eq!(as_srgb(37), Some(43));
        assert_eq!(as_srgb(43), Some(43));
        assert_eq!(as_srgb(44), Some(50));
        assert_eq!(as_srgb(97), None);
        assert!((metres(61.93) - 2.4).abs() < 1e-3);
    }

    #[test]
    fn a_placed_picture_keeps_its_corner_of_the_screen() {
        let picture = Picture { sampled: true, size: [10, 10], format: 37, wide_deg: 90.0, placement: [0.0, 0.0, 0.5, 0.5], aspect: 2.0 };
        let (size, at) = on_panel(&picture);
        for (got, want) in size.iter().chain(&at).zip([2.0, 1.0, -1.0, 0.5]) {
            assert!((got - want).abs() < 1e-5, "{size:?} {at:?}");
        }
        assert_eq!(on_panel(&Picture { placement: [0.0, 0.0, 1.0, 1.0], ..picture }).1, [0.0; 2]);
    }

    #[test]
    fn the_cut_covers_the_picture_once() {
        let parts = cut(3840, 2560);
        assert_eq!(parts.iter().map(|[_, _, w, h]| u64::from(w * h)).sum::<u64>(), 3840 * 2560);
        assert_eq!(parts[4], [1792, 1152, 256, 256]);
        // To the right of a panel turned left is back towards the wearer's right: away from -z's left.
        let pose = xr::Posef { orientation: xr::Quaternionf { x: 0.0, y: 0.70710677, z: 0.0, w: 0.70710677 }, position: xr::Vector3f::default() };
        let moved = beside(pose, 1.0, 0.5).position;
        assert!(moved.x.abs() < 1e-6 && (moved.y - 0.5).abs() < 1e-6 && (moved.z + 1.0).abs() < 1e-6, "{moved:?}");
    }

    #[test]
    fn the_panel_hangs_level_before_a_tilted_head() {
        let mut place = Place::new();
        let half = std::f32::consts::FRAC_PI_4;
        // Looking left.
        place.follow(Pose { orientation: [0.0, half.sin(), 0.0, half.cos()], position: [1.0, 1.6, 0.0] });
        let at = place.pose().position;
        assert!((at.x + 1.0).abs() < 1e-5 && (at.y - 1.6).abs() < 1e-6 && at.z.abs() < 1e-5, "{at:?}");
    }
}
