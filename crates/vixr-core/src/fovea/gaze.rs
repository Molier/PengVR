//! Eye-gaze ray projection, smoothing, saccade detection, and fixed-foveation fallback.
//!
//! Coordinate convention matches OpenXR view space: `+X` right, `+Y` up, `-Z` forward.
//! Render-target UV matches D3D12: `(0, 0)` top-left, `(1, 1)` bottom-right.

use std::f32::consts::{FRAC_PI_2, PI};

use super::{FoveaConfig, FoveaMode};

/// Asymmetric OpenXR frustum angles (radians): `left < 0`, `right > 0`, `up > 0`, `down < 0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FovAngles {
    pub left: f32,
    pub right: f32,
    pub up: f32,
    pub down: f32,
}

impl FovAngles {
    /// Maximum legal tangent angle (85 deg) to prevent division blow-up on malformed inputs.
    const MAX_ANGLE_RAD: f32 = 85.0 * PI / 180.0;

    /// Constructs a symmetric frustum from vertical FOV (radians) and `width / height` aspect.
    pub fn symmetric_vfov(vfov_rad: f32, aspect: f32) -> Self {
        let vfov = if vfov_rad.is_finite() {
            vfov_rad
        } else {
            FRAC_PI_2
        }
        .clamp(5.0_f32.to_radians(), 170.0_f32.to_radians());
        let aspect = if aspect.is_finite() && aspect > 0.05 {
            aspect
        } else {
            16.0 / 9.0
        };
        let half_v = (vfov * 0.5).clamp(0.01, Self::MAX_ANGLE_RAD);
        let tan_v = half_v.tan();
        let half_h = (tan_v * aspect).atan().clamp(0.01, Self::MAX_ANGLE_RAD);
        Self {
            left: -half_h,
            right: half_h,
            up: half_v,
            down: -half_v,
        }
    }

    /// Tangent extents `(tan_left, tan_right, tan_up, tan_down)` on the `z = -1` plane.
    pub fn tangents(self) -> (f32, f32, f32, f32) {
        let clamp = |a: f32, fallback: f32| {
            let v = if a.is_finite() { a } else { fallback };
            v.clamp(-Self::MAX_ANGLE_RAD, Self::MAX_ANGLE_RAD)
        };
        let l = clamp(self.left, -0.785);
        let r = clamp(self.right, 0.785);
        let u = clamp(self.up, 0.785);
        let d = clamp(self.down, -0.785);
        let (tl, tr) = (l.tan(), r.tan());
        let (td, tu) = (d.tan(), u.tan());
        // Guarantee non-degenerate positive width and height.
        let (tl, tr) = if tr - tl > 1e-4 {
            (tl, tr)
        } else {
            (-1.0, 1.0)
        };
        let (td, tu) = if tu - td > 1e-4 {
            (td, tu)
        } else {
            (-1.0, 1.0)
        };
        (tl, tr, tu, td)
    }

    pub fn horizontal_rad(self) -> f32 {
        (self.right - self.left).abs()
    }

    pub fn vertical_rad(self) -> f32 {
        (self.up - self.down).abs()
    }
}

impl Default for FovAngles {
    fn default() -> Self {
        Self::symmetric_vfov(96.0_f32.to_radians(), 100.0 / 96.0)
    }
}

/// Normalises a 3D vector; returns `None` if zero or non-finite.
pub fn normalize3(v: [f32; 3]) -> Option<[f32; 3]> {
    if !v.iter().all(|x| x.is_finite()) {
        return None;
    }
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len_sq < 1e-12 {
        return None;
    }
    let inv = len_sq.sqrt().recip();
    Some([v[0] * inv, v[1] * inv, v[2] * inv])
}

/// Rotates `v` by unit quaternion `q = [x, y, z, w]`.
pub fn rotate_quat(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let q_len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !q.iter().all(|x| x.is_finite()) || q_len_sq < 1e-12 {
        return v;
    }
    let inv = q_len_sq.sqrt().recip();
    let [qx, qy, qz, qw] = [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv];
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let u = [qx, qy, qz];
    let t = cross(u, v);
    let t2 = [2.0 * t[0], 2.0 * t[1], 2.0 * t[2]];
    let w = cross(u, t2);
    [
        v[0] + qw * t2[0] + w[0],
        v[1] + qw * t2[1] + w[1],
        v[2] + qw * t2[2] + w[2],
    ]
}

/// Converts an OpenXR eye-gaze pose orientation `[x, y, z, w]` (located in `VIEW` space)
/// into a unit view-space gaze ray (OpenXR forward is `-Z`), applying optional calibration
/// offset `(dx_deg, dy_deg)` where `+dx` turns right and `+dy` turns up.
pub fn gaze_pose_to_view_ray(orientation: [f32; 4], offset_deg: [f32; 2]) -> Option<[f32; 3]> {
    let raw = normalize3(rotate_quat(orientation, [0.0, 0.0, -1.0]))?;
    apply_gaze_offset(raw, offset_deg)
}

/// Applies calibration offset `(dx_deg, dy_deg)` (+right, +up) to a view-space unit ray.
pub fn apply_gaze_offset(dir: [f32; 3], offset_deg: [f32; 2]) -> Option<[f32; 3]> {
    let d = normalize3(dir)?;
    let dx = offset_deg[0];
    let dy = offset_deg[1];
    if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
        return Some(d);
    }
    // Yaw right = rotation by -dx around +Y; pitch up = rotation by +dy around +X.
    let (sy, cy) = (-dx.to_radians() * 0.5).sin_cos();
    let (sp, cp) = (dy.to_radians() * 0.5).sin_cos();
    let q_yaw = [0.0, sy, 0.0, cy];
    let q_pitch = [sp, 0.0, 0.0, cp];
    normalize3(rotate_quat(q_yaw, rotate_quat(q_pitch, d)))
}

/// Exact spherical angle (radians, `[0, pi]`) between two unit directions via `atan2(|a x b|, a . b)`.
/// Numerically stable near 0 deg (unlike `acos(dot)`).
pub fn angular_distance_rad(a: [f32; 3], b: [f32; 3]) -> f32 {
    let cx = a[1] * b[2] - a[2] * b[1];
    let cy = a[2] * b[0] - a[0] * b[2];
    let cz = a[0] * b[1] - a[1] * b[0];
    let sin_len = (cx * cx + cy * cy + cz * cz).sqrt();
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    sin_len.atan2(dot)
}

/// Projects a view-space ray (`-Z` forward) onto D3D12 render-target UV `(u, v)`.
/// Returns `None` if the ray points behind or parallel to the image plane (`z >= -1e-4`).
/// Note: UV is NOT clamped to `[0, 1]` so callers can inspect off-frustum gaze; use `.clamp(0.0, 1.0)`
/// when sampling textures.
pub fn project_ray_to_uv(dir: [f32; 3], fov: FovAngles) -> Option<[f32; 2]> {
    if !dir.iter().all(|x| x.is_finite()) || dir[2] >= -1e-4 {
        return None;
    }
    let (tl, tr, tu, td) = fov.tangents();
    let inv_neg_z = (-dir[2]).recip();
    let px = dir[0] * inv_neg_z;
    let py = dir[1] * inv_neg_z;
    let u = (px - tl) / (tr - tl);
    let v = (tu - py) / (tu - td);
    Some([u, v])
}

/// Maps a D3D12 render-target UV `(u, v)` to a unit view-space ray (`-Z` forward).
pub fn uv_to_ray(uv: [f32; 2], fov: FovAngles) -> [f32; 3] {
    let (tl, tr, tu, td) = fov.tangents();
    let cx = 0.5 * (tl + tr);
    let cy = 0.5 * (tu + td);
    let px = cx + (uv[0] - 0.5) * (tr - tl);
    let py = cy + (0.5 - uv[1]) * (tu - td);
    let inv = (px * px + py * py + 1.0).sqrt().recip();
    [px * inv, py * inv, -inv]
}

/// Projects a cyclopean view-space gaze ray `(gaze_origin, gaze_dir)` into an eye offset by
/// `eye_offset_x` metres along view `+X` (left eye `-IPD/2`, right eye `+IPD/2`, centre `0.0`),
/// intersecting a fixation plane at `convergence_m` metres (default ~2.0 m if `<= 0`).
pub fn project_gaze_to_eye_uv(
    gaze_origin: [f32; 3],
    gaze_dir: [f32; 3],
    eye_offset_x: f32,
    convergence_m: f32,
    fov: FovAngles,
) -> Option<[f32; 2]> {
    let dir = normalize3(gaze_dir)?;
    if dir[2] >= -1e-4 {
        return None;
    }
    let dist = if convergence_m.is_finite() && convergence_m > 0.1 {
        convergence_m
    } else {
        2.0
    };
    let origin = if gaze_origin.iter().all(|x| x.is_finite()) {
        gaze_origin
    } else {
        [0.0; 3]
    };
    let target = [
        origin[0] + dir[0] * dist,
        origin[1] + dir[1] * dist,
        origin[2] + dir[2] * dist,
    ];
    let eye_ray = [target[0] - eye_offset_x, target[1], target[2]];
    project_ray_to_uv(eye_ray, fov)
}

/// Raw gaze sample read from `XR_EXT_eye_gaze_interaction` (in OpenXR `VIEW` space).
#[derive(Clone, Copy, Debug)]
pub struct GazeSample {
    /// Unit direction in `VIEW` space (`+X` right, `+Y` up, `-Z` forward).
    pub dir_view: [f32; 3],
    /// Origin in `VIEW` space (metres; typically near `[0, 0, 0]`).
    pub origin_view: [f32; 3],
    /// Confidence in `[0.0, 1.0]` (`1.0` when `ORIENTATION_TRACKED_BIT` is set,
    /// `0.6` when valid-only/inferred, `0.0` when invalid).
    pub confidence: f32,
    /// `XR_SPACE_LOCATION_ORIENTATION_VALID_BIT` and active pose action.
    pub valid: bool,
    /// `XR_SPACE_LOCATION_ORIENTATION_TRACKED_BIT`.
    pub tracked: bool,
}

impl Default for GazeSample {
    fn default() -> Self {
        Self {
            dir_view: [0.0, 0.0, -1.0],
            origin_view: [0.0, 0.0, 0.0],
            confidence: 0.0,
            valid: false,
            tracked: false,
        }
    }
}

/// Filtered gaze state consumed by the tile-map generator and depth-stereo shader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GazeState {
    /// Smoothed unit gaze direction in OpenXR `VIEW` space.
    pub dir_view: [f32; 3],
    /// Projected gaze UV in `[0, 1]^2` for the supplied frustum.
    pub uv: [f32; 2],
    /// Effective confidence in `[0, 1]` (`0` in fixed/fallback mode).
    pub confidence: f32,
    /// True when actively driven by eye tracking (false in `Fixed` mode or after timeout fallback).
    pub active_eye: bool,
    /// True during a detected saccade.
    pub in_saccade: bool,
    /// Estimated instantaneous gaze angular velocity (deg/s).
    pub angular_vel_deg_s: f32,
    /// Effective inner `1x1` radius (deg) including saccade expansion.
    pub effective_inner_deg: f32,
    /// Effective mid-ring radius (deg) including saccade expansion.
    pub effective_mid_deg: f32,
}

/// Stateful per-frame eye-gaze filter with fixation smoothing, micro-jitter deadband,
/// saccade detection + dynamic ring expansion, and blink/loss fallback to fixed foveation.
#[derive(Clone, Debug)]
pub struct GazeFilter {
    smoothed_dir: [f32; 3],
    last_raw_dir: [f32; 3],
    has_raw: bool,
    lost_for_ms: f32,
    saccade_boost_deg: f32,
    active_eye: bool,
}

impl Default for GazeFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl GazeFilter {
    const CENTER: [f32; 3] = [0.0, 0.0, -1.0];
    /// Reject implausible extreme eye angles (> 70 deg off axis).
    const MAX_GAZE_ECCENTRICITY_RAD: f32 = 70.0 * PI / 180.0;

    pub const fn new() -> Self {
        Self {
            smoothed_dir: Self::CENTER,
            last_raw_dir: Self::CENTER,
            has_raw: false,
            lost_for_ms: f32::INFINITY,
            saccade_boost_deg: 0.0,
            active_eye: false,
        }
    }

    /// Resets the filter to optical centre (fixed foveation).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Steps the filter by `dt_s` seconds using `sample`, `cfg`, and `fov`.
    pub fn update(
        &mut self,
        sample: Option<GazeSample>,
        dt_s: f32,
        cfg: &FoveaConfig,
        fov: FovAngles,
    ) -> GazeState {
        let cfg = cfg.sanitized();
        let dt_s = if dt_s.is_finite() {
            dt_s.clamp(0.0, 0.25)
        } else {
            1.0 / 90.0
        };
        let dt_ms = dt_s * 1000.0;

        if cfg.mode != FoveaMode::Eye {
            self.smoothed_dir = Self::CENTER;
            self.saccade_boost_deg = 0.0;
            self.active_eye = false;
            self.has_raw = false;
            let uv = clamped_uv(Self::CENTER, fov);
            return GazeState {
                dir_view: Self::CENTER,
                uv,
                confidence: 0.0,
                active_eye: false,
                in_saccade: false,
                angular_vel_deg_s: 0.0,
                effective_inner_deg: cfg.inner_radius_deg,
                effective_mid_deg: cfg.mid_radius_deg,
            };
        }

        // Validate incoming sample.
        let valid_sample = sample.and_then(|s| {
            if !s.valid || !s.confidence.is_finite() || s.confidence < cfg.min_confidence {
                return None;
            }
            let dir = apply_gaze_offset(s.dir_view, cfg.gaze_offset_deg)?;
            if dir[2] >= -0.05 {
                return None;
            }
            let ecc = angular_distance_rad(dir, Self::CENTER);
            if ecc > Self::MAX_GAZE_ECCENTRICITY_RAD {
                return None;
            }
            Some((dir, s.confidence.clamp(0.0, 1.0)))
        });

        let mut in_saccade = false;
        let mut angular_vel_deg_s = 0.0f32;
        let confidence;

        if let Some((raw_dir, conf)) = valid_sample {
            self.lost_for_ms = 0.0;
            self.active_eye = true;
            confidence = conf;

            let step_deg = if self.has_raw {
                angular_distance_rad(raw_dir, self.last_raw_dir).to_degrees()
            } else {
                0.0
            };
            let err_deg = angular_distance_rad(raw_dir, self.smoothed_dir).to_degrees();
            if dt_s > 1e-4 && self.has_raw {
                angular_vel_deg_s = step_deg / dt_s;
            }
            self.last_raw_dir = raw_dir;
            self.has_raw = true;

            // Saccade if angular velocity exceeds threshold or instantaneous error jumps > 4 deg.
            if angular_vel_deg_s >= cfg.saccade_threshold_deg_s || err_deg >= 4.0 {
                in_saccade = true;
                self.saccade_boost_deg = cfg.saccade_expand_deg;
            } else if self.saccade_boost_deg > 0.0 && dt_ms > 0.0 {
                let decay = (-dt_ms / cfg.saccade_decay_ms).exp();
                self.saccade_boost_deg *= decay;
                if self.saccade_boost_deg < 0.05 {
                    self.saccade_boost_deg = 0.0;
                }
            }

            if in_saccade {
                let alpha = exp_alpha(dt_ms, cfg.saccade_tau_ms);
                self.smoothed_dir = slerp_dir(self.smoothed_dir, raw_dir, alpha);
            } else if err_deg > cfg.fixation_deadband_deg {
                // Smoothly move only outside the micro-jitter deadband.
                let alpha = exp_alpha(dt_ms, cfg.fixation_tau_ms);
                self.smoothed_dir = slerp_dir(self.smoothed_dir, raw_dir, alpha);
            }
        } else {
            // Gaze lost (blink or tracker offline).
            self.has_raw = false;
            self.lost_for_ms = (self.lost_for_ms + dt_ms).min(10_000.0);
            if self.saccade_boost_deg > 0.0 && dt_ms > 0.0 {
                self.saccade_boost_deg *= (-dt_ms / cfg.saccade_decay_ms).exp();
            }
            if self.lost_for_ms <= cfg.gaze_timeout_ms && self.active_eye {
                // Hold last valid fixation seamlessly across a brief blink.
                confidence =
                    (1.0 - self.lost_for_ms / cfg.gaze_timeout_ms.max(1.0)).clamp(0.0, 1.0);
            } else {
                // Return smoothly to centre fixed foveation.
                self.active_eye = false;
                confidence = 0.0;
                let alpha = exp_alpha(dt_ms, cfg.return_tau_ms);
                self.smoothed_dir = slerp_dir(self.smoothed_dir, Self::CENTER, alpha);
            }
        }

        let effective_inner_deg = (cfg.inner_radius_deg + self.saccade_boost_deg).clamp(3.0, 55.0);
        let effective_mid_deg =
            (cfg.mid_radius_deg + self.saccade_boost_deg).clamp(effective_inner_deg + 1.0, 80.0);

        GazeState {
            dir_view: self.smoothed_dir,
            uv: clamped_uv(self.smoothed_dir, fov),
            confidence,
            active_eye: self.active_eye,
            in_saccade,
            angular_vel_deg_s,
            effective_inner_deg,
            effective_mid_deg,
        }
    }
}

fn exp_alpha(dt_ms: f32, tau_ms: f32) -> f32 {
    if tau_ms <= 1e-3 || dt_ms <= 0.0 {
        return 1.0;
    }
    (1.0 - (-dt_ms / tau_ms).exp()).clamp(0.0, 1.0)
}

fn slerp_dir(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let omega = angular_distance_rad(a, b);
    if omega < 1e-4 {
        return normalize3([
            a[0] + t * (b[0] - a[0]),
            a[1] + t * (b[1] - a[1]),
            a[2] + t * (b[2] - a[2]),
        ])
        .unwrap_or(b);
    }
    let sin_o = omega.sin();
    let wa = ((1.0 - t) * omega).sin() / sin_o;
    let wb = (t * omega).sin() / sin_o;
    normalize3([
        wa * a[0] + wb * b[0],
        wa * a[1] + wb * b[1],
        wa * a[2] + wb * b[2],
    ])
    .unwrap_or(b)
}

fn clamped_uv(dir: [f32; 3], fov: FovAngles) -> [f32; 2] {
    let uv = project_ray_to_uv(dir, fov).unwrap_or([0.5, 0.5]);
    [uv[0].clamp(0.0, 1.0), uv[1].clamp(0.0, 1.0)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uv_ray_roundtrip_asymmetric_fov() {
        let fov = FovAngles {
            left: -52.0_f32.to_radians(),
            right: 48.0_f32.to_radians(),
            up: 46.0_f32.to_radians(),
            down: -50.0_f32.to_radians(),
        };
        for u in [0.0, 0.25, 0.5, 0.75, 1.0] {
            for v in [0.0, 0.2, 0.5, 0.8, 1.0] {
                let ray = uv_to_ray([u, v], fov);
                let back = project_ray_to_uv(ray, fov).expect("forward ray");
                assert!(
                    (back[0] - u).abs() < 1e-5,
                    "u mismatch: {back:?} vs ({u},{v})"
                );
                assert!(
                    (back[1] - v).abs() < 1e-5,
                    "v mismatch: {back:?} vs ({u},{v})"
                );
            }
        }
    }

    #[test]
    fn center_ray_maps_to_half_uv_on_symmetric_fov() {
        let fov = FovAngles::symmetric_vfov(90.0_f32.to_radians(), 16.0 / 9.0);
        let uv = project_ray_to_uv([0.0, 0.0, -1.0], fov).unwrap();
        assert!((uv[0] - 0.5).abs() < 1e-6);
        assert!((uv[1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn gaze_filter_handles_saccade_and_blink_fallback() {
        let fov = FovAngles::default();
        let cfg = FoveaConfig {
            mode: FoveaMode::Eye,
            gaze_timeout_ms: 200.0,
            saccade_expand_deg: 6.0,
            ..Default::default()
        };
        let mut filter = GazeFilter::new();

        // Start fixated at centre.
        let center_sample = GazeSample {
            dir_view: [0.0, 0.0, -1.0],
            origin_view: [0.0; 3],
            confidence: 1.0,
            valid: true,
            tracked: true,
        };
        let s0 = filter.update(Some(center_sample), 1.0 / 90.0, &cfg, fov);
        assert!(s0.active_eye);
        assert!(!s0.in_saccade);
        assert!((s0.effective_inner_deg - cfg.inner_radius_deg).abs() < 1e-4);

        // Saccade 20 deg to the right.
        let right_20 = [
            20.0_f32.to_radians().sin(),
            0.0,
            -20.0_f32.to_radians().cos(),
        ];
        let s1 = filter.update(
            Some(GazeSample {
                dir_view: right_20,
                ..center_sample
            }),
            1.0 / 90.0,
            &cfg,
            fov,
        );
        assert!(s1.in_saccade);
        assert!(s1.effective_inner_deg > cfg.inner_radius_deg + 4.0);
        assert!(s1.uv[0] > 0.55);

        // Settle fixation over 30 frames.
        let mut settled = s1;
        for _ in 0..30 {
            settled = filter.update(
                Some(GazeSample {
                    dir_view: right_20,
                    ..center_sample
                }),
                1.0 / 90.0,
                &cfg,
                fov,
            );
        }
        assert!(!settled.in_saccade);
        assert!(angular_distance_rad(settled.dir_view, right_20).to_degrees() < 1.0);

        // Brief blink (100 ms < 200 ms timeout): holds gaze!
        let mut blink = settled;
        for _ in 0..9 {
            blink = filter.update(None, 1.0 / 90.0, &cfg, fov);
        }
        assert!(blink.active_eye);
        assert!(angular_distance_rad(blink.dir_view, right_20).to_degrees() < 1.5);

        // Extended gaze loss (1 second): returns smoothly to centre fixed foveation!
        let mut lost = blink;
        for _ in 0..90 {
            lost = filter.update(None, 1.0 / 90.0, &cfg, fov);
        }
        assert!(!lost.active_eye);
        assert!(angular_distance_rad(lost.dir_view, [0.0, 0.0, -1.0]).to_degrees() < 2.0);
    }

    #[test]
    fn gaze_filter_rejects_nan_and_backward_rays() {
        let fov = FovAngles::default();
        let cfg = FoveaConfig {
            mode: FoveaMode::Eye,
            ..Default::default()
        };
        let mut filter = GazeFilter::new();

        let bad = GazeSample {
            dir_view: [f32::NAN, 0.0, -1.0],
            origin_view: [0.0; 3],
            confidence: 1.0,
            valid: true,
            tracked: true,
        };
        let st = filter.update(Some(bad), 1.0 / 90.0, &cfg, fov);
        assert!(!st.active_eye);
        assert!(st.uv[0].is_finite() && st.uv[1].is_finite());

        let backward = GazeSample {
            dir_view: [0.0, 0.0, 1.0],
            ..bad
        };
        let st2 = filter.update(Some(backward), 1.0 / 90.0, &cfg, fov);
        assert!(!st2.active_eye);
    }

    #[test]
    fn stereo_eye_projection_shifts_oppositely_for_near_convergence() {
        let fov = FovAngles::symmetric_vfov(90.0_f32.to_radians(), 1.0);
        let left = project_gaze_to_eye_uv([0.0; 3], [0.0, 0.0, -1.0], -0.032, 1.0, fov).unwrap();
        let right = project_gaze_to_eye_uv([0.0; 3], [0.0, 0.0, -1.0], 0.032, 1.0, fov).unwrap();
        // A point 1 m straight ahead appears slightly to the right in the left eye, left in the right eye.
        assert!(left[0] > 0.5);
        assert!(right[0] < 0.5);
        assert!(((left[0] - 0.5) + (right[0] - 0.5)).abs() < 1e-6);
    }
}
