//! Pure D3D12 / Vulkan VRS Tier 2 shading-rate tile-map generator and statistics.

use super::gaze::{FovAngles, GazeState, angular_distance_rad, normalize3, uv_to_ray};
use super::{FoveaConfig, FoveaMode, ShadingRate};

/// Tile-count histogram and estimated fragment-shading savings for one generated tile map.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TileStats {
    pub tiles_w: u32,
    pub tiles_h: u32,
    pub total_tiles: u32,
    pub tiles_1x1: u32,
    pub tiles_1x2_2x1: u32,
    pub tiles_2x2: u32,
    pub tiles_4x4: u32,
    /// Mean fragment invocations per pixel relative to full `1x1` (`<= 1.0`).
    pub invocation_ratio: f32,
    /// Estimated pixel-shading invocation reduction percentage (`(1 - invocation_ratio) * 100`).
    pub shading_savings_pct: f32,
}

/// CPU-side shading-rate tile map (`R8_UINT`, row-major, `tiles_w * tiles_h` bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct TileMap {
    pub render_w: u32,
    pub render_h: u32,
    pub tile_size: u32,
    pub tiles_w: u32,
    pub tiles_h: u32,
    /// Tightly packed `R8_UINT` shading-rate bytes (`D3D12_MAKE_COARSE_SHADING_RATE`).
    pub data: Vec<u8>,
    pub stats: TileStats,
}

impl TileMap {
    pub fn get(&self, tx: u32, ty: u32) -> Option<ShadingRate> {
        if tx >= self.tiles_w || ty >= self.tiles_h {
            return None;
        }
        ShadingRate::from_u8(self.data[(ty * self.tiles_w + tx) as usize])
    }
}

/// Computes the VRS attachment dimensions `(tiles_w, tiles_h)` for a render target.
pub const fn tile_dimensions(render_w: u32, render_h: u32, tile_size: u32) -> (u32, u32) {
    let ts = if tile_size == 0 { 8 } else { tile_size };
    let w = if render_w == 0 { 1 } else { render_w };
    let h = if render_h == 0 { 1 } else { render_h };
    (w.div_ceil(ts), h.div_ceil(ts))
}

/// Generates a tightly packed shading-rate tile map for `(render_w, render_h)`.
pub fn generate_tile_map(
    render_w: u32,
    render_h: u32,
    fov: FovAngles,
    gaze: &GazeState,
    cfg: &FoveaConfig,
) -> TileMap {
    let cfg = cfg.sanitized();
    let (tiles_w, tiles_h) = tile_dimensions(render_w, render_h, cfg.tile_size);
    let mut data = vec![ShadingRate::Rate1x1.to_u8(); (tiles_w * tiles_h) as usize];
    let stats = write_tile_map_pitched(
        &mut data,
        tiles_w as usize,
        render_w,
        render_h,
        fov,
        gaze,
        &cfg,
    );
    TileMap {
        render_w: render_w.max(1),
        render_h: render_h.max(1),
        tile_size: cfg.tile_size,
        tiles_w,
        tiles_h,
        data,
        stats,
    }
}

/// Writes the shading-rate tile map directly into a row-pitched buffer (`row_pitch >= tiles_w`),
/// e.g. a persistently mapped D3D12 upload buffer, with zero heap allocations.
pub fn write_tile_map_pitched(
    dst: &mut [u8],
    row_pitch: usize,
    render_w: u32,
    render_h: u32,
    fov: FovAngles,
    gaze: &GazeState,
    cfg: &FoveaConfig,
) -> TileStats {
    let cfg = cfg.sanitized();
    let render_w = render_w.max(1);
    let render_h = render_h.max(1);
    let (tiles_w, tiles_h) = tile_dimensions(render_w, render_h, cfg.tile_size);
    let total_tiles = tiles_w * tiles_h;

    if row_pitch < tiles_w as usize
        || dst.len() < (tiles_h as usize).saturating_sub(1) * row_pitch + tiles_w as usize
    {
        return TileStats {
            tiles_w,
            tiles_h,
            total_tiles,
            tiles_1x1: total_tiles,
            invocation_ratio: 1.0,
            shading_savings_pct: 0.0,
            ..Default::default()
        };
    }

    if cfg.mode == FoveaMode::Off {
        for ty in 0..tiles_h as usize {
            let row = &mut dst[ty * row_pitch..ty * row_pitch + tiles_w as usize];
            row.fill(ShadingRate::Rate1x1.to_u8());
        }
        return TileStats {
            tiles_w,
            tiles_h,
            total_tiles,
            tiles_1x1: total_tiles,
            invocation_ratio: 1.0,
            shading_savings_pct: 0.0,
            ..Default::default()
        };
    }

    let gaze_dir = normalize3(gaze.dir_view).unwrap_or([0.0, 0.0, -1.0]);
    let gaze_tan = if gaze_dir[2] < -1e-4 {
        [gaze_dir[0] / -gaze_dir[2], gaze_dir[1] / -gaze_dir[2]]
    } else {
        [0.0, 0.0]
    };

    let inner_rad = gaze.effective_inner_deg.clamp(3.0, 55.0).to_radians();
    let mid_rad = gaze
        .effective_mid_deg
        .clamp(gaze.effective_inner_deg + 1.0, 80.0)
        .to_radians();

    let (tl, tr, tu, td) = fov.tangents();
    let cx = 0.5 * (tl + tr);
    let cy = 0.5 * (tu + td);
    let span_x = tr - tl;
    let span_y = tu - td;
    let inv_w = (render_w as f32).recip();
    let inv_h = (render_h as f32).recip();
    let ts = cfg.tile_size;

    let mut tiles_1x1 = 0u32;
    let mut tiles_1x2_2x1 = 0u32;
    let mut tiles_2x2 = 0u32;
    let mut tiles_4x4 = 0u32;
    let mut inv_sum = 0.0f64;

    for ty in 0..tiles_h {
        let y0 = ty * ts;
        let y1 = (y0 + ts).min(render_h);
        let v = (y0 + y1) as f32 * 0.5 * inv_h;
        let py = cy + (0.5 - v) * span_y;
        let dy_tan = (py - gaze_tan[1]).abs();
        let row_offset = ty as usize * row_pitch;

        for tx in 0..tiles_w {
            let x0 = tx * ts;
            let x1 = (x0 + ts).min(render_w);
            let u = (x0 + x1) as f32 * 0.5 * inv_w;
            let px = cx + (u - 0.5) * span_x;
            let dx_tan = (px - gaze_tan[0]).abs();

            let len_inv = (px * px + py * py + 1.0).sqrt().recip();
            let ray = [px * len_inv, py * len_inv, -len_inv];
            let angle = angular_distance_rad(ray, gaze_dir);

            let rate = if angle <= inner_rad {
                tiles_1x1 += 1;
                ShadingRate::Rate1x1
            } else if angle <= mid_rad {
                if cfg.allow_4x4 {
                    tiles_2x2 += 1;
                    ShadingRate::Rate2x2
                } else if cfg.anisotropic_mid {
                    tiles_1x2_2x1 += 1;
                    // Radial coarsening: coarsen along the axis of greater eccentricity,
                    // preserving tangential edge acuity around the fovea.
                    if dx_tan >= dy_tan {
                        ShadingRate::Rate2x1
                    } else {
                        ShadingRate::Rate1x2
                    }
                } else {
                    tiles_2x2 += 1;
                    ShadingRate::Rate2x2
                }
            } else if cfg.allow_4x4 {
                tiles_4x4 += 1;
                ShadingRate::Rate4x4
            } else {
                tiles_2x2 += 1;
                ShadingRate::Rate2x2
            };

            dst[row_offset + tx as usize] = rate.to_u8();
            inv_sum += f64::from(rate.invocation_factor());
        }
    }

    let ratio = (inv_sum / f64::from(total_tiles.max(1))) as f32;
    TileStats {
        tiles_w,
        tiles_h,
        total_tiles,
        tiles_1x1,
        tiles_1x2_2x1,
        tiles_2x2,
        tiles_4x4,
        invocation_ratio: ratio,
        shading_savings_pct: ((1.0 - ratio) * 100.0).clamp(0.0, 100.0),
    }
}

/// Angular area, in square degrees, of a spherical cap of half-angle `radius_deg` around the
/// gaze ray — the exact solid-angle size of the full-rate (or any ring) region regardless of
/// render resolution or FOV (the stats line prints this so an operator can
/// see how much of the *visual field*, not how many tiles, is shaded at each rate; tile counts
/// alone conflate ring size with render density, which made the prior 10/22 deg defaults look
/// "fine" in degrees while covering only 0.7 % of a 2336x2112 render at ~10.5 px/deg).
/// `2*pi*(1 - cos(theta))` steradians, converted to square degrees (`1 sr = (180/pi)^2 deg^2`).
pub fn cap_area_deg2(radius_deg: f32) -> f32 {
    let theta = radius_deg.to_radians();
    let sr = 2.0 * std::f32::consts::PI * (1.0 - theta.cos());
    sr * (180.0 / std::f32::consts::PI).powi(2)
}

/// Depth-stereo warp step density multiplier (`eyes.rs`) for a pixel at `uv`:
/// `1.0` inside inner fovea, `0.5` in mid ring, `0.25` in periphery.
pub fn warp_step_scale(uv: [f32; 2], fov: FovAngles, gaze: &GazeState, cfg: &FoveaConfig) -> f32 {
    if cfg.mode == FoveaMode::Off || !cfg.foveated_warp {
        return 1.0;
    }
    let ray = uv_to_ray(uv, fov);
    let gaze_dir = normalize3(gaze.dir_view).unwrap_or([0.0, 0.0, -1.0]);
    let angle_deg = angular_distance_rad(ray, gaze_dir).to_degrees();
    if angle_deg <= gaze.effective_inner_deg {
        1.0
    } else if angle_deg <= gaze.effective_mid_deg {
        0.5
    } else {
        0.25
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fovea::gaze::{GazeFilter, GazeSample};

    fn fixed_gaze(dir: [f32; 3], fov: FovAngles, cfg: &FoveaConfig) -> GazeState {
        let mut f = GazeFilter::new();
        f.update(
            Some(GazeSample {
                dir_view: dir,
                origin_view: [0.0; 3],
                confidence: 1.0,
                valid: true,
                tracked: true,
            }),
            0.0,
            cfg,
            fov,
        )
    }

    #[test]
    fn tile_counts_and_savings_4x4_and_2x2() {
        let fov = FovAngles::symmetric_vfov(96.0_f32.to_radians(), 100.0 / 96.0);
        for allow_4x4 in [false, true] {
            let cfg = FoveaConfig {
                mode: FoveaMode::Fixed,
                inner_radius_deg: 10.0,
                mid_radius_deg: 22.0,
                allow_4x4,
                tile_size: 8,
                ..Default::default()
            };
            let gaze = fixed_gaze([0.0, 0.0, -1.0], fov, &cfg);
            let map = generate_tile_map(1920, 1080, fov, &gaze, &cfg);
            assert_eq!(map.tiles_w, 240);
            assert_eq!(map.tiles_h, 135);
            assert_eq!(map.data.len(), 240 * 135);
            assert_eq!(
                map.stats.tiles_1x1
                    + map.stats.tiles_1x2_2x1
                    + map.stats.tiles_2x2
                    + map.stats.tiles_4x4,
                map.stats.total_tiles
            );
            assert!(map.stats.tiles_1x1 > 0);
            if allow_4x4 {
                assert!(map.stats.tiles_4x4 > 0);
                assert!(
                    map.stats.shading_savings_pct > 70.0,
                    "expected >70% savings with 4x4, got {}",
                    map.stats.shading_savings_pct
                );
            } else {
                assert_eq!(map.stats.tiles_4x4, 0);
                assert!(map.stats.tiles_2x2 > 0);
                assert!(
                    map.stats.shading_savings_pct > 50.0,
                    "expected >50% savings with 2x2, got {}",
                    map.stats.shading_savings_pct
                );
            }
        }
    }

    #[test]
    fn centered_symmetric_map_is_four_way_symmetric() {
        let fov = FovAngles::symmetric_vfov(100.0_f32.to_radians(), 1.0);
        for allow_4x4 in [false, true] {
            let cfg = FoveaConfig {
                mode: FoveaMode::Fixed,
                inner_radius_deg: 12.0,
                mid_radius_deg: 24.0,
                allow_4x4,
                anisotropic_mid: true,
                tile_size: 8,
                ..Default::default()
            };
            let gaze = fixed_gaze([0.0, 0.0, -1.0], fov, &cfg);
            let map = generate_tile_map(2048, 2048, fov, &gaze, &cfg);
            for ty in 0..map.tiles_h {
                for tx in 0..map.tiles_w {
                    let a = map.get(tx, ty).unwrap();
                    let lr = map.get(map.tiles_w - 1 - tx, ty).unwrap();
                    let tb = map.get(tx, map.tiles_h - 1 - ty).unwrap();
                    assert_eq!(a, lr, "LR asymmetry at ({tx},{ty})");
                    assert_eq!(a, tb, "TB asymmetry at ({tx},{ty})");
                }
            }
        }
    }

    #[test]
    fn rates_are_monotonically_non_decreasing_with_eccentricity() {
        let fov = FovAngles::symmetric_vfov(100.0_f32.to_radians(), 16.0 / 9.0);
        for allow_4x4 in [false, true] {
            let cfg = FoveaConfig {
                mode: FoveaMode::Eye,
                inner_radius_deg: 10.0,
                mid_radius_deg: 20.0,
                allow_4x4,
                tile_size: 16,
                ..Default::default()
            };
            let gaze_dir = normalize3([0.25, -0.15, -1.0]).unwrap();
            let gaze = fixed_gaze(gaze_dir, fov, &cfg);
            let map = generate_tile_map(1920, 1080, fov, &gaze, &cfg);

            let mut samples: Vec<(f32, u32)> = Vec::with_capacity(map.data.len());
            for ty in 0..map.tiles_h {
                for tx in 0..map.tiles_w {
                    let x0 = tx * cfg.tile_size;
                    let x1 = (x0 + cfg.tile_size).min(map.render_w);
                    let y0 = ty * cfg.tile_size;
                    let y1 = (y0 + cfg.tile_size).min(map.render_h);
                    let u = (x0 + x1) as f32 * 0.5 / map.render_w as f32;
                    let v = (y0 + y1) as f32 * 0.5 / map.render_h as f32;
                    let ang = angular_distance_rad(uv_to_ray([u, v], fov), gaze.dir_view);
                    let area = map.get(tx, ty).unwrap().pixel_area();
                    samples.push((ang, area));
                }
            }
            samples.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut max_area = 1u32;
            for (ang, area) in samples {
                assert!(
                    area >= max_area,
                    "non-monotonic rate at angle {:.3} deg: area {area} < prior {max_area}",
                    ang.to_degrees()
                );
                max_area = area;
            }
        }
    }

    #[test]
    fn edge_gaze_at_fov_border_keeps_fovea_on_border() {
        let fov = FovAngles::symmetric_vfov(96.0_f32.to_radians(), 1.0);
        let cfg = FoveaConfig {
            mode: FoveaMode::Eye,
            inner_radius_deg: 10.0,
            mid_radius_deg: 22.0,
            allow_4x4: true,
            tile_size: 16,
            ..Default::default()
        };
        let border_ray = uv_to_ray([0.98, 0.05], fov);
        let gaze = fixed_gaze(border_ray, fov, &cfg);
        let map = generate_tile_map(1024, 1024, fov, &gaze, &cfg);
        // Top-right corner is in the 1x1 fovea; bottom-left corner is 4x4 periphery.
        assert_eq!(map.get(map.tiles_w - 1, 0), Some(ShadingRate::Rate1x1));
        assert_eq!(map.get(0, map.tiles_h - 1), Some(ShadingRate::Rate4x4));
    }

    #[test]
    fn mode_off_emits_all_1x1_and_pitched_writer_respects_padding() {
        let fov = FovAngles::default();
        let cfg = FoveaConfig {
            mode: FoveaMode::Off,
            tile_size: 8,
            ..Default::default()
        };
        let gaze = fixed_gaze([0.0, 0.0, -1.0], fov, &cfg);
        let mut buf = vec![0xFFu8; 256 * 10];
        let stats = write_tile_map_pitched(&mut buf, 256, 64, 64, fov, &gaze, &cfg);
        assert_eq!(stats.tiles_w, 8);
        assert_eq!(stats.tiles_h, 8);
        assert_eq!(stats.tiles_1x1, 64);
        assert_eq!(stats.shading_savings_pct, 0.0);
        for ty in 0..8 {
            assert!(buf[ty * 256..ty * 256 + 8].iter().all(|&b| b == 0));
            // Padding bytes untouched.
            assert!(buf[ty * 256 + 8..ty * 256 + 256].iter().all(|&b| b == 0xFF));
        }
    }

    /// Live-run check (`VIXR_FOVEA_STATS`): render
    /// 2336x2112, title camera at `VICTORY_VR_FOV=cover` ~120.83 deg vertical (centre density
    /// ~10.5 render px/deg — `crop::centre_px_per_deg(2112, 120.83) == 10.46`), the *prior*
    /// 10/22 deg defaults. Confirms the tan-based degrees-to-tiles conversion itself was already
    /// correct for the FOV/render size actually in play (not a conversion bug: the rings were
    /// small because 10/22 deg at this FOV's low density is genuinely only ~0.7 %/3.0 % of the
    /// picture) — the fix is the new generous defaults (`inner_radius_deg_defaults_are_generous`
    /// below), not this formula.
    #[test]
    fn reproduces_live_run_tile_counts_at_prior_defaults() {
        let render_w = 2336u32;
        let render_h = 2112u32;
        let vfov_deg = 120.83f32;
        let aspect = render_w as f32 / render_h as f32;
        let fov = FovAngles::symmetric_vfov(vfov_deg.to_radians(), aspect);
        let cfg = FoveaConfig {
            mode: FoveaMode::Eye,
            inner_radius_deg: 10.0,
            mid_radius_deg: 22.0,
            allow_4x4: false,
            anisotropic_mid: true,
            tile_size: 8,
            ..Default::default()
        };
        let gaze = fixed_gaze([0.0, 0.0, -1.0], fov, &cfg);
        let map = generate_tile_map(render_w, render_h, fov, &gaze, &cfg);
        assert_eq!(map.tiles_w, 292);
        assert_eq!(map.tiles_h, 264);
        // Live log: tiles_1x1=548 tiles_mid=2328 tiles_2x2=74212 tiles_4x4=0 of 77088.
        assert!(
            (map.stats.tiles_1x1 as i64 - 548).abs() <= 25,
            "tiles_1x1 {} far from live 548 — conversion basis (FOV/render size) changed",
            map.stats.tiles_1x1
        );
        assert!(
            (map.stats.tiles_1x2_2x1 as i64 - 2328).abs() <= 150,
            "tiles_mid {} far from live 2328",
            map.stats.tiles_1x2_2x1
        );
        assert_eq!(map.stats.tiles_4x4, 0);
        assert_eq!(map.stats.total_tiles, 292 * 264);
    }

    /// The new generous defaults on
    /// the exact same live render/FOV. The 1x1 area roughly quadruples (radius doubles: 10->20
    /// deg) and the combined 1x1+mid area covers a clearly larger share of the
    /// picture, even though the underlying render density (px/deg) is unchanged by this fix.
    #[test]
    fn inner_radius_deg_defaults_are_generous() {
        let render_w = 2336u32;
        let render_h = 2112u32;
        let vfov_deg = 120.83f32;
        let aspect = render_w as f32 / render_h as f32;
        let fov = FovAngles::symmetric_vfov(vfov_deg.to_radians(), aspect);
        let cfg = FoveaConfig {
            mode: FoveaMode::Eye,
            ..FoveaConfig::default()
        }; // inner 20 deg, mid 35 deg, allow_4x4 false.
        assert_eq!(cfg.inner_radius_deg, 20.0);
        assert_eq!(cfg.mid_radius_deg, 35.0);
        let gaze = fixed_gaze([0.0, 0.0, -1.0], fov, &cfg);
        let map = generate_tile_map(render_w, render_h, fov, &gaze, &cfg);
        let total = map.stats.total_tiles as f32;
        let fullrate_pct = 100.0 * map.stats.tiles_1x1 as f32 / total;
        let mid_pct = 100.0 * map.stats.tiles_1x2_2x1 as f32 / total;
        // Prior defaults on this exact scene gave ~0.71 % / ~3.02 %; the new ones must clear it
        // by a wide margin (roughly 4x on the inner ring, since area grows with radius^2 near
        // the centre and the radius doubled).
        assert!(
            fullrate_pct > 2.3,
            "fullrate_pct {fullrate_pct} not generous enough"
        );
        assert!(mid_pct > 6.0, "mid_pct {mid_pct} not generous enough");
        assert_eq!(
            map.stats.tiles_4x4, 0,
            "no 4x4 rate support on this (RADV) hardware class"
        );
        // The exact-angle (resolution independent) full-rate area must also have grown ~4x: a
        // spherical cap's solid angle scales with `1 - cos(theta)`, so doubling the half-angle
        // from 10 to 20 deg is not exactly a 4x area increase (the small-angle approximation), but
        // it must still be well over 3x.
        let old_area = cap_area_deg2(10.0);
        let new_area = cap_area_deg2(20.0);
        assert!(new_area / old_area > 3.5, "{old_area} {new_area}");
    }

    /// `cap_area_deg2` against the exact small-angle limit (`pi * r^2`) and full-sphere identity.
    #[test]
    fn cap_area_matches_known_values() {
        // Small angle: spherical cap area ~= flat-disc area (pi r^2) to within ~1% at 5 deg.
        let small = cap_area_deg2(5.0);
        let flat = std::f32::consts::PI * 5.0 * 5.0;
        assert!((small / flat - 1.0).abs() < 0.01, "{small} {flat}");
        // A 90 deg half-angle cap is exactly half the sphere: 4*pi sr = 4*pi*(180/pi)^2 deg^2.
        let hemisphere = cap_area_deg2(90.0);
        let half_sphere_deg2 = 2.0 * std::f32::consts::PI * (180.0 / std::f32::consts::PI).powi(2);
        assert!(
            (hemisphere / half_sphere_deg2 - 1.0).abs() < 1e-3,
            "{hemisphere} {half_sphere_deg2}"
        );
    }
}
