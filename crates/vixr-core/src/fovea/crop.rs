//! M4 aspect crop: render only the window the eyes see.
//!
//! The title's camera is symmetric and keeps its vertical FOV (VR sets it to the headset's,
//! `larp-gpu` `vr/cam.rs`); the horizontal FOV follows the output aspect. A 16:9 output at the
//! headset's vertical FOV covers far more width than the union of both eyes' FOVs, and the
//! hidden-area planner (`hidden.rs`) measures that waste (21.8 % on the Steam Frame). Rendering
//! an output whose aspect is the union's (plus a margin for the one-picture stereo shift) cuts
//! every pixel-proportional pass by about that share at the same pixel density.
//!
//! Switch: `VIXR_ASPECT_CROP` (default off): `WxH` (an exact output size), or an aspect such as
//! `1.40`: the output keeps the pixel count of the size `LARP_RESOLUTION` gives (else
//! 3840x2160), so VRAM and frame time stay about the same and the gain is all pixel density
//! ([`centre_px_per_deg`]). The live eye FOVs are known only after the XR session starts, so the
//! run logs the size it recommends ([`recommended_aspect`]) for the next start.
//!
//! Steam Frame, as located (left eye; the right mirrors it): left -59.16 deg, right 50.31,
//! up 49.53, down -59.92; title vertical FOV 109.44 (the up+down sum, so a symmetric camera
//! misses the bottom 5.2 deg and renders 5.2 deg above the top). At 2560x1440 render, 16:9:
//! 8.89 px/deg at the centre. The eye warp (`eyes.rs`) samples a symmetric window of the eye
//! texture's aspect (3036x3036: 1.0), so at the same pixel count: aspect 1.0 (no margin) gives
//! 1920x1920, 11.85 px/deg, +33 %; 1.166 (+4 deg each side for parallax) +23.5 %; the located
//! union instead (if the layer ever declares the asymmetric FOV) 1.184 .. 1.399, +22.5 .. +12.7 %.
//! Same gain on both axes (square pixels). Unit test `frame_numbers`.

/// What `VIXR_ASPECT_CROP` asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CropSwitch {
    Off,
    Size(u32, u32),
    Aspect(f32),
}

/// Narrowest and widest aspects the crop takes (square to 16:9; wider is not a crop).
pub const MIN_ASPECT: f32 = 1.0;
pub const MAX_ASPECT: f32 = 16.0 / 9.0;

/// Parses the switch's text; anything not understood is `Off`.
pub fn parse_switch(text: Option<&str>) -> CropSwitch {
    let Some(t) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return CropSwitch::Off;
    };
    if matches!(
        t.to_ascii_lowercase().as_str(),
        "0" | "off" | "false" | "no"
    ) {
        return CropSwitch::Off;
    }
    if let Some((w, h)) = t.split_once(['x', 'X']) {
        return match (w.trim().parse::<u32>(), h.trim().parse::<u32>()) {
            (Ok(w), Ok(h)) if (640..=7680).contains(&w) && (480..=4320).contains(&h) => {
                let a = w as f32 / h as f32;
                if (MIN_ASPECT - 1e-3..=MAX_ASPECT + 1e-3).contains(&a) {
                    CropSwitch::Size(w & !1, h & !1)
                } else {
                    CropSwitch::Off
                }
            }
            _ => CropSwitch::Off,
        };
    }
    match t.parse::<f32>() {
        Ok(a) if a.is_finite() => CropSwitch::Aspect(a.clamp(MIN_ASPECT, MAX_ASPECT)),
        _ => CropSwitch::Off,
    }
}

/// The output size for `switch` with the pixel count of `base` (the size `LARP_RESOLUTION`
/// gives, or 3840x2160): both sides rounded to multiples of 16 so the upscaler's render size
/// (at scale 1.5 or 2) and 8- or 16-pixel shading-rate tiles divide evenly.
pub fn crop_size(switch: CropSwitch, base: (u32, u32)) -> Option<(u32, u32)> {
    match switch {
        CropSwitch::Off => None,
        CropSwitch::Size(w, h) => Some((w, h)),
        CropSwitch::Aspect(a) => {
            let px = f64::from(base.0.clamp(640, 7680)) * f64::from(base.1.clamp(480, 4320));
            let h = (px / f64::from(a)).sqrt();
            let r16 = |v: f64| ((v / 16.0).round() as u32 * 16).max(16);
            Some((r16(h * f64::from(a)).min(7680), r16(h).min(4320)))
        }
    }
}

/// Pixels per degree at the centre of a symmetric picture `height` pixels high covering
/// `vfov_deg` vertically (square pixels, so the same horizontally).
pub fn centre_px_per_deg(height: u32, vfov_deg: f32) -> f32 {
    let t = (vfov_deg.to_radians() * 0.5).tan().max(1e-6);
    height as f32 * 0.5 / t * std::f32::consts::PI / 180.0
}

/// Degrees of the eyes' vertical union a symmetric camera of `vfov_deg` leaves out above and
/// below (`[top, bottom]`, 0 when covered): a camera at the up+down sum misses the larger side.
pub fn vertical_miss_deg(eyes: &[[f32; 4]; 2], vfov_deg: f32) -> [f32; 2] {
    let half = vfov_deg * 0.5;
    let up = eyes
        .iter()
        .map(|e| e[2].to_degrees())
        .fold(0.0f32, f32::max);
    let down = eyes
        .iter()
        .map(|e| (-e[3]).to_degrees())
        .fold(0.0f32, f32::max);
    [(up - half).max(0.0), (down - half).max(0.0)]
}

/// The aspect a symmetric camera with vertical FOV `vfov_deg` needs so its window holds what the
/// eyes are shown: both eyes' FOVs (`[left, right, up, down]` angles in radians, as OpenXR locates
/// them), but no wider than the window the eye warp samples (`warp_aspect`, its `tan x / tan y`:
/// today `eyes.rs` declares a symmetric layer of the eye texture's aspect, 1.0 on the Frame, so
/// columns outside it are never shown), widened by `margin_deg` on each side for the per-eye
/// parallax shift and head motion between the render and the warp. Clamped to
/// [`MIN_ASPECT`, `MAX_ASPECT`].
pub fn recommended_aspect(
    eyes: &[[f32; 4]; 2],
    vfov_deg: f32,
    warp_aspect: Option<f32>,
    margin_deg: f32,
) -> f32 {
    let m = margin_deg.to_radians();
    let ty = (vfov_deg.to_radians() * 0.5).tan().max(1e-3);
    let union = eyes
        .iter()
        .flat_map(|e| [(-e[0]).max(0.0), e[1].max(0.0)])
        .fold(0.0f32, f32::max);
    let half_w = warp_aspect
        .filter(|a| *a > 0.1)
        .map_or(union, |a| union.min((ty * a).atan()));
    let tx = (half_w + m).min(89f32.to_radians()).tan();
    (tx / ty).clamp(MIN_ASPECT, MAX_ASPECT)
}

/// The share of a 16:9 output's pixels the crop to `aspect` saves (same height).
pub fn saved_share(aspect: f32) -> f32 {
    1.0 - aspect.clamp(MIN_ASPECT, MAX_ASPECT) / MAX_ASPECT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_parses_sizes_aspects_and_off() {
        assert_eq!(parse_switch(None), CropSwitch::Off);
        assert_eq!(parse_switch(Some("")), CropSwitch::Off);
        assert_eq!(parse_switch(Some("off")), CropSwitch::Off);
        assert_eq!(parse_switch(Some("0")), CropSwitch::Off);
        assert_eq!(
            parse_switch(Some("2016x1440")),
            CropSwitch::Size(2016, 1440)
        );
        assert_eq!(
            parse_switch(Some(" 2017X1441 ")),
            CropSwitch::Size(2016, 1440)
        );
        assert_eq!(parse_switch(Some("1.4")), CropSwitch::Aspect(1.4));
        assert_eq!(parse_switch(Some("3")), CropSwitch::Aspect(MAX_ASPECT));
        assert_eq!(parse_switch(Some("0.5")), CropSwitch::Aspect(MIN_ASPECT));
        // Wider than 16:9 is not a crop; nonsense is off.
        assert_eq!(parse_switch(Some("3440x1440")), CropSwitch::Off);
        assert_eq!(parse_switch(Some("10x10")), CropSwitch::Off);
        assert_eq!(parse_switch(Some("wide")), CropSwitch::Off);
    }

    #[test]
    fn sizes_keep_the_pixel_count_on_a_16_grid() {
        assert_eq!(
            crop_size(CropSwitch::Aspect(MAX_ASPECT), (3840, 2160)),
            Some((3840, 2160))
        );
        let (w, h) = crop_size(CropSwitch::Aspect(1.4), (3840, 2160)).unwrap();
        assert_eq!((w % 16, h % 16), (0, 0));
        assert!(
            ((w * h) as f32 / (3840.0 * 2160.0) - 1.0).abs() < 0.01,
            "{w}x{h}"
        );
        assert!((w as f32 / h as f32 - 1.4).abs() < 0.01);
        assert_eq!(
            crop_size(CropSwitch::Aspect(1.0), (3840, 2160)),
            Some((2880, 2880))
        );
        assert_eq!(
            crop_size(CropSwitch::Size(2000, 1440), (3840, 2160)),
            Some((2000, 1440))
        );
        assert_eq!(crop_size(CropSwitch::Off, (3840, 2160)), None);
    }

    /// The Steam Frame's located eye FOVs and the live title camera (run vrq-g-hmd2).
    #[test]
    fn frame_numbers() {
        let left = [-1.0325792f32, 0.878162, 0.8644248, -1.045708];
        let eyes = [left, [-left[1], -left[0], left[2], left[3]]];
        let vfov = 109.44254;
        // Today: 16:9, 1440 rows of real render.
        let now = centre_px_per_deg(1440, vfov);
        assert!((now - 8.89).abs() < 0.01, "{now}");
        // The symmetric camera misses ~5.2 deg at the bottom and covers the top.
        let [top, bottom] = vertical_miss_deg(&eyes, vfov);
        assert!(top == 0.0 && (bottom - 5.2).abs() < 0.05, "{top} {bottom}");
        // Aspect and gain at the same render pixel count (2560x1440 = 3.69 Mpx).
        let gain = |warp: Option<f32>, margin: f32| {
            let a = recommended_aspect(&eyes, vfov, warp, margin);
            let (_, h) = crop_size(CropSwitch::Aspect(a), (2560, 1440)).unwrap();
            (a, centre_px_per_deg(h, vfov) / now - 1.0)
        };
        // The whole located union (if the layer declared the real asymmetric FOV):
        let (a0, g0) = gain(None, 0.0);
        let (a4, g4) = gain(None, 4.0);
        assert!(
            (a0 - 1.184).abs() < 0.005 && (a4 - 1.399).abs() < 0.005,
            "{a0} {a4}"
        );
        assert!(
            (g0 - 0.225).abs() < 0.01 && (g4 - 0.127).abs() < 0.01,
            "{g0} {g4}"
        );
        // What the warp samples today (square 3036x3036 eye texture, symmetric layer):
        let (s0, h0) = gain(Some(1.0), 0.0);
        let (s4, h4) = gain(Some(1.0), 4.0);
        assert!(
            (s0 - 1.0).abs() < 1e-3 && (s4 - 1.166).abs() < 0.005,
            "{s0} {s4}"
        );
        assert!(
            (h0 - 0.333).abs() < 0.01 && (h4 - 0.235).abs() < 0.01,
            "{h0} {h4}"
        );
    }

    #[test]
    fn aspect_holds_the_widest_eye_plus_margin() {
        // A headset with 50 deg out, 45 in per eye, 109.4 deg vertical (as the Frame run logged).
        let (o, i, u, d) = (
            50f32.to_radians(),
            45f32.to_radians(),
            54.7f32.to_radians(),
            -54.7f32.to_radians(),
        );
        let eyes = [[-o, i, u, d], [-i, o, u, d]];
        let a = recommended_aspect(&eyes, 109.44, None, 0.0);
        let want = 50f32.to_radians().tan() / 54.72f32.to_radians().tan();
        assert!((a - want.max(MIN_ASPECT)).abs() < 1e-3, "{a} {want}");
        // A margin only widens it; a narrower warp window narrows it.
        assert!(recommended_aspect(&eyes, 109.44, None, 5.0) > a);
        assert_eq!(
            recommended_aspect(&eyes, 109.44, Some(1.0), 0.0),
            MIN_ASPECT
        );
        // Very wide eyes clamp at 16:9; very narrow at square.
        let wide = [[-1.4, 1.4, 0.5, -0.5]; 2];
        assert_eq!(recommended_aspect(&wide, 60.0, None, 0.0), MAX_ASPECT);
        let narrow = [[-0.2, 0.2, 1.0, -1.0]; 2];
        assert_eq!(recommended_aspect(&narrow, 110.0, None, 0.0), MIN_ASPECT);
    }

    #[test]
    fn saved_share_of_16_9() {
        assert!(saved_share(MAX_ASPECT).abs() < 1e-6);
        assert!((saved_share(1.4) - (1.0 - 1.4 / MAX_ASPECT)).abs() < 1e-6);
        assert!((saved_share(1.0) - 0.4375).abs() < 1e-6);
    }
}
