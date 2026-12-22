// `step` is translated from cyberpunk-vr-port at f5a2684 (MIT, Copyright (c) 2026 dariulone),
// rust/crates/cvr-render/src/foveated.rs (`compute_crop_step`); `fov_y` from its foveated_fsr.rs. The rest is ours.
//! The inset: a box of the title's rendered picture that is upscaled a second time, finer than the rest.
//!
//! The box is a crop of the upscaler's inputs, whole rendered pixels, round where the wearer looks or the view's
//! middle. It is made `quarters / 4` times as large as its crop. It moves in steps that are whole pixels of what is
//! made too, so that the upscaler's history is never read between its pixels because the box moved.

/// The upscaler's own limit.
pub const MOST_QUARTERS: u32 = 12;
/// Less than this over the title's own upscaling is not worth a second one.
const LEAST_GAIN: f32 = 1.1;
/// The upscaler works in tiles of this many pixels; crops are a multiple of it.
const TILE: u32 = 8;
const LEAST_SIDE: u32 = 64;
/// Share of the box the gaze may leave its middle by before the box follows (`upscale_box::DEADZONE_FRACTION`).
const REST: f32 = 0.14;
/// A move over this share of the box leaves too little history to keep.
const JUMP: f32 = 0.60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// The crop, rendered pixels.
    pub crop: [u32; 2],
    pub quarters: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inset {
    pub shape: Shape,
    /// The crop's first rendered pixel.
    pub origin: [u32; 2],
}

/// What the upscaler is told of a box's move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub reset: bool,
    /// Added to motion vectors that lead from a pixel to where it was, rendered pixels.
    pub shift: [f32; 2],
}

/// Rendered pixels a unit of tangent.
pub fn focal(render: [u32; 2], fov_y: f32) -> f32 {
    0.5 * render[1] as f32 / (0.5 * fov_y).tan()
}

/// Pixels a degree in the middle of a picture with this focal length.
pub fn px_per_deg(focal: f32) -> f32 {
    focal * std::f32::consts::PI / 180.0
}

/// The box for `across` degrees at `density` pixels a degree, both told at the picture's middle. None where the title's
/// own upscaling is about as fine, or the box would be the whole picture.
pub fn shape(render: [u32; 2], upscaled: [u32; 2], fov_y: f32, across: f32, density: f32) -> Option<Shape> {
    if !(fov_y > 0.0 && fov_y < 3.1 && across > 0.0 && density > 0.0) || render.contains(&0) {
        return None;
    }
    let focal = focal(render, fov_y);
    let quarters = ((4.0 * density / px_per_deg(focal)).round() as u32).clamp(4, MOST_QUARTERS);
    if quarters as f32 / 4.0 < LEAST_GAIN * upscaled[1] as f32 / render[1] as f32 {
        return None;
    }
    let side = 2.0 * focal * (0.5 * across.min(120.0)).to_radians().tan();
    let crop = render.map(|most| ((side / TILE as f32).round() as u32 * TILE).min(most / TILE * TILE));
    (crop.iter().all(|&side| side >= LEAST_SIDE) && crop != render).then_some(Shape { crop, quarters })
}

impl Shape {
    pub fn made(&self) -> [u32; 2] {
        self.crop.map(|side| side * self.quarters / 4)
    }

    /// Rendered pixels the box moves by, so that it moves by whole made ones.
    fn grid(&self) -> u32 {
        match self.quarters % 4 {
            0 => 1,
            2 => 2,
            _ => 4,
        }
    }

    fn origin(&self, render: [u32; 2], middle: [f32; 2]) -> [u32; 2] {
        let grid = self.grid();
        std::array::from_fn(|i| {
            let most = render[i].saturating_sub(self.crop[i]) / grid;
            let at = (middle[i] - 0.5 * self.crop[i] as f32) / grid as f32;
            (at.round().max(0.0) as u32).min(most) * grid
        })
    }
}

impl Inset {
    /// The box for a look along `tangent` (right and up of the picture's axis). `last` stays while the look is near its
    /// middle.
    pub fn at(shape: Shape, render: [u32; 2], fov_y: f32, tangent: [f32; 2], last: Option<Self>) -> Self {
        let focal = focal(render, fov_y);
        let tangent = if tangent.iter().all(|t| t.is_finite()) { tangent } else { [0.0; 2] };
        let look = [0.5 * render[0] as f32 + focal * tangent[0], 0.5 * render[1] as f32 - focal * tangent[1]];
        let here = Self { shape, origin: shape.origin(render, look) };
        match last {
            Some(last) if last.shape == shape && last.rests(here) => last,
            _ => here,
        }
    }

    fn rests(&self, other: Self) -> bool {
        (0..2).all(|i| self.origin[i].abs_diff(other.origin[i]) as f32 <= REST * self.shape.crop[i] as f32)
    }

    pub fn step(&self, last: Option<Self>) -> Step {
        let Some(last) = last.filter(|last| last.shape == self.shape) else {
            return Step { reset: true, shift: [0.0; 2] };
        };
        let shift: [f32; 2] = std::array::from_fn(|i| self.origin[i] as f32 - last.origin[i] as f32);
        let reset = (0..2).any(|i| shift[i].abs() > JUMP * self.shape.crop[i] as f32);
        Step { reset, shift: if reset { [0.0; 2] } else { shift } }
    }

    /// The vertical field of view of the crop, for an upscaler that takes a depth to a place by it.
    pub fn fov_y(&self, render: [u32; 2], fov_y: f32) -> f32 {
        2.0 * ((0.5 * fov_y).tan() * self.shape.crop[1] as f32 / render[1] as f32).atan()
    }

    /// Where the box lies in the title's upscaled picture: its first pixel's corner, and the box's pixels to one of those.
    pub fn placed(&self, render: [u32; 2], upscaled: [u32; 2]) -> ([f32; 2], [f32; 2]) {
        let scale: [f32; 2] = std::array::from_fn(|i| upscaled[i] as f32 / render[i] as f32);
        (std::array::from_fn(|i| self.origin[i] as f32 * scale[i]), scale.map(|scale| self.shape.quarters as f32 / 4.0 / scale))
    }
}

/// A direction of the head's space as tangents of the camera the picture was drawn with; both given in one space.
/// None beside or behind that camera.
pub fn in_picture(head: [f32; 4], drawn: [f32; 4], direction: [f32; 3]) -> Option<[f32; 2]> {
    use crate::stereo::orient::{qconj, qrot};
    let [x, y, z] = qrot(qconj(drawn), qrot(head, direction));
    (z < -0.05).then(|| [x / -z, y / -z])
}

#[cfg(test)]
mod tests {
    use super::*;

    const RENDER: [u32; 2] = [1920, 1280];
    const UPSCALED: [u32; 2] = [3840, 2560];
    const FOV: f32 = 1.946_915; // 111.55 degrees, as the title drew it in the headset

    fn box_of(across: f32, density: f32) -> Shape {
        shape(RENDER, UPSCALED, FOV, across, density).unwrap()
    }

    #[test]
    fn the_density_is_what_was_measured_and_the_box_what_was_asked_for() {
        assert!((px_per_deg(focal(RENDER, FOV)) - 7.6).abs() < 0.03);
        assert!((px_per_deg(focal(UPSCALED, FOV)) - 15.2).abs() < 0.06);
        let s = box_of(60.0, 22.8);
        assert_eq!((s.quarters, s.crop), (12, [504, 504]));
        assert_eq!(s.made(), [1512, 1512]);
        assert_eq!(box_of(40.0, 19.0).quarters, 10);
    }

    #[test]
    fn no_box_where_it_would_gain_nothing_and_never_more_than_the_upscaler_can() {
        assert_eq!(shape(RENDER, UPSCALED, FOV, 60.0, 15.0), None);
        assert_eq!(shape(RENDER, RENDER, FOV, 0.0, 20.0), None);
        assert_eq!(shape(RENDER, UPSCALED, f32::NAN, 60.0, 20.0), None);
        assert_eq!(shape([0, 0], UPSCALED, FOV, 60.0, 20.0), None);
        assert_eq!(box_of(60.0, 90.0).quarters, MOST_QUARTERS);
        // As high as the picture, but not as wide.
        assert_eq!(box_of(120.0, 20.0).crop[1], 1280);
    }

    #[test]
    fn every_place_is_inside_and_on_whole_made_pixels() {
        for density in [17.0, 19.0, 21.0, 22.8] {
            let s = box_of(50.0, density);
            for n in -20..=20 {
                let t = n as f32 * 0.11;
                let i = Inset::at(s, RENDER, FOV, [t, -t], None);
                assert!((0..2).all(|a| i.origin[a] + s.crop[a] <= RENDER[a]), "{i:?}");
                assert!(i.origin.iter().all(|o| (o * s.quarters).is_multiple_of(4)), "{i:?}");
            }
        }
        let i = Inset::at(box_of(60.0, 22.8), RENDER, FOV, [0.0; 2], None);
        assert_eq!(i.origin, [708, 388]);
        assert_eq!(i, Inset::at(i.shape, RENDER, FOV, [f32::NAN, 0.0], None));
    }

    #[test]
    fn right_and_up_go_right_and_up() {
        let i = Inset::at(box_of(60.0, 22.8), RENDER, FOV, [0.3, 0.2], None);
        assert!(i.origin[0] > 708 && i.origin[1] < 388);
    }

    #[test]
    fn the_box_rests_while_the_look_is_near_its_middle() {
        let s = box_of(60.0, 22.8);
        let first = Inset::at(s, RENDER, FOV, [0.0; 2], None);
        assert_eq!(Inset::at(s, RENDER, FOV, [0.1, 0.1], Some(first)), first);
        assert_ne!(Inset::at(s, RENDER, FOV, [0.3, 0.0], Some(first)), first);
        let other = box_of(40.0, 22.8);
        assert_eq!(Inset::at(other, RENDER, FOV, [0.0; 2], Some(first)).shape, other);
    }

    #[test]
    fn a_step_leads_back_to_the_same_place_of_the_picture() {
        let shape = box_of(60.0, 22.8);
        let last = Inset { shape, origin: [700, 400] };
        let now = Inset { shape, origin: [760, 380] };
        let step = now.step(Some(last));
        assert_eq!(step, Step { reset: false, shift: [60.0, -20.0] });
        // A still thing at 900 of the picture: 140 of this crop, 200 of the last one.
        assert_eq!(900.0 - now.origin[0] as f32 + step.shift[0], 900.0 - last.origin[0] as f32);
        assert!(now.step(None).reset);
        let far = Inset { shape, origin: [1200, 400] };
        assert_eq!(far.step(Some(last)), Step { reset: true, shift: [0.0; 2] });
    }

    #[test]
    fn the_box_lies_where_it_was_cut() {
        let i = Inset { shape: box_of(60.0, 22.8), origin: [700, 400] };
        assert_eq!(i.placed(RENDER, UPSCALED), ([1400.0, 800.0], [1.5, 1.5]));
        let whole = i.fov_y(RENDER, FOV);
        assert!((focal(i.shape.crop, whole) - focal(RENDER, FOV)).abs() < 0.01);
    }

    #[test]
    fn ahead_of_the_head_is_above_a_camera_pitched_down() {
        let pitch = |deg: f32| [(0.5 * deg.to_radians()).sin(), 0.0, 0.0, (0.5 * deg.to_radians()).cos()];
        let ahead = in_picture(pitch(20.0), pitch(14.86), [0.0, 0.0, -1.0]).unwrap();
        assert!(ahead[0].abs() < 1e-5 && (ahead[1] - 5.14f32.to_radians().tan()).abs() < 1e-4, "{ahead:?}");
        assert_eq!(in_picture(pitch(0.0), pitch(0.0), [0.0, 0.0, 1.0]), None);
    }
}
