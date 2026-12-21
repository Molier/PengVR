//! Per-eye supersampling sizing and CAS (contrast-adaptive sharpening) math.
//!
//! Pure functions shared by the runtime and the CPU reference: no dependencies,
//! no unsafe. The sharpener mirrors the 5-tap HLSL CAS formula.

#![forbid(unsafe_code)]

/// Smallest allowed supersampling scale.
pub const SS_MIN: f32 = 0.5;
/// Largest allowed supersampling scale.
pub const SS_MAX: f32 = 2.0;
/// Scale used when the requested one is unusable.
pub const SS_DEFAULT: f32 = 1.0;
/// Floor for a single eye's dimension.
pub const MIN_EYE_DIM: u32 = 64;
/// Hard upper bound on a single eye's dimension.
pub const FALLBACK_MAX_DIM: u32 = 8192;

/// Runtime-reported per-eye limits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EyeLimits {
    pub recommended_width: u32,
    pub recommended_height: u32,
    pub max_width: u32,
    pub max_height: u32,
}

/// Sanitizes a supersampling scale to `[SS_MIN, SS_MAX]` (`1.0` when unusable).
#[must_use]
pub fn clamp_scale(scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0.0 {
        return SS_DEFAULT;
    }
    scale.clamp(SS_MIN, SS_MAX)
}

/// Computes one eye's render size for a base size, runtime limits and scale.
///
/// Aspect ratio is preserved when the target exceeds a cap, and the result is
/// always even (when the cap allows it).
#[must_use]
pub fn compute_eye_size(base_w: u32, base_h: u32, limits: EyeLimits, scale: f32) -> (u32, u32) {
    if base_w == 0 || base_h == 0 {
        return (MIN_EYE_DIM, MIN_EYE_DIM);
    }
    let s = clamp_scale(scale);
    let w = (base_w as f32 * s).round();
    let h = (base_h as f32 * s).round();

    let cap_w = if limits.max_width > 0 {
        limits.max_width.min(FALLBACK_MAX_DIM)
    } else if limits.recommended_width > 0 {
        limits
            .recommended_width
            .saturating_mul(2)
            .max(base_w)
            .min(FALLBACK_MAX_DIM)
    } else {
        FALLBACK_MAX_DIM
    };
    let cap_h = if limits.max_height > 0 {
        limits.max_height.min(FALLBACK_MAX_DIM)
    } else if limits.recommended_height > 0 {
        limits
            .recommended_height
            .saturating_mul(2)
            .max(base_h)
            .min(FALLBACK_MAX_DIM)
    } else {
        FALLBACK_MAX_DIM
    };

    let (mut w, mut h) = (w, h);
    if w > cap_w as f32 || h > cap_h as f32 {
        let factor = (cap_w as f32 / w).min(cap_h as f32 / h);
        w *= factor;
        h *= factor;
    }

    let lo_w = MIN_EYE_DIM.min(cap_w);
    let lo_h = MIN_EYE_DIM.min(cap_h);
    let w = ((w as u32) & !1).clamp(lo_w, cap_w);
    let h = ((h as u32) & !1).clamp(lo_h, cap_h);
    (w, h)
}

/// Sanitizes a sharpening strength to `[0, 1]` (`0.0` when non-finite).
#[must_use]
pub fn clamp_sharpen(strength: f32) -> f32 {
    if strength.is_finite() {
        strength.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// CAS weighting peak: `-1 / (8 - 3 * saturate(strength))`.
#[must_use]
pub fn cas_peak(strength: f32) -> f32 {
    -1.0 / (8.0 - 3.0 * clamp_sharpen(strength))
}

/// CPU reference of the 5-tap CAS sharpener.
///
/// `neighbors` are the up, down, left and right taps in that order. The result is
/// always in `[0, 1]`; a flat neighbourhood is returned unchanged.
#[must_use]
pub fn cas_sharpen_5tap(center: [f32; 3], neighbors: [[f32; 3]; 4], strength: f32) -> [f32; 3] {
    if clamp_sharpen(strength) <= 0.0 {
        return center;
    }
    let peak = cas_peak(strength);
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let ce = center[c];
        let b = neighbors[0][c];
        let d = neighbors[1][c];
        let f = neighbors[2][c];
        let h = neighbors[3][c];
        let mn = ce.min(b).min(d).min(f).min(h);
        let mx = ce.max(b).max(d).max(f).max(h);
        // Flat neighbourhood: the formula is the identity; short-circuit so it is exact.
        if mn == mx {
            out[c] = ce.clamp(0.0, 1.0);
            continue;
        }
        let amp = (mn.min(1.0 - mx) / mx.max(1e-5)).clamp(0.0, 1.0).sqrt();
        let w = amp * peak;
        out[c] = (((b + d + f + h) * w + ce) / (1.0 + 4.0 * w)).clamp(0.0, 1.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_one_keeps_base_size() {
        let limits = EyeLimits::default();
        assert_eq!(compute_eye_size(1000, 800, limits, 1.0), (1000, 800));
        assert_eq!(compute_eye_size(1000, 800, limits, SS_DEFAULT), (1000, 800));
    }

    #[test]
    fn scale_1_5_supersamples_and_stays_even() {
        let (w, h) = compute_eye_size(1000, 800, EyeLimits::default(), 1.5);
        assert_eq!((w, h), (1500, 1200));
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
        assert!(w > 1000 && h > 800);
    }

    #[test]
    fn clamps_to_runtime_max_preserving_aspect() {
        let limits = EyeLimits {
            recommended_width: 0,
            recommended_height: 0,
            max_width: 1000,
            max_height: 8192,
        };
        let (w, h) = compute_eye_size(2000, 1000, limits, 1.0);
        assert_eq!((w, h), (1000, 500));
        let base_ratio = 2000.0 / 1000.0;
        let got_ratio = w as f32 / h as f32;
        assert!(
            (got_ratio - base_ratio).abs() < 1e-6,
            "aspect preserved: {got_ratio} vs {base_ratio}"
        );
    }

    #[test]
    fn zero_max_falls_back_to_recommended_or_hard_cap() {
        // Recommended caps the eye at 2x the recommendation (never below base).
        let limits = EyeLimits {
            recommended_width: 500,
            recommended_height: 400,
            max_width: 0,
            max_height: 0,
        };
        assert_eq!(compute_eye_size(2000, 1000, limits, 2.0), (2000, 1000));
        // Nothing known at all: the hard fallback cap applies.
        let none = EyeLimits::default();
        assert_eq!(compute_eye_size(100, 50, none, 2.0), (200, 100));
    }

    #[test]
    fn zero_base_is_guarded() {
        assert_eq!(
            compute_eye_size(0, 800, EyeLimits::default(), 1.0),
            (MIN_EYE_DIM, MIN_EYE_DIM)
        );
        assert_eq!(
            compute_eye_size(800, 0, EyeLimits::default(), 1.0),
            (MIN_EYE_DIM, MIN_EYE_DIM)
        );
    }

    #[test]
    fn bad_scale_falls_back_and_clamps() {
        assert_eq!(clamp_scale(f32::NAN), 1.0);
        assert_eq!(clamp_scale(f32::INFINITY), 1.0);
        assert_eq!(clamp_scale(-1.0), 1.0);
        assert_eq!(clamp_scale(0.0), 1.0);
        assert_eq!(clamp_scale(0.25), SS_MIN);
        assert_eq!(clamp_scale(5.0), SS_MAX);
        assert_eq!(clamp_scale(1.25), 1.25);
    }

    #[test]
    fn sharpen_identity_on_flat_and_zero_strength() {
        let center = [0.5, 0.25, 0.75];
        let flat = [[0.5, 0.25, 0.75]; 4];
        assert_eq!(cas_sharpen_5tap(center, flat, 0.0), center);
        assert_eq!(cas_sharpen_5tap(center, flat, 1.0), center);
        let edge = [
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        assert_eq!(cas_sharpen_5tap(center, edge, 0.0), center);
    }

    #[test]
    fn sharpen_increases_edge_contrast_within_range() {
        let center = [0.6, 0.6, 0.6];
        let ring = [[0.5, 0.5, 0.5]; 4];
        let out = cas_sharpen_5tap(center, ring, 1.0);
        for c in 0..3 {
            assert!(
                out[c] > center[c],
                "channel {c}: {} should exceed {}",
                out[c],
                center[c]
            );
            assert!((0.0..=1.0).contains(&out[c]));
        }
    }

    #[test]
    fn sharpen_never_nan_on_hdr_or_zero() {
        let zero = cas_sharpen_5tap([0.0; 3], [[0.0; 3]; 4], 1.0);
        assert_eq!(zero, [0.0; 3]);
        let hdr_center = [5.0, 0.0, 2.5];
        let hdr_ring = [[5.0, 0.0, 2.5]; 4];
        let flat = cas_sharpen_5tap(hdr_center, hdr_ring, 1.0);
        assert!(
            flat.iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        );
        let mixed = cas_sharpen_5tap([5.0; 3], [[0.0; 3]; 4], 1.0);
        assert!(
            mixed
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        );
    }

    #[test]
    fn cas_peak_matches_lerp() {
        assert!((cas_peak(0.0) - (-0.125)).abs() < 1e-7);
        assert!((cas_peak(1.0) - (-0.2)).abs() < 1e-7);
        let lerp = |s: f32| 8.0 + (5.0 - 8.0) * s;
        for s in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert!(
                (cas_peak(s) - (-1.0 / lerp(s))).abs() < 1e-7,
                "strength {s}"
            );
        }
        assert!(
            (cas_peak(f32::NAN) - (-0.125)).abs() < 1e-7,
            "NaN strength behaves like 0"
        );
    }
}
