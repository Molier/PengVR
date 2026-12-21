//! Conservative scene-pass eligibility classifier for foveated VRS.
//!
//! Goal: apply VRS Tier 2 ONLY to main 3D scene rendering passes at render resolution
//! (opaque / GBuffer, deferred lighting with depth/MRT, forward/transparent scene passes),
//! NEVER to UI/HUD, post-processing, depth-only / shadow passes, compute dispatches,
//! cubemaps / array targets, or presented backbuffers.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{FoveaMode, ShadingRate};

/// Which subset of render-resolution graphics passes receive foveated VRS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PassPolicy {
    /// Conservative default: render-resolution colour passes that bind depth OR multiple render
    /// targets (`rtv_count >= 2`), excluding full-screen single-triangle post passes and UI.
    #[default]
    Scene,
    /// Broader experimental mode (`VIXR_FOVEA_PASSES=all_render`): also includes single-RT
    /// non-fullscreen render-resolution passes without a bound depth buffer (e.g., tiled deferred
    /// lighting rectangles).
    AllRender,
}

impl PassPolicy {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" | "all_render" | "broad" => Self::AllRender,
            _ => Self::Scene,
        }
    }
}

/// Pure description of the current draw's render-pass state (extracted from `draw::State`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PassDescriptor {
    pub mode: FoveaMode,
    pub policy: PassPolicy,
    /// Hardware VRS Tier 2 ready (`tile_size > 0`).
    pub vrs_tier2_ready: bool,
    pub is_compute: bool,
    pub has_pixel_shader: bool,
    /// Number of live colour render targets bound via `OMSetRenderTargets`.
    pub rtv_count: usize,
    /// Whether a depth-stencil view is bound.
    pub has_depth: bool,
    /// Dimensions of the first bound colour render target `(width, height)`.
    pub target_size: [u32; 2],
    /// `DepthOrArraySize` of the first bound colour render target.
    pub target_array_size: u32,
    /// `SampleDesc.Count` of the first bound colour render target.
    pub target_samples: u32,
    /// First viewport `(width, height)` if any viewport is set.
    pub viewport_size: Option<[f32; 2]>,
    /// Title's internal 3D render resolution (from the upscaler / depth buffer).
    /// `[0, 0]` if not yet observed (menus / startup).
    pub render_size: [u32; 2],
    /// Title's post-upscale output resolution (`[0, 0]` if unknown).
    pub output_size: [u32; 2],
    /// True if any bound RTV is one of the presented swapchain / display targets (`hudless::SHOWN`).
    pub is_presented_target: bool,
    /// True if the draw is a single full-screen triangle (`DrawInstanced(3, 1, ..)`).
    pub is_fullscreen_triangle: bool,
    /// True if the title's 2x2 quad stipple fade mask (`State::quad_mask`) leaves pixels of the
    /// quad out (its pixel-stage variant kills by window position), see [`quad_rate_cap`].
    pub has_quad_mask: bool,
    /// The quad pixels the mask keeps: bit `(x & 1) | (y & 1) << 1` (only read with
    /// `has_quad_mask`).
    pub quad_pixels: u32,
    /// What the bound pixel stage exports or reads that a coarse rate breaks ([`PsVrsHazards`]).
    pub ps_hazards: PsVrsHazards,
    /// The device keeps a shader-written sample mask right at coarse rates (Vulkan
    /// `fragmentShadingRateWithShaderSampleMask`; RADV: false, so coverage writers stay `1x1`).
    pub shader_sample_mask_ok: bool,
    /// Also foveate screen-space targets of other sizes (`render` or `output` size over 1, 2
    /// or 4): one shading-rate image per size class ([`screen_size_class`]).
    pub size_classes: bool,
    /// True if the bound pipeline is a known UI / HUD composite shader.
    pub is_ui_composite: bool,
}

/// Why a draw was excluded from foveated VRS (useful for telemetry and diagnostics).
///
/// One variant per early return on the path from a graphics draw to
/// `RSSetShadingRateImage`: the classifier's rejections in [`classify_pass`] plus the
/// shading-rate-image acquisition failures reported by the host layer (`larp-gpu`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SkipReason {
    ModeOff,
    HardwareUnsupported,
    Compute,
    NoPixelShader,
    DepthOnly,
    PresentedTarget,
    UiComposite,
    RenderSizeUnknown,
    SizeMismatch,
    ViewportMismatch,
    ArrayOrMultisample,
    FullscreenPostNoDepth,
    SingleTargetNoDepth,
    QuadMaskActive,
    /// No shading-rate image could be handed out (no host/device, missing ring).
    SriUnavailable,
    /// The ring slot for this frame is still read by an in-flight GPU submission.
    SriRingBusy,
    /// Creating the shading-rate image ring failed.
    SriRingCreateFailed,
    /// The pixel stage writes `SV_Coverage` and the device drops it at coarse rates.
    ShaderSampleMask,
    /// The pixel stage writes depth or stencil (vkd3d-proton forces `1x1` for these anyway).
    ShaderDepthStencilExport,
    /// The pixel stage runs per sample (`SV_SampleIndex`): coarse rates do not apply.
    SampleRateShading,
    /// Not a screen-space target at all: shadow maps, probes, atlases (a size no class of the
    /// render or output size has). Split from [`Self::SizeMismatch`], which is left for
    /// screen-space fractions while size classes are off.
    OffscreenTarget,
}

impl SkipReason {
    /// Every reason, in discriminant order.
    pub const ALL: [Self; 21] = [
        Self::ModeOff,
        Self::HardwareUnsupported,
        Self::Compute,
        Self::NoPixelShader,
        Self::DepthOnly,
        Self::PresentedTarget,
        Self::UiComposite,
        Self::RenderSizeUnknown,
        Self::SizeMismatch,
        Self::ViewportMismatch,
        Self::ArrayOrMultisample,
        Self::FullscreenPostNoDepth,
        Self::SingleTargetNoDepth,
        Self::QuadMaskActive,
        Self::SriUnavailable,
        Self::SriRingBusy,
        Self::SriRingCreateFailed,
        Self::ShaderSampleMask,
        Self::ShaderDepthStencilExport,
        Self::SampleRateShading,
        Self::OffscreenTarget,
    ];

    /// Number of reasons (the counter array's length).
    pub const COUNT: usize = Self::ALL.len();

    /// Stable short name used in the telemetry histogram.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ModeOff => "ModeOff",
            Self::HardwareUnsupported => "HardwareUnsupported",
            Self::Compute => "Compute",
            Self::NoPixelShader => "NoPixelShader",
            Self::DepthOnly => "DepthOnly",
            Self::PresentedTarget => "PresentedTarget",
            Self::UiComposite => "UiComposite",
            Self::RenderSizeUnknown => "RenderSizeUnknown",
            Self::SizeMismatch => "SizeMismatch",
            Self::ViewportMismatch => "ViewportMismatch",
            Self::ArrayOrMultisample => "ArrayOrMultisample",
            Self::FullscreenPostNoDepth => "FullscreenPostNoDepth",
            Self::SingleTargetNoDepth => "SingleTargetNoDepth",
            Self::QuadMaskActive => "QuadMaskActive",
            Self::SriUnavailable => "SriUnavailable",
            Self::SriRingBusy => "SriRingBusy",
            Self::SriRingCreateFailed => "SriRingCreateFailed",
            Self::ShaderSampleMask => "ShaderSampleMask",
            Self::ShaderDepthStencilExport => "ShaderDepthStencilExport",
            Self::SampleRateShading => "SampleRateShading",
            Self::OffscreenTarget => "OffscreenTarget",
        }
    }

    /// Index into [`SkipCounters`]' array.
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Relaxed per-reason counters for draws denied the foveated shading-rate image.
///
/// One `fetch_add(1, Relaxed)` per skipped draw, so the draw path only pays a single
/// relaxed atomic add per draw that misses.
pub struct SkipCounters {
    counts: [AtomicU64; SkipReason::COUNT],
}

impl SkipCounters {
    pub const fn new() -> Self {
        Self {
            counts: [const { AtomicU64::new(0) }; SkipReason::COUNT],
        }
    }

    /// Counts one draw skipped for `reason`.
    #[inline]
    pub fn note(&self, reason: SkipReason) {
        self.counts[reason.index()].fetch_add(1, Ordering::Relaxed);
    }

    /// Takes the counts since the last call (the 1 Hz telemetry line), leaving zeroes.
    pub fn take(&self) -> SkipHistogram {
        let mut counts = [0; SkipReason::COUNT];
        for (dst, src) in counts.iter_mut().zip(&self.counts) {
            *dst = src.swap(0, Ordering::Relaxed);
        }
        SkipHistogram { counts }
    }

    /// The counts without resetting them.
    pub fn snapshot(&self) -> SkipHistogram {
        let mut counts = [0; SkipReason::COUNT];
        for (dst, src) in counts.iter_mut().zip(&self.counts) {
            *dst = src.load(Ordering::Relaxed);
        }
        SkipHistogram { counts }
    }
}

impl Default for SkipCounters {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for SkipCounters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.snapshot().fmt(f)
    }
}

/// A snapshot of [`SkipCounters`], one count per [`SkipReason`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkipHistogram {
    counts: [u64; SkipReason::COUNT],
}

impl SkipHistogram {
    /// The count for `reason`.
    pub fn get(&self, reason: SkipReason) -> u64 {
        self.counts[reason.index()]
    }

    /// Total skipped draws in this snapshot.
    pub fn total(&self) -> u64 {
        self.counts.iter().sum()
    }

    /// True when no draw was skipped.
    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }

    /// `(reason, count)` for every reason that fired, in discriminant order.
    pub fn non_zero(&self) -> impl Iterator<Item = (SkipReason, u64)> + '_ {
        SkipReason::ALL
            .into_iter()
            .map(|r| (r, self.get(r)))
            .filter(|&(_, n)| n != 0)
    }

    /// Compact one-line form for the telemetry log (`Reason:count,...`, zeroes omitted).
    pub fn summary(&self) -> String {
        if self.is_empty() {
            return "none".to_string();
        }
        let mut out = String::new();
        for (reason, count) in self.non_zero() {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(reason.as_str());
            out.push(':');
            out.push_str(&count.to_string());
        }
        out
    }
}

impl fmt::Display for SkipHistogram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary())
    }
}

/// Classification outcome for a draw call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassDecision {
    ApplyFovea,
    /// Foveate, but never coarser than this rate on either axis (combiner `Min` against the
    /// image): a quad mask that is uniform along one axis keeps its kill pattern at `2x1`/`1x2`.
    ApplyFoveaCapped(ShadingRate),
    Skip(SkipReason),
}

impl PassDecision {
    pub const fn apply(self) -> bool {
        matches!(self, Self::ApplyFovea | Self::ApplyFoveaCapped(_))
    }

    /// The finest-allowed coarse rate when the decision caps it.
    pub const fn rate_cap(self) -> Option<ShadingRate> {
        match self {
            Self::ApplyFoveaCapped(r) => Some(r),
            _ => None,
        }
    }
}

/// What a pixel stage exports or reads that coarse shading breaks, from its DXBC/DXIL
/// signatures (`ISG1`/`OSG1` system values). The rules follow vkd3d-proton
/// (`libs/vkd3d/state.c`, `d3d12_pipeline_state_init_graphics`: sample-rate shading,
/// depth/stencil export and, when `fragmentShadingRateWithShaderSampleMask` is false, a
/// sample-mask export keep the static `1x1` rate) so our counts say what the GPU really does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PsVrsHazards(pub u8);

impl PsVrsHazards {
    /// Writes `SV_Coverage` (`oMask`).
    pub const COVERAGE_OUT: u8 = 1;
    /// Writes `SV_Depth*`.
    pub const DEPTH_OUT: u8 = 2;
    /// Writes `SV_StencilRef`.
    pub const STENCIL_OUT: u8 = 4;
    /// Reads `SV_SampleIndex` (runs per sample).
    pub const SAMPLE_RATE: u8 = 8;

    pub const fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    /// From the system values (`D3D_NAME`) of a pixel stage's input and output signature rows.
    pub fn from_system_values(
        inputs: impl IntoIterator<Item = u32>,
        outputs: impl IntoIterator<Item = u32>,
    ) -> Self {
        let mut bits = 0;
        for v in inputs {
            // D3D_NAME_SAMPLE_INDEX
            if v == 10 {
                bits |= Self::SAMPLE_RATE;
            }
        }
        for v in outputs {
            bits |= match v {
                // D3D_NAME_COVERAGE
                66 => Self::COVERAGE_OUT,
                // D3D_NAME_DEPTH, _GREATER_EQUAL, _LESS_EQUAL
                65 | 67 | 68 => Self::DEPTH_OUT,
                // D3D_NAME_STENCIL_REF
                69 => Self::STENCIL_OUT,
                _ => 0,
            };
        }
        Self(bits)
    }

    /// From a native pixel program's hardware state, the console containers' form
    /// (`larp_shader::native::StageIo::Ps`): `DB_SHADER_CONTROL` bits 0-2 export depth and
    /// stencil, bit 8 (`MASK_EXPORT_ENABLE`) exports the coverage mask; `SPI_PS_INPUT_ADDR`
    /// bits 0 and 4 (`PERSP_SAMPLE`, `LINEAR_SAMPLE`) interpolate per sample, which needs
    /// sample-rate shading.
    pub const fn from_native_ps(db_shader_control: u32, input_addr: u32) -> Self {
        let mut bits = 0;
        if db_shader_control & 1 != 0 {
            bits |= Self::DEPTH_OUT;
        }
        if db_shader_control & 0b110 != 0 {
            bits |= Self::STENCIL_OUT;
        }
        if db_shader_control & 1 << 8 != 0 {
            bits |= Self::COVERAGE_OUT;
        }
        if input_addr & (1 | 1 << 4) != 0 {
            bits |= Self::SAMPLE_RATE;
        }
        Self(bits)
    }

    /// From a DXBC container's `ISG1`/`OSG1` part bodies (32-byte rows, system value at +12;
    /// `None` = part absent). Malformed parts yield no rows.
    pub fn from_signature_parts(isg1: Option<&[u8]>, osg1: Option<&[u8]>) -> Self {
        Self::from_system_values(
            isg1.map(signature_system_values).unwrap_or_default(),
            osg1.map(signature_system_values).unwrap_or_default(),
        )
    }
}

/// The system value (`D3D_NAME`) of each row of an `ISG1`/`OSG1` part: `u32` count, `u32`
/// rows offset, then 32-byte rows (`stream`, `name_at`, `semantic_index`, `system_value`, ...).
pub fn signature_system_values(part: &[u8]) -> Vec<u32> {
    let u32_at = |at: usize| {
        part.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (Some(count), Some(base)) = (u32_at(0), u32_at(4)) else {
        return Vec::new();
    };
    (0..count.min(256) as usize)
        .map_while(|i| u32_at(base as usize + 32 * i + 12))
        .collect()
}

/// The coarsest rate a quad-masked draw keeps right. The quad mask variant kills a pixel by
/// `floor(SV_Position) & 1` on each axis; a coarse pixel runs once, so its pixels must share
/// the kill. Coarse pixels are aligned to their size, so a `2x1` one covers `(2k, y)` and
/// `(2k + 1, y)`: right when the mask is equal along x (bits 0 = 1 and 2 = 3); `1x2` when it is
/// equal along y (bits 0 = 2 and 1 = 3). `None` (stay `1x1`) for a diagonal pattern.
pub fn quad_rate_cap(pixels: u32) -> Option<ShadingRate> {
    let b = |i: u32| (pixels >> i) & 1;
    let rows_even = b(0) == b(1) && b(2) == b(3);
    let cols_even = b(0) == b(2) && b(1) == b(3);
    match (rows_even, cols_even) {
        // All four the same: a whole quad (or none), drawn without the variant.
        (true, true) => Some(ShadingRate::Rate4x4),
        (true, false) => Some(ShadingRate::Rate2x1),
        (false, true) => Some(ShadingRate::Rate1x2),
        (false, false) => None,
    }
}

/// Whether `target` is a screen-space target of the title's view: the render size (within the
/// usual tolerance), or with `classes` the render or output size over 1, 2 or 4 (half-res SSAO,
/// quarter-res bloom, post-upscale passes). Square shadow maps, atlases and cube faces never
/// match (wrong aspect), so they keep `SizeMismatch`.
pub fn screen_size_class(
    target: [u32; 2],
    render: [u32; 2],
    output: [u32; 2],
    classes: bool,
) -> bool {
    let near = |base: [u32; 2], div: u32, tol: u32| {
        base[0] >= 64
            && base[1] >= 64
            && target[0].abs_diff(base[0] / div) <= tol
            && target[1].abs_diff(base[1] / div) <= tol
    };
    if near(render, 1, SIZE_TOLERANCE_PX) {
        return true;
    }
    if !classes || target[0] < 32 || target[1] < 32 {
        return false;
    }
    [1, 2, 4].iter().any(|&div| {
        near(render, div, (SIZE_TOLERANCE_PX / div).max(2))
            || near(output, div, (SIZE_TOLERANCE_PX / div).max(2))
    })
}

/// Tolerance (pixels) when comparing target / viewport dimensions to `render_size`
/// (accommodates 16-pixel grid rounding on dynamic resolution / upscaler targets).
const SIZE_TOLERANCE_PX: u32 = 16;

/// Classifies whether the draw described by `d` should receive our foveated VRS image.
pub fn classify_pass(d: &PassDescriptor) -> PassDecision {
    if !d.mode.is_enabled() {
        return PassDecision::Skip(SkipReason::ModeOff);
    }
    if !d.vrs_tier2_ready {
        return PassDecision::Skip(SkipReason::HardwareUnsupported);
    }
    if d.is_compute {
        return PassDecision::Skip(SkipReason::Compute);
    }
    if !d.has_pixel_shader {
        return PassDecision::Skip(SkipReason::NoPixelShader);
    }
    if d.rtv_count == 0 {
        return PassDecision::Skip(SkipReason::DepthOnly);
    }
    if d.is_presented_target {
        return PassDecision::Skip(SkipReason::PresentedTarget);
    }
    if d.is_ui_composite {
        return PassDecision::Skip(SkipReason::UiComposite);
    }
    if d.render_size[0] < 64 || d.render_size[1] < 64 {
        return PassDecision::Skip(SkipReason::RenderSizeUnknown);
    }
    // Reject cubemaps, shadow cascades, array slices, and >4x MSAA (RADV GFX12 max VRS MSAA = 4x).
    if d.target_array_size > 1 || d.target_samples > 4 {
        return PassDecision::Skip(SkipReason::ArrayOrMultisample);
    }
    // Render-target size must match internal 3D render resolution (excludes half-res SSAO,
    // quarter-res bloom, shadow atlases, minimap/UI canvases, and post-upscale output buffers
    // whenever FSR/DLSS renders below output resolution).
    // With `size_classes`, other screen-space sizes get a shading-rate image of their own size.
    if !screen_size_class(d.target_size, d.render_size, d.output_size, d.size_classes) {
        // Near a screen size (a class, or within 64 px of the render size): a mismatch, not an
        // off-screen target.
        let near_render = d.target_size[0].abs_diff(d.render_size[0]) <= 64
            && d.target_size[1].abs_diff(d.render_size[1]) <= 64;
        let screen =
            near_render || screen_size_class(d.target_size, d.render_size, d.output_size, true);
        return PassDecision::Skip(if screen {
            SkipReason::SizeMismatch
        } else {
            SkipReason::OffscreenTarget
        });
    }
    // If a viewport is bound, it must span the full render target (excludes sub-rect / atlas /
    // picture-in-picture / split draws whose UV does not match HMD gaze coordinates).
    // (Against the render size for render-size targets, else the target's own size class.)
    let span = if screen_size_class(d.target_size, d.render_size, d.output_size, false) {
        d.render_size
    } else {
        d.target_size
    };
    if let Some([vw, vh]) = d.viewport_size {
        let vdw = (vw - span[0] as f32).abs();
        let vdh = (vh - span[1] as f32).abs();
        if !vw.is_finite()
            || !vh.is_finite()
            || vdw > SIZE_TOLERANCE_PX as f32
            || vdh > SIZE_TOLERANCE_PX as f32
        {
            return PassDecision::Skip(SkipReason::ViewportMismatch);
        }
    }
    // Pixel stages whose result a coarse rate changes (vkd3d-proton keeps these at `1x1` itself;
    // the counts then say so instead of claiming the draw).
    if d.ps_hazards.has(PsVrsHazards::SAMPLE_RATE) {
        return PassDecision::Skip(SkipReason::SampleRateShading);
    }
    if d.ps_hazards
        .has(PsVrsHazards::DEPTH_OUT | PsVrsHazards::STENCIL_OUT)
    {
        return PassDecision::Skip(SkipReason::ShaderDepthStencilExport);
    }
    if d.ps_hazards.has(PsVrsHazards::COVERAGE_OUT) && !d.shader_sample_mask_ok {
        return PassDecision::Skip(SkipReason::ShaderSampleMask);
    }
    // Stipple LOD cross-fade kills pixels of each 2x2 quad by position; a coarse pixel shades
    // once, so only rates along which the pattern is uniform keep it ([`quad_rate_cap`]).
    let mut cap = None;
    if d.has_quad_mask {
        match quad_rate_cap(d.quad_pixels) {
            Some(ShadingRate::Rate4x4) => {}
            Some(r) => cap = Some(r),
            None => return PassDecision::Skip(SkipReason::QuadMaskActive),
        }
    }
    // Full-screen single-triangle passes with no depth (tone-map, bloom, color grade, UI blit)
    // are post-processing / UI, not scene geometry.
    if d.is_fullscreen_triangle && !d.has_depth {
        return PassDecision::Skip(SkipReason::FullscreenPostNoDepth);
    }
    // In conservative `Scene` mode, require either a bound depth target (opaque, transparent,
    // decals, stencil-tested lighting) OR multiple render targets (GBuffer MRTs).
    if d.policy == PassPolicy::Scene && !d.has_depth && d.rtv_count < 2 {
        return PassDecision::Skip(SkipReason::SingleTargetNoDepth);
    }
    // If output_size == render_size (native 100% scale), the checks above still protect UI/post
    // because UI draws into presented target / without depth / fullscreen composite.
    match cap {
        Some(r) => PassDecision::ApplyFoveaCapped(r),
        None => PassDecision::ApplyFovea,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene_base() -> PassDescriptor {
        PassDescriptor {
            mode: FoveaMode::Eye,
            policy: PassPolicy::Scene,
            vrs_tier2_ready: true,
            is_compute: false,
            has_pixel_shader: true,
            rtv_count: 4,
            has_depth: true,
            target_size: [1920, 1080],
            target_array_size: 1,
            target_samples: 1,
            viewport_size: Some([1920.0, 1080.0]),
            render_size: [1920, 1080],
            output_size: [2560, 1440],
            is_presented_target: false,
            is_fullscreen_triangle: false,
            has_quad_mask: false,
            quad_pixels: 0b1111,
            ps_hazards: PsVrsHazards::default(),
            shader_sample_mask_ok: false,
            size_classes: false,
            is_ui_composite: false,
        }
    }

    #[test]
    fn gbuffer_and_transparent_scene_passes_are_eligible() {
        let gbuf = scene_base();
        assert_eq!(classify_pass(&gbuf), PassDecision::ApplyFovea);

        let transparent = PassDescriptor {
            rtv_count: 1,
            has_depth: true,
            ..gbuf
        };
        assert_eq!(classify_pass(&transparent), PassDecision::ApplyFovea);
    }

    #[test]
    fn excludes_depth_only_ui_post_compute_and_wrong_size() {
        let base = scene_base();
        assert_eq!(
            classify_pass(&PassDescriptor {
                rtv_count: 0,
                ..base
            }),
            PassDecision::Skip(SkipReason::DepthOnly)
        );
        assert_eq!(
            classify_pass(&PassDescriptor {
                is_compute: true,
                ..base
            }),
            PassDecision::Skip(SkipReason::Compute)
        );
        assert_eq!(
            classify_pass(&PassDescriptor {
                has_pixel_shader: false,
                ..base
            }),
            PassDecision::Skip(SkipReason::NoPixelShader)
        );
        assert_eq!(
            classify_pass(&PassDescriptor {
                is_presented_target: true,
                ..base
            }),
            PassDecision::Skip(SkipReason::PresentedTarget)
        );
        assert_eq!(
            classify_pass(&PassDescriptor {
                is_ui_composite: true,
                ..base
            }),
            PassDecision::Skip(SkipReason::UiComposite)
        );
        // Post-upscale 1440p UI/post target when render res is 1080p:
        assert_eq!(
            classify_pass(&PassDescriptor {
                target_size: [2560, 1440],
                viewport_size: Some([2560.0, 1440.0]),
                ..base
            }),
            PassDecision::Skip(SkipReason::SizeMismatch)
        );
        // Half-res bloom/SSAO:
        assert_eq!(
            classify_pass(&PassDescriptor {
                target_size: [960, 540],
                viewport_size: Some([960.0, 540.0]),
                ..base
            }),
            PassDecision::Skip(SkipReason::SizeMismatch)
        );
        // A shadow atlas or probe is no screen size at all:
        assert_eq!(
            classify_pass(&PassDescriptor {
                target_size: [1024, 4096],
                viewport_size: Some([1024.0, 4096.0]),
                ..base
            }),
            PassDecision::Skip(SkipReason::OffscreenTarget)
        );
        assert_eq!(
            classify_pass(&PassDescriptor {
                target_size: [256, 256],
                viewport_size: None,
                size_classes: true,
                ..base
            }),
            PassDecision::Skip(SkipReason::OffscreenTarget)
        );
        // Fullscreen post-process triangle without depth at render res:
        assert_eq!(
            classify_pass(&PassDescriptor {
                rtv_count: 1,
                has_depth: false,
                is_fullscreen_triangle: true,
                ..base
            }),
            PassDecision::Skip(SkipReason::FullscreenPostNoDepth)
        );
        // Single-target draw without depth skipped in Scene mode, allowed in AllRender mode:
        let tiled_light = PassDescriptor {
            rtv_count: 1,
            has_depth: false,
            ..base
        };
        assert_eq!(
            classify_pass(&tiled_light),
            PassDecision::Skip(SkipReason::SingleTargetNoDepth)
        );
        assert_eq!(
            classify_pass(&PassDescriptor {
                policy: PassPolicy::AllRender,
                ..tiled_light
            }),
            PassDecision::ApplyFovea
        );
        // Quad-mask stipple fade: a diagonal (checkerboard) pattern stays excluded:
        assert_eq!(
            classify_pass(&PassDescriptor {
                has_quad_mask: true,
                quad_pixels: 0b1001,
                ..base
            }),
            PassDecision::Skip(SkipReason::QuadMaskActive)
        );
    }

    #[test]
    fn quad_masks_uniform_along_an_axis_cap_the_rate() {
        let base = scene_base();
        // Top row kept (bits 0, 1): equal along x, so 2 wide is right.
        assert_eq!(
            classify_pass(&PassDescriptor {
                has_quad_mask: true,
                quad_pixels: 0b0011,
                ..base
            }),
            PassDecision::ApplyFoveaCapped(ShadingRate::Rate2x1)
        );
        // Left column kept (bits 0, 2): equal along y, so 2 tall is right.
        assert_eq!(
            classify_pass(&PassDescriptor {
                has_quad_mask: true,
                quad_pixels: 0b0101,
                ..base
            }),
            PassDecision::ApplyFoveaCapped(ShadingRate::Rate1x2)
        );
        // Three of four: neither axis is uniform.
        assert_eq!(quad_rate_cap(0b0111), None);
        assert_eq!(quad_rate_cap(0b0110), None);
        assert_eq!(quad_rate_cap(0b1111), Some(ShadingRate::Rate4x4));
        // Whole quad: no cap at all.
        assert_eq!(
            classify_pass(&PassDescriptor {
                has_quad_mask: true,
                quad_pixels: 0b1111,
                ..base
            }),
            PassDecision::ApplyFovea
        );
        assert!(PassDecision::ApplyFoveaCapped(ShadingRate::Rate2x1).apply());
    }

    /// Every pattern against the kill rule itself: a coarse pixel of `cap` at any aligned spot
    /// covers only pixels with the same kill bit.
    #[test]
    fn quad_rate_cap_never_merges_pixels_with_different_kills() {
        for pixels in 0..16u32 {
            let Some(cap) = quad_rate_cap(pixels) else {
                continue;
            };
            if cap == ShadingRate::Rate4x4 {
                assert!(pixels == 0 || pixels == 0b1111);
                continue;
            }
            let (w, h) = (1u32 << cap.x_axis_log2(), 1u32 << cap.y_axis_log2());
            for y0 in (0..4).step_by(h as usize) {
                for x0 in (0..4).step_by(w as usize) {
                    let keep = |x: u32, y: u32| (pixels >> ((x & 1) | (y & 1) << 1)) & 1;
                    let k = keep(x0, y0);
                    for y in y0..y0 + h {
                        for x in x0..x0 + w {
                            assert_eq!(keep(x, y), k, "pixels={pixels:04b} cap={cap:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn coverage_depth_and_sample_rate_pixel_stages_stay_full_rate() {
        let base = scene_base();
        let with = |bits, ok| PassDescriptor {
            ps_hazards: PsVrsHazards(bits),
            shader_sample_mask_ok: ok,
            ..base
        };
        assert_eq!(
            classify_pass(&with(PsVrsHazards::COVERAGE_OUT, false)),
            PassDecision::Skip(SkipReason::ShaderSampleMask)
        );
        assert_eq!(
            classify_pass(&with(PsVrsHazards::COVERAGE_OUT, true)),
            PassDecision::ApplyFovea
        );
        assert_eq!(
            classify_pass(&with(PsVrsHazards::DEPTH_OUT, true)),
            PassDecision::Skip(SkipReason::ShaderDepthStencilExport)
        );
        assert_eq!(
            classify_pass(&with(PsVrsHazards::STENCIL_OUT, true)),
            PassDecision::Skip(SkipReason::ShaderDepthStencilExport)
        );
        assert_eq!(
            classify_pass(&with(PsVrsHazards::SAMPLE_RATE, true)),
            PassDecision::Skip(SkipReason::SampleRateShading)
        );
    }

    /// A signature part as the DXBC container lays it out.
    fn sig_part(system_values: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend((system_values.len() as u32).to_le_bytes());
        out.extend(8u32.to_le_bytes());
        for &v in system_values {
            let mut row = [0u32; 8];
            row[3] = v;
            for w in row {
                out.extend(w.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn hazards_come_from_signature_system_values() {
        // SV_Target (64) only: nothing.
        let target = sig_part(&[64, 64]);
        assert_eq!(
            PsVrsHazards::from_signature_parts(None, Some(&target)),
            PsVrsHazards(0)
        );
        // SV_Target + SV_Coverage + SV_Depth out, SV_Position + SV_SampleIndex in.
        let outs = sig_part(&[64, 66, 65]);
        let ins = sig_part(&[1, 10]);
        let h = PsVrsHazards::from_signature_parts(Some(&ins), Some(&outs));
        assert!(
            h.has(PsVrsHazards::COVERAGE_OUT)
                && h.has(PsVrsHazards::DEPTH_OUT)
                && h.has(PsVrsHazards::SAMPLE_RATE)
        );
        assert!(!h.has(PsVrsHazards::STENCIL_OUT));
        // Truncated part: the rows that fit.
        assert_eq!(signature_system_values(&outs[..8 + 32 + 16]), vec![64, 66]);
        assert_eq!(signature_system_values(&[1, 2]), Vec::<u32>::new());
    }

    #[test]
    fn hazards_come_from_native_pixel_state() {
        assert_eq!(
            PsVrsHazards::from_native_ps(0, 1 << 1 | 1 << 8),
            PsVrsHazards(0)
        );
        // Kill (bit 6) and depth-before-shader (bit 12) are fine at coarse rates.
        assert_eq!(
            PsVrsHazards::from_native_ps(1 << 6 | 1 << 12, 0),
            PsVrsHazards(0)
        );
        assert_eq!(
            PsVrsHazards::from_native_ps(1, 0),
            PsVrsHazards(PsVrsHazards::DEPTH_OUT)
        );
        assert_eq!(
            PsVrsHazards::from_native_ps(0b100, 0),
            PsVrsHazards(PsVrsHazards::STENCIL_OUT)
        );
        assert_eq!(
            PsVrsHazards::from_native_ps(1 << 8, 0),
            PsVrsHazards(PsVrsHazards::COVERAGE_OUT)
        );
        assert_eq!(
            PsVrsHazards::from_native_ps(0, 1 << 4),
            PsVrsHazards(PsVrsHazards::SAMPLE_RATE)
        );
        assert_eq!(
            PsVrsHazards::from_native_ps(0, 1),
            PsVrsHazards(PsVrsHazards::SAMPLE_RATE)
        );
    }

    #[test]
    fn size_classes_take_screen_space_fractions_not_shadow_maps() {
        let r = [2560, 1440];
        let o = [3840, 2160];
        assert!(screen_size_class([2560, 1440], r, o, false));
        assert!(!screen_size_class([1280, 720], r, o, false));
        for t in [
            [1280, 720],
            [640, 360],
            [3840, 2160],
            [1920, 1080],
            [960, 540],
            [1920, 1088],
        ] {
            assert!(screen_size_class(t, r, o, true), "{t:?}");
        }
        for t in [
            [1024, 4096],
            [1024, 1024],
            [256, 256],
            [30, 16],
            [120, 67],
            [480, 270],
            [512, 512],
        ] {
            assert!(!screen_size_class(t, r, o, true), "{t:?}");
        }
        let half = PassDescriptor {
            size_classes: true,
            target_size: [960, 540],
            viewport_size: Some([960.0, 540.0]),
            ..scene_base()
        };
        assert_eq!(classify_pass(&half), PassDecision::ApplyFovea);
        // Viewport must span the target it draws to.
        assert_eq!(
            classify_pass(&PassDescriptor {
                viewport_size: Some([1920.0, 1080.0]),
                ..half
            }),
            PassDecision::Skip(SkipReason::ViewportMismatch)
        );
    }

    #[test]
    fn skip_counters_count_each_reason_and_take_resets() {
        let counters = SkipCounters::new();
        counters.note(SkipReason::SizeMismatch);
        counters.note(SkipReason::SizeMismatch);
        counters.note(SkipReason::PresentedTarget);

        assert_eq!(counters.snapshot().get(SkipReason::SizeMismatch), 2);
        let histogram = counters.take();
        assert_eq!(histogram.get(SkipReason::SizeMismatch), 2);
        assert_eq!(histogram.get(SkipReason::PresentedTarget), 1);
        assert_eq!(histogram.get(SkipReason::QuadMaskActive), 0);
        assert_eq!(histogram.total(), 3);
        assert_eq!(counters.take(), SkipHistogram::default());
    }

    #[test]
    fn skip_histogram_summary_names_only_reasons_that_fired() {
        let counters = SkipCounters::new();
        assert_eq!(counters.take().summary(), "none");

        counters.note(SkipReason::RenderSizeUnknown);
        counters.note(SkipReason::UiComposite);
        counters.note(SkipReason::RenderSizeUnknown);
        assert_eq!(
            counters.take().summary(),
            "UiComposite:1,RenderSizeUnknown:2"
        );
    }

    #[test]
    fn every_skip_reason_has_a_unique_name_and_index() {
        let mut names = std::collections::HashSet::new();
        for (index, reason) in SkipReason::ALL.iter().enumerate() {
            assert_eq!(reason.index(), index);
            assert!(
                names.insert(reason.as_str()),
                "duplicate name for {reason:?}"
            );
        }
        assert_eq!(names.len(), SkipReason::COUNT);
    }
}
