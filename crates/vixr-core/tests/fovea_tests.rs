#![forbid(unsafe_code)]

use std::f32::consts::FRAC_PI_4;

use vixr_core::fovea::gaze::{
    angular_distance_rad, apply_gaze_offset, gaze_pose_to_view_ray, normalize3,
    project_gaze_to_eye_uv, project_ray_to_uv, uv_to_ray,
};
use vixr_core::fovea::tilemap::tile_dimensions;
use vixr_core::fovea::{
    Combiner, FovAngles, FoveaConfig, FoveaMode, GazeFilter, GazeSample, GazeState, PassDecision,
    PassDescriptor, PassPolicy, ShadingRate, SkipReason, TitleVrsState, VrsImageSource,
    classify_pass, combine_with_fovea, generate_tile_map, warp_step_scale, write_tile_map_pitched,
};

fn eye_sample(dir: [f32; 3]) -> GazeSample {
    GazeSample {
        dir_view: dir,
        origin_view: [0.0; 3],
        confidence: 1.0,
        valid: true,
        tracked: true,
    }
}

fn direct_gaze_state(dir: [f32; 3], fov: FovAngles, cfg: &FoveaConfig) -> GazeState {
    let d = normalize3(dir).unwrap_or([0.0, 0.0, -1.0]);
    let uv = project_ray_to_uv(d, fov).unwrap_or([0.5, 0.5]);
    GazeState {
        dir_view: d,
        uv: [uv[0].clamp(0.0, 1.0), uv[1].clamp(0.0, 1.0)],
        confidence: 1.0,
        active_eye: cfg.mode == FoveaMode::Eye,
        in_saccade: false,
        angular_vel_deg_s: 0.0,
        effective_inner_deg: cfg.inner_radius_deg,
        effective_mid_deg: cfg.mid_radius_deg,
    }
}

fn scene_pass_base() -> PassDescriptor {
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
        ps_hazards: vixr_core::fovea::PsVrsHazards::default(),
        shader_sample_mask_ok: false,
        size_classes: false,
        is_ui_composite: false,
    }
}

#[test]
fn tile_dimensions_exact_and_non_divisible_sizes() {
    let cases = [
        (1920, 1080, 8, (240, 135)),
        (1920, 1080, 16, (120, 68)),
        (1920, 1080, 32, (60, 34)),
        (1281, 721, 8, (161, 91)),
        (1281, 721, 16, (81, 46)),
        (1281, 721, 32, (41, 23)),
        (2560, 2560, 8, (320, 320)),
        (2560, 2560, 16, (160, 160)),
        (3840, 2160, 16, (240, 135)),
        (1, 1, 8, (1, 1)),
        (7, 9, 8, (1, 2)),
        (0, 0, 8, (1, 1)),
        (64, 64, 0, (8, 8)),
    ];
    for (w, h, ts, expected) in cases {
        assert_eq!(tile_dimensions(w, h, ts), expected, "for {w}x{h} tile={ts}");
        let cfg = FoveaConfig {
            mode: FoveaMode::Fixed,
            tile_size: if ts == 0 { 8 } else { ts },
            ..Default::default()
        };
        let fov = FovAngles::default();
        let gaze = direct_gaze_state([0.0, 0.0, -1.0], fov, &cfg);
        let map = generate_tile_map(w, h, fov, &gaze, &cfg);
        assert_eq!((map.tiles_w, map.tiles_h), expected);
        assert_eq!(map.data.len(), (expected.0 * expected.1) as usize);
        assert_eq!(
            map.stats.tiles_1x1
                + map.stats.tiles_1x2_2x1
                + map.stats.tiles_2x2
                + map.stats.tiles_4x4,
            map.stats.total_tiles
        );
    }
}

#[test]
fn four_way_symmetry_all_schedules() {
    let fov = FovAngles::symmetric_vfov(100.0_f32.to_radians(), 1.0);
    for (allow_4x4, anisotropic_mid) in [(true, true), (false, true), (false, false)] {
        let cfg = FoveaConfig {
            mode: FoveaMode::Fixed,
            inner_radius_deg: 11.0,
            mid_radius_deg: 23.0,
            allow_4x4,
            anisotropic_mid,
            tile_size: 8,
            ..Default::default()
        };
        let gaze = direct_gaze_state([0.0, 0.0, -1.0], fov, &cfg);
        let map = generate_tile_map(2048, 2048, fov, &gaze, &cfg);
        for ty in 0..map.tiles_h {
            for tx in 0..map.tiles_w {
                let a = map.get(tx, ty).expect("valid rate");
                let lr = map.get(map.tiles_w - 1 - tx, ty).expect("valid rate");
                let tb = map.get(tx, map.tiles_h - 1 - ty).expect("valid rate");
                let diag = map
                    .get(map.tiles_w - 1 - tx, map.tiles_h - 1 - ty)
                    .expect("valid rate");
                assert_eq!(
                    a, lr,
                    "LR mismatch ({tx},{ty}) allow_4x4={allow_4x4} aniso={anisotropic_mid}"
                );
                assert_eq!(
                    a, tb,
                    "TB mismatch ({tx},{ty}) allow_4x4={allow_4x4} aniso={anisotropic_mid}"
                );
                assert_eq!(
                    a, diag,
                    "Diag mismatch ({tx},{ty}) allow_4x4={allow_4x4} aniso={anisotropic_mid}"
                );
            }
        }
    }
}

#[test]
fn monotonic_rates_centered_offaxis_corner_and_asymmetric_fov() {
    let fovs = [
        FovAngles::symmetric_vfov(100.0_f32.to_radians(), 16.0 / 9.0),
        FovAngles {
            left: -55.0_f32.to_radians(),
            right: 45.0_f32.to_radians(),
            up: 48.0_f32.to_radians(),
            down: -52.0_f32.to_radians(),
        },
    ];
    let gaze_dirs = [[0.0, 0.0, -1.0], [0.35, -0.20, -1.0], [-0.85, 0.70, -1.0]];
    for fov in fovs {
        for dir in gaze_dirs {
            for allow_4x4 in [false, true] {
                let cfg = FoveaConfig {
                    mode: FoveaMode::Eye,
                    inner_radius_deg: 10.0,
                    mid_radius_deg: 22.0,
                    allow_4x4,
                    tile_size: 16,
                    ..Default::default()
                };
                let gaze = direct_gaze_state(dir, fov, &cfg);
                let map = generate_tile_map(1920, 1080, fov, &gaze, &cfg);

                let mut samples = Vec::with_capacity(map.data.len());
                for ty in 0..map.tiles_h {
                    let y0 = ty * cfg.tile_size;
                    let y1 = (y0 + cfg.tile_size).min(map.render_h);
                    let v = (y0 + y1) as f32 * 0.5 / map.render_h as f32;
                    for tx in 0..map.tiles_w {
                        let x0 = tx * cfg.tile_size;
                        let x1 = (x0 + cfg.tile_size).min(map.render_w);
                        let u = (x0 + x1) as f32 * 0.5 / map.render_w as f32;
                        let ang = angular_distance_rad(uv_to_ray([u, v], fov), gaze.dir_view);
                        let rate = map.get(tx, ty).expect("valid shading rate");
                        samples.push((ang, rate.pixel_area()));
                    }
                }
                samples.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut prev = 1u32;
                for (ang, area) in samples {
                    assert!(
                        area >= prev,
                        "non-monotonic area {area} < {prev} at {:.3} deg",
                        ang.to_degrees()
                    );
                    prev = area;
                }
            }
        }
    }
}

#[test]
fn radius_sweep_monotonically_trades_fovea_area_and_savings() {
    let fov = FovAngles::symmetric_vfov(100.0_f32.to_radians(), 110.0 / 100.0);
    for allow_4x4 in [false, true] {
        let mut prev_1x1 = 0u32;
        let mut prev_savings = 101.0f32;
        for r1 in [5.0_f32, 7.5, 10.0, 15.0, 20.0] {
            let cfg = FoveaConfig {
                mode: FoveaMode::Fixed,
                inner_radius_deg: r1,
                mid_radius_deg: r1 + 12.0,
                allow_4x4,
                tile_size: 8,
                ..Default::default()
            };
            let gaze = direct_gaze_state([0.0, 0.0, -1.0], fov, &cfg);
            let map = generate_tile_map(2160, 2160, fov, &gaze, &cfg);
            assert!(
                map.stats.tiles_1x1 > prev_1x1,
                "1x1 tiles did not strictly increase at r1={r1}"
            );
            assert!(
                map.stats.shading_savings_pct < prev_savings,
                "savings did not decrease at r1={r1} (allow_4x4={allow_4x4})"
            );
            prev_1x1 = map.stats.tiles_1x1;
            prev_savings = map.stats.shading_savings_pct;
        }
    }
}

#[test]
fn fov_border_and_beyond_border_gaze_edge_cases() {
    let fov = FovAngles::symmetric_vfov(96.0_f32.to_radians(), 1.0);
    let cfg = FoveaConfig {
        mode: FoveaMode::Eye,
        inner_radius_deg: 10.0,
        mid_radius_deg: 22.0,
        allow_4x4: true,
        tile_size: 16,
        ..Default::default()
    };

    // Borders: left, right, top, bottom, and 55 deg beyond the right frustum border (~48 deg edge).
    let edge_rays = [
        (uv_to_ray([0.01, 0.5], fov), (0, 32), (63, 32)),
        (uv_to_ray([0.99, 0.5], fov), (63, 32), (0, 32)),
        (uv_to_ray([0.5, 0.01], fov), (32, 0), (32, 63)),
        (uv_to_ray([0.5, 0.99], fov), (32, 63), (32, 0)),
        (
            [
                55.0_f32.to_radians().sin(),
                0.0,
                -55.0_f32.to_radians().cos(),
            ],
            (63, 32),
            (0, 32),
        ),
    ];

    for (ray, near_tile, far_tile) in edge_rays {
        let gaze = direct_gaze_state(ray, fov, &cfg);
        assert!(gaze.uv[0].is_finite() && gaze.uv[1].is_finite());
        let map = generate_tile_map(1024, 1024, fov, &gaze, &cfg);
        assert!(map.data.iter().all(|&b| ShadingRate::from_u8(b).is_some()));
        assert_eq!(
            map.get(near_tile.0, near_tile.1),
            Some(ShadingRate::Rate1x1)
        );
        assert_eq!(map.get(far_tile.0, far_tile.1), Some(ShadingRate::Rate4x4));
    }
}

#[test]
fn pitched_upload_writer_matches_dense_map_and_preserves_padding() {
    let fov = FovAngles::default();
    let cfg = FoveaConfig {
        mode: FoveaMode::Eye,
        inner_radius_deg: 9.0,
        mid_radius_deg: 21.0,
        allow_4x4: false,
        anisotropic_mid: true,
        tile_size: 8,
        ..Default::default()
    };
    let gaze = direct_gaze_state([0.18, 0.12, -1.0], fov, &cfg);
    let dense = generate_tile_map(1281, 721, fov, &gaze, &cfg);

    for row_pitch in [256usize, 512usize] {
        let mut buf = vec![0xA5u8; row_pitch * dense.tiles_h as usize + 17];
        let stats = write_tile_map_pitched(&mut buf, row_pitch, 1281, 721, fov, &gaze, &cfg);
        assert_eq!(stats, dense.stats);
        for ty in 0..dense.tiles_h as usize {
            let row_start = ty * row_pitch;
            let dense_start = ty * dense.tiles_w as usize;
            assert_eq!(
                &buf[row_start..row_start + dense.tiles_w as usize],
                &dense.data[dense_start..dense_start + dense.tiles_w as usize]
            );
            assert!(
                buf[row_start + dense.tiles_w as usize..row_start + row_pitch]
                    .iter()
                    .all(|&b| b == 0xA5),
                "padding corrupted on row {ty}"
            );
        }
        assert!(
            buf[row_pitch * dense.tiles_h as usize..]
                .iter()
                .all(|&b| b == 0xA5)
        );
    }
}

#[test]
fn pitched_upload_writer_short_buffer_falls_back_gracefully() {
    let fov = FovAngles::default();
    let cfg = FoveaConfig {
        mode: FoveaMode::Fixed,
        tile_size: 8,
        ..Default::default()
    };
    let gaze = direct_gaze_state([0.0, 0.0, -1.0], fov, &cfg);

    let mut tiny = [0x5Au8; 16];
    let stats = write_tile_map_pitched(&mut tiny, 256, 256, 256, fov, &gaze, &cfg);
    assert_eq!(stats.invocation_ratio, 1.0);
    assert_eq!(stats.shading_savings_pct, 0.0);
    assert_eq!(stats.tiles_1x1, stats.total_tiles);
    assert!(tiny.iter().all(|&b| b == 0x5A));

    let mut narrow_pitch = vec![0x5Au8; 4096];
    let stats2 = write_tile_map_pitched(&mut narrow_pitch, 4, 256, 256, fov, &gaze, &cfg);
    assert_eq!(stats2.invocation_ratio, 1.0);
    assert!(narrow_pitch.iter().all(|&b| b == 0x5A));
}

#[test]
fn gaze_filter_fixation_deadband_suppresses_subtile_jitter() {
    let fov = FovAngles::default();
    let cfg = FoveaConfig {
        mode: FoveaMode::Eye,
        fixation_deadband_deg: 0.4,
        ..Default::default()
    };
    let mut filter = GazeFilter::new();
    let base = filter.update(Some(eye_sample([0.0, 0.0, -1.0])), 1.0 / 90.0, &cfg, fov);
    let base_map = generate_tile_map(1920, 1080, fov, &base, &cfg);

    for (dx_deg, dy_deg) in [(0.15_f32, 0.0), (-0.2, 0.1), (0.0, -0.25), (0.18, -0.18)] {
        let jittered = apply_gaze_offset([0.0, 0.0, -1.0], [dx_deg, dy_deg]).unwrap();
        let next = filter.update(Some(eye_sample(jittered)), 1.0 / 90.0, &cfg, fov);
        assert_eq!(
            next.dir_view, base.dir_view,
            "deadband failed on ({dx_deg},{dy_deg})"
        );
        assert!(!next.in_saccade);
        let next_map = generate_tile_map(1920, 1080, fov, &next, &cfg);
        assert_eq!(next_map.data, base_map.data);
    }
}

#[test]
fn gaze_filter_saccade_detects_expands_snaps_and_decays_slowly() {
    let fov = FovAngles::default();
    let cfg = FoveaConfig {
        mode: FoveaMode::Eye,
        inner_radius_deg: 10.0,
        mid_radius_deg: 22.0,
        saccade_expand_deg: 8.0,
        saccade_decay_ms: 200.0,
        ..Default::default()
    };
    let mut filter = GazeFilter::new();
    let s0 = filter.update(Some(eye_sample([0.0, 0.0, -1.0])), 1.0 / 90.0, &cfg, fov);
    assert!(!s0.in_saccade);
    assert!((s0.effective_inner_deg - 10.0).abs() < 1e-4);

    let target = [
        22.0_f32.to_radians().sin(),
        0.0,
        -22.0_f32.to_radians().cos(),
    ];
    let s1 = filter.update(Some(eye_sample(target)), 1.0 / 90.0, &cfg, fov);
    assert!(s1.in_saccade);
    assert!((s1.effective_inner_deg - 18.0).abs() < 1e-3);
    assert!((s1.effective_mid_deg - 30.0).abs() < 1e-3);
    assert!(s1.angular_vel_deg_s > cfg.saccade_threshold_deg_s);
    // Snaps quickly (>50% of the way in one 11.1 ms frame with 6 ms tau).
    assert!(angular_distance_rad(s1.dir_view, target).to_degrees() < 10.0);

    // Fixate on target for 15 frames (~167 ms): saccade ends, boost decays partially (not instant).
    let mut mid = s1;
    for _ in 0..15 {
        mid = filter.update(Some(eye_sample(target)), 1.0 / 90.0, &cfg, fov);
    }
    assert!(!mid.in_saccade);
    assert!(mid.effective_inner_deg > 11.0 && mid.effective_inner_deg < 18.0);

    // Fixate for another 1.5 s: boost fully relaxes to baseline.
    let mut done = mid;
    for _ in 0..135 {
        done = filter.update(Some(eye_sample(target)), 1.0 / 90.0, &cfg, fov);
    }
    assert!((done.effective_inner_deg - cfg.inner_radius_deg).abs() < 0.06);
    assert!((done.effective_mid_deg - cfg.mid_radius_deg).abs() < 0.06);
}

#[test]
fn gaze_filter_short_blink_holds_fixation_long_loss_returns_to_center() {
    let fov = FovAngles::default();
    let cfg = FoveaConfig {
        mode: FoveaMode::Eye,
        gaze_timeout_ms: 250.0,
        return_tau_ms: 150.0,
        ..Default::default()
    };
    let mut filter = GazeFilter::new();
    let look_up_left = normalize3([-0.3, 0.25, -1.0]).unwrap();
    for _ in 0..45 {
        filter.update(Some(eye_sample(look_up_left)), 1.0 / 90.0, &cfg, fov);
    }
    let fixated = filter.update(Some(eye_sample(look_up_left)), 1.0 / 90.0, &cfg, fov);
    assert!(fixated.active_eye);
    assert!(angular_distance_rad(fixated.dir_view, look_up_left).to_degrees() < 0.5);

    // 150 ms blink (< 250 ms timeout): direction is held identically, active_eye remains true.
    let mut during_blink = fixated;
    for _ in 0..13 {
        during_blink = filter.update(None, 1.0 / 90.0, &cfg, fov);
    }
    assert!(during_blink.active_eye);
    assert_eq!(during_blink.dir_view, fixated.dir_view);
    assert!(during_blink.confidence > 0.0 && during_blink.confidence < 1.0);

    // Extended gaze loss (+1.2 s): transitions to fixed fallback and converges to [0, 0, -1].
    let mut lost = during_blink;
    for _ in 0..110 {
        lost = filter.update(None, 1.0 / 90.0, &cfg, fov);
    }
    assert!(!lost.active_eye);
    assert_eq!(lost.confidence, 0.0);
    assert!(angular_distance_rad(lost.dir_view, [0.0, 0.0, -1.0]).to_degrees() < 1.0);
}

#[test]
fn gaze_filter_rejects_corrupt_nan_inf_backward_extreme_and_low_confidence() {
    let fov = FovAngles::default();
    let cfg = FoveaConfig {
        mode: FoveaMode::Eye,
        min_confidence: 0.5,
        ..Default::default()
    };
    let mut filter = GazeFilter::new();
    let good_dir = normalize3([0.2, 0.0, -1.0]).unwrap();
    for _ in 0..30 {
        filter.update(Some(eye_sample(good_dir)), 1.0 / 90.0, &cfg, fov);
    }

    let bad_samples = [
        GazeSample {
            dir_view: [f32::NAN, 0.0, -1.0],
            ..eye_sample(good_dir)
        },
        GazeSample {
            dir_view: [f32::INFINITY, 0.0, -1.0],
            ..eye_sample(good_dir)
        },
        GazeSample {
            dir_view: [0.0, 0.0, 0.0],
            ..eye_sample(good_dir)
        },
        GazeSample {
            dir_view: [0.0, 0.0, 1.0],
            ..eye_sample(good_dir)
        },
        GazeSample {
            dir_view: [0.0, 0.0, -0.01],
            ..eye_sample(good_dir)
        },
        // 80 deg off-axis (> 70 deg rejection cap).
        GazeSample {
            dir_view: [
                80.0_f32.to_radians().sin(),
                0.0,
                -80.0_f32.to_radians().cos(),
            ],
            ..eye_sample(good_dir)
        },
        GazeSample {
            confidence: 0.2,
            ..eye_sample([0.0, 0.0, -1.0])
        },
        GazeSample {
            confidence: f32::NAN,
            ..eye_sample([0.0, 0.0, -1.0])
        },
        GazeSample {
            valid: false,
            ..eye_sample([0.0, 0.0, -1.0])
        },
    ];

    for bad in bad_samples {
        let st = filter.update(Some(bad), 1.0 / 90.0, &cfg, fov);
        assert!(st.dir_view.iter().all(|v| v.is_finite()));
        assert!(st.uv.iter().all(|v| v.is_finite()));
        assert!(st.confidence.is_finite());
        // Held near previous good fixation (never pulled to NaN or backward).
        assert!(st.dir_view[2] < -0.5);
    }
}

#[test]
fn gaze_filter_calibration_offset_shifts_uv_right_and_up() {
    let fov = FovAngles::symmetric_vfov(90.0_f32.to_radians(), 1.0);
    let cfg = FoveaConfig {
        mode: FoveaMode::Eye,
        gaze_offset_deg: [10.0, 8.0],
        ..Default::default()
    };
    let mut filter = GazeFilter::new();
    let mut st = filter.update(Some(eye_sample([0.0, 0.0, -1.0])), 1.0 / 90.0, &cfg, fov);
    for _ in 0..40 {
        st = filter.update(Some(eye_sample([0.0, 0.0, -1.0])), 1.0 / 90.0, &cfg, fov);
    }
    // +dx turns right -> u > 0.5; +dy turns up -> D3D12 v < 0.5.
    assert!(st.uv[0] > 0.55, "expected u > 0.55, got {}", st.uv[0]);
    assert!(st.uv[1] < 0.45, "expected v < 0.45, got {}", st.uv[1]);
}

#[test]
fn gaze_filter_fixed_and_off_modes_ignore_eye_samples() {
    let fov = FovAngles::symmetric_vfov(96.0_f32.to_radians(), 1.0);
    let off_axis = eye_sample(normalize3([0.4, -0.3, -1.0]).unwrap());

    let fixed_cfg = FoveaConfig {
        mode: FoveaMode::Fixed,
        ..Default::default()
    };
    let mut f = GazeFilter::new();
    let st = f.update(Some(off_axis), 1.0 / 90.0, &fixed_cfg, fov);
    assert!(!st.active_eye);
    assert_eq!(st.dir_view, [0.0, 0.0, -1.0]);
    assert!((st.uv[0] - 0.5).abs() < 1e-6 && (st.uv[1] - 0.5).abs() < 1e-6);

    let off_cfg = FoveaConfig {
        mode: FoveaMode::Off,
        ..Default::default()
    };
    let st_off = f.update(Some(off_axis), 1.0 / 90.0, &off_cfg, fov);
    let map = generate_tile_map(256, 256, fov, &st_off, &off_cfg);
    assert!(map.data.iter().all(|&b| b == ShadingRate::Rate1x1.to_u8()));
    assert_eq!(map.stats.shading_savings_pct, 0.0);
}

#[test]
fn gaze_pose_quaternion_rotation_yaw_pitch_and_nonunit_normalization() {
    // Identity quaternion -> straight ahead (-Z).
    let id = gaze_pose_to_view_ray([0.0, 0.0, 0.0, 1.0], [0.0, 0.0]).unwrap();
    assert!(angular_distance_rad(id, [0.0, 0.0, -1.0]) < 1e-6);

    // Non-unit scaled identity normalizes cleanly.
    let scaled = gaze_pose_to_view_ray([0.0, 0.0, 0.0, 5.0], [0.0, 0.0]).unwrap();
    assert!(angular_distance_rad(scaled, [0.0, 0.0, -1.0]) < 1e-6);

    // +90 deg around +Y rotates -Z -> -X (look left).
    let q_left = [0.0, FRAC_PI_4.sin(), 0.0, FRAC_PI_4.cos()];
    let left = gaze_pose_to_view_ray(q_left, [0.0, 0.0]).unwrap();
    assert!(angular_distance_rad(left, [-1.0, 0.0, 0.0]) < 1e-5);

    // -90 deg around +Y rotates -Z -> +X (look right).
    let q_right = [0.0, -FRAC_PI_4.sin(), 0.0, FRAC_PI_4.cos()];
    let right = gaze_pose_to_view_ray(q_right, [0.0, 0.0]).unwrap();
    assert!(angular_distance_rad(right, [1.0, 0.0, 0.0]) < 1e-5);

    // +30 deg around +X pitches -Z up toward +Y.
    let half_30 = 15.0_f32.to_radians();
    let q_up = [half_30.sin(), 0.0, 0.0, half_30.cos()];
    let up = gaze_pose_to_view_ray(q_up, [0.0, 0.0]).unwrap();
    assert!(up[1] > 0.49 && up[2] < -0.85);
}

#[test]
fn stereo_eye_projection_asymmetric_frustums_and_invalid_inputs() {
    let left_fov = FovAngles {
        left: -54.0_f32.to_radians(),
        right: 46.0_f32.to_radians(),
        up: 48.0_f32.to_radians(),
        down: -50.0_f32.to_radians(),
    };
    let right_fov = FovAngles {
        left: -46.0_f32.to_radians(),
        right: 54.0_f32.to_radians(),
        up: 48.0_f32.to_radians(),
        down: -50.0_f32.to_radians(),
    };
    let near_l = project_gaze_to_eye_uv([0.0; 3], [0.0, 0.0, -1.0], -0.032, 0.5, left_fov).unwrap();
    let far_l = project_gaze_to_eye_uv([0.0; 3], [0.0, 0.0, -1.0], -0.032, 20.0, left_fov).unwrap();
    let near_r = project_gaze_to_eye_uv([0.0; 3], [0.0, 0.0, -1.0], 0.032, 0.5, right_fov).unwrap();
    // Near convergence pulls left-eye UV further right than far convergence, and mirrors in right eye.
    assert!(near_l[0] > far_l[0]);
    assert!((near_l[0] + near_r[0] - 1.0).abs() < 1e-5);
    assert!((near_l[1] - near_r[1]).abs() < 1e-6);

    // Backward or non-finite ray returns None.
    assert_eq!(
        project_gaze_to_eye_uv([0.0; 3], [0.0, 0.0, 1.0], 0.0, 2.0, left_fov),
        None
    );
    assert_eq!(
        project_gaze_to_eye_uv([0.0; 3], [f32::NAN, 0.0, -1.0], 0.0, 2.0, left_fov),
        None
    );
}

#[test]
fn anisotropic_mid_ring_uses_radial_2x1_and_1x2_orientation() {
    let fov = FovAngles::symmetric_vfov(100.0_f32.to_radians(), 1.0);
    let cfg = FoveaConfig {
        mode: FoveaMode::Fixed,
        inner_radius_deg: 10.0,
        mid_radius_deg: 24.0,
        allow_4x4: false,
        anisotropic_mid: true,
        tile_size: 8,
        ..Default::default()
    };
    let gaze = direct_gaze_state([0.0, 0.0, -1.0], fov, &cfg);
    let map = generate_tile_map(2048, 2048, fov, &gaze, &cfg);

    assert_eq!(map.stats.tiles_4x4, 0);
    assert!(map.stats.tiles_1x2_2x1 > 0);

    // Sample a point 16 deg horizontally right of centre -> must be Rate2x1.
    let horiz_uv = project_ray_to_uv(
        [
            16.0_f32.to_radians().sin(),
            0.0,
            -16.0_f32.to_radians().cos(),
        ],
        fov,
    )
    .unwrap();
    let tx_h = (horiz_uv[0] * map.tiles_w as f32) as u32;
    let ty_h = (horiz_uv[1] * map.tiles_h as f32) as u32;
    assert_eq!(map.get(tx_h, ty_h), Some(ShadingRate::Rate2x1));

    // Sample a point 16 deg vertically above centre -> must be Rate1x2.
    let vert_uv = project_ray_to_uv(
        [
            0.0,
            16.0_f32.to_radians().sin(),
            -16.0_f32.to_radians().cos(),
        ],
        fov,
    )
    .unwrap();
    let tx_v = (vert_uv[0] * map.tiles_w as f32) as u32;
    let ty_v = (vert_uv[1] * map.tiles_h as f32) as u32;
    assert_eq!(map.get(tx_v, ty_v), Some(ShadingRate::Rate1x2));
}

#[test]
fn combine_with_fovea_exhaustive_matrix() {
    let bases = [
        ShadingRate::Rate1x1,
        ShadingRate::Rate1x2,
        ShadingRate::Rate2x2,
        ShadingRate::Rate2x4,
        ShadingRate::Rate4x4,
    ];
    let combiners = [
        Combiner::Passthrough,
        Combiner::Override,
        Combiner::Min,
        Combiner::Max,
        Combiner::Sum,
    ];
    for base in bases {
        for c0 in combiners {
            for c1 in combiners {
                for has_title_image in [false, true] {
                    for apply_fovea in [false, true] {
                        for allow_4x4 in [false, true] {
                            let title = TitleVrsState {
                                base,
                                combiners: [c0, c1],
                                has_title_image,
                            };
                            let eff = combine_with_fovea(title, apply_fovea, allow_4x4);
                            assert_eq!(eff.base, base.clamp_for_hw(allow_4x4));
                            assert_eq!(eff.combiners[0], c0);
                            if apply_fovea {
                                assert_eq!(eff.combiners[1], Combiner::Max);
                                assert_eq!(eff.image, VrsImageSource::Fovea);
                            } else {
                                assert_eq!(eff.combiners[1], c1);
                                assert_eq!(
                                    eff.image,
                                    if has_title_image {
                                        VrsImageSource::Title
                                    } else {
                                        VrsImageSource::None
                                    }
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn shading_rate_combine_aspect_ratio_guard_and_all_encodings() {
    let valid_bytes = [0x00u8, 0x01, 0x04, 0x05, 0x06, 0x09, 0x0A];
    for b in 0u8..=255 {
        let decoded = ShadingRate::from_u8(b);
        if valid_bytes.contains(&b) {
            let r = decoded.expect("valid D3D12 rate");
            assert_eq!(r.to_u8(), b);
            assert!(r.width() * r.height() == r.pixel_area());
            assert!((r.invocation_factor() * r.pixel_area() as f32 - 1.0).abs() < 1e-6);
        } else {
            assert_eq!(decoded, None, "unexpected valid rate for byte {b:#04x}");
        }
    }
    // Combining 4x2 with 1x1 via min stays valid (never produces illegal 4x1 or 1x4).
    assert_eq!(
        ShadingRate::Rate4x2.combine_min(ShadingRate::Rate2x1),
        ShadingRate::Rate2x1
    );
    assert_eq!(
        ShadingRate::Rate2x4.combine_max(ShadingRate::Rate4x2),
        ShadingRate::Rate4x4
    );
    assert!(ShadingRate::Rate4x4.is_additional());
    assert!(ShadingRate::Rate4x2.is_additional());
    assert!(ShadingRate::Rate2x4.is_additional());
    assert!(!ShadingRate::Rate2x2.is_additional());
}

#[test]
fn config_sanitization_clamps_nan_inf_and_inverted_radii() {
    let bad = FoveaConfig {
        mode: FoveaMode::Eye,
        inner_radius_deg: 30.0,
        mid_radius_deg: 10.0, // inverted!
        saccade_expand_deg: f32::NAN,
        saccade_threshold_deg_s: -5.0,
        fixation_tau_ms: f32::INFINITY,
        saccade_tau_ms: -10.0,
        fixation_deadband_deg: 99.0,
        gaze_timeout_ms: -1.0,
        return_tau_ms: 0.0,
        saccade_decay_ms: f32::NEG_INFINITY,
        min_confidence: 2.5,
        gaze_offset_deg: [40.0, f32::NAN],
        allow_4x4: false,
        anisotropic_mid: true,
        tile_size: 12, // illegal D3D12 tile size
        pass_policy: PassPolicy::Scene,
        debug_overlay: false,
        foveated_warp: true,
    }
    .sanitized();

    assert_eq!(bad.inner_radius_deg, 30.0);
    assert!(bad.mid_radius_deg >= bad.inner_radius_deg + 1.0);
    assert_eq!(bad.saccade_expand_deg, 8.0);
    assert_eq!(bad.saccade_threshold_deg_s, 20.0);
    assert_eq!(bad.fixation_tau_ms, 35.0);
    assert_eq!(bad.saccade_tau_ms, 0.0);
    assert_eq!(bad.fixation_deadband_deg, 5.0);
    assert_eq!(bad.gaze_timeout_ms, 0.0);
    assert_eq!(bad.return_tau_ms, 1.0);
    assert_eq!(bad.saccade_decay_ms, 200.0);
    assert_eq!(bad.min_confidence, 1.0);
    assert_eq!(bad.gaze_offset_deg, [15.0, 0.0]);
    assert_eq!(bad.tile_size, 8);
}

#[test]
fn warp_step_scale_matches_three_rings_and_respects_kill_switches() {
    let fov = FovAngles::symmetric_vfov(100.0_f32.to_radians(), 1.0);
    let cfg = FoveaConfig {
        mode: FoveaMode::Fixed,
        inner_radius_deg: 10.0,
        mid_radius_deg: 22.0,
        foveated_warp: true,
        ..Default::default()
    };
    let gaze = direct_gaze_state([0.0, 0.0, -1.0], fov, &cfg);

    // Centre (0 deg) -> 1.0
    assert_eq!(warp_step_scale([0.5, 0.5], fov, &gaze, &cfg), 1.0);
    // 15 deg off-axis -> 0.5
    let mid_uv = project_ray_to_uv(
        [
            15.0_f32.to_radians().sin(),
            0.0,
            -15.0_f32.to_radians().cos(),
        ],
        fov,
    )
    .unwrap();
    assert_eq!(warp_step_scale(mid_uv, fov, &gaze, &cfg), 0.5);
    // Corner (>35 deg) -> 0.25
    assert_eq!(warp_step_scale([0.02, 0.02], fov, &gaze, &cfg), 0.25);

    // Kill switches force 1.0 everywhere.
    let no_warp = FoveaConfig {
        foveated_warp: false,
        ..cfg
    };
    assert_eq!(warp_step_scale([0.02, 0.02], fov, &gaze, &no_warp), 1.0);
    let off = FoveaConfig {
        mode: FoveaMode::Off,
        ..cfg
    };
    assert_eq!(warp_step_scale([0.02, 0.02], fov, &gaze, &off), 1.0);
}

#[test]
fn classify_pass_reaches_every_skip_reason_variant() {
    let b = scene_pass_base();
    let cases = [
        (
            PassDescriptor {
                mode: FoveaMode::Off,
                ..b
            },
            SkipReason::ModeOff,
        ),
        (
            PassDescriptor {
                vrs_tier2_ready: false,
                ..b
            },
            SkipReason::HardwareUnsupported,
        ),
        (
            PassDescriptor {
                is_compute: true,
                ..b
            },
            SkipReason::Compute,
        ),
        (
            PassDescriptor {
                has_pixel_shader: false,
                ..b
            },
            SkipReason::NoPixelShader,
        ),
        (PassDescriptor { rtv_count: 0, ..b }, SkipReason::DepthOnly),
        (
            PassDescriptor {
                is_presented_target: true,
                ..b
            },
            SkipReason::PresentedTarget,
        ),
        (
            PassDescriptor {
                is_ui_composite: true,
                ..b
            },
            SkipReason::UiComposite,
        ),
        (
            PassDescriptor {
                render_size: [0, 0],
                ..b
            },
            SkipReason::RenderSizeUnknown,
        ),
        (
            PassDescriptor {
                target_size: [960, 540],
                ..b
            },
            SkipReason::SizeMismatch,
        ),
        (
            PassDescriptor {
                viewport_size: Some([960.0, 540.0]),
                ..b
            },
            SkipReason::ViewportMismatch,
        ),
        (
            PassDescriptor {
                target_array_size: 6,
                ..b
            },
            SkipReason::ArrayOrMultisample,
        ),
        (
            PassDescriptor {
                target_samples: 8,
                ..b
            },
            SkipReason::ArrayOrMultisample,
        ),
        (
            PassDescriptor {
                rtv_count: 1,
                has_depth: false,
                is_fullscreen_triangle: true,
                ..b
            },
            SkipReason::FullscreenPostNoDepth,
        ),
        (
            PassDescriptor {
                rtv_count: 1,
                has_depth: false,
                ..b
            },
            SkipReason::SingleTargetNoDepth,
        ),
        (
            PassDescriptor {
                has_quad_mask: true,
                quad_pixels: 0b1001,
                ..b
            },
            SkipReason::QuadMaskActive,
        ),
    ];
    for (desc, expected) in cases {
        assert_eq!(classify_pass(&desc), PassDecision::Skip(expected));
    }
}

#[test]
fn classify_pass_scene_vs_all_render_and_size_tolerance_boundaries() {
    let b = scene_pass_base();
    // Exact ±16 px tolerance passes; ±17 px fails.
    assert_eq!(
        classify_pass(&PassDescriptor {
            target_size: [1936, 1064],
            viewport_size: Some([1904.0, 1096.0]),
            ..b
        }),
        PassDecision::ApplyFovea
    );
    assert_eq!(
        classify_pass(&PassDescriptor {
            target_size: [1937, 1080],
            ..b
        }),
        PassDecision::Skip(SkipReason::SizeMismatch)
    );
    assert_eq!(
        classify_pass(&PassDescriptor {
            viewport_size: Some([1937.0, 1080.0]),
            ..b
        }),
        PassDecision::Skip(SkipReason::ViewportMismatch)
    );
    assert_eq!(
        classify_pass(&PassDescriptor {
            viewport_size: Some([f32::NAN, 1080.0]),
            ..b
        }),
        PassDecision::Skip(SkipReason::ViewportMismatch)
    );

    // 4x MSAA is valid on RADV GFX12; 8x is rejected.
    assert_eq!(
        classify_pass(&PassDescriptor {
            target_samples: 4,
            ..b
        }),
        PassDecision::ApplyFovea
    );

    // MRT GBuffer without depth is eligible even in conservative Scene policy.
    assert_eq!(
        classify_pass(&PassDescriptor {
            rtv_count: 3,
            has_depth: false,
            ..b
        }),
        PassDecision::ApplyFovea
    );

    // Fullscreen triangle WITH depth (e.g. deferred lighting pass using depth test) IS eligible.
    assert_eq!(
        classify_pass(&PassDescriptor {
            rtv_count: 1,
            has_depth: true,
            is_fullscreen_triangle: true,
            ..b
        }),
        PassDecision::ApplyFovea
    );

    // AllRender still protects fullscreen post without depth.
    assert_eq!(
        classify_pass(&PassDescriptor {
            policy: PassPolicy::AllRender,
            rtv_count: 1,
            has_depth: false,
            is_fullscreen_triangle: true,
            ..b
        }),
        PassDecision::Skip(SkipReason::FullscreenPostNoDepth)
    );
    // AllRender allows non-fullscreen single-RT without depth.
    assert_eq!(
        classify_pass(&PassDescriptor {
            policy: PassPolicy::AllRender,
            rtv_count: 1,
            has_depth: false,
            is_fullscreen_triangle: false,
            ..b
        }),
        PassDecision::ApplyFovea
    );
}

#[test]
fn cost_model_sanity_steam_frame_110x100_matches_analytical_bounds() {
    // Steam Frame-class 110x100 FOV at 2160x2160, 8x8 tiles, r1=12.5 deg, r2=25 deg.
    let fov = FovAngles {
        left: -55.0_f32.to_radians(),
        right: 55.0_f32.to_radians(),
        up: 50.0_f32.to_radians(),
        down: -50.0_f32.to_radians(),
    };
    let rdna4 = FoveaConfig {
        mode: FoveaMode::Fixed,
        inner_radius_deg: 12.5,
        mid_radius_deg: 25.0,
        allow_4x4: false,
        anisotropic_mid: true,
        tile_size: 8,
        ..Default::default()
    };
    let gaze = direct_gaze_state([0.0, 0.0, -1.0], fov, &rdna4);
    let map_b = generate_tile_map(2160, 2160, fov, &gaze, &rdna4);
    // Analytical model (151): ~71.3% savings on RDNA4 (2x2 cap).
    assert!(
        (map_b.stats.shading_savings_pct - 71.3).abs() < 1.5,
        "RDNA4 savings {:.2}% out of expected ~71.3%",
        map_b.stats.shading_savings_pct
    );

    let full_4x4 = FoveaConfig {
        allow_4x4: true,
        ..rdna4
    };
    let map_a = generate_tile_map(2160, 2160, fov, &gaze, &full_4x4);
    // Analytical model (151): ~90.1% savings with 4x4 hardware.
    assert!(
        (map_a.stats.shading_savings_pct - 90.1).abs() < 1.5,
        "4x4 savings {:.2}% out of expected ~90.1%",
        map_a.stats.shading_savings_pct
    );
}

#[test]
fn gaze_filter_reset_restores_initial_state() {
    let fov = FovAngles::default();
    let cfg = FoveaConfig {
        mode: FoveaMode::Eye,
        ..Default::default()
    };
    let mut filter = GazeFilter::new();
    let shifted = normalize3([0.3, 0.2, -1.0]).unwrap();
    for _ in 0..20 {
        filter.update(Some(eye_sample(shifted)), 1.0 / 90.0, &cfg, fov);
    }
    filter.reset();
    let after = filter.update(None, 1.0 / 90.0, &cfg, fov);
    assert!(!after.active_eye);
    assert_eq!(after.dir_view, [0.0, 0.0, -1.0]);
    assert_eq!(after.effective_inner_deg, cfg.inner_radius_deg);
}
