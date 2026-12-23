//! Eye-tracked and fixed foveated Variable Rate Shading (VRS Tier 2) core logic.
//!
//! Pure, deterministic, host-testable (`#![forbid(unsafe_code)]`, zero Windows/D3D12 deps):
//! - [`gaze`]: OpenXR `XR_EXT_eye_gaze_interaction` ray decoding, smoothing, saccade expansion,
//!   blink/loss fallback to fixed foveation, and projection into render-target UV.
//! - [`tilemap`]: D3D12 / Vulkan `R8_UINT` shading-rate tile-map generator (`1x1`, `1x2`/`2x1`,
//!   `2x2`, `4x4`), direct row-pitched upload writer, and pixel-invocation statistics.
//! - [`pass`]: conservative scene-pass classifier (GBuffer / opaque / transparent at render
//!   resolution vs UI, post-processing, depth-only, compute, and presented targets).

pub mod crop;
pub mod gaze;
pub mod gazecam;
pub mod hidden;
pub mod inset;
pub mod mask;
pub mod pass;
pub mod seqlock;
pub mod tilemap;
pub mod upscale_box;

pub use gaze::{FovAngles, GazeFilter, GazeSample, GazeState};
pub use pass::{
    PassDecision, PassDescriptor, PassPolicy, PsVrsHazards, SkipCounters, SkipHistogram,
    SkipReason, classify_pass, quad_rate_cap, screen_size_class, signature_system_values,
};
pub use tilemap::{
    TileMap, TileStats, cap_area_deg2, generate_tile_map, warp_step_scale, write_tile_map_pitched,
};
pub use upscale_box::{FoveatedBox, FoveatedTracker, FoveatedUpdate};

/// Kill-switch and tracking mode (`VIXR_FOVEA=0|fixed|eye`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FoveaMode {
    /// Completely disabled (`VIXR_FOVEA=0` / `off`).
    #[default]
    Off,
    /// Fixed foveation centred on the optical axis (`VIXR_FOVEA=fixed`).
    Fixed,
    /// Eye-tracked foveation via `XR_EXT_eye_gaze_interaction` with automatic fallback to
    /// fixed foveation on gaze loss (`VIXR_FOVEA=eye`).
    Eye,
}

impl FoveaMode {
    /// Parses `VIXR_FOVEA` (`0|off|false|none`, `fixed|stationary`, `eye|1|on|true|tracked`).
    /// Unknown or empty values default to [`FoveaMode::Off`].
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "eye" | "1" | "on" | "true" | "tracked" | "etfr" => Self::Eye,
            "fixed" | "stationary" | "ffr" => Self::Fixed,
            _ => Self::Off,
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fixed => "fixed",
            Self::Eye => "eye",
        }
    }
}

/// D3D12 / Vulkan `VK_KHR_fragment_shading_rate` `R8_UINT` coarse shading-rate encoding:
/// `byte = (x_log2 << 2) | y_log2`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ShadingRate {
    #[default]
    Rate1x1 = 0x00,
    Rate1x2 = 0x01,
    Rate2x1 = 0x04,
    Rate2x2 = 0x05,
    Rate2x4 = 0x06,
    Rate4x2 = 0x09,
    Rate4x4 = 0x0A,
}

impl ShadingRate {
    /// Decodes a D3D12 `D3D12_SHADING_RATE` enum or `R8_UINT` attachment byte.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x00 => Some(Self::Rate1x1),
            0x01 => Some(Self::Rate1x2),
            0x04 => Some(Self::Rate2x1),
            0x05 => Some(Self::Rate2x2),
            0x06 => Some(Self::Rate2x4),
            0x09 => Some(Self::Rate4x2),
            0x0A => Some(Self::Rate4x4),
            _ => None,
        }
    }

    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn x_axis_log2(self) -> u8 {
        ((self as u8) >> 2) & 0x3
    }

    pub const fn y_axis_log2(self) -> u8 {
        (self as u8) & 0x3
    }

    pub const fn width(self) -> u32 {
        1u32 << self.x_axis_log2()
    }

    pub const fn height(self) -> u32 {
        1u32 << self.y_axis_log2()
    }

    /// Pixels covered by one fragment shader invocation (`1`, `2`, `4`, `8`, or `16`).
    pub const fn pixel_area(self) -> u32 {
        self.width() * self.height()
    }

    /// Fragment shader invocations per pixel (`1.0 / pixel_area`).
    pub fn invocation_factor(self) -> f32 {
        1.0 / self.pixel_area() as f32
    }

    /// True if this rate requires `D3D12_FEATURE_DATA_D3D12_OPTIONS6::AdditionalShadingRatesSupported`
    /// (2x4, 4x2, 4x4). AMD RDNA2/3/4 (RADV GFX10.3–GFX12) only advertise `{1x1, 1x2, 2x1, 2x2}`.
    pub const fn is_additional(self) -> bool {
        self.x_axis_log2() >= 2 || self.y_axis_log2() >= 2
    }

    /// Clamps axis log2 values to `<= 1` (`max 2x2`) when hardware lacks additional shading rates.
    pub const fn clamp_to_2x2(self) -> Self {
        let x = if self.x_axis_log2() > 1 {
            1
        } else {
            self.x_axis_log2()
        };
        let y = if self.y_axis_log2() > 1 {
            1
        } else {
            self.y_axis_log2()
        };
        match (x << 2) | y {
            0x00 => Self::Rate1x1,
            0x01 => Self::Rate1x2,
            0x04 => Self::Rate2x1,
            _ => Self::Rate2x2,
        }
    }

    /// Clamps if `!allow_4x4`.
    pub const fn clamp_for_hw(self, allow_4x4: bool) -> Self {
        if allow_4x4 { self } else { self.clamp_to_2x2() }
    }

    /// D3D12 `MAX` combiner per axis (picks the coarser rate on each axis).
    pub const fn combine_max(self, other: Self) -> Self {
        let x = if self.x_axis_log2() >= other.x_axis_log2() {
            self.x_axis_log2()
        } else {
            other.x_axis_log2()
        };
        let y = if self.y_axis_log2() >= other.y_axis_log2() {
            self.y_axis_log2()
        } else {
            other.y_axis_log2()
        };
        Self::from_axes(x, y)
    }

    /// D3D12 `MIN` combiner per axis (picks the finer rate on each axis).
    pub const fn combine_min(self, other: Self) -> Self {
        let x = if self.x_axis_log2() <= other.x_axis_log2() {
            self.x_axis_log2()
        } else {
            other.x_axis_log2()
        };
        let y = if self.y_axis_log2() <= other.y_axis_log2() {
            self.y_axis_log2()
        } else {
            other.y_axis_log2()
        };
        Self::from_axes(x, y)
    }

    const fn from_axes(x: u8, y: u8) -> Self {
        // D3D12 forbids 1x4 and 4x1 (max aspect ratio 2); step the narrow axis up to 2.
        let (x, y) = match (x, y) {
            (2, 0) => (2, 1),
            (0, 2) => (1, 2),
            pair => pair,
        };
        match (x << 2) | y {
            0x00 => Self::Rate1x1,
            0x01 => Self::Rate1x2,
            0x04 => Self::Rate2x1,
            0x05 => Self::Rate2x2,
            0x06 => Self::Rate2x4,
            0x09 => Self::Rate4x2,
            _ => Self::Rate4x4,
        }
    }
}

/// D3D12 `D3D12_SHADING_RATE_COMBINER` raw values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Combiner {
    #[default]
    Passthrough = 0,
    Override = 1,
    Min = 2,
    Max = 3,
    Sum = 4,
}

impl Combiner {
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Passthrough),
            1 => Some(Self::Override),
            2 => Some(Self::Min),
            3 => Some(Self::Max),
            4 => Some(Self::Sum),
            _ => None,
        }
    }

    pub const fn to_u32(self) -> u32 {
        self as u32
    }
}

/// What the title itself set via `RSSetShadingRate` / `RSSetShadingRateImage`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TitleVrsState {
    pub base: ShadingRate,
    /// `[0]` combines base with per-primitive (`SV_ShadingRate`); `[1]` combines that with SRI.
    pub combiners: [Combiner; 2],
    /// Whether the title bound its own non-null shading-rate image.
    pub has_title_image: bool,
}

/// Effective D3D12 VRS state to set on the host command list for a draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectiveVrsState {
    pub base: ShadingRate,
    pub combiners: [Combiner; 2],
    /// Which shading-rate image to bind on the host command list.
    pub image: VrsImageSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VrsImageSource {
    None,
    Title,
    Fovea,
}

/// Combines the title's own VRS state with our foveation decision for the current draw.
///
/// - When foveation is NOT applied to this draw, honours the title's own `base`, `combiners`,
///   and `title_sri` (clamped to hardware capabilities).
/// - When foveation IS applied, keeps the title's `base` and stage-0 (per-primitive) combiner,
///   and sets stage-1 combiner to `MAX` against our foveation SRI: inside our `1x1` fovea,
///   `MAX(title, 1x1) == title`; in our coarse periphery, `MAX(title, coarse) >= coarse`.
pub const fn combine_with_fovea(
    title: TitleVrsState,
    apply_fovea: bool,
    allow_4x4: bool,
) -> EffectiveVrsState {
    let base = title.base.clamp_for_hw(allow_4x4);
    if apply_fovea {
        EffectiveVrsState {
            base,
            combiners: [title.combiners[0], Combiner::Max],
            image: VrsImageSource::Fovea,
        }
    } else {
        let image = if title.has_title_image {
            VrsImageSource::Title
        } else {
            VrsImageSource::None
        };
        EffectiveVrsState {
            base,
            combiners: title.combiners,
            image,
        }
    }
}

/// [`combine_with_fovea`] for a draw that must not shade coarser than `cap`
/// ([`PassDecision::ApplyFoveaCapped`]): base rate `cap`, the per-primitive stage
/// passed through (it keeps the base) and `Min` against the image, so the result is the image's
/// rate limited to `cap` on each axis (Vulkan/D3D12 `MIN` works per axis). The title's own base
/// rate is not kept here; these draws are rare (quad-masked fades) and only get finer for it.
pub const fn combine_with_fovea_capped(cap: ShadingRate, allow_4x4: bool) -> EffectiveVrsState {
    EffectiveVrsState {
        base: cap.clamp_for_hw(allow_4x4),
        combiners: [Combiner::Passthrough, Combiner::Min],
        image: VrsImageSource::Fovea,
    }
}

/// Whether a draw that does not want foveation may keep an already-bound foveation shading-rate
/// image (avoiding vkd3d-proton's render-pass end on every image change) and with which combiners.
///
/// `eff` is the draw's effective state with no image (`VrsImageSource::None`); `target` the bound
/// target size and `cover` the pixel area the image covers. Returns the combiners that give the
/// same rate as "no image bound", or `None` when the image must be unbound:
/// - the target must lie inside the image (Vulkan requires the attachment to cover the render area);
/// - with no image D3D12 reads the image stage as `1x1`, so `Passthrough`/`Max`/`Sum` against it
///   are no-ops and become `Passthrough`; `Min`/`Override` would force `1x1`, which an image cannot
///   express through a combiner, so those unbind.
pub fn sticky_image_combiners(
    eff: EffectiveVrsState,
    target: [u32; 2],
    cover: [u32; 2],
) -> Option<[Combiner; 2]> {
    if eff.image != VrsImageSource::None {
        return None;
    }
    if target[0] == 0 || target[1] == 0 || target[0] > cover[0] || target[1] > cover[1] {
        return None;
    }
    match eff.combiners[1] {
        Combiner::Passthrough | Combiner::Max | Combiner::Sum => {
            Some([eff.combiners[0], Combiner::Passthrough])
        }
        Combiner::Min | Combiner::Override => None,
    }
}

/// Complete configuration for gaze filtering, ring geometry, and hardware limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FoveaConfig {
    pub mode: FoveaMode,
    /// Full-resolution (`1x1`) foveal inner half-angle (degrees). Default `20.0`: the prior
    /// default of `10.0` combined with the title's wide `VICTORY_VR_FOV=cover` mono-picture
    /// FOV, ~120 deg vertical at ~10.5 render px/deg, gave a 1x1 area of only
    /// ~0.7 % of the picture — mathematically correct for `10.0` but far smaller than intended.
    /// `20.0`/`35.0` are the generous pair; tune with `VIXR_FOVEA_INNER_DEG`/`VIXR_FOVEA_MID_DEG`.
    pub inner_radius_deg: f32,
    /// Mid-ring outer half-angle (degrees), shaded `2x1`/`1x2` (or uniform `2x2` without
    /// `anisotropic_mid`). Default `35.0` (see `inner_radius_deg`); tune with `VIXR_FOVEA_MID_DEG`.
    pub mid_radius_deg: f32,
    /// Extra inner/mid radius added during fast saccades to absorb eye-tracking + render latency.
    pub saccade_expand_deg: f32,
    /// Angular velocity threshold (deg/s) that triggers saccade mode.
    pub saccade_threshold_deg_s: f32,
    /// Exponential smoothing time constant during fixation (ms), suppresses micro-jitter for TAA/FSR.
    pub fixation_tau_ms: f32,
    /// Exponential smoothing time constant during saccades (ms), snaps promptly to new fixation.
    pub saccade_tau_ms: f32,
    /// Angular deadband during fixation (degrees) so sub-tile jitter does not toggle tile boundaries.
    pub fixation_deadband_deg: f32,
    /// How long to hold the last valid gaze across blinks before smoothly returning to centre (ms).
    pub gaze_timeout_ms: f32,
    /// Time constant to return smoothly to optical centre once `gaze_timeout_ms` expires (ms).
    pub return_tau_ms: f32,
    /// Decay time constant for the saccade radius expansion after landing on a new fixation (ms).
    pub saccade_decay_ms: f32,
    /// Minimum sample confidence `[0, 1]` to treat a sample as valid.
    pub min_confidence: f32,
    /// Calibration offset `(dx_deg, dy_deg)` added to raw eye gaze (+right, +up).
    pub gaze_offset_deg: [f32; 2],
    /// Hardware supports `2x4`, `4x2`, `4x4` (`D3D12_OPTIONS6.AdditionalShadingRatesSupported`).
    pub allow_4x4: bool,
    /// When `!allow_4x4`, use radial anisotropic `2x1` / `1x2` in the mid ring instead of uniform `2x2`.
    pub anisotropic_mid: bool,
    /// Hardware VRS tile size in pixels (`8`, `16`, or `32`; RADV/RDNA4 = `8`).
    pub tile_size: u32,
    /// Which scene passes receive foveated VRS.
    pub pass_policy: PassPolicy,
    /// Tint the foveation rings in the eye shader (`VIXR_FOVEA_DEBUG=1`).
    pub debug_overlay: bool,
    /// Reduce depth-stereo warp march steps outside the fovea (`eyes.rs`).
    pub foveated_warp: bool,
}

impl Default for FoveaConfig {
    fn default() -> Self {
        Self {
            mode: FoveaMode::Off,
            inner_radius_deg: 20.0,
            mid_radius_deg: 35.0,
            saccade_expand_deg: 8.0,
            saccade_threshold_deg_s: 120.0,
            fixation_tau_ms: 35.0,
            saccade_tau_ms: 6.0,
            fixation_deadband_deg: 0.35,
            gaze_timeout_ms: 250.0,
            return_tau_ms: 180.0,
            saccade_decay_ms: 200.0,
            min_confidence: 0.5,
            gaze_offset_deg: [0.0, 0.0],
            allow_4x4: false,
            anisotropic_mid: true,
            tile_size: 8,
            pass_policy: PassPolicy::Scene,
            debug_overlay: false,
            foveated_warp: true,
        }
    }
}

impl FoveaConfig {
    /// Clamps user-supplied radii and timing parameters to safe invariants.
    pub fn sanitized(mut self) -> Self {
        self.inner_radius_deg = sanitize_f32(self.inner_radius_deg, 20.0).clamp(3.0, 45.0);
        self.mid_radius_deg =
            sanitize_f32(self.mid_radius_deg, 35.0).clamp(self.inner_radius_deg + 1.0, 75.0);
        self.saccade_expand_deg = sanitize_f32(self.saccade_expand_deg, 8.0).clamp(0.0, 20.0);
        self.saccade_threshold_deg_s =
            sanitize_f32(self.saccade_threshold_deg_s, 120.0).clamp(20.0, 1000.0);
        self.fixation_tau_ms = sanitize_f32(self.fixation_tau_ms, 35.0).clamp(0.0, 500.0);
        self.saccade_tau_ms = sanitize_f32(self.saccade_tau_ms, 6.0).clamp(0.0, 200.0);
        self.fixation_deadband_deg = sanitize_f32(self.fixation_deadband_deg, 0.35).clamp(0.0, 5.0);
        self.gaze_timeout_ms = sanitize_f32(self.gaze_timeout_ms, 250.0).clamp(0.0, 5000.0);
        self.return_tau_ms = sanitize_f32(self.return_tau_ms, 180.0).clamp(1.0, 2000.0);
        self.saccade_decay_ms = sanitize_f32(self.saccade_decay_ms, 200.0).clamp(1.0, 2000.0);
        self.min_confidence = sanitize_f32(self.min_confidence, 0.5).clamp(0.0, 1.0);
        self.gaze_offset_deg[0] = sanitize_f32(self.gaze_offset_deg[0], 0.0).clamp(-15.0, 15.0);
        self.gaze_offset_deg[1] = sanitize_f32(self.gaze_offset_deg[1], 0.0).clamp(-15.0, 15.0);
        self.tile_size = match self.tile_size {
            8 | 16 | 32 => self.tile_size,
            _ => 8,
        };
        self
    }
}

fn sanitize_f32(v: f32, default: f32) -> f32 {
    if v.is_finite() { v } else { default }
}

/// Whether a shading-rate-image ring slot last used by host submission `last_submission`
/// (0 = never submitted) is safe to overwrite now that `finished` submissions have landed on
/// the GPU (`larp-gpu`'s `host::submissions()` monotonic start/finish counters, the same
/// mechanism `host::retire` uses to defer freeing GPU objects until their flight lands).
///
/// A slot that is still in flight must NOT be reused (no fence/CPU block, no silent overwrite
/// of a persistently-mapped upload buffer or texture a prior submission may still read as
/// `SHADING_RATE_SOURCE`): the caller should skip foveation for that list/frame and draw at
/// full rate instead.
pub const fn ring_slot_ready(last_submission: u64, finished: u64) -> bool {
    last_submission == 0 || finished >= last_submission
}

#[cfg(test)]
mod tests {

    #[test]
    fn sticky_keeps_image_only_inside_cover_with_noop_combiner() {
        let none = EffectiveVrsState {
            base: ShadingRate::default(),
            combiners: [Combiner::Passthrough, Combiner::Passthrough],
            image: VrsImageSource::None,
        };
        let cover = [2560, 1440];
        let pass = Some([Combiner::Passthrough; 2]);
        assert_eq!(sticky_image_combiners(none, [2560, 1440], cover), pass);
        assert_eq!(sticky_image_combiners(none, [1280, 720], cover), pass);
        // A 4K post target is larger than the image: unbind.
        assert_eq!(sticky_image_combiners(none, [3840, 2160], cover), None);
        assert_eq!(sticky_image_combiners(none, [0, 0], cover), None);
        let max = EffectiveVrsState {
            combiners: [Combiner::Override, Combiner::Max],
            ..none
        };
        assert_eq!(
            sticky_image_combiners(max, [800, 600], cover),
            Some([Combiner::Override, Combiner::Passthrough])
        );
        for c in [Combiner::Min, Combiner::Override] {
            let e = EffectiveVrsState {
                combiners: [Combiner::Passthrough, c],
                ..none
            };
            assert_eq!(sticky_image_combiners(e, [800, 600], cover), None);
        }
        let fovea = EffectiveVrsState {
            image: VrsImageSource::Fovea,
            ..none
        };
        assert_eq!(sticky_image_combiners(fovea, [800, 600], cover), None);
    }
    use super::*;

    #[test]
    fn capped_fovea_takes_min_of_image_and_cap() {
        let e = combine_with_fovea_capped(ShadingRate::Rate2x1, false);
        assert_eq!(e.base, ShadingRate::Rate2x1);
        assert_eq!(e.combiners, [Combiner::Passthrough, Combiner::Min]);
        assert_eq!(e.image, VrsImageSource::Fovea);
    }

    #[test]
    fn mode_parsing_accepts_expected_values() {
        assert_eq!(FoveaMode::parse("0"), FoveaMode::Off);
        assert_eq!(FoveaMode::parse("off"), FoveaMode::Off);
        assert_eq!(FoveaMode::parse(""), FoveaMode::Off);
        assert_eq!(FoveaMode::parse("fixed"), FoveaMode::Fixed);
        assert_eq!(FoveaMode::parse(" FIXED "), FoveaMode::Fixed);
        assert_eq!(FoveaMode::parse("eye"), FoveaMode::Eye);
        assert_eq!(FoveaMode::parse("1"), FoveaMode::Eye);
        assert_eq!(FoveaMode::parse("tracked"), FoveaMode::Eye);
    }

    #[test]
    fn shading_rate_encoding_matches_d3d12_and_vulkan() {
        assert_eq!(ShadingRate::Rate1x1.to_u8(), 0x00);
        assert_eq!(ShadingRate::Rate1x2.to_u8(), 0x01);
        assert_eq!(ShadingRate::Rate2x1.to_u8(), 0x04);
        assert_eq!(ShadingRate::Rate2x2.to_u8(), 0x05);
        assert_eq!(ShadingRate::Rate2x4.to_u8(), 0x06);
        assert_eq!(ShadingRate::Rate4x2.to_u8(), 0x09);
        assert_eq!(ShadingRate::Rate4x4.to_u8(), 0x0A);
        for rate in [
            ShadingRate::Rate1x1,
            ShadingRate::Rate1x2,
            ShadingRate::Rate2x1,
            ShadingRate::Rate2x2,
            ShadingRate::Rate2x4,
            ShadingRate::Rate4x2,
            ShadingRate::Rate4x4,
        ] {
            assert_eq!(ShadingRate::from_u8(rate.to_u8()), Some(rate));
        }
        assert_eq!(ShadingRate::from_u8(0x02), None); // 1x4 illegal
        assert_eq!(ShadingRate::from_u8(0x08), None); // 4x1 illegal
    }

    #[test]
    fn clamping_and_combining_preserve_limits() {
        assert_eq!(ShadingRate::Rate4x4.clamp_to_2x2(), ShadingRate::Rate2x2);
        assert_eq!(ShadingRate::Rate4x2.clamp_to_2x2(), ShadingRate::Rate2x2);
        assert_eq!(ShadingRate::Rate2x4.clamp_to_2x2(), ShadingRate::Rate2x2);
        assert_eq!(ShadingRate::Rate2x1.clamp_to_2x2(), ShadingRate::Rate2x1);
        assert_eq!(
            ShadingRate::Rate1x2.combine_max(ShadingRate::Rate2x1),
            ShadingRate::Rate2x2
        );
        assert_eq!(
            ShadingRate::Rate2x2.combine_min(ShadingRate::Rate1x2),
            ShadingRate::Rate1x2
        );
    }

    #[test]
    fn combiner_policy_honours_title_and_applies_fovea() {
        let title = TitleVrsState {
            base: ShadingRate::Rate4x4,
            combiners: [Combiner::Override, Combiner::Passthrough],
            has_title_image: true,
        };
        let off = combine_with_fovea(title, false, false);
        assert_eq!(off.base, ShadingRate::Rate2x2);
        assert_eq!(off.combiners, [Combiner::Override, Combiner::Passthrough]);
        assert_eq!(off.image, VrsImageSource::Title);

        let on = combine_with_fovea(title, true, false);
        assert_eq!(on.base, ShadingRate::Rate2x2);
        assert_eq!(on.combiners, [Combiner::Override, Combiner::Max]);
        assert_eq!(on.image, VrsImageSource::Fovea);
    }

    #[test]
    fn ring_slot_never_submitted_is_always_ready() {
        assert!(ring_slot_ready(0, 0));
        assert!(ring_slot_ready(0, 999));
    }

    #[test]
    fn ring_slot_in_flight_is_not_ready() {
        // Submitted as #5, nothing finished yet, or only up to #4: still in flight.
        assert!(!ring_slot_ready(5, 0));
        assert!(!ring_slot_ready(5, 4));
    }

    #[test]
    fn ring_slot_landed_submission_is_ready() {
        // Submitted as #5: ready once the GPU has finished #5 or anything later.
        assert!(ring_slot_ready(5, 5));
        assert!(ring_slot_ready(5, 6));
        assert!(ring_slot_ready(5, u64::MAX));
    }
}
