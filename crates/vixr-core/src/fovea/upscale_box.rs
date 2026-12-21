// Adapted from egaliTechnology/larp-vr crates/larp-gpu/src/dlss.rs at 9ead949 (GPL-3.0)
//! Host-independent maths of upstream's "CheekyFoveated" upscaler subrect (`dlss.rs:3174-3254`,
//! helpers at `:3139-3152` and `:3185-3212`).
//!
//! No DLSS/NGX calls, no GPU code: only the gaze point -> full-quality box rectangle in render
//! and output pixels, clamping to the image, the gaze dead zone (the box does not move for
//! small gaze changes; upstream uses 28 % of the box width/height, `:3203-3205`), the seam
//! feather width (`:3243`) and weight (`:3139-3152`), and the reset condition when the box jumps
//! (`:2364-2370`, `:4092-4093`: the subrect base changed from the previous frame).
//!
//! Sizes are pixels in a `(0, 0)` top-left image. `render` is the render-resolution image,
//! `upscale` the output-resolution image, `pct` the fovea box size as a percentage of them
//! (upstream clamps it to 20..=90 and disables at >= 95).
//!
//! Our additions, marked in the code: a non-finite gaze sample is treated as the image centre
//! (`stabilize_gaze`), and the upstream lock-free atomic anchor is a plain `Option<[f32; 2]>`
//! owned by [`FoveatedTracker`]; the arithmetic itself is unchanged.

#![forbid(unsafe_code)]

/// Minimum render/upscale width, pixels (upstream `dlss.rs:3216,3225`).
pub const MIN_WIDTH: u32 = 320;
/// Minimum render/upscale height, pixels (upstream `dlss.rs:3216,3225`).
pub const MIN_HEIGHT: u32 = 240;
/// `pct` at or above which foveated subrects are off (upstream `dlss.rs:3216,3225`).
pub const PCT_OFF: u32 = 95;
/// Smallest box percentage (upstream `dlss.rs:3205,3228`).
pub const PCT_MIN: u32 = 20;
/// Largest box percentage (upstream `dlss.rs:3205,3228`).
pub const PCT_MAX: u32 = 90;
/// Gaze dead zone as a fraction of the box width/height, on each side of its centre
/// (upstream `dlss.rs:3205`: `pct / 100 * 0.28`).
pub const DEADZONE_FRACTION: f32 = 0.28;
/// Smallest output box side, pixels (upstream `dlss.rs:3229-3230`: `.clamp(256, ...)`).
pub const FOV_OUT_MIN: u32 = 256;
/// Smallest render box side, pixels (upstream `dlss.rs:3231-3232`: `.clamp(128, ...)`).
pub const FOV_REN_MIN: u32 = 128;
/// Largest seam feather, pixels (upstream `dlss.rs:3243`: `24u32.min(...)`).
pub const FEATHER_MAX: u32 = 24;
/// Divisor on the output box sides for the feather (upstream `dlss.rs:3243`: `/ 10`).
pub const FEATHER_DIVISOR: u32 = 10;

/// The foveated subrect: where the full-quality upscaler runs (upstream `FoveatedRect`,
/// `dlss.rs:3174-3183`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FoveatedBox {
    /// Render-resolution image size.
    pub render: [u32; 2],
    /// Output-resolution image size.
    pub upscale: [u32; 2],
    /// Full-quality box size in render pixels (`fov_ren`).
    pub fov_ren: [u32; 2],
    /// Full-quality box size in output pixels (`fov_out`).
    pub fov_out: [u32; 2],
    /// Box origin in render pixels (`ren_base`).
    pub ren_base: [u32; 2],
    /// Box origin in output pixels (`out_base`).
    pub out_base: [u32; 2],
    /// Seam feather width in output pixels.
    pub feather: u32,
}

impl FoveatedBox {
    /// Builds the box for a (already stabilised) gaze UV, or `None` when foveation is off or
    /// either image is too small.
    ///
    /// Upstream `FoveatedRect::compute_at`, `dlss.rs:3224-3253`.
    pub fn compute_at(
        render: [u32; 2],
        upscale: [u32; 2],
        pct: u32,
        gaze_uv: [f32; 2],
    ) -> Option<Self> {
        if pct >= PCT_OFF
            || render[0] < MIN_WIDTH
            || render[1] < MIN_HEIGHT
            || upscale[0] < MIN_WIDTH
            || upscale[1] < MIN_HEIGHT
        {
            return None;
        }
        let p = pct.clamp(PCT_MIN, PCT_MAX) as f64 / 100.0;
        // HLSL-style clamp via max/min so a dimension between 240 and 256 (valid render
        // minimum 240 vs fov minimum 256) yields the dimension instead of panicking like
        // Rust's `clamp` when min > max.
        let fov_out_w = (((upscale[0] as f64 * p).round() as u32) & !1)
            .max(FOV_OUT_MIN)
            .min(upscale[0]);
        let fov_out_h = (((upscale[1] as f64 * p).round() as u32) & !1)
            .max(FOV_OUT_MIN)
            .min(upscale[1]);
        let fov_ren_w =
            (((render[0] as f64 * fov_out_w as f64 / upscale[0] as f64).round() as u32) & !1)
                .max(FOV_REN_MIN)
                .min(render[0]);
        let fov_ren_h =
            (((render[1] as f64 * fov_out_h as f64 / upscale[1] as f64).round() as u32) & !1)
                .max(FOV_REN_MIN)
                .min(render[1]);
        let max_ox = upscale[0].saturating_sub(fov_out_w);
        let max_oy = upscale[1].saturating_sub(fov_out_h);
        let max_rx = render[0].saturating_sub(fov_ren_w);
        let max_ry = render[1].saturating_sub(fov_ren_h);
        let gu = gaze_uv[0].clamp(0.0, 1.0) as f64;
        let gv = gaze_uv[1].clamp(0.0, 1.0) as f64;
        let out_x0 = (((gu * upscale[0] as f64 - fov_out_w as f64 * 0.5)
            .clamp(0.0, max_ox as f64)
            .round() as u32)
            & !1)
            .min(max_ox);
        let out_y0 = (((gv * upscale[1] as f64 - fov_out_h as f64 * 0.5)
            .clamp(0.0, max_oy as f64)
            .round() as u32)
            & !1)
            .min(max_oy);
        let ren_x0 = (((out_x0 as f64 * render[0] as f64 / upscale[0] as f64).round() as u32) & !1)
            .min(max_rx);
        let ren_y0 = (((out_y0 as f64 * render[1] as f64 / upscale[1] as f64).round() as u32) & !1)
            .min(max_ry);
        let feather = FEATHER_MAX
            .min(fov_out_w / FEATHER_DIVISOR)
            .min(fov_out_h / FEATHER_DIVISOR);
        Some(Self {
            render,
            upscale,
            fov_ren: [fov_ren_w, fov_ren_h],
            fov_out: [fov_out_w, fov_out_h],
            ren_base: [ren_x0, ren_y0],
            out_base: [out_x0, out_y0],
            feather,
        })
    }

    /// Whether an output pixel lies inside the full-quality box (upstream `CS_Periph` skips these
    /// pixels, `dlss.rs:3132`).
    pub fn contains_output(&self, out_xy: [u32; 2]) -> bool {
        let (Some(x1), Some(y1)) = (
            self.out_base[0].checked_add(self.fov_out[0]),
            self.out_base[1].checked_add(self.fov_out[1]),
        ) else {
            return false;
        };
        out_xy[0] >= self.out_base[0]
            && out_xy[0] < x1
            && out_xy[1] >= self.out_base[1]
            && out_xy[1] < y1
    }

    /// Seam feather weight for output pixel `out_xy`: `Some(t)` (`0..=1`, `1` = full-quality
    /// box pixel, `0` = peripheral) when the pixel is in the feather band inside the box, `None`
    /// when it is outside the box or the box has no feather.
    ///
    /// Upstream `CS_Feather`, `dlss.rs:3139-3152`: `d = min(dx, dy)` with `dx = min(x, w-1-x)`,
    /// `dy = min(y, h-1-y)`; pixels with `d >= feather` are left untouched and the rest get
    /// `smoothstep(0, 1, (d + 0.5) / feather)` between the peripheral and upscaled pixels.
    pub fn feather_weight_at(&self, out_xy: [u32; 2]) -> Option<f32> {
        if self.feather == 0 || !self.contains_output(out_xy) {
            return None;
        }
        let lx = out_xy[0] - self.out_base[0];
        let ly = out_xy[1] - self.out_base[1];
        if lx >= self.fov_out[0] || ly >= self.fov_out[1] {
            return None;
        }
        let dx = lx.min(self.fov_out[0] - 1 - lx);
        let dy = ly.min(self.fov_out[1] - 1 - ly);
        let d = dx.min(dy);
        if d >= self.feather {
            return None;
        }
        Some(smoothstep_01((d as f32 + 0.5) / self.feather as f32))
    }
}

/// GLSL/HLSL `smoothstep(0, 1, t)` (upstream `CS_Feather`, `dlss.rs:3148`).
fn smoothstep_01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Whether the foveated subrect applies at all: `pct < 95` and both images at least 320x240
/// (upstream `dlss.rs:3216,3225`).
fn supported(render: [u32; 2], upscale: [u32; 2], pct: u32) -> bool {
    pct < PCT_OFF
        && render[0] >= MIN_WIDTH
        && render[1] >= MIN_HEIGHT
        && upscale[0] >= MIN_WIDTH
        && upscale[1] >= MIN_HEIGHT
}

/// Hysteresis for the gaze point: holds `anchor` while the clamped gaze stays inside the dead
/// zone of `±(pct/100 * 0.28)` around it, otherwise re-anchors on the new gaze. Keeps the
/// subrect (and the upscaler's temporal history) locked through eye-tracker jitter and
/// micro-saccades.
///
/// Upstream `stabilize_gaze_with`, `dlss.rs:3191-3212`; the anchor is a plain `Option` here
/// instead of the packed `AtomicU64`. Our addition: a non-finite sample counts as the image
/// centre `0.5` rather than poisoning the anchor.
pub fn stabilize_gaze(anchor: &mut Option<[f32; 2]>, raw: [f32; 2], pct: u32) -> [f32; 2] {
    let clean = |v: f32| if v.is_finite() { v } else { 0.5 };
    let gu = clean(raw[0]).clamp(0.0, 1.0);
    let gv = clean(raw[1]).clamp(0.0, 1.0);
    let Some([au, av]) = *anchor else {
        *anchor = Some([gu, gv]);
        return [gu, gv];
    };
    // Deadzone is ±28% of the fovea box width/height around its center (56% inner safe box),
    // leaving ~22% sharp margin on each side before the feather edge.
    let deadzone = (pct.clamp(PCT_MIN, PCT_MAX) as f32 / 100.0) * DEADZONE_FRACTION;
    if (gu - au).abs() <= deadzone && (gv - av).abs() <= deadzone {
        [au, av]
    } else {
        *anchor = Some([gu, gv]);
        [gu, gv]
    }
}

/// Result of one [`FoveatedTracker::compute`] step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FoveatedUpdate {
    /// The box for this frame.
    pub rect: FoveatedBox,
    /// The subrect base moved from the previous frame: the upscaler's temporal history must be
    /// reset (upstream `subrect_moved`, `dlss.rs:2364-2370`, `:4092-4093`). Not set on the first
    /// frame (`prev != u64::MAX` in upstream).
    pub subrect_moved: bool,
}

/// Per-eye state for the foveated subrect: the gaze dead-zone anchor and the last subrect base.
///
/// Upstream keeps these as the statics `GAZE_ANCHOR` (`dlss.rs:3189`) and
/// `Feature::last_subrect_base` (`dlss.rs:994-995`); here they are plain owned state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FoveatedTracker {
    anchor: Option<[f32; 2]>,
    last_base: Option<[u32; 2]>,
}

impl FoveatedTracker {
    pub const fn new() -> Self {
        Self {
            anchor: None,
            last_base: None,
        }
    }

    /// Forgets the anchor and last base (a new upscaler feature or a fresh eye).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// The current gaze anchor (stabilised gaze UV), if any.
    pub const fn anchor(&self) -> Option<[f32; 2]> {
        self.anchor
    }

    /// One frame of the foveated subrect: stabilises `gaze_uv` with the dead-zone hysteresis,
    /// computes the box and reports whether its render base moved since the last frame.
    ///
    /// Returns `None` when foveation is off (`pct >= 95`) or either image is below 320x240; the
    /// anchor is cleared then (upstream `dlss.rs:3216-3218`). The last subrect base is kept so a
    /// later resume with a different base still reports the jump.
    pub fn compute(
        &mut self,
        render: [u32; 2],
        upscale: [u32; 2],
        pct: u32,
        gaze_uv: [f32; 2],
    ) -> Option<FoveatedUpdate> {
        if !supported(render, upscale, pct) {
            self.anchor = None;
            return None;
        }
        let stable = stabilize_gaze(&mut self.anchor, gaze_uv, pct);
        let rect = FoveatedBox::compute_at(render, upscale, pct, stable)?;
        let moved = self.last_base.is_some_and(|prev| prev != rect.ren_base);
        self.last_base = Some(rect.ren_base);
        Some(FoveatedUpdate {
            rect,
            subrect_moved: moved,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RENDER: [u32; 2] = [2048, 1904];
    const UPSCALE: [u32; 2] = [3072, 2848];

    /// Ported from upstream `dlss.rs:3765-3785`
    /// (`gaze_hysteresis_holds_subrect_still_across_jitter_and_snaps_on_saccade`), driven
    /// through [`FoveatedTracker`] instead of the atomic anchor.
    #[test]
    fn gaze_hysteresis_holds_subrect_still_across_jitter_and_snaps_on_saccade() {
        let mut tracker = FoveatedTracker::new();
        let u0 = tracker.compute(RENDER, UPSCALE, 35, [0.50, 0.50]).unwrap();
        assert_eq!(tracker.anchor(), Some([0.50, 0.50]));
        let r0 = u0.rect;
        // Micro-saccades / eye-tracker jitter within ±9.8% UV must not move the subrect.
        for jitter in [[0.54, 0.48], [0.43, 0.57], [0.58, 0.42], [0.49, 0.51]] {
            let u = tracker.compute(RENDER, UPSCALE, 35, jitter).unwrap();
            assert_eq!(u.rect.ren_base, r0.ren_base);
            assert_eq!(u.rect.out_base, r0.out_base);
            assert!(!u.subrect_moved);
        }
        // A real saccade outside the deadzone re-centers on the new gaze point and locks there.
        let u1 = tracker.compute(RENDER, UPSCALE, 35, [0.72, 0.50]).unwrap();
        assert_eq!(tracker.anchor(), Some([0.72, 0.50]));
        assert_ne!(u1.rect.ren_base, r0.ren_base);
        assert!(u1.subrect_moved);
        let mut anchor = tracker.anchor();
        assert!(anchor.is_some());
        let u2 = tracker.compute(RENDER, UPSCALE, 35, [0.76, 0.54]).unwrap();
        assert_eq!(tracker.anchor(), Some([0.72, 0.50]));
        assert_eq!(u2.rect.ren_base, u1.rect.ren_base);
        assert!(!u2.subrect_moved);
        // The pure anchor helper agrees.
        anchor = None;
        assert_eq!(stabilize_gaze(&mut anchor, [0.50, 0.50], 35), [0.50, 0.50]);
        assert_eq!(stabilize_gaze(&mut anchor, [0.72, 0.50], 35), [0.72, 0.50]);
        assert_eq!(stabilize_gaze(&mut anchor, [0.76, 0.54], 35), [0.72, 0.50]);
    }

    #[test]
    fn unsupported_sizes_and_percentages_return_none_and_clear_anchor() {
        for (render, upscale, pct) in [
            (RENDER, UPSCALE, 95),
            (RENDER, UPSCALE, 100),
            ([319, 240], UPSCALE, 35),
            ([320, 239], UPSCALE, 35),
            (RENDER, [319, 240], 35),
            (RENDER, [320, 239], 35),
        ] {
            let mut tracker = FoveatedTracker::new();
            assert!(tracker.compute(RENDER, UPSCALE, 35, [0.5, 0.5]).is_some());
            assert!(tracker.anchor().is_some());
            assert_eq!(tracker.compute(render, upscale, pct, [0.5, 0.5]), None);
            assert_eq!(
                tracker.anchor(),
                None,
                "anchor cleared on {render:?} {upscale:?} {pct}"
            );
            // compute_at rejects the same inputs directly.
            assert_eq!(
                FoveatedBox::compute_at(render, upscale, pct, [0.5, 0.5]),
                None
            );
        }
        // Exactly at the minimum sizes it works (height 240 < fov minimum 256: the box is the
        // whole 240-pixel image, HLSL clamp semantics which upstream relies on).
        let b = FoveatedBox::compute_at([320, 240], [320, 240], 35, [0.5, 0.5]).unwrap();
        assert!(b.fov_out[0] >= FOV_OUT_MIN && b.fov_out[0] <= 320);
        assert_eq!(b.fov_out[1], 240);
        assert!(b.fov_ren[0] >= FOV_REN_MIN && b.fov_ren[0] <= 320);
        assert!(b.fov_ren[1] >= FOV_REN_MIN && b.fov_ren[1] <= 240);
    }

    #[test]
    fn percentage_is_clamped_to_20_through_90() {
        let at = |pct| FoveatedBox::compute_at(RENDER, UPSCALE, pct, [0.4, 0.6]).unwrap();
        assert_eq!(at(0), at(20));
        assert_eq!(at(10), at(20));
        assert_eq!(at(20), at(20));
        assert_eq!(at(90), at(90));
        assert_eq!(at(91), at(90));
        assert_eq!(at(94), at(90));
        assert!(FoveatedBox::compute_at(RENDER, UPSCALE, 94, [0.4, 0.6]).is_some());
        assert!(FoveatedBox::compute_at(RENDER, UPSCALE, 95, [0.4, 0.6]).is_none());
        // The dead zone clamps the same way (pct 10 -> 20).
        let mut a = None;
        let mut b = None;
        assert_eq!(
            stabilize_gaze(&mut a, [0.0, 0.0], 10),
            stabilize_gaze(&mut b, [0.0, 0.0], 20)
        );
    }

    #[test]
    fn box_is_even_sized_and_always_inside_the_image() {
        let sizes = [
            (RENDER, UPSCALE),
            ([2560, 1440], [3840, 2160]),
            ([1920, 1920], [2880, 2880]),
            ([320, 240], [320, 240]),
            ([321, 241], [321, 241]),
            ([4532, 3401], [4096, 3072]),
        ];
        let gazes = [-0.5f32, 0.0, 0.1, 0.5, 0.9, 1.0, 1.5];
        for (render, upscale) in sizes {
            for pct in [20, 35, 50, 75, 90] {
                for &gu in &gazes {
                    for &gv in &gazes {
                        let b = FoveatedBox::compute_at(render, upscale, pct, [gu, gv]).unwrap();
                        // Even sides come from the `& !1` masks; the only exception is a clamp to
                        // an odd image side below the fov minimum (height 240..256).
                        assert!(b.fov_out[0] % 2 == 0 || b.fov_out[0] == upscale[0]);
                        assert!(b.fov_out[1] % 2 == 0 || b.fov_out[1] == upscale[1]);
                        assert!(b.fov_ren[0] % 2 == 0 || b.fov_ren[0] == render[0]);
                        assert!(b.fov_ren[1] % 2 == 0 || b.fov_ren[1] == render[1]);
                        assert_eq!(b.out_base[0] % 2, 0);
                        assert_eq!(b.out_base[1] % 2, 0);
                        assert_eq!(b.ren_base[0] % 2, 0);
                        assert_eq!(b.ren_base[1] % 2, 0);
                        assert!(b.fov_out[0] <= upscale[0] && b.fov_out[1] <= upscale[1]);
                        assert!(b.fov_ren[0] <= render[0] && b.fov_ren[1] <= render[1]);
                        assert!(b.out_base[0] + b.fov_out[0] <= upscale[0], "{b:?}");
                        assert!(b.out_base[1] + b.fov_out[1] <= upscale[1], "{b:?}");
                        assert!(b.ren_base[0] + b.fov_ren[0] <= render[0], "{b:?}");
                        assert!(b.ren_base[1] + b.fov_ren[1] <= render[1], "{b:?}");
                        assert!(b.fov_out[0] >= FOV_OUT_MIN.min(upscale[0]));
                        assert!(b.fov_out[1] >= FOV_OUT_MIN.min(upscale[1]));
                        assert!(b.fov_ren[0] >= FOV_REN_MIN && b.fov_ren[1] >= FOV_REN_MIN);
                        assert!(b.feather <= FEATHER_MAX);
                    }
                }
            }
        }
    }

    #[test]
    fn gaze_at_the_image_centre_centres_the_box_and_edges_clamp_it() {
        let b = FoveatedBox::compute_at(RENDER, UPSCALE, 50, [0.5, 0.5]).unwrap();
        // 50% box: 1536x1424 out, 1024x952 render.
        assert_eq!(b.fov_out, [1536, 1424]);
        assert_eq!(b.fov_ren, [1024, 952]);
        // Centred: (3072-1536)/2 = 768, (2848-1424)/2 = 712.
        assert_eq!(b.out_base, [768, 712]);
        assert_eq!(b.ren_base, [512, 476]);
        // Top-left and bottom-right gaze clamp the base to 0 / max.
        let tl = FoveatedBox::compute_at(RENDER, UPSCALE, 50, [0.0, 0.0]).unwrap();
        assert_eq!(tl.out_base, [0, 0]);
        assert_eq!(tl.ren_base, [0, 0]);
        let br = FoveatedBox::compute_at(RENDER, UPSCALE, 50, [1.0, 1.0]).unwrap();
        assert_eq!(br.out_base, [3072 - 1536, 2848 - 1424]);
        assert_eq!(br.ren_base, [2048 - 1024, 1904 - 952]);
    }

    #[test]
    fn feather_width_is_24_and_weight_climbs_from_the_seam_to_the_interior() {
        let b = FoveatedBox::compute_at(RENDER, UPSCALE, 35, [0.72, 0.50]).unwrap();
        assert_eq!(b.feather, FEATHER_MAX);
        assert_eq!(
            b.feather,
            FEATHER_MAX
                .min(b.fov_out[0] / FEATHER_DIVISOR)
                .min(b.fov_out[1] / FEATHER_DIVISOR)
        );
        let mid_y = b.out_base[1] + b.fov_out[1] / 2;
        // Outside the box: no weight.
        assert_eq!(b.feather_weight_at([b.out_base[0] - 1, mid_y]), None);
        assert_eq!(
            b.feather_weight_at([b.out_base[0] + b.fov_out[0], mid_y]),
            None
        );
        // On the seam edge (d = 0): smoothstep(0.5 / 24).
        let edge = b.feather_weight_at([b.out_base[0], mid_y]).unwrap();
        let expected_edge = smoothstep_01(0.5 / 24.0);
        assert!(
            (edge - expected_edge).abs() < 1e-6,
            "{edge} {expected_edge}"
        );
        assert!(edge > 0.0 && edge < 0.01);
        // Symmetric on the far edge.
        let far = b
            .feather_weight_at([b.out_base[0] + b.fov_out[0] - 1, mid_y])
            .unwrap();
        assert!((far - edge).abs() < 1e-6);
        // One pixel further in is strictly closer to full quality, and still < 1.
        let mut prev = edge;
        for i in 1..b.feather {
            let w = b.feather_weight_at([b.out_base[0] + i, mid_y]).unwrap();
            assert!(w > prev && w < 1.0, "i={i} w={w}");
            prev = w;
        }
        // At d == feather the pixel is no longer feathered (untouched full-quality pixel).
        assert_eq!(
            b.feather_weight_at([b.out_base[0] + b.feather, mid_y]),
            None
        );
        assert_eq!(
            b.feather_weight_at([b.out_base[0] + b.feather - 1, mid_y])
                .is_some(),
            true
        );
        // The box centre and interior are not in the feather band.
        assert_eq!(
            b.feather_weight_at([b.out_base[0] + b.fov_out[0] / 2, mid_y]),
            None
        );
        // Top/bottom seam uses the same `d = min(dx, dy)`.
        let mid_x = b.out_base[0] + b.fov_out[0] / 2;
        let top = b.feather_weight_at([mid_x, b.out_base[1]]).unwrap();
        assert!((top - edge).abs() < 1e-6);
        // `contains_output` covers the box only.
        assert!(b.contains_output(b.out_base));
        assert!(b.contains_output([
            b.out_base[0] + b.fov_out[0] - 1,
            b.out_base[1] + b.fov_out[1] - 1
        ]));
        assert!(!b.contains_output([b.out_base[0] + b.fov_out[0], b.out_base[1]]));
        assert!(!b.contains_output([b.out_base[0], b.out_base[1].wrapping_sub(1)]));
    }

    #[test]
    fn feather_of_zero_and_tiny_dimensions_never_panics() {
        // A hand-built box with feather 0 has no feather band.
        let b = FoveatedBox::compute_at([320, 240], [320, 240], 20, [0.5, 0.5]).unwrap();
        let zero = FoveatedBox { feather: 0, ..b };
        assert_eq!(zero.feather_weight_at(zero.out_base), None);
        // A box whose origin is at u32::MAX offsets overflows nothing and is simply outside.
        let absurd = FoveatedBox {
            out_base: [u32::MAX, u32::MAX],
            ..b
        };
        assert!(!absurd.contains_output([0, 0]));
        assert_eq!(absurd.feather_weight_at([u32::MAX, u32::MAX]), None);
    }

    #[test]
    fn dead_zone_boundary_holds_inside_and_reanchors_just_outside() {
        let deadzone = (35.0_f32 / 100.0) * DEADZONE_FRACTION; // 0.098
        let mut anchor = None;
        assert_eq!(stabilize_gaze(&mut anchor, [0.5, 0.5], 35), [0.5, 0.5]);
        // Just inside the boundary on each axis: held.
        let inside_u = 0.5 + deadzone - 0.001;
        let inside_v = 0.5 - deadzone + 0.001;
        assert_eq!(stabilize_gaze(&mut anchor, [inside_u, 0.5], 35), [0.5, 0.5]);
        assert_eq!(stabilize_gaze(&mut anchor, [0.5, inside_v], 35), [0.5, 0.5]);
        assert_eq!(
            stabilize_gaze(&mut anchor, [inside_u, inside_v], 35),
            [0.5, 0.5]
        );
        // Just outside on either axis: re-anchors on the new point.
        let outside_u = 0.5 + deadzone + 0.001;
        let outside_v = 0.5 - deadzone - 0.001;
        assert_eq!(
            stabilize_gaze(&mut anchor, [outside_u, 0.5], 35),
            [outside_u, 0.5]
        );
        assert_eq!(
            stabilize_gaze(&mut anchor, [outside_u, 0.5], 35),
            [outside_u, 0.5]
        );
        assert_eq!(
            stabilize_gaze(&mut anchor, [outside_u, outside_v], 35),
            [outside_u, outside_v]
        );
        // The dead zone scales with pct: at 90 it is 0.252, so a 0.1 step is held.
        let mut anchor = None;
        assert_eq!(stabilize_gaze(&mut anchor, [0.5, 0.5], 90), [0.5, 0.5]);
        assert_eq!(stabilize_gaze(&mut anchor, [0.6, 0.5], 90), [0.5, 0.5]);
        // ... and at 20 it is 0.056, so the same step re-anchors.
        let mut anchor = None;
        assert_eq!(stabilize_gaze(&mut anchor, [0.5, 0.5], 20), [0.5, 0.5]);
        assert_eq!(stabilize_gaze(&mut anchor, [0.6, 0.5], 20), [0.6, 0.5]);
    }

    #[test]
    fn out_of_range_and_non_finite_gaze_never_yields_nan_or_an_escaping_box() {
        // Out-of-range gaze clamps to [0, 1] like upstream (`clamp(0.0, 1.0)`); a non-finite
        // sample counts as the image centre 0.5 (our guard).
        for (raw, expected) in [
            ([-2.0, 3.0], [0.0, 1.0]),
            ([2.0, -3.0], [1.0, 0.0]),
            ([f32::NAN, 0.5], [0.5, 0.5]),
            ([0.5, f32::NAN], [0.5, 0.5]),
            ([f32::INFINITY, f32::NEG_INFINITY], [0.5, 0.5]),
        ] {
            let mut tracker = FoveatedTracker::new();
            let u = tracker.compute(RENDER, UPSCALE, 35, raw).unwrap();
            let anchor = tracker.anchor().unwrap();
            assert!(
                anchor[0].is_finite() && anchor[1].is_finite(),
                "{raw:?} -> {anchor:?}"
            );
            assert!((0.0..=1.0).contains(&anchor[0]) && (0.0..=1.0).contains(&anchor[1]));
            assert_eq!(anchor, expected, "{raw:?}");
            let b = u.rect;
            assert!(b.out_base[0] + b.fov_out[0] <= b.upscale[0]);
            assert!(b.out_base[1] + b.fov_out[1] <= b.upscale[1]);
            assert!(b.ren_base[0] + b.fov_ren[0] <= b.render[0]);
            assert!(b.ren_base[1] + b.fov_ren[1] <= b.render[1]);
            // The box matches the clamped gaze exactly.
            let want = FoveatedBox::compute_at(RENDER, UPSCALE, 35, expected).unwrap();
            assert_eq!(b, want);
        }
    }

    #[test]
    fn subrect_moved_only_on_base_change_and_not_on_first_frame_or_resume() {
        let mut tracker = FoveatedTracker::new();
        let first = tracker.compute(RENDER, UPSCALE, 35, [0.5, 0.5]).unwrap();
        assert!(!first.subrect_moved);
        let again = tracker.compute(RENDER, UPSCALE, 35, [0.5, 0.5]).unwrap();
        assert!(!again.subrect_moved);
        // Disabling and resuming with the same base is not a jump (last base is kept).
        let mut t2 = FoveatedTracker::new();
        assert!(
            !t2.compute(RENDER, UPSCALE, 35, [0.5, 0.5])
                .unwrap()
                .subrect_moved
        );
        assert!(t2.compute(RENDER, UPSCALE, 95, [0.5, 0.5]).is_none());
        assert!(
            !t2.compute(RENDER, UPSCALE, 35, [0.5, 0.5])
                .unwrap()
                .subrect_moved
        );
        // Resuming on a different base after a saccade is a jump.
        let mut t3 = FoveatedTracker::new();
        assert!(
            !t3.compute(RENDER, UPSCALE, 35, [0.1, 0.1])
                .unwrap()
                .subrect_moved
        );
        let jumped = t3.compute(RENDER, UPSCALE, 35, [0.9, 0.9]).unwrap();
        assert!(jumped.subrect_moved);
        assert!(
            !t3.compute(RENDER, UPSCALE, 35, [0.9, 0.9])
                .unwrap()
                .subrect_moved
        );
        // reset() clears everything.
        t3.reset();
        assert_eq!(t3.anchor(), None);
        assert!(
            !t3.compute(RENDER, UPSCALE, 35, [0.9, 0.9])
                .unwrap()
                .subrect_moved
        );
    }
}
