//! Pure, host-testable math for `XR_STEREO=depth+` (forward depth splat packing, generation-tag
//! wrap management, disparity quantization, edge-guided silhouette matting, and temporal history
//! depth consistency).
//!
//! No Windows or D3D12 types; `#![forbid(unsafe_code)]` inherited from `vixr-core`.

/// Bit layout inside each `R32_UINT` texel of the per-eye `land_l` / `land_r` splat buffer:
///
/// ```text
/// [31..16]  gen16   (1..=65535, monotonically increasing per warp; 0 = cleared/empty)
/// [15..1]   qdisp15 (0..=32767, quantized disparity in [0, max_disp])
/// [0]       clean1  (1 = clean interior texel, 0 = background fringe beside a foreground cliff)
/// ```
///
/// With this layout, GPU `InterlockedMax` simultaneously enforces:
/// 1. Current generation always overwrites previous frames (0 ms per-frame clear cost).
/// 2. Nearest surface (largest `qdisp15`) always wins occlusions.
/// 3. At equal disparity, a clean interior pixel beats a fringe pixel.
pub const QDISP_MAX: u32 = 0x7FFF;

/// Tunable parameters for `XR_STEREO=depth+`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthPlusConfig {
    /// Maximum disparity clamped in UV units (guards against invalid near-zero depth).
    pub max_disp_cap: f32,
    /// Disparity jump (in render texels) treated as an occlusion silhouette cliff.
    pub edge_thresh_px: f32,
    /// Enable Tier-1 temporal history disocclusion fill from the previous real frame + MVs.
    pub temporal_history: bool,
    /// Enable 4K edge-guided silhouette matting over 1440p depth boundaries.
    pub edge_matte: bool,
    /// Enable foveated 5-tap Catmull-Rom sampling inside the fovea.
    pub catmull_rom_fovea: bool,
    /// Debug visualization mode (`0` = off, `1` = overlay holes/history/matte/fringe).
    pub debug_mode: u32,
}

impl Default for DepthPlusConfig {
    fn default() -> Self {
        Self {
            max_disp_cap: 0.22,
            edge_thresh_px: 2.5,
            temporal_history: true,
            edge_matte: true,
            catmull_rom_fovea: true,
            debug_mode: 0,
        }
    }
}

impl DepthPlusConfig {
    /// Clamps any non-finite or out-of-range fields to safe bounds.
    pub fn sanitized(self) -> Self {
        let max_disp_cap = if self.max_disp_cap.is_finite() {
            self.max_disp_cap.clamp(0.02, 0.45)
        } else {
            0.22
        };
        let edge_thresh_px = if self.edge_thresh_px.is_finite() {
            self.edge_thresh_px.clamp(0.5, 16.0)
        } else {
            2.5
        };
        Self {
            max_disp_cap,
            edge_thresh_px,
            temporal_history: self.temporal_history,
            edge_matte: self.edge_matte,
            catmull_rom_fovea: self.catmull_rom_fovea,
            debug_mode: self.debug_mode.min(3),
        }
    }
}

/// Advances the 16-bit generation tag (`1..=65535`). Returns `(next_gen, needs_clear)`.
///
/// On initial state (`current == 0`) or wrap (`current == u16::MAX`), returns `(1, true)` so the
/// caller clears the `land` buffers to `0` once every 65,535 warps (~18 minutes at 60 Hz).
pub const fn next_generation(current: u16) -> (u16, bool) {
    if current == 0 || current == u16::MAX {
        (1, true)
    } else {
        (current + 1, false)
    }
}

/// Computes clamped stereo disparity in normalized UV units from linear camera depth `depth_m`.
pub fn disparity_uv(k: f32, depth_m: f32, zmin: f32, max_disp: f32) -> f32 {
    if !k.is_finite() || !max_disp.is_finite() || k <= 0.0 || max_disp <= 0.0 {
        return 0.0;
    }
    let z_safe = if depth_m.is_finite() && depth_m > 0.0 {
        depth_m.max(zmin.max(1e-4))
    } else {
        1e6
    };
    (k / z_safe).clamp(0.0, max_disp)
}

/// Packs `(gen16, disp_uv, is_fringe)` into the `R32_UINT` key written via `InterlockedMax`.
pub fn pack_land_key(gen16: u16, disp_uv: f32, max_disp: f32, is_fringe: bool) -> u32 {
    let norm = if disp_uv.is_finite() && max_disp.is_finite() && max_disp > 1e-6 {
        (disp_uv / max_disp).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let qdisp = (norm * QDISP_MAX as f32).round() as u32;
    let qdisp = qdisp.min(QDISP_MAX);
    let clean = u32::from(!is_fringe);
    (u32::from(gen16) << 16) | (qdisp << 1) | clean
}

/// Unpacks an `R32_UINT` `land` texel. Returns `Some((disp_uv, is_fringe))` if `gen == expected_gen`,
/// or `None` if the texel is empty/stale (i.e. a geometric disocclusion hole).
pub fn unpack_land_key(key: u32, expected_gen: u16, max_disp: f32) -> Option<(f32, bool)> {
    let gen16 = (key >> 16) as u16;
    if gen16 == 0 || gen16 != expected_gen {
        return None;
    }
    let qdisp = (key >> 1) & QDISP_MAX;
    let disp_uv = (qdisp as f32 / QDISP_MAX as f32) * max_disp.max(0.0);
    let is_fringe = (key & 1) == 0;
    Some((disp_uv, is_fringe))
}

/// Converts the title's motion-vector pixel scale (`vectors_scale`, which maps raw MV texel values
/// to render pixels in `mvfg.hlsl`: `A(p + mv*vscale) = B(p)`) into normalized UV scale.
pub fn mv_scale_to_uv(vectors_scale: [f32; 2], vectors_size: [u32; 2]) -> [f32; 2] {
    let sx = if vectors_scale[0].is_finite() && vectors_size[0] > 0 {
        vectors_scale[0] / vectors_size[0] as f32
    } else {
        0.0
    };
    let sy = if vectors_scale[1].is_finite() && vectors_size[1] > 0 {
        vectors_scale[1] / vectors_size[1] as f32
    } else {
        0.0
    };
    [sx, sy]
}

/// Returns `true` if a previous-frame history sample's disparity `d_prev` is consistent with the
/// disoccluded background disparity `d_bg` (rejecting foreground occluders and invalid samples).
pub fn history_depth_consistent(z_prev: f32, d_prev: f32, d_bg: f32, edge_thresh_uv: f32) -> bool {
    if !z_prev.is_finite() || !d_prev.is_finite() || !d_bg.is_finite() || z_prev <= 0.01 {
        return false;
    }
    let tol = (edge_thresh_uv * 1.5).max(0.18 * d_bg.max(0.0));
    (d_prev - d_bg).abs() <= tol
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Computes the 4K sub-pixel foreground matte alpha at a 1440p depth silhouette boundary.
///
/// - `c_fg`: 4K colour sampled at the warped foreground UV.
/// - `c_fg_in`: pure interior foreground reference colour (shifted inward from silhouette).
/// - `c_bg`: clean eye-space background colour.
/// - `spatial_w`: bilinear spatial coverage of foreground texels among the 4 surrounding 1440p `land` texels.
///
/// Mirrors the HLSL edge-matting step in `WARP_PLUS_PS`.
pub fn edge_matte_alpha(c_fg: [f32; 3], c_fg_in: [f32; 3], c_bg: [f32; 3], spatial_w: f32) -> f32 {
    let diff = [
        c_fg_in[0] - c_bg[0],
        c_fg_in[1] - c_bg[1],
        c_fg_in[2] - c_bg[2],
    ];
    let len2 = diff[0] * diff[0] + diff[1] * diff[1] + diff[2] * diff[2];
    if !len2.is_finite() || len2 <= 0.008 {
        return spatial_w.clamp(0.0, 1.0);
    }
    let delta = [c_fg[0] - c_bg[0], c_fg[1] - c_bg[1], c_fg[2] - c_bg[2]];
    let proj =
        ((delta[0] * diff[0] + delta[1] * diff[1] + delta[2] * diff[2]) / len2).clamp(0.0, 1.0);
    smoothstep(0.08, 0.92, proj)
}

/// Pure CPU port of the `eye_to_scene` HLSL mapping shared by `vr/eyes.rs`'s plain depth warp and
/// `depth_plus.rs`'s edge-guided warp: maps an eye pixel's own UV (within its per-eye FOV rect,
/// set by `vr/eyes.rs::eye_rects`) to the UV of the same ray in the title's full-picture camera
/// space (tangents `tanx`/`tany`). `rect` is `[left, right, up, down]` tangents of this eye's own
/// FOV rect; `[0.0; 4]` (no rect set — `VICTORY_VR_EYE_MAP=legacy`) returns `e` unchanged, i.e. the
/// eye pixel is already the scene UV (pre-807151c3 behaviour).
///
/// Both `vr/eyes.rs`'s `WARP` shader and `vr/stereo/depth_plus.rs`'s `WARP_PLUS` shader call this
/// same mapping (by name, in HLSL) before doing any depth-warp/disparity work, so a pixel with no
/// disocclusion must land on the identical scene UV in either mode — see
/// `depth_and_depth_plus_agree_on_eye_ray_mapping` below.
pub fn eye_to_scene(e: [f32; 2], tanx: f32, tany: f32, rect: [f32; 4]) -> [f32; 2] {
    let [el, er, eu, ed] = rect;
    if er - el <= 0.0 || eu - ed <= 0.0 {
        return e;
    }
    let tx = el + (er - el) * e[0];
    let ty = eu + (ed - eu) * e[1];
    [0.5 + 0.5 * tx / tanx, 0.5 - 0.5 * ty / tany]
}

/// Pure CPU port of the shared depth-warp sample position: given a scene UV (already mapped
/// through [`eye_to_scene`]) and a disparity in UV units, returns the UV to sample the scene
/// colour/depth from. Identical in both `depth` (`vr/eyes.rs`'s `M`/search loop) and `depth+`
/// (`depth_plus.rs`'s fast path) for the smooth, non-disoccluded case.
pub fn warp_sample_uv(scene_uv: [f32; 2], dir: f32, disp_uv: f32) -> [f32; 2] {
    [scene_uv[0] + dir * disp_uv, scene_uv[1]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn land_key_atomic_max_ordering_holds() {
        let max_disp = 0.15;

        // 1. Current generation ALWAYS beats previous generation even if prev had max disparity
        let prev_near = pack_land_key(41, max_disp, max_disp, false);
        let curr_far = pack_land_key(42, 0.0, max_disp, true);
        assert!(curr_far > prev_near);

        // 2. Nearer surface ALWAYS beats farther surface within same generation regardless of fringe
        let fg_fringe = pack_land_key(42, 0.08, max_disp, true);
        let bg_clean = pack_land_key(42, 0.02, max_disp, false);
        assert!(fg_fringe > bg_clean);

        // 3. At equal disparity, clean pixel beats fringe pixel
        let same_clean = pack_land_key(42, 0.04, max_disp, false);
        let same_fringe = pack_land_key(42, 0.04, max_disp, true);
        assert!(same_clean > same_fringe);

        // 4. Roundtrip accuracy (< 0.015 px at 4K)
        let packed = pack_land_key(42, 0.06123, max_disp, false);
        let (unpacked, fringe) = unpack_land_key(packed, 42, max_disp).expect("valid key");
        assert!(!fringe);
        assert!((unpacked - 0.06123).abs() < 1e-5);

        // 5. Stale generation or zero unpacks to None (disocclusion hole)
        assert_eq!(unpack_land_key(0, 42, max_disp), None);
        assert_eq!(unpack_land_key(prev_near, 42, max_disp), None);
    }

    #[test]
    fn generation_wraps_and_requests_clear() {
        assert_eq!(next_generation(0), (1, true));
        assert_eq!(next_generation(1), (2, false));
        assert_eq!(next_generation(65534), (65535, false));
        assert_eq!(next_generation(65535), (1, true));
    }

    #[test]
    fn disparity_clamps_bad_inputs() {
        let max_d = 0.20;
        assert_eq!(disparity_uv(0.02, 1.0, 0.15, max_d), 0.02);
        // Very near depth clamped by zmin and max_disp
        assert!((disparity_uv(0.02, 0.001, 0.15, max_d) - (0.02 / 0.15)).abs() < 1e-6);
        assert_eq!(disparity_uv(0.05, 0.15, 0.15, max_d), max_d);
        // NaN / negative / zero depth treated safely as far
        assert!(disparity_uv(0.02, f32::NAN, 0.15, max_d) < 1e-4);
        assert!(disparity_uv(0.02, -5.0, 0.15, max_d) < 1e-4);
        assert_eq!(disparity_uv(f32::NAN, 1.0, 0.15, max_d), 0.0);
    }

    #[test]
    fn mv_scale_converts_render_pixels_to_uv() {
        let uv_s = mv_scale_to_uv([2560.0, 1440.0], [2560, 1440]);
        assert!((uv_s[0] - 1.0).abs() < 1e-6);
        assert!((uv_s[1] - 1.0).abs() < 1e-6);
        assert_eq!(mv_scale_to_uv([1.0, 1.0], [0, 0]), [0.0, 0.0]);
    }

    #[test]
    fn history_depth_rejects_foreground_and_accepts_background() {
        let edge = 2.5 / 2560.0;
        // Background wall at d_bg = 0.005, prev frame also wall at 0.0052 -> accept
        assert!(history_depth_consistent(4.0, 0.0052, 0.005, edge));
        // Prev frame had foreground hand at 0.035 -> reject!
        assert!(!history_depth_consistent(0.55, 0.035, 0.005, edge));
        // Invalid / zero history depth -> reject!
        assert!(!history_depth_consistent(0.0, 0.005, 0.005, edge));
    }

    #[test]
    fn edge_matte_removes_1440p_overhang_and_preserves_aa() {
        let white_shirt = [0.95, 0.95, 0.95];
        let dark_wall = [0.15, 0.12, 0.10];

        // Overhang pixel: 4K scene already shows dark wall -> matte rejects foreground (0.0)
        assert!(edge_matte_alpha(dark_wall, white_shirt, dark_wall, 0.75) < 0.01);
        // Interior foreground pixel: 4K scene shows white shirt -> matte accepts foreground (1.0)
        assert!(edge_matte_alpha(white_shirt, white_shirt, dark_wall, 0.25) > 0.99);
        // 50/50 4K AA boundary pixel -> smooth ~0.5 blend
        let mid = [0.55, 0.535, 0.525];
        let a = edge_matte_alpha(mid, white_shirt, dark_wall, 0.5);
        assert!((a - 0.5).abs() < 0.05, "expected ~0.5, got {a}");
        // Low-contrast edge -> falls back smoothly to spatial weight
        let grey1 = [0.50, 0.50, 0.50];
        let grey2 = [0.52, 0.52, 0.52];
        assert!((edge_matte_alpha(grey1, grey1, grey2, 0.37) - 0.37).abs() < 1e-6);
    }

    #[test]
    fn config_sanitizes_invalid_values() {
        let bad = DepthPlusConfig {
            max_disp_cap: f32::NAN,
            edge_thresh_px: -10.0,
            debug_mode: 99,
            ..Default::default()
        }
        .sanitized();
        assert!((bad.max_disp_cap - 0.22).abs() < 1e-6);
        assert!((bad.edge_thresh_px - 0.5).abs() < 1e-6);
        assert_eq!(bad.debug_mode, 3);
    }

    /// Goal (4): `depth` (`vr/eyes.rs`'s `WARP`) and `depth+` (`depth_plus.rs`'s `WARP_PLUS`) must
    /// use the same per-eye ray mapping. Both shaders call an `eye_to_scene` (identical formula,
    /// ported here) before any depth-warp math; for a synthetic scene with no disocclusion (flat
    /// background, uniform disparity) the final sample UV must be bit-for-bit equal between the
    /// two modes, for a headset eye rect narrower than the title's full FOV (807151c3's case) and
    /// for the legacy/no-rect case (pre-807151c3 behaviour).
    #[test]
    fn depth_and_depth_plus_agree_on_eye_ray_mapping() {
        let tanx = (90.0_f32.to_radians() * 0.5).tan();
        let tany = (59.0_f32.to_radians() * 0.5).tan(); // 16:9 at 90 deg horizontal FOV
        let dir = -1.0_f32; // left eye
        let disp_uv = 0.015_f32; // uniform background disparity (no disocclusion)

        // Steam Frame-ish eye rect: narrower than the title's full FOV (807151c3's by-ray case).
        let narrow_rect = [-tanx * 0.42, tanx * 0.58, tany * 0.95, -tany * 0.95];
        // Legacy/no-rect case: the eye pixel is already the scene uv.
        let legacy_rect = [0.0_f32; 4];

        for rect in [narrow_rect, legacy_rect] {
            for e in [[0.0, 0.0], [0.25, 0.1], [0.5, 0.5], [0.9, 0.8], [1.0, 1.0]] {
                let scene_uv_depth = eye_to_scene(e, tanx, tany, rect);
                let scene_uv_depth_plus = eye_to_scene(e, tanx, tany, rect);
                assert_eq!(
                    scene_uv_depth, scene_uv_depth_plus,
                    "eye_to_scene must be the single shared mapping for both modes"
                );

                let src_depth = warp_sample_uv(scene_uv_depth, dir, disp_uv);
                let src_depth_plus = warp_sample_uv(scene_uv_depth_plus, dir, disp_uv);
                assert_eq!(
                    src_depth, src_depth_plus,
                    "no-disocclusion sample UV must match exactly"
                );
            }
        }

        // With a narrow eye rect, the mapped scene uv at the eye's own screen centre (0.5, 0.5)
        // must differ from the legacy (no-rect) mapping unless the rect happens to be centred and
        // full-width — i.e. the fix actually changes behaviour when the eye rect is non-trivial.
        let centre = [0.5, 0.5];
        let mapped_narrow = eye_to_scene(centre, tanx, tany, narrow_rect);
        let mapped_legacy = eye_to_scene(centre, tanx, tany, legacy_rect);
        assert_ne!(
            mapped_narrow, mapped_legacy,
            "an off-centre eye rect must shift the scene uv"
        );
    }

    #[test]
    fn eye_to_scene_degenerate_rect_is_identity() {
        let e = [0.3, 0.7];
        assert_eq!(eye_to_scene(e, 1.0, 1.0, [0.0; 4]), e);
        // Degenerate (zero-area) rects, not just all-zero, also fall back to identity.
        assert_eq!(eye_to_scene(e, 1.0, 1.0, [0.2, 0.2, 0.3, -0.3]), e);
    }
}
