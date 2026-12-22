//! Pure, host-testable stereo mode configuration, GPU pass classification, stereo cost model,
//! and `depth+` warp packing/matting math.
//!
//! No Windows or D3D12 types; no `unsafe`.

pub mod aer;
pub mod camera;
pub mod cant;
pub mod coverage;
pub mod depth_plus;
pub mod edge;
pub mod gather;
pub mod late_split;
/// The last frame's camera, for the memory of the background.
pub mod plate;
pub mod orient;
pub mod tdepth;

use core::fmt;

/// Active VR stereo mode selected by `XR_STEREO`.
///
/// Default is [`StereoMode::Depth`], preserving existing behaviour unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StereoMode {
    /// Existing centre-view depth warp (`vr/eyes.rs` default).
    #[default]
    Depth,
    /// Upgraded depth warp: forward splat + edge-guided depth upsampling + temporal/cross-eye
    /// disocclusion fill + Catmull-Rom foveal sampling.
    DepthPlus,
    /// Alternate-eye rendering (render L/R on alternating frames, reproject the other eye).
    Aer,
    /// Dual-pass / split view-independent + per-eye view-dependent rendering.
    Dual,
    /// Wide-FOV centre render + per-eye depth warp with expanded disocclusion margin.
    Wide,
}

impl StereoMode {
    /// Parses `XR_STEREO` (case-insensitive, trimmed). Unknown or empty values fall back to
    /// [`StereoMode::Depth`] so unset/unrecognised values keep existing behaviour.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "depth" | "default" => Self::Depth,
            "depth+" | "depth_plus" | "depthplus" | "depth2" | "dibr" => Self::DepthPlus,
            "aer" | "alt" | "alternate" => Self::Aer,
            "dual" | "split" | "native" => Self::Dual,
            "wide" | "wide_depth" | "widedepth" => Self::Wide,
            _ => Self::Depth,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Depth => "depth",
            Self::DepthPlus => "depth+",
            Self::Aer => "aer",
            Self::Dual => "dual",
            Self::Wide => "wide",
        }
    }
}

impl fmt::Display for StereoMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// High-level functional category of a GPU pass inside a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassKind {
    /// Depth-only shadow map or shadow atlas rasterization.
    ShadowMap,
    /// Ray-tracing BLAS/TLAS acceleration structure build or position copy.
    RtBuild,
    /// Compute or graphics shader performing inline ray tracing (BVH/TLAS traversal).
    RtDispatch,
    /// Render-resolution depth-only prepass / Hi-Z depth pass.
    DepthPrepass,
    /// Opaque G-buffer geometry pass (MRT >= 2 at render resolution, depth write, no blend).
    GBuffer,
    /// Screen-space compute pass (lighting, SSAO, volumetrics, sky, GI) without RT, pre-upscale.
    LightingCompute,
    /// Non-blended single-RT graphics pass at render/half/quarter resolution pre-upscale.
    LightingGraphics,
    /// Blended graphics pass (transparents, particles, decals, water, foliage alpha).
    Transparent,
    /// Non-screen-space compute (culling, indirect argument build, world-space probes, skinning).
    CullingOrWorldCompute,
    /// Temporal upscaler (FSR / DLSS / DittoSR).
    Upscaler,
    /// Post-upscale effects (bloom, tonemap, grading, blur, DoF, sharpen) before UI.
    PostProcess,
    /// UI / HUD rendering and overlay composition.
    UiHud,
    /// Frame generation (FSR FG / MVFG / DLSS FG) and FG input copies.
    FrameGen,
    /// VR stereo eye warp, linear depth conversion, spectator mirror, and XR swapchain copy.
    VrEyes,
    /// Translation-layer bookkeeping (uploads, mip copies, depth twins, preludes, present copy).
    LayerOverhead,
    /// Uncategorised / small utility pass.
    Other,
}

impl PassKind {
    pub const ALL: [PassKind; 16] = [
        Self::ShadowMap,
        Self::RtBuild,
        Self::RtDispatch,
        Self::DepthPrepass,
        Self::GBuffer,
        Self::LightingCompute,
        Self::LightingGraphics,
        Self::Transparent,
        Self::CullingOrWorldCompute,
        Self::Upscaler,
        Self::PostProcess,
        Self::UiHud,
        Self::FrameGen,
        Self::VrEyes,
        Self::LayerOverhead,
        Self::Other,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ShadowMap => "shadow_map",
            Self::RtBuild => "rt_build",
            Self::RtDispatch => "rt_dispatch",
            Self::DepthPrepass => "depth_prepass",
            Self::GBuffer => "gbuffer",
            Self::LightingCompute => "lighting_compute",
            Self::LightingGraphics => "lighting_graphics",
            Self::Transparent => "transparent",
            Self::CullingOrWorldCompute => "culling_or_world_compute",
            Self::Upscaler => "upscaler",
            Self::PostProcess => "post_process",
            Self::UiHud => "ui_hud",
            Self::FrameGen => "frame_gen",
            Self::VrEyes => "vr_eyes",
            Self::LayerOverhead => "layer_overhead",
            Self::Other => "other",
        }
    }
}

/// Whether a pass depends on the eye camera viewpoint (and therefore must run twice in split/dual
/// stereo, or can be shared once across both eyes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewDependence {
    /// Independent of eye position/orientation (shadows, BLAS/TLAS builds, world probes, union
    /// frustum culling, layer texture uploads). Runs 1x in split stereo.
    ViewIndependent,
    /// View-dependent in principle, but low-frequency / diffuse / shadow-ray outputs can be
    /// computed once from the centre view and reprojected to both eyes with acceptable error.
    SharedCandidate,
    /// Strongly view-dependent (G-buffer, depth prepass, glossy reflections, transparents,
    /// upscaling, post-process). Must run per eye (2x, optionally VRS-foveated) in true stereo.
    ViewDependent,
    /// Runs after stereo generation or per-eye presentation (UI panel, VR warp, FG).
    PostStereo,
}

impl ViewDependence {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ViewIndependent => "view_independent",
            Self::SharedCandidate => "shared_candidate",
            Self::ViewDependent => "view_dependent",
            Self::PostStereo => "post_stereo",
        }
    }
}

/// Tag identifying well-known translation-layer passes (never contains game-private hashes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayerTag {
    #[default]
    None,
    RtBuild,
    Upscaler,
    AfterUpscaler,
    FrameGenInputs,
    FrameGenEval,
    FrameGenCopy,
    HudlessCopy,
    VrEyes,
    PresentCopy,
    ListStart,
    LayerOther,
}

/// Pure metadata observed for a single GPU pass stretch.
#[derive(Clone, Copy, Debug, Default)]
pub struct PassObservation {
    pub layer_tag: LayerTag,
    pub is_compute: bool,
    pub is_mesh: bool,
    pub has_ps: bool,
    pub has_rt: bool,
    pub blend: bool,
    pub depth_test: bool,
    pub depth_write: bool,
    pub has_dsv: bool,
    pub presented_target: bool,
    pub is_ui_composite: bool,
    pub fovea_scene: bool,
    pub rtv_count: u8,
    pub target_w: u32,
    pub target_h: u32,
    pub target_array: u16,
    pub dsv_w: u32,
    pub dsv_h: u32,
    pub groups: [u32; 3],
    pub render_w: u32,
    pub render_h: u32,
    pub output_w: u32,
    pub output_h: u32,
    pub after_gbuffer: bool,
    pub after_upscaler: bool,
    pub is_indirect: bool,
}

fn near_dim(actual: u32, expected: u32) -> bool {
    expected > 0 && actual.abs_diff(expected) <= 32
}

fn near_size(w: u32, h: u32, rw: u32, rh: u32) -> bool {
    near_dim(w, rw) && near_dim(h, rh)
}

/// True if `(w, h)` matches render resolution or a clean screen-space downsample (`1/2`, `1/4`, `1/8`).
fn is_screen_res(w: u32, h: u32, rw: u32, rh: u32) -> bool {
    if rw == 0 || rh == 0 || w == 0 || h == 0 {
        return false;
    }
    for div in [1u32, 2, 4, 8] {
        let ew = rw.div_ceil(div);
        let eh = rh.div_ceil(div);
        if w.abs_diff(ew) <= 16 && h.abs_diff(eh) <= 16 {
            return true;
        }
    }
    false
}

/// True if a compute dispatch's `(gx, gy, gz)` matches a 2D screen-space grid (including
/// non-square wave32 tiles such as 8x4 -> 320x360), a 1D flattened screen-tile grid (e.g.
/// `160*90 = 14400` or half-tile `7200`), or a 3D camera-frustum froxel grid (`gx>=4, gy>=4, gz>=8`).
pub fn is_screen_space_dispatch(groups: [u32; 3], rw: u32, rh: u32, ow: u32, oh: u32) -> bool {
    let [gx, gy, gz] = groups;
    if gx == 0 && gy == 0 && gz == 0 {
        return false;
    }
    // 1D flattened screen-space tile dispatch (e.g. 16x16 tiles of 2560x1440 = 14400, half = 7200)
    if gy == 1 && gz == 1 && rw > 0 && rh > 0 {
        for (bw, bh) in [(rw, rh), (ow, oh)] {
            if bw == 0 || bh == 0 {
                continue;
            }
            for tile in [8u32, 16, 32] {
                for div in [1u32, 2, 4] {
                    let tiles = bw.div_ceil(div).div_ceil(tile) * bh.div_ceil(div).div_ceil(tile);
                    if tiles >= 900 && (gx.abs_diff(tiles) <= 4 || gx.abs_diff(tiles / 2) <= 4) {
                        return true;
                    }
                }
            }
        }
        return false;
    }
    // 3D camera-frustum froxel grid (e.g. 30x17x16, 8x4x16, 8x4x32, 4x4x64)
    if gx >= 4 && gy >= 4 && (8..=128).contains(&gz) {
        return true;
    }
    if gx <= 1 || gy <= 1 || gz > 8 {
        return false;
    }
    for (bw, bh) in [(rw, rh), (ow, oh)] {
        if bw == 0 || bh == 0 {
            continue;
        }
        for tx in [4u32, 8, 16, 32] {
            for ty in [4u32, 8, 16, 32] {
                for div in [1u32, 2, 4, 8] {
                    let ew = bw.div_ceil(div).div_ceil(tx);
                    let eh = bh.div_ceil(div).div_ceil(ty);
                    if ew >= 8 && eh >= 8 && gx.abs_diff(ew) <= 2 && gy.abs_diff(eh) <= 2 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// True if a 2D compute dispatch has an aspect ratio close to the output/render aspect (catches
/// padded bloom/post chains like `138x78` or `69x39` after upscaling).
fn is_aspect_matched_2d(groups: [u32; 3], ow: u32, oh: u32) -> bool {
    let [gx, gy, gz] = groups;
    if gx < 12 || gy < 8 || gz != 1 || ow == 0 || oh == 0 {
        return false;
    }
    let target_ratio = ow as f64 / oh as f64;
    let disp_ratio = gx as f64 / gy as f64;
    (disp_ratio - target_ratio).abs() <= 0.20
}

/// Classifies a single GPU pass observation into its functional [`PassKind`] and
/// [`ViewDependence`].
pub fn classify_pass_obs(obs: &PassObservation) -> (PassKind, ViewDependence) {
    match obs.layer_tag {
        LayerTag::RtBuild => return (PassKind::RtBuild, ViewDependence::ViewIndependent),
        LayerTag::Upscaler => return (PassKind::Upscaler, ViewDependence::ViewDependent),
        LayerTag::FrameGenInputs | LayerTag::FrameGenEval | LayerTag::FrameGenCopy => {
            return (PassKind::FrameGen, ViewDependence::PostStereo);
        }
        LayerTag::VrEyes => return (PassKind::VrEyes, ViewDependence::PostStereo),
        LayerTag::HudlessCopy => return (PassKind::UiHud, ViewDependence::PostStereo),
        LayerTag::PresentCopy
        | LayerTag::ListStart
        | LayerTag::AfterUpscaler
        | LayerTag::LayerOther => {
            return (PassKind::LayerOverhead, ViewDependence::ViewIndependent);
        }
        LayerTag::None => {}
    }

    if obs.is_compute {
        let screen = is_screen_space_dispatch(
            obs.groups,
            obs.render_w,
            obs.render_h,
            obs.output_w,
            obs.output_h,
        );
        if obs.has_rt {
            // Indirect RT dispatches running after G-buffer are tile-classified screen-space ray
            // queries (RT shadows, RTGI, RT reflections) -> shared candidates in split stereo.
            // Pre-G-buffer 1D/probe updates are view-independent.
            let dep = if screen || (obs.after_gbuffer && obs.is_indirect) {
                ViewDependence::SharedCandidate
            } else {
                ViewDependence::ViewIndependent
            };
            return (PassKind::RtDispatch, dep);
        }
        if obs.after_upscaler
            && (screen || is_aspect_matched_2d(obs.groups, obs.output_w, obs.output_h))
        {
            return (PassKind::PostProcess, ViewDependence::ViewDependent);
        }
        if screen || (obs.after_gbuffer && !obs.after_upscaler && obs.is_indirect) {
            return (PassKind::LightingCompute, ViewDependence::ViewDependent);
        }
        return (
            PassKind::CullingOrWorldCompute,
            ViewDependence::ViewIndependent,
        );
    }

    // Graphics draw pass
    if obs.is_ui_composite {
        return (PassKind::UiHud, ViewDependence::PostStereo);
    }
    if obs.presented_target {
        if obs.after_upscaler && obs.blend {
            return (PassKind::UiHud, ViewDependence::PostStereo);
        }
        if obs.after_upscaler {
            return (PassKind::PostProcess, ViewDependence::ViewDependent);
        }
        return (PassKind::UiHud, ViewDependence::PostStereo);
    }

    // Depth-only pass (`rtv_count == 0` or no pixel shader)
    if obs.rtv_count == 0 {
        let dw = if obs.dsv_w > 0 {
            obs.dsv_w
        } else {
            obs.target_w
        };
        let dh = if obs.dsv_h > 0 {
            obs.dsv_h
        } else {
            obs.target_h
        };
        if obs.render_w > 0
            && near_size(dw, dh, obs.render_w, obs.render_h)
            && obs.target_array <= 1
        {
            return (PassKind::DepthPrepass, ViewDependence::ViewDependent);
        }
        // Square / atlas / array / non-render-res depth-only passes are shadow maps (or reflection/cube depth).
        return (PassKind::ShadowMap, ViewDependence::ViewIndependent);
    }

    // Graphics pass with RT inline ray queries
    if obs.has_rt {
        return (PassKind::RtDispatch, ViewDependence::SharedCandidate);
    }

    // Post-upscaler graphics passes at output resolution or smaller post-chain targets
    if obs.after_upscaler {
        if near_size(obs.target_w, obs.target_h, obs.output_w, obs.output_h)
            && obs.blend
            && !obs.has_dsv
        {
            return (PassKind::UiHud, ViewDependence::PostStereo);
        }
        if !obs.has_dsv {
            return (PassKind::PostProcess, ViewDependence::ViewDependent);
        }
    }

    // G-buffer MRT pass at render resolution
    if obs.rtv_count >= 2
        && !obs.blend
        && obs.has_dsv
        && is_screen_res(obs.target_w, obs.target_h, obs.render_w, obs.render_h)
    {
        return (PassKind::GBuffer, ViewDependence::ViewDependent);
    }

    // Blended scene passes (transparents, decals, particles, foliage alpha)
    if obs.blend
        && obs.has_dsv
        && is_screen_res(obs.target_w, obs.target_h, obs.render_w, obs.render_h)
    {
        return (PassKind::Transparent, ViewDependence::ViewDependent);
    }

    // Single-RT opaque geometry draw with depth write at render res (e.g. forward / emissive / velocity)
    if obs.depth_write
        && !obs.blend
        && obs.has_dsv
        && near_size(obs.target_w, obs.target_h, obs.render_w, obs.render_h)
    {
        return (PassKind::GBuffer, ViewDependence::ViewDependent);
    }

    // Non-render-res cubemap / reflection / shadow colour / UI pre-render
    if obs.target_array > 1
        || (obs.target_w > 0
            && obs.target_w == obs.target_h
            && !near_size(obs.target_w, obs.target_h, obs.render_w, obs.render_h))
    {
        return (PassKind::ShadowMap, ViewDependence::ViewIndependent);
    }

    // Screen-space lighting / composite / fullscreen quad before upscaler
    if is_screen_res(obs.target_w, obs.target_h, obs.render_w, obs.render_h) {
        if obs.blend {
            return (PassKind::Transparent, ViewDependence::ViewDependent);
        }
        return (PassKind::LightingGraphics, ViewDependence::ViewDependent);
    }

    // Output-res non-depth pass (HUD / UI or post)
    if near_size(obs.target_w, obs.target_h, obs.output_w, obs.output_h) && !obs.has_dsv {
        return if obs.blend {
            (PassKind::UiHud, ViewDependence::PostStereo)
        } else {
            (PassKind::PostProcess, ViewDependence::ViewDependent)
        };
    }

    (PassKind::Other, ViewDependence::ViewDependent)
}

/// Measured per-category GPU times (milliseconds per rendered title frame).
#[derive(Clone, Copy, Debug, Default)]
pub struct FramePassTimes {
    pub by_kind_ms: [f64; 16],
    pub by_dep_ms: [f64; 4],
    /// GPU ms of graphics passes eligible for foveated VRS Tier 2 (`fovea_scene`).
    pub vrs_eligible_ms: f64,
    /// GPU ms inside screen-space RT passes (subset of `RtDispatch`).
    pub rt_screen_ms: f64,
    /// GPU ms inside world-space / probe RT passes (subset of `RtDispatch`).
    pub rt_world_ms: f64,
    /// Unaccounted gap time between command lists (idle / sync / readback), ms.
    pub gap_ms: f64,
}

impl FramePassTimes {
    pub fn add(&mut self, kind: PassKind, dep: ViewDependence, ms: f64, vrs_eligible: bool) {
        self.by_kind_ms[kind.index()] += ms;
        self.by_dep_ms[dep as usize] += ms;
        if vrs_eligible {
            self.vrs_eligible_ms += ms;
        }
        if kind == PassKind::RtDispatch {
            if dep == ViewDependence::ViewIndependent {
                self.rt_world_ms += ms;
            } else {
                self.rt_screen_ms += ms;
            }
        }
    }

    pub fn kind_ms(&self, kind: PassKind) -> f64 {
        self.by_kind_ms[kind.index()]
    }

    pub fn total_active_ms(&self) -> f64 {
        self.by_kind_ms.iter().sum()
    }

    /// Active rendering work of one title frame excluding FG and VR eyes warp.
    pub fn mono_render_ms(&self) -> f64 {
        self.total_active_ms() - self.kind_ms(PassKind::FrameGen) - self.kind_ms(PassKind::VrEyes)
    }

    pub fn view_independent_ms(&self) -> f64 {
        self.by_dep_ms[ViewDependence::ViewIndependent as usize]
    }

    pub fn shared_candidate_ms(&self) -> f64 {
        self.by_dep_ms[ViewDependence::SharedCandidate as usize]
    }

    pub fn view_dependent_ms(&self) -> f64 {
        self.by_dep_ms[ViewDependence::ViewDependent as usize]
    }

    pub fn post_stereo_ms(&self) -> f64 {
        self.by_dep_ms[ViewDependence::PostStereo as usize]
    }
}

/// Tuning parameters for projecting stereo route GPU costs from measured mono pass timings.
#[derive(Clone, Copy, Debug)]
pub struct CostModelParams {
    /// Additional GPU ms per eye pair for upgraded depth warp (`DepthPlus`: splat + edge-guided +
    /// temporal disocclusion fill), over the baseline `VrEyes` pass.
    pub depth_plus_extra_ms: f64,
    /// GPU ms per displayed pair for AER reprojection + hole fill from opposite eye history.
    pub aer_reproj_ms: f64,
    /// Fraction of VRS-eligible pass GPU time SAVED by RDNA4 eye-tracked VRS Tier 2 (0.0..0.75).
    /// Conservative measured/Amdahl value for pixel-shader share of G-buffer/lighting (~0.25-0.45).
    pub vrs_pass_saving_frac: f64,
    /// Fraction of `SharedCandidate` (screen-space RT) that can be computed once and reprojected
    /// in split stereo (e.g. 0.65 = RTGI + RT shadows shared, glossy reflections per-eye).
    pub rt_shared_frac: f64,
    /// Fixed overhead (ms) of duplicating view-dependent command lists + reprojecting shared RT
    /// in split stereo.
    pub split_overhead_ms: f64,
    /// Horizontal pixel-count scale factor for wide-FOV centre render (e.g. `1.15` for +15% width
    /// covering inter-eye edge margin).
    pub wide_pixel_scale: f64,
    /// Fraction of view-dependent passes that scale linearly with pixel count in wide centre render.
    pub pixel_bound_frac: f64,
    /// Number of displayed pictures per title frame (e.g. 2 for 2x FG, 3 for 3x MVFG).
    pub fg_multiplier: f64,
}

impl Default for CostModelParams {
    fn default() -> Self {
        Self {
            depth_plus_extra_ms: 0.45,
            aer_reproj_ms: 0.65,
            vrs_pass_saving_frac: 0.30,
            rt_shared_frac: 0.65,
            split_overhead_ms: 1.5,
            wide_pixel_scale: 1.18,
            pixel_bound_frac: 0.72,
            fg_multiplier: 2.0,
        }
    }
}

/// Predicted GPU milliseconds per title frame (33.33 ms budget @ 30 fps title lock) for each route.
#[derive(Clone, Copy, Debug, Default)]
pub struct StereoRouteCosts {
    /// Current baseline (`XR_STEREO=depth`: 1x mono + FG + baseline warp).
    pub baseline_depth_ms: f64,
    /// Route (a): improved depth warp (1x mono + FG + splat/edge-guided/history warp).
    pub route_a_depth_plus_ms: f64,
    /// Route (b): alternating full-res eye + synthesized other eye (1x mono + FG + cross-eye reproj).
    pub route_b_aer_synth_ms: f64,
    /// Route (c) without VRS: shared view-independent 1x + view-dependent 2x.
    pub route_c_split_no_vrs_ms: f64,
    /// Route (c) with eye-tracked VRS Tier 2 on per-eye scene passes.
    pub route_c_split_with_vrs_ms: f64,
    /// Route (d): wide-FOV centre render + per-eye depth warp.
    pub route_d_wide_centre_ms: f64,
    /// Reference: naive full dual render (2x everything except post-stereo).
    pub naive_dual_ms: f64,
}

impl StereoRouteCosts {
    /// Evaluates all stereo routes from measured per-pass GPU timings.
    pub fn evaluate(t: &FramePassTimes, p: &CostModelParams) -> Self {
        let mono = t.mono_render_ms();
        let fg = t.kind_ms(PassKind::FrameGen);
        let vr_warp = t.kind_ms(PassKind::VrEyes);
        let ui = t.kind_ms(PassKind::UiHud);

        let indep = t.view_independent_ms();
        let shared = t.shared_candidate_ms();
        let dep = t.view_dependent_ms();
        let vrs_save_one_eye = t.vrs_eligible_ms * p.vrs_pass_saving_frac.clamp(0.0, 0.75);

        let baseline_depth_ms = mono + fg + vr_warp;
        let route_a_depth_plus_ms =
            mono + fg + vr_warp + p.depth_plus_extra_ms * p.fg_multiplier.max(1.0);
        let route_b_aer_synth_ms = mono + fg + p.aer_reproj_ms * p.fg_multiplier.max(1.0);

        let shared_kept_once = shared * p.rt_shared_frac.clamp(0.0, 1.0);
        let shared_per_eye = shared - shared_kept_once;
        let per_eye_no_vrs = dep + shared_per_eye;
        let per_eye_with_vrs = (per_eye_no_vrs - vrs_save_one_eye).max(0.0);

        // Split stereo runs view-independent + shared RT once, view-dependent twice, UI once, plus FG if used.
        let route_c_split_no_vrs_ms =
            indep + shared_kept_once + 2.0 * per_eye_no_vrs + ui + p.split_overhead_ms + fg;
        let route_c_split_with_vrs_ms =
            indep + shared_kept_once + 2.0 * per_eye_with_vrs + ui + p.split_overhead_ms + fg;

        // Wide centre scales pixel-bound view-dependent work by `wide_pixel_scale`.
        let wide_extra = (dep + shared)
            * p.pixel_bound_frac.clamp(0.0, 1.0)
            * (p.wide_pixel_scale - 1.0).max(0.0);
        let route_d_wide_centre_ms =
            mono + wide_extra + fg + vr_warp + p.depth_plus_extra_ms * p.fg_multiplier.max(1.0);

        // Naive dual duplicates all non-UI mono rendering.
        let naive_dual_ms = 2.0 * (mono - ui).max(0.0) + ui + fg;

        Self {
            baseline_depth_ms,
            route_a_depth_plus_ms,
            route_b_aer_synth_ms,
            route_c_split_no_vrs_ms,
            route_c_split_with_vrs_ms,
            route_d_wide_centre_ms,
            naive_dual_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_mode_defaults_to_depth() {
        assert_eq!(StereoMode::default(), StereoMode::Depth);
        assert_eq!(StereoMode::parse(""), StereoMode::Depth);
        assert_eq!(StereoMode::parse("depth"), StereoMode::Depth);
        assert_eq!(StereoMode::parse("unknown-mode"), StereoMode::Depth);
        assert_eq!(StereoMode::parse("DEPTH+"), StereoMode::DepthPlus);
        assert_eq!(StereoMode::parse("dibr"), StereoMode::DepthPlus);
        assert_eq!(StereoMode::parse("aer"), StereoMode::Aer);
        assert_eq!(StereoMode::parse("dual"), StereoMode::Dual);
        assert_eq!(StereoMode::parse("wide"), StereoMode::Wide);
    }

    #[test]
    fn classifies_core_frame_passes_accurately() {
        let base = PassObservation {
            render_w: 2560,
            render_h: 1440,
            output_w: 3840,
            output_h: 2160,
            ..Default::default()
        };

        // Shadow map: depth-only 2048x2048
        let shadow = PassObservation {
            rtv_count: 0,
            has_dsv: true,
            dsv_w: 2048,
            dsv_h: 2048,
            depth_write: true,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&shadow),
            (PassKind::ShadowMap, ViewDependence::ViewIndependent)
        );

        // Depth prepass: depth-only at render res
        let prepass = PassObservation {
            rtv_count: 0,
            has_dsv: true,
            dsv_w: 2560,
            dsv_h: 1440,
            depth_write: true,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&prepass),
            (PassKind::DepthPrepass, ViewDependence::ViewDependent)
        );

        // G-buffer MRT at render res
        let gbuf = PassObservation {
            rtv_count: 4,
            has_ps: true,
            is_mesh: true,
            has_dsv: true,
            depth_write: true,
            target_w: 2560,
            target_h: 1440,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&gbuf),
            (PassKind::GBuffer, ViewDependence::ViewDependent)
        );

        // RT acceleration structure build
        let rtb = PassObservation {
            layer_tag: LayerTag::RtBuild,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&rtb),
            (PassKind::RtBuild, ViewDependence::ViewIndependent)
        );

        // Screen-space RT compute at half render res (1280x720 / 8 = 160x90)
        let rt_screen = PassObservation {
            is_compute: true,
            has_rt: true,
            groups: [160, 90, 1],
            ..base
        };
        assert_eq!(
            classify_pass_obs(&rt_screen),
            (PassKind::RtDispatch, ViewDependence::SharedCandidate)
        );

        // World-space RT probe update (1D dispatch)
        let rt_world = PassObservation {
            is_compute: true,
            has_rt: true,
            groups: [4096, 1, 1],
            ..base
        };
        assert_eq!(
            classify_pass_obs(&rt_world),
            (PassKind::RtDispatch, ViewDependence::ViewIndependent)
        );

        // Blended transparent pass at render res
        let transp = PassObservation {
            rtv_count: 1,
            has_ps: true,
            blend: true,
            has_dsv: true,
            depth_test: true,
            target_w: 2560,
            target_h: 1440,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&transp),
            (PassKind::Transparent, ViewDependence::ViewDependent)
        );

        // Upscaler
        let upscaler = PassObservation {
            layer_tag: LayerTag::Upscaler,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&upscaler),
            (PassKind::Upscaler, ViewDependence::ViewDependent)
        );

        // Post-process compute after upscaler at 4K (3840/8 x 2160/8 = 480x270)
        let post = PassObservation {
            is_compute: true,
            after_upscaler: true,
            groups: [480, 270, 1],
            ..base
        };
        assert_eq!(
            classify_pass_obs(&post),
            (PassKind::PostProcess, ViewDependence::ViewDependent)
        );

        // UI composite
        let ui = PassObservation {
            is_ui_composite: true,
            rtv_count: 1,
            target_w: 3840,
            target_h: 2160,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&ui),
            (PassKind::UiHud, ViewDependence::PostStereo)
        );
    }

    #[test]
    fn classifies_indirect_and_tiled_compute_accurately() {
        let base = PassObservation {
            render_w: 2560,
            render_h: 1440,
            output_w: 3840,
            output_h: 2160,
            is_compute: true,
            ..Default::default()
        };

        // 1D flattened 16x16 screen tile dispatch (160*90 = 14400) and half-tile (7200)
        for gx in [14400u32, 7200] {
            let tiled = PassObservation {
                groups: [gx, 1, 1],
                after_gbuffer: true,
                ..base
            };
            assert_eq!(
                classify_pass_obs(&tiled),
                (PassKind::LightingCompute, ViewDependence::ViewDependent)
            );
        }

        // Non-square wave32 screen tile dispatch (2560/8 x 1440/4 = 320x360)
        let wave32 = PassObservation {
            groups: [320, 360, 1],
            after_gbuffer: true,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&wave32),
            (PassKind::LightingCompute, ViewDependence::ViewDependent)
        );

        // 3D froxel volumetric frustum grid (30x17x16)
        let froxel = PassObservation {
            groups: [30, 17, 16],
            after_gbuffer: true,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&froxel),
            (PassKind::LightingCompute, ViewDependence::ViewDependent)
        );

        // Post-G-buffer indirect compute lighting / denoising (groups = 0x0x0)
        let ind_light = PassObservation {
            is_indirect: true,
            after_gbuffer: true,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&ind_light),
            (PassKind::LightingCompute, ViewDependence::ViewDependent)
        );

        // Pre-G-buffer indirect culling compute remains ViewIndependent
        let ind_cull = PassObservation {
            is_indirect: true,
            after_gbuffer: false,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&ind_cull),
            (
                PassKind::CullingOrWorldCompute,
                ViewDependence::ViewIndependent
            )
        );

        // Post-G-buffer indirect RT dispatch is SharedCandidate (not ViewIndependent)
        let ind_rt = PassObservation {
            has_rt: true,
            is_indirect: true,
            after_gbuffer: true,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&ind_rt),
            (PassKind::RtDispatch, ViewDependence::SharedCandidate)
        );

        // Post-upscale padded 16:9 bloom compute (138x78)
        let bloom = PassObservation {
            groups: [138, 78, 1],
            after_gbuffer: true,
            after_upscaler: true,
            ..base
        };
        assert_eq!(
            classify_pass_obs(&bloom),
            (PassKind::PostProcess, ViewDependence::ViewDependent)
        );
    }

    #[test]
    fn cost_model_orders_routes_sensibly() {
        let mut t = FramePassTimes::default();
        t.add(
            PassKind::ShadowMap,
            ViewDependence::ViewIndependent,
            3.0,
            false,
        );
        t.add(
            PassKind::RtBuild,
            ViewDependence::ViewIndependent,
            1.0,
            false,
        );
        t.add(
            PassKind::CullingOrWorldCompute,
            ViewDependence::ViewIndependent,
            2.0,
            false,
        );
        t.add(
            PassKind::RtDispatch,
            ViewDependence::ViewIndependent,
            2.0,
            false,
        );
        t.add(
            PassKind::RtDispatch,
            ViewDependence::SharedCandidate,
            5.0,
            false,
        );
        t.add(PassKind::GBuffer, ViewDependence::ViewDependent, 8.0, true);
        t.add(
            PassKind::LightingCompute,
            ViewDependence::ViewDependent,
            4.0,
            false,
        );
        t.add(
            PassKind::Transparent,
            ViewDependence::ViewDependent,
            2.0,
            true,
        );
        t.add(
            PassKind::Upscaler,
            ViewDependence::ViewDependent,
            1.5,
            false,
        );
        t.add(
            PassKind::PostProcess,
            ViewDependence::ViewDependent,
            1.5,
            false,
        );
        t.add(PassKind::UiHud, ViewDependence::PostStereo, 0.5, false);
        t.add(PassKind::FrameGen, ViewDependence::PostStereo, 2.0, false);
        t.add(PassKind::VrEyes, ViewDependence::PostStereo, 1.0, false);

        let costs = StereoRouteCosts::evaluate(&t, &CostModelParams::default());
        assert!(costs.baseline_depth_ms < costs.route_a_depth_plus_ms);
        assert!(costs.route_a_depth_plus_ms < costs.route_d_wide_centre_ms);
        assert!(costs.route_c_split_with_vrs_ms < costs.route_c_split_no_vrs_ms);
        assert!(costs.route_c_split_no_vrs_ms < costs.naive_dual_ms);
        // Verify VRS savings applied to both eyes: 10 ms eligible * 0.30 * 2 eyes = 6.0 ms saved.
        let vrs_delta = costs.route_c_split_no_vrs_ms - costs.route_c_split_with_vrs_ms;
        assert!(
            (vrs_delta - 6.0).abs() < 1e-6,
            "expected 6.0 ms saved, got {vrs_delta}"
        );
    }
}
