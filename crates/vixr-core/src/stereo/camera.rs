// The base-plus-head composition follows egaliTechnology/larp-vr crates/larp-hle/src/vrcam.rs at 9ead949 (GPL-3.0):
// yaw from the game, the head on top, offsets along the camera's axes. The maths here is ours and rigid.
//! The headset's pose on the title's camera, and the field of view both eyes need.
//!
//! ```text
//!   OpenXR (right-handed, metres)        title world (right-handed, metres)
//!        +Y up                                 +Z up
//!         |                                     |  +Y forward at heading 0
//!         |                                     | /
//!         o----- +X right                       o----- +X right at heading 0
//!        /
//!      +Z back (forward is -Z)
//! ```
//!
//! A title camera is three unit rows, right, forward, up, with `right x forward = up`. A vector in OpenXR axes
//! `(x, y, z)` is `(x, -z, y)` along (right, forward, up): [`xr_to_title`].
//!
//! The drawn camera is `base * head`. `base` comes from the title's camera and does not depend on the head, and
//! `head` is the full recentred head rotation, so for a still base the world stays put however the head turns.

use super::coverage::needed_window;
use super::orient::{qconj, qmul, qnorm, qrot};

/// A title camera's rows: right, forward, up.
pub type Basis = [[f32; 3]; 3];

/// The furthest the head may take the camera from where the title put it, metres.
pub const MAX_OFFSET_M: f32 = 1.0;
/// The title's own bounds of a vertical field of view, degrees.
const VFOV_DEG: [f32; 2] = [1.0, 130.0];
/// The nearest surface whose parallax the picture's edge still holds, metres.
const EDGE_NEAR_M: f32 = 1.0;

/// How much of the title's camera the head is added to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// Heading only: the horizon is level.
    Level,
    /// Heading and pitch, without roll.
    Pitch,
    /// The whole camera, with the title's roll.
    Full,
}

/// OpenXR axes to components along (right, forward, up).
pub fn xr_to_title([x, y, z]: [f32; 3]) -> [f32; 3] {
    [x, -z, y]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(v: [f32; 3]) -> Option<[f32; 3]> {
    let n = dot(v, v).sqrt();
    (n > 1e-4 && n.is_finite()).then(|| v.map(|c| c / n))
}

/// Whether the rows are unit length, square to each other and right-handed, to one part in a hundred.
pub fn is_basis(b: &Basis) -> bool {
    let near = |a: f32, want: f32| (a - want).abs() < 0.01;
    b.iter().all(|r| near(dot(*r, *r), 1.0))
        && near(dot(b[0], b[1]), 0.0)
        && near(dot(b[1], b[2]), 0.0)
        && near(dot(b[2], b[0]), 0.0)
        && near(dot(cross(b[0], b[1]), b[2]), 1.0)
}

/// The part of the title's `camera` the head is added to; `None` when it is no camera.
pub fn base(camera: &Basis, keep: Base) -> Option<Basis> {
    if !is_basis(camera) {
        return None;
    }
    if keep == Base::Full {
        return Some(*camera);
    }
    let [right, forward, _] = *camera;
    // Looking (nearly) straight up or down, the heading is only in the right row.
    let level = if forward[0].hypot(forward[1]) > 0.1 {
        unit([forward[1], -forward[0], 0.0])?
    } else {
        unit([right[0], right[1], 0.0])?
    };
    let forward = match keep {
        Base::Pitch => unit(forward)?,
        _ => cross([0.0, 0.0, 1.0], level),
    };
    // A level right row that is not square to a vertical forward (rolled there) is made so.
    let right = unit(std::array::from_fn(|i| level[i] - forward[i] * dot(level, forward)))?;
    Some([right, forward, cross(right, forward)])
}

/// A level camera looking along `heading`: radians, left positive, 0 along +Y.
pub fn level(heading: f32) -> Basis {
    let (s, c) = heading.sin_cos();
    [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]]
}

/// A pose relative to the recentred origin: level `heading` and `origin`, all in one OpenXR space.
pub fn recentred(heading: [f32; 4], origin: [f32; 3], orientation: [f32; 4], position: [f32; 3]) -> ([f32; 4], [f32; 3]) {
    let back = qconj(qnorm(heading));
    let moved = std::array::from_fn(|i| position[i] - origin[i]);
    (qnorm(qmul(back, orientation)), qrot(back, moved))
}

/// The drawn camera and how far it moves in the world, for a recentred head `orientation` and `position`.
pub fn compose(base: &Basis, orientation: [f32; 4], position: [f32; 3]) -> (Basis, [f32; 3]) {
    let world = |v: [f32; 3]| -> [f32; 3] {
        let [r, f, u] = xr_to_title(v);
        std::array::from_fn(|i| base[0][i] * r + base[1][i] * f + base[2][i] * u)
    };
    let q = qnorm(orientation);
    let rows = [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]].map(|axis| world(qrot(q, axis)));
    let far = dot(position, position).sqrt();
    let offset = if !far.is_finite() {
        [0.0; 3]
    } else if far > MAX_OFFSET_M {
        position.map(|c| c * MAX_OFFSET_M / far)
    } else {
        position
    };
    (rows, world(offset))
}

/// The vertical field of view (degrees) with which a symmetric picture of `aspect` (width over height) holds both
/// eyes' outer edges, `margin_deg` more, and the parallax there of a surface a metre away. Top and bottom follow from
/// the aspect: a 16:9 picture cuts some of the eye's. Eyes are `[left, right, up, down]` tangents, the left first.
pub fn cover_width_vfov_deg(eyes: &[[f32; 4]; 2], aspect: f32, ipd_m: f32, margin_deg: f32) -> Option<f32> {
    if !eyes.as_flattened().iter().all(|tan| tan.is_finite()) {
        return None;
    }
    let window = needed_window(eyes, ipd_m, EDGE_NEAR_M);
    let half = window[0].max(window[1]).atan() + margin_deg.max(0.0).to_radians();
    let tan = half.min(85f32.to_radians()).tan() / aspect;
    (aspect > 0.0 && tan.is_finite() && tan > 0.0).then(|| (2.0 * tan.atan()).to_degrees().clamp(VFOV_DEG[0], VFOV_DEG[1]))
}

/// A symmetric camera for both eyes: its vertical field of view, and how far it is pitched up from the head.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cover {
    pub vfov_deg: f32,
    pub pitch_deg: f32,
}

/// The narrowest camera of `aspect` that holds all of both eyes, `margin_deg` more on every side, and the parallax at
/// the outer edges. An eye reaches further down than up and the title draws symmetric views only, so with `may_pitch`
/// the camera is pitched to the middle; the warp takes the pitch out again as it does a head turn. A pitch leaves the
/// line between the eyes along the picture's rows, so the depth shift stays horizontal.
pub fn cover_eyes(eyes: &[[f32; 4]; 2], aspect: f32, ipd_m: f32, margin_deg: f32, may_pitch: bool) -> Option<Cover> {
    if !eyes.as_flattened().iter().all(|tan| tan.is_finite()) || !(aspect.is_finite() && aspect > 0.0) {
        return None;
    }
    let [left, right, up, down] = needed_window(eyes, ipd_m, EDGE_NEAR_M);
    let side = left.max(right);
    cover(&[[side, up], [side, -down]], aspect, margin_deg, may_pitch)
}

/// As [`cover_eyes`] for the lenses' own outlines (each eye's, tangents, right and up positive) in place of the
/// rectangles around them: the corners no lens shows are not drawn for.
pub fn cover_seen(outlines: &[Vec<[f32; 2]>; 2], aspect: f32, ipd_m: f32, margin_deg: f32, may_pitch: bool) -> Option<Cover> {
    let parallax = ipd_m * 0.5 / EDGE_NEAR_M;
    let points: Vec<[f32; 2]> = outlines.iter().flatten().map(|&[x, y]| [x.abs() + parallax, y]).collect();
    if points.len() < 3 || !points.as_flattened().iter().all(|tan| tan.is_finite()) {
        return None;
    }
    cover(&points, aspect, margin_deg, may_pitch)
}

/// The narrowest camera of `aspect` that holds rays (right, up, 1 ahead), and their mirror images.
fn cover(rays: &[[f32; 2]], aspect: f32, margin_deg: f32, may_pitch: bool) -> Option<Cover> {
    if !(aspect.is_finite() && aspect > 0.0) {
        return None;
    }
    let (low, high) = rays.iter().fold((f32::MAX, f32::MIN), |(low, high), ray| (low.min(ray[1]), high.max(ray[1])));
    let pitch = if may_pitch { (high.atan() + low.atan()) * 0.5 } else { 0.0 };
    let (sin, cos) = pitch.sin_cos();
    let mut half = [0f32; 2];
    for &[side, y] in rays {
        // The ray in the pitched camera.
        let ahead = cos + sin * y;
        if ahead <= 0.05 {
            return None;
        }
        half[0] = half[0].max(side / ahead);
        half[1] = half[1].max(((cos * y - sin) / ahead).abs());
    }
    let margin = margin_deg.max(0.0).to_radians();
    let [x, y] = half.map(|tan| (tan.atan() + margin).min(85f32.to_radians()).tan());
    let vfov_deg = (2.0 * y.max(x / aspect).atan()).to_degrees();
    (vfov_deg > 0.0).then(|| Cover { vfov_deg: vfov_deg.clamp(VFOV_DEG[0], VFOV_DEG[1]), pitch_deg: pitch.to_degrees() })
}

/// The eyes cut to a view `view_deg` high around their middle, and as wide as a picture of `aspect` that high: a title
/// that draws less of the outside draws more pixels a degree of the rest. The idea is OpenXR-Toolkit's field of view
/// override. Not between 40 and 130 degrees: all of the eyes.
pub fn trimmed(eyes: [[f32; 4]; 2], aspect: f32, view_deg: f32) -> [[f32; 4]; 2] {
    if !(40.0..130.0).contains(&view_deg) || !(aspect.is_finite() && aspect > 0.0) {
        return eyes;
    }
    let half = (view_deg * 0.5).to_radians();
    let side = aspect * half.tan();
    eyes.map(|[left, right, up, down]| {
        let middle = (up.atan() + down.atan()) * 0.5;
        [left.max(-side), right.min(side), up.min((middle + half).tan()), down.max((middle - half).tan())]
    })
}

/// How large an eye's picture is when it shows `trimmed` of `eye`: as many pixels as before, and as fine both ways.
pub fn trimmed_size(size: [u32; 2], eye: [f32; 4], trimmed: [f32; 4], most: u32) -> [u32; 2] {
    let of = |[left, right, up, down]: [f32; 4]| [right - left, up - down];
    let (all, shown) = (of(eye), of(trimmed));
    let share = [0, 1].map(|i| shown[i] / all[i]);
    if !share.iter().all(|s| (0.1..=1.0).contains(s)) || share == [1.0; 2] {
        return size;
    }
    let finer = 1.0 / (share[0] * share[1]).sqrt();
    let whole = [0, 1].map(|i| size[i] as f32 * share[i] * finer);
    let fits = (most as f32 / whole[0].max(whole[1])).min(1.0);
    whole.map(|n| ((n * fits / 4.0).round() as u32 * 4).max(4))
}

/// An eye's picture of `eye` (tangents) made to hold `density` pixels a degree straight ahead, no larger than `most`
/// and as fine both ways as it was; 0 leaves the size alone. SteamVR cuts the sharp part of a streamed headset's video
/// from the eye's picture pixel for pixel, so this is what the headset gets where the eyes look.
pub fn dense_size(size: [u32; 2], eye: [f32; 4], density: f32, most: [u32; 2]) -> [u32; 2] {
    let [left, right, up, down] = eye;
    let has = (size[0] as f32 / (right - left)).to_radians();
    if !(density > 0.0 && density.is_finite() && has > 0.0 && has.is_finite() && up > down) {
        return size;
    }
    let fits = (most[0] as f32 / size[0] as f32).min(most[1] as f32 / size[1] as f32);
    let times = (density / has).clamp(0.5, 2.0).min(fits);
    size.map(|n| ((n as f32 * times / 4.0).round() as u32 * 4).max(4))
}

/// The head's orientation for a camera pitched up from it by `pitch_deg`.
pub fn pitched(head: [f32; 4], pitch_deg: f32) -> [f32; 4] {
    let (sin, cos) = (pitch_deg.to_radians() * 0.5).sin_cos();
    qnorm(qmul(head, [sin, 0.0, 0.0, cos]))
}

/// How much of the eyes' height above and below straight ahead the camera holds, 0 to 1 each.
pub fn held_height(eyes: &[[f32; 4]; 2], cover: Cover) -> [f32; 2] {
    let [_, _, up, down] = needed_window(eyes, 0.0, EDGE_NEAR_M);
    let half = cover.vfov_deg * 0.5;
    [(up, half + cover.pitch_deg), (down, half - cover.pitch_deg)]
        .map(|(tan, held)| (held / tan.atan().to_degrees().max(1.0)).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comfort::recenter::{horizontal, quat_to_ypr};

    const LEVEL: Basis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    const STILL: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    fn turn(axis: [f32; 3], deg: f32) -> [f32; 4] {
        let (s, c) = (deg.to_radians() * 0.5).sin_cos();
        [axis[0] * s, axis[1] * s, axis[2] * s, c]
    }

    fn close(a: [f32; 3], b: [f32; 3]) {
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() < 1e-4, "{a:?} is not {b:?}");
        }
    }

    /// A title camera at `heading` (anticlockwise from +Y), pitched up and rolled, degrees.
    fn camera(heading: f32, pitch: f32, roll: f32) -> Basis {
        let q = qmul(qmul(turn([0.0, 1.0, 0.0], heading), turn([1.0, 0.0, 0.0], pitch)), turn([0.0, 0.0, 1.0], roll));
        compose(&LEVEL, q, [0.0; 3]).0
    }

    /// A Steam Frame's, from its runs.
    const FRAME: [[f32; 4]; 2] = [[-1.672, 1.208, 1.1767, -1.7258], [-1.208, 1.672, 1.1767, -1.7258]];

    #[test]
    fn a_lower_view_is_drawn_finer_with_the_same_pixels() {
        assert_eq!(trimmed(FRAME, 1.5, 0.0), FRAME);
        let eyes = trimmed(FRAME, 1.5, 90.0);
        let [left, right, up, down] = eyes[0];
        assert!((up.atan() - down.atan()).to_degrees() - 90.0 < 1e-3 && left == -1.5 && right == 1.208);
        // The middle stays, so the camera's pitch does.
        let whole = cover_eyes(&FRAME, 1.5, 0.064, 1.0, true).unwrap();
        assert!((whole.vfov_deg - 111.55).abs() < 0.1, "{whole:?}");
        assert!((cover_eyes(&eyes, 1.5, 0.064, 1.0, true).unwrap().pitch_deg - whole.pitch_deg).abs() < 1e-3);
        let size = trimmed_size([3036; 2], FRAME[0], eyes[0], 3840);
        assert!((size[0] * size[1]).abs_diff(3036 * 3036) < 40_000, "{size:?}");
        let fine = [size[0] as f32 / (right - left), size[1] as f32 / (up - down)];
        assert!((fine[0] / fine[1] - 1.0).abs() < 0.01 && fine[0] > 1.2 * 3036.0 / 2.88, "{size:?}");
        assert_eq!(trimmed_size([3036; 2], FRAME[0], FRAME[0], 3840), [3036; 2]);
        assert!(trimmed_size([3036; 2], FRAME[0], eyes[0], 3072)[0] <= 3072);
    }

    #[test]
    fn an_eye_is_made_as_dense_as_asked() {
        let eyes = trimmed(FRAME, 1.5, 90.0);
        let size = trimmed_size([3036; 2], FRAME[0], eyes[0], 3840);
        let density = |s: [u32; 2]| (s[0] as f32 / (eyes[0][1] - eyes[0][0])).to_radians();
        assert!((density(size) - 22.6).abs() < 0.3, "{size:?}");
        assert_eq!(dense_size(size, eyes[0], 0.0, [4608, 3840]), size);
        let dense = dense_size(size, eyes[0], 27.5, [4608, 3840]);
        assert!((density(dense) - 27.5).abs() < 0.05, "{dense:?}");
        let ratio = |s: [u32; 2]| s[0] as f32 / s[1] as f32;
        assert!((ratio(dense) / ratio(size) - 1.0).abs() < 0.003);
        let capped = dense_size(size, eyes[0], 60.0, [4608, 3840]);
        assert!(capped[0] <= 4608 && capped[1] <= 3840 && capped[0] > 4500, "{capped:?}");
        assert_eq!(dense_size(size, eyes[0], f32::NAN, [4608, 3840]), size);
    }

    #[test]
    fn openxr_axes_become_right_forward_up() {
        close(xr_to_title([1.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        close(xr_to_title([0.0, 0.0, -1.0]), [0.0, 1.0, 0.0]);
        close(xr_to_title([0.0, 1.0, 0.0]), [0.0, 0.0, 1.0]);
        // The map is a rotation, not a mirror.
        assert!(is_basis(&LEVEL));
        assert!(is_basis(&camera(40.0, 20.0, 10.0)));
        assert!(!is_basis(&[LEVEL[1], LEVEL[0], LEVEL[2]]), "a mirrored camera");
        assert!(!is_basis(&[[0.0; 3]; 3]));
        assert!(!is_basis(&[[f32::NAN; 3]; 3]));
    }

    #[test]
    fn each_head_turn_goes_the_way_the_head_goes() {
        let s = 0.5f32;
        let c = 0.75f32.sqrt();
        // +Y turns the head to the left: from north (+Y) towards west (-X).
        let [_, forward, up] = compose(&LEVEL, turn([0.0, 1.0, 0.0], 30.0), [0.0; 3]).0;
        close(forward, [-s, c, 0.0]);
        close(up, [0.0, 0.0, 1.0]);
        // +X looks up.
        let [right, forward, _] = compose(&LEVEL, turn([1.0, 0.0, 0.0], 30.0), [0.0; 3]).0;
        close(forward, [0.0, c, s]);
        close(right, [1.0, 0.0, 0.0]);
        // +Z tilts the head to the left: the right ear goes up.
        let [right, forward, _] = compose(&LEVEL, turn([0.0, 0.0, 1.0], 30.0), [0.0; 3]).0;
        close(right, [c, 0.0, s]);
        close(forward, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn a_still_head_draws_the_base() {
        let game = camera(130.0, -20.0, 8.0);
        let (drawn, moved) = compose(&base(&game, Base::Full).unwrap(), STILL, [0.0; 3]);
        for i in 0..3 {
            close(drawn[i], game[i]);
        }
        close(moved, [0.0; 3]);
    }

    #[test]
    fn bases_keep_what_they_say() {
        for heading in [-170.0, -30.0, 0.0, 95.0] {
            let game = camera(heading, -25.0, 12.0);
            let level = base(&game, Base::Level).unwrap();
            for (row, want) in level.iter().zip(camera(heading, 0.0, 0.0)) {
                close(*row, want);
            }
            let pitch = base(&game, Base::Pitch).unwrap();
            for (row, want) in pitch.iter().zip(camera(heading, -25.0, 0.0)) {
                close(*row, want);
            }
            assert!(is_basis(&level) && is_basis(&pitch));
        }
        assert_eq!(base(&[[0.0; 3]; 3], Base::Level), None);
        assert_eq!(base(&[[0.0; 3]; 3], Base::Full), None);
    }

    #[test]
    fn straight_down_still_has_a_heading() {
        for keep in [Base::Level, Base::Pitch, Base::Full] {
            let b = base(&camera(40.0, -90.0, 0.0), keep).unwrap();
            assert!(is_basis(&b), "{keep:?}");
            close(b[0], camera(40.0, 0.0, 0.0)[0]);
        }
    }

    /// A world point must be drawn where the headset would show a real one, whatever the head does.
    #[test]
    fn the_world_stays_put_while_the_head_moves() {
        let base = base(&camera(70.0, -15.0, 0.0), Base::Pitch).unwrap();
        let world = [3.0, 8.0, 1.5];
        // The same point in the headset's space, through the base.
        let along = [dot(world, base[0]), dot(world, base[1]), dot(world, base[2])];
        let real = [along[0], along[2], -along[1]];
        for (yaw, pitch, roll, at) in
            [(0.0, 0.0, 0.0, [0.0; 3]), (35.0, 10.0, 0.0, [0.1, 0.0, 0.0]), (-80.0, -30.0, 25.0, [0.1, -0.3, 0.2])]
        {
            let q = qmul(qmul(turn([0.0, 1.0, 0.0], yaw), turn([1.0, 0.0, 0.0], pitch)), turn([0.0, 0.0, 1.0], roll));
            let (drawn, moved) = compose(&base, q, at);
            assert!(is_basis(&drawn));
            let to: [f32; 3] = std::array::from_fn(|i| world[i] - moved[i]);
            let seen = [dot(to, drawn[0]), dot(to, drawn[1]), dot(to, drawn[2])];
            let want = xr_to_title(qrot(qconj(q), std::array::from_fn(|i| real[i] - at[i])));
            close(seen, want);
        }
    }

    #[test]
    fn leaning_moves_along_the_base_in_metres_and_is_bounded() {
        let east = camera(-90.0, 0.0, 0.0);
        close(compose(&east, STILL, [0.0, 0.0, -0.25]).1, [0.25, 0.0, 0.0]);
        close(compose(&east, STILL, [0.0, 0.1, 0.0]).1, [0.0, 0.0, 0.1]);
        // Leaning does not depend on where the head looks.
        close(compose(&east, turn([1.0, 0.0, 0.0], -60.0), [0.0, 0.0, -0.25]).1, [0.25, 0.0, 0.0]);
        close(compose(&LEVEL, STILL, [30.0, 0.0, 0.0]).1, [MAX_OFFSET_M, 0.0, 0.0]);
        close(compose(&LEVEL, STILL, [f32::NAN, 0.0, 0.0]).1, [0.0; 3]);
    }

    #[test]
    fn recentring_takes_out_heading_and_place_but_not_tilt() {
        let head = qmul(turn([0.0, 1.0, 0.0], 50.0), turn([1.0, 0.0, 0.0], -20.0));
        let heading = horizontal(head).unwrap();
        let (q, p) = recentred(heading, [1.0, 1.6, -2.0], head, [1.0, 1.6, -2.0]);
        let (yaw, pitch, _) = quat_to_ypr(q);
        assert!(yaw.abs() < 1e-4 && (pitch.to_degrees() + 20.0).abs() < 1e-2);
        close(p, [0.0; 3]);
        // A step the way one faced is a step ahead.
        let ahead = qrot(heading, [0.0, 0.0, -0.5]);
        close(recentred(heading, [0.0; 3], head, ahead).1, [0.0, 0.0, -0.5]);
    }

    /// Both eyes as the first eye warp's log gives the left one, and its mirror image.
    const EYES: [[f32; 4]; 2] = [[-1.6755, 1.2054, 1.1723, -1.7265], [-1.2054, 1.6755, 1.1723, -1.7265]];

    #[test]
    fn the_width_of_both_eyes_is_held_at_any_aspect() {
        for aspect in [1.0, 4.0 / 3.0, 1.5, 16.0 / 9.0] {
            let bare = cover_width_vfov_deg(&EYES, aspect, 0.063, 0.0).unwrap();
            let tan_x = (bare.to_radians() * 0.5).tan() * aspect;
            assert!((tan_x - (1.6755 + 0.0315)).abs() < 1e-3, "{aspect}: {tan_x}");
            assert!(cover_width_vfov_deg(&EYES, aspect, 0.063, 3.0).unwrap() > bare);
        }
        let wide = cover_width_vfov_deg(&EYES, 16.0 / 9.0, 0.063, 3.0).unwrap();
        assert!((91.0..95.0).contains(&wide), "{wide}");
        let [up, down] = held_height(&EYES, Cover { vfov_deg: wide, pitch_deg: 0.0 });
        assert!((0.90..0.97).contains(&up) && (0.75..0.82).contains(&down), "{up} {down}");
        assert_eq!(cover_width_vfov_deg(&EYES, 0.0, 0.063, 3.0), None);
        assert_eq!(cover_width_vfov_deg(&[[f32::NAN; 4]; 2], 1.0, 0.063, 3.0), None);
        assert_eq!(cover_width_vfov_deg(&EYES, 0.5, 0.063, 3.0), Some(130.0));
    }

    #[test]
    fn the_lens_alone_fits_a_narrower_picture() {
        // Ellipses that touch each eye's edges, as lens outlines roughly are.
        let outline = |[left, right, up, down]: [f32; 4]| -> Vec<[f32; 2]> {
            (0..64)
                .map(|n| (n as f32 / 64.0 * std::f32::consts::TAU).sin_cos())
                .map(|(y, x)| [if x < 0.0 { -x * left } else { x * right }, if y < 0.0 { -y * down } else { y * up }])
                .collect()
        };
        let seen = EYES.map(outline);
        let whole = cover_eyes(&EYES, 1.5, 0.063, 1.0, true).unwrap();
        let wide = cover_seen(&seen, 1.5, 0.063, 1.0, true).unwrap();
        let narrow = cover_seen(&seen, 1.25, 0.063, 1.0, true).unwrap();
        // The height decides in both, so the narrow picture loses nothing in the middle.
        assert!((narrow.vfov_deg - wide.vfov_deg).abs() < 0.01 && narrow.vfov_deg < whole.vfov_deg + 0.01, "{wide:?} {narrow:?}");
        // Below about 1.22 the width decides, and the picture has to open up.
        assert!(cover_seen(&seen, 1.15, 0.063, 1.0, true).unwrap().vfov_deg > wide.vfov_deg + 3.0);
        assert!((narrow.pitch_deg + 5.2).abs() < 0.1);
        assert!(cover_eyes(&EYES, 1.2, 0.063, 1.0, true).unwrap().vfov_deg > whole.vfov_deg + 5.0);
        assert_eq!(cover_seen(&[vec![], vec![]], 1.2, 0.063, 1.0, true), None);
    }

    /// Every pixel of both eyes must read inside the title's picture, through the matrix the warp uses.
    #[test]
    fn a_pitched_camera_holds_every_corner_of_both_eyes() {
        use crate::stereo::late_split::eye_homography;
        use crate::stereo::orient::dst_to_src;
        for (source, may_pitch) in [([3840u32, 2560u32], true), ([2560, 1440], true), ([3840, 2560], false)] {
            let aspect = source[0] as f32 / source[1] as f32;
            let cover = cover_eyes(&EYES, aspect, 0.063, 1.0, may_pitch).unwrap();
            assert_eq!(held_height(&EYES, cover), [1.0, 1.0]);
            let focal = source[1] as f32 * 0.5 / (cover.vfov_deg.to_radians() * 0.5).tan();
            // Any head: only the difference counts.
            let head = turn([0.6, 0.8, 0.0], 40.0);
            let to_camera = dst_to_src(pitched(head, cover.pitch_deg), head);
            for eye in EYES {
                let m = eye_homography(source, focal, eye, [3036, 3036], to_camera).unwrap();
                for (x, y) in [(0.0, 0.0), (3036.0, 0.0), (0.0, 3036.0), (3036.0, 3036.0), (1518.0, 0.0), (1518.0, 3036.0)] {
                    let [u, v, w] = [0, 1, 2].map(|r| m[r][0] * x + m[r][1] * y + m[r][2]);
                    assert!(w > 0.0);
                    let at = [u / w, v / w];
                    assert!(at[0] > 0.0 && at[0] < source[0] as f32, "{source:?} {at:?}");
                    assert!(at[1] > 0.0 && at[1] < source[1] as f32, "{source:?} {at:?}");
                }
            }
        }
        let with = cover_eyes(&EYES, 1.5, 0.063, 1.0, true).unwrap();
        let without = cover_eyes(&EYES, 1.5, 0.063, 1.0, false).unwrap();
        assert!((with.pitch_deg + 5.2).abs() < 0.1 && (with.vfov_deg - 111.5).abs() < 0.2, "{with:?}");
        assert!(without.vfov_deg > with.vfov_deg + 9.0, "{without:?}");
        assert_eq!(cover_eyes(&[[f32::NAN; 4]; 2], 1.5, 0.063, 1.0, true), None);
        assert_eq!(cover_eyes(&EYES, 0.0, 0.063, 1.0, true), None);
    }
}
