//! VI-XR late split (E1): after the upscaler, an eye made from the centre view by a depth warp.
//!
//! `[vr] late_split` is off by default; then `record` returns at its first line and no command is
//! recorded, so the title's picture is exactly upstream's. Otherwise, after the upscaler has written
//! the title's output (and after `after`, so capture and frame generation still see the centre
//! view), one compute pass reads the output and the title's depth and writes the chosen eye(s) into
//! an image of our own, which is then blitted (or, for RGB9E5, packed) back into the output.
//! Maths in `vixr_core::stereo::late_split`. Ours.
//!
//! With `late_split_holes = "remember"` a pass before the eyes keeps what is known of the background behind near things
//! (`plate.comp`), and the eyes fill their holes from it. `late_split_fill` is for what it does not know.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use pengvin_loader::stereo::{LateSplit, LateSplitFill, LateSplitHoles};
use vixr_core::fovea::hidden::{Fov, shown_bands};
use vixr_core::stereo::late_split::{self as maths, Projection};
use vixr_core::stereo::plate::{View, step};

use super::{DXGI_R16G16B16A16_FLOAT, DXGI_R32_UINT, Upscale, VK_E5B9G9R9_UFLOAT, blit, handle, own_image};
use crate::d3d12x::backend::{self, NativeImageHandle};
use crate::d3d12x::sync;
use crate::vk::swapchain::xr;
use crate::vk::ffi::*;

pub(super) const GROUP: u32 = 8;
const WIGGLE_PERIOD: u64 = 8;
const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/late_split.raw.spv"));
const PLATE_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/plate.raw.spv"));
const MARK: u32 = 1;
/// The shader's DEPTH; its KNOWN is 2.
const DEPTH: u32 = 4;
const KNOWN: u32 = 2;
const MIRROR: u32 = 8;
const SBS: u32 = 16;
/// Set for the headset when `[vr] view_deg` leaves some of the eyes dark.
const EDGE: u32 = 32;
const LENS: u32 = 64;
const PANEL_UI: u32 = 128;
const UI_SRGB_VIEW: u32 = 256;
/// `[vr] edge_fill`, and the sides of the eye's picture that end before the lens does.
const EDGE_FILL: u32 = 512;
const DARK_LEFT: u32 = 1024;
const DARK_RIGHT: u32 = 2048;
/// `[vr] eye_outer`: this dispatch makes four pixels of one ray.
const COARSE: u32 = 4096;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_DEPTH_INFINITE: u32 = 1 << 4;

/// Two numbers the shader reads as one: sizes and places of images fit sixteen bits.
type Pair = [u16; 2];

fn pair(both: [u32; 2]) -> Pair {
    both.map(|n| n.min(u32::from(u16::MAX)) as u16)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Push {
    out_size: Pair,
    depth_size: Pair,
    source_size: Pair,
    origin: Pair,
    first: Pair,
    mark: u32,
    max_px: u32,
    transfer: u32,
    k: f32,
    a: f32,
    sigma: f32,
    white: f32,
    to_source: [[f32; 4]; 3],
    jitter: [f32; 2],
    box_at: [f32; 2],
    box_scale: [f32; 2],
    /// Nothing: there is no finer box.
    box_size: Pair,
    box_edge: f32,
}

/// `plate.comp`'s.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct PlatePush {
    to_before: [[f32; 4]; 3],
    size: [u32; 2],
    focal: [f32; 2],
    jitter: [f32; 2],
    a: f32,
    inverse: f32,
    inverse_before: f32,
    shift: f32,
    known: u32,
    unused: u32,
    source_size: [u32; 2],
    origin: [i32; 2],
}

/// The title's projection for the upscaling about to be recorded, set by the upscaler's HLE.
static PROJECTION: Mutex<Option<(Projection, u32)>> = Mutex::new(None);

/// Remembers the projection of the upscaling being recorded: near, far, vertical fov (radians),
/// metres per view unit, and the upscaler's context flags (depth inverted / infinite).
pub fn projection(near: f32, far: f32, fov_y: f32, metres: f32, flags: u32) {
    let cfg = pengvin_loader::settings::settings();
    if cfg.openxr || cfg.late_split == LateSplit::Off {
        return;
    }
    let p = projection_from(near, far, fov_y, metres, flags);
    *PROJECTION.lock().unwrap_or_else(|e| e.into_inner()) = Some((p, flags));
}

fn projection_from(near: f32, far: f32, fov_y: f32, metres: f32, flags: u32) -> Projection {
    // With inverted depth the title hands the planes over the other way round (measured: near=10000,
    // far=0.15 with the inverted flag set): the pair is ordered here so that `near` is the near plane.
    let inverted = flags & FFX_DEPTH_INVERTED != 0;
    let (near, far) = if inverted && near > far { (far, near) } else { (near, far) };
    Projection {
        near,
        far,
        fov_y,
        metres,
        inverted,
        infinite: flags & FFX_DEPTH_INFINITE != 0,
    }
}

/// `sbs` packs each eye into half the output width (point-decimated: the shader reads logical
/// column `p.x * 2`), a standard side-by-side layout. The warp's own `k`/`a`/`focal_px` are always
/// computed at the *logical*, unsqueezed resolution (`out[1]`, height is unaffected by the squeeze;
/// see `plan` below) regardless of `sbs`. A block-match done *within each half's own local
/// coordinates* (0-based per half, as `disparity.py` does) measures the single-eye shift `S(z)`
/// directly — the squeeze's coordinate-scale halving and the L-R pair's 2x separation cancel out,
/// so it is already the same quantity an `eye2` (one eye vs. centre) disparity is. Both must
/// therefore use the *same* depth constant (`depth_for_shift(1.0)`, `one_px_at` in the log).
/// E1-RESULT-2.md's cross-mode mismatch came from converting the sbs number with `flat_beyond`
/// (`depth_for_shift(0.5)`, 2x `one_px_at`) instead — an analysis bug, not a maths one. See
/// `scale_is_mode_independent` below.
///
/// The push constants for one frame, or why there are none. Pure, for the tests.
fn plan(
    mode: LateSplit,
    holes: LateSplitHoles,
    fill: LateSplitFill,
    ipd_mm: f32,
    max_px: u32,
    p: &Projection,
    out: [u32; 2],
    depth: [u32; 2],
    frame: u64,
) -> Result<(Push, maths::Warp), &'static str> {
    let sigma = match mode {
        LateSplit::Off => return Err("off"),
        LateSplit::Eye2 | LateSplit::Sbs => 1.0,
        LateSplit::Wiggle => maths::wiggle_sign(frame, WIGGLE_PERIOD),
    };
    if depth[0] == 0 || depth[1] == 0 {
        return Err("empty depth");
    }
    let ipd = if ipd_mm > 0.0 { ipd_mm } else { maths::DEFAULT_IPD_MM };
    let max_px = if max_px == 0 { 96 } else { max_px };
    let w = maths::warp(p, out[1], ipd, max_px).map_err(maths::NoWarp::as_str)?;
    let push = Push {
        out_size: pair(out),
        depth_size: pair(depth),
        k: w.k,
        a: w.a,
        max_px: w.max_px,
        sigma,
        mark: (match holes {
            LateSplitHoles::Mark | LateSplitHoles::MarkUnknown => MARK,
            LateSplitHoles::Depth => DEPTH,
            LateSplitHoles::Fill | LateSplitHoles::Remember => 0,
        }) | if fill == LateSplitFill::Mirror { MIRROR } else { 0 }
            | if mode == LateSplit::Sbs { SBS } else { 0 },
        source_size: pair(out),
        origin: [0; 2],
        transfer: 0,
        white: 0.0,
        to_source: [[0.0; 4]; 3],
        jitter: [0.0; 2],
        first: [0; 2],
        box_at: [0.0; 2],
        box_scale: [1.0; 2],
        box_size: [0; 2],
        box_edge: 0.0,
    };
    Ok((push, w))
}

#[derive(Default)]
struct Stats {
    upscalings: u64,
    warps: u64,
    skipped: u64,
    last_skip: &'static str,
    last: Option<(Push, maths::Warp, Projection, u32)>,
    since: Option<Instant>,
}

static STATS: Mutex<Stats> = Mutex::new(Stats {
    upscalings: 0,
    warps: 0,
    skipped: 0,
    last_skip: "",
    last: None,
    since: None,
});
static FRAME: AtomicU64 = AtomicU64::new(0);

fn tally(warped: Result<(Push, maths::Warp, Projection, u32), &'static str>) {
    let mut s = STATS.lock().unwrap_or_else(|e| e.into_inner());
    s.upscalings += 1;
    match warped {
        Ok(last) => {
            s.warps += 1;
            s.last = Some(last);
        }
        Err(why) => {
            s.skipped += 1;
            if s.last_skip != why {
                tracing::warn!(why, "vr.late_split: an upscaling was left as it is");
            }
            s.last_skip = why;
        }
    }
    let now = Instant::now();
    let since = *s.since.get_or_insert(now);
    let secs = now.duration_since(since).as_secs_f64();
    if secs < 1.0 {
        return;
    }
    let mode = pengvin_loader::settings::settings().late_split;
    match s.last {
        Some((push, w, p, flags)) => tracing::info!(
            ?mode,
            upscalings_per_s = s.upscalings as f64 / secs,
            warps = s.warps,
            skipped = s.skipped,
            last_skip = s.last_skip,
            out = ?push.out_size,
            depth = ?push.depth_size,
            k = push.k,
            a = push.a,
            max_px = push.max_px,
            sigma = push.sigma,
            near = p.near,
            far = p.far,
            fov_y_deg = p.fov_y.to_degrees(),
            metres = p.metres,
            flags,
            focal_px = w.focal_px,
            flat_beyond = w.depth_for_shift(0.5),
            one_px_at = w.depth_for_shift(1.0),
            clamp_at = w.depth_for_shift(w.max_px as f32),
            "vr.late_split: per second"
        ),
        None => tracing::info!(
            ?mode,
            upscalings = s.upscalings,
            warps = s.warps,
            skipped = s.skipped,
            last_skip = s.last_skip,
            "vr.late_split: per second, nothing warped"
        ),
    }
    s.upscalings = 0;
    s.warps = 0;
    s.skipped = 0;
    s.since = Some(now);
}

/// Lets the present draw the headset's pictures with this pass.
pub fn install_headset() {
    xr::install(record_headset, record_plate, super::inset::finish);
}

/// Called by `external::upscale` after the output is written. Records nothing when off.
pub(super) fn record(args: &Upscale, out: &NativeImageHandle) {
    let cfg = pengvin_loader::settings::settings();
    // Never overwrite the centre mirror, even when the runtime is absent.
    if cfg.openxr {
        if cfg.late_split == LateSplit::Sbs {
            install_headset();
        }
        return;
    }
    if cfg.late_split == LateSplit::Off {
        return;
    }
    let frame = FRAME.fetch_add(1, Ordering::Relaxed);
    tally(try_record(cfg, args, out, frame));
}

fn try_record(
    cfg: &pengvin_loader::settings::Settings,
    args: &Upscale,
    out: &NativeImageHandle,
    frame: u64,
) -> Result<(Push, maths::Warp, Projection, u32), &'static str> {
    let (p, flags) = PROJECTION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or("no projection from the upscaler call")?;
    let [_, _, depth] = args.inputs.as_ref().ok_or("no image of the depth")?;
    let (depth, colour) = (Arc::clone(depth), Arc::clone(args.destination.as_ref().ok_or("no image of the output")?));
    if depth.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
        return Err("the depth cannot be sampled");
    }
    if colour.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
        return Err("the output cannot be sampled");
    }
    let (push, w) = plan(
        cfg.late_split,
        cfg.late_split_holes,
        cfg.late_split_fill,
        cfg.late_split_ipd_mm,
        cfg.late_split_max_px,
        &p,
        [out.width, out.height],
        [depth.desc.width, depth.desc.height],
        frame,
    )?;
    let eye = own_image(out.width, out.height, DXGI_R16G16B16A16_FLOAT, "the late-split eye")
        .ok_or("no image of our own for the eye")?;
    let depth_view = depth.depth_view.unwrap_or(depth.default_view);
    let eye_view = eye.typed_storage_view().map_err(|_| "no storage view of the eye")?;
    dispatch(args.cmd, colour.default_view, depth_view, eye_view, [None; 2], &push, &[])?;
    if out.format == VK_E5B9G9R9_UFLOAT {
        let packed = own_image(out.width, out.height, DXGI_R32_UINT, "the packed RGB9E5 output")
            .ok_or("no image for packing RGB9E5")?;
        super::e5b9::record(args.cmd, &eye, &packed, out).map_err(|e| {
            tracing::warn!(%e, "vr.late_split: packing the eye failed");
            "packing the eye as RGB9E5 failed"
        })?;
    } else {
        blit(args.cmd, &handle(&eye), out);
    }
    sync::memory_barrier(args.cmd);
    sync::hold(args.cmd, (depth, colour, eye));
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        tracing::info!(mode = ?cfg.late_split, out_format = out.format, out = ?push.out_size,
            depth = ?push.depth_size, "vr.late_split: the first eye recorded after the upscaler");
    }
    Ok((push, w, p, flags))
}

/// The scene plane is already display encoded. Decode to linear light before
/// the blit into sRGB. Use only this present's copied depth and projection.
fn record_headset(warp: xr::Warp<'_>) -> Result<(), &'static str> {
    let image = warp.scene.image;
    let [width, height] = [image.desc.width as i32, image.desc.height as i32];
    let [x, y, end_x, end_y] = warp.scene.source.unwrap_or([0, 0, width, height]);
    if x < 0 || y < 0 || end_x > width || end_y > height || x >= end_x || y >= end_y {
        return Err("unsupported XR scene rectangle");
    }
    if image.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0 {
        return Err("XR scene cannot be sampled");
    }
    let source = [(end_x - x) as u32, (end_y - y) as u32];
    let screen = warp.target.tangents == [0.0; 4];
    let mut push = match &warp.eye {
        Some(eye) if screen => screen_push(eye, source, warp.target.size),
        Some(eye) => eye_push(eye, source, &warp.target)?,
        None => flat_push(source, warp.target.size),
    };
    push.origin = pair([x as u32, y as u32]);
    push.transfer = match warp.scene.space {
        crate::vk::compose::Space::Pq => 2,
        crate::vk::compose::Space::Srgb if image.format_info.is_srgb => 3,
        crate::vk::compose::Space::Srgb => 1,
    };
    push.white = crate::vk::hdr_settings::settings().ui_white;
    let depth = warp.eye.map_or(image.default_view, |eye| eye.depth);
    let mut plate = warp.eye.and_then(|eye| eye.plate);
    if plate.is_some() {
        push.mark |= KNOWN;
    }
    // A flat screen has no background plate or inset. Reuse those bindings
    // for the title's own interface, in its original rectangle, after any disparity.
    if let Some(ui) = warp.ui {
        let [l, t, r, b] = ui.placement.unwrap_or([0.0, 0.0, 1.0, 1.0]);
        if r > l && b > t && ui.image.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT != 0 {
            push.mark |= PANEL_UI;
            if ui.image.format_info.is_srgb {
                push.mark |= UI_SRGB_VIEW;
            }
            plate = Some(ui.image.default_view);
            push.box_at = [l, t];
            push.box_scale = [1.0 / (r - l), 1.0 / (b - t)];
        }
    }
    if !screen && warp.eye.is_some() && pengvin_loader::settings::settings().view_deg > 0.0 {
        push.mark |= EDGE;
    }
    if let Some(eye) = warp.eye.as_ref().filter(|_| !screen) {
        let cfg = pengvin_loader::settings::settings();
        if cfg.edge_fill && xr::newer() {
            push.mark |= EDGE_FILL | dark_sides(warp.target.tangents, source, cfg.view_deg.min(eye.values.fov.to_degrees()));
        }
    }
    if warp.target.lens {
        push.mark |= LENS;
    }
    let bands = warp.eye.as_ref().filter(|_| !screen).map_or_else(Vec::new, |eye| shown(eye, &warp.target));
    let finer = warp.eye.and_then(|eye| eye.finer).map(|finer| finer.view);
    let sharp = (!screen && !warp.target.lens && pengvin_loader::settings::settings().eye_outer && xr::outer_half())
        .then(|| warp.eye.as_ref()?.finer.as_ref().and_then(|_| sharp_part(&push)))
        .flatten();
    if let Some(sharp) = sharp {
        // Far from the gaze the picture has no such detail, and a streamed headset is sent less than half of it.
        let whole = [[0, 0, u32::from(push.out_size[0]).div_ceil(GROUP), u32::from(push.out_size[1]).div_ceil(GROUP)]];
        let (fine, coarse) = by_rate(if bands.is_empty() { &whole } else { &bands }, sharp);
        // To the dispatch, no bands are the whole eye.
        if !fine.is_empty() {
            dispatch(warp.cmd, image.default_view, depth, warp.output, [plate, finer], &push, &fine)?;
        }
        let rest = Push { mark: push.mark | COARSE, ..push };
        if !coarse.is_empty() {
            dispatch(warp.cmd, image.default_view, depth, warp.output, [plate, finer], &rest, &coarse)?;
        }
        static ONCE: OnceLock<()> = OnceLock::new();
        if ONCE.set(()).is_ok() {
            tracing::info!(?sharp, fine = fine.iter().map(|b| b[2] * b[3]).sum::<u32>(), coarse = coarse.iter().map(|b| b[2] * b[3]).sum::<u32>(),
                all = whole[0][2] * whole[0][3], "vr.eye_outer: the first eye at two rates, groups");
        }
    } else {
        dispatch(warp.cmd, image.default_view, depth, warp.output, [plate, finer], &push, &bands)?;
    }
    static FIRST: [OnceLock<()>; 3] = [const { OnceLock::new() }; 3];
    match warp.eye {
        Some(eye) if screen => {
            static FIRST_SCREEN: OnceLock<()> = OnceLock::new();
            if FIRST_SCREEN.set(()).is_ok() {
                tracing::info!(?source, depth = ?push.depth_size, out = ?push.out_size,
                    k = push.k, max_px = push.max_px, fov = eye.values.fov.to_degrees(), "vr.theatre: stereo screen");
            }
        }
        Some(eye) => {
            if FIRST[usize::from(eye.sign > 0.0)].set(()).is_ok() {
                tracing::info!(sigma = eye.sign, ?source, depth = ?push.depth_size, out = ?push.out_size,
                    to_source = ?push.to_source, transfer = push.transfer, ipd_mm = warp.target.ipd_mm, fov_y_deg = eye.values.fov.to_degrees(),
                    near = eye.values.near, far = eye.values.far, k = push.k, jitter = ?push.jitter, "vr.openxr: first eye warp");
            }
        }
        None => {
            if FIRST[2].set(()).is_ok() {
                tracing::info!(?source, out = ?push.out_size, transfer = push.transfer, "vr.openxr: first flat picture");
            }
        }
    }
    Ok(())
}

/// The groups (first column, first row, columns, rows; all even) of the eye's picture round the finer box, which is where
/// the wearer looks; `None` when the box is not all before the eye.
fn sharp_part(push: &Push) -> Option<[u32; 4]> {
    /// Of the box's width more on every side: the next box may have moved.
    const MORE: f32 = 0.06;
    let back = inverse(push.to_source.map(|[a, b, c, _]| [a, b, c]))?;
    let size: [f32; 2] = std::array::from_fn(|i| f32::from(push.box_size[i]) / push.box_scale[i]);
    let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
    for corner in 0..4 {
        let at: [f32; 2] = std::array::from_fn(|i| push.box_at[i] + size[i] * if corner >> i & 1 == 1 { 1.0 + MORE } else { -MORE });
        let [x, y, z] = back.map(|row| row[0] * at[0] + row[1] * at[1] + row[2]);
        // The homography's scale is free, its sign is not: one a ray ahead gives.
        if !(z.is_finite() && z > 1e-9) {
            return None;
        }
        for (i, n) in [x / z, y / z].into_iter().enumerate() {
            (low[i], high[i]) = (low[i].min(n), high[i].max(n));
        }
    }
    let first: [u32; 2] = std::array::from_fn(|i| low[i].clamp(0.0, f32::from(push.out_size[i])) as u32 / (2 * GROUP) * 2);
    let last: [u32; 2] = std::array::from_fn(|i| (high[i].clamp(0.0, f32::from(push.out_size[i])) as u32).div_ceil(2 * GROUP) * 2);
    (last[0] > first[0] && last[1] > first[1]).then(|| [first[0], first[1], last[0] - first[0], last[1] - first[1]])
}

fn inverse(m: [[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let m = m.map(|row| row.map(f64::from));
    let minor = |r: usize, c: usize| {
        let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let whole = (0..3).map(|c| m[0][c] * minor(0, c)).sum::<f64>();
    (whole.is_finite() && whole != 0.0).then(|| std::array::from_fn(|r| std::array::from_fn(|c| (minor(c, r) / whole) as f32)))
}

/// `bands` parted into the groups within `sharp` and, in groups twice as large, the rest. A band is widened to even
/// groups, so no pixel is made at both rates.
fn by_rate(bands: &[[u32; 4]], [x, y, wide, high]: [u32; 4]) -> (Vec<[u32; 4]>, Vec<[u32; 4]>) {
    let (mut fine, mut coarse) = (Vec::new(), Vec::new());
    for &[bx, by, bw, bh] in bands {
        let (left, top, right, bottom) = (bx & !1, by & !1, (bx + bw).next_multiple_of(2), (by + bh).next_multiple_of(2));
        let (in_top, in_bottom) = (y.clamp(top, bottom), (y + high).clamp(top, bottom));
        let (in_left, in_right) = (x.clamp(left, right), (x + wide).clamp(left, right));
        let mut add = |to: &mut Vec<[u32; 4]>, [l, t, r, b]: [u32; 4], per: u32| {
            if r > l && b > t {
                to.push([l / per, t / per, (r - l) / per, (b - t) / per]);
            }
        };
        if in_top >= in_bottom || in_left >= in_right {
            add(&mut coarse, [left, top, right, bottom], 2);
            continue;
        }
        add(&mut fine, [in_left, in_top, in_right, in_bottom], 1);
        add(&mut coarse, [left, top, right, in_top], 2);
        add(&mut coarse, [left, in_bottom, right, bottom], 2);
        add(&mut coarse, [left, in_top, in_left, in_bottom], 2);
        add(&mut coarse, [in_right, in_top, right, in_bottom], 2);
    }
    (fine, coarse)
}

/// The sides at which a view `view_deg` high and of `source`'s shape cuts the eye, which go dark softly.
fn dark_sides([left, right, ..]: [f32; 4], source: [u32; 2], view_deg: f32) -> u32 {
    let side = 0.98 * (view_deg.to_radians() * 0.5).tan() * source[0] as f32 / source[1].max(1) as f32;
    if left <= -side { DARK_LEFT } else { 0 } | if right >= side { DARK_RIGHT } else { 0 }
}

/// The background plate of a frame, from the one before.
fn record_plate(plate: xr::Plate<'_>) -> Result<(), &'static str> {
    let image = plate.scene.image;
    let [x, y, end_x, end_y] = plate.scene.source.unwrap_or([0, 0, image.desc.width as i32, image.desc.height as i32]);
    let source = [(end_x - x).max(0) as u32, (end_y - y).max(0) as u32];
    let push = PlatePush { origin: [x, y], ..plate_push(&plate.now, plate.before.as_ref().map(|(seen, _)| seen), source)? };
    let before = plate.before.map_or(image.default_view, |(_, view)| view);
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        tracing::info!(?push, "vr.openxr: the first background plate");
    }
    run(plate.cmd, plates()?, [image.default_view, plate.depth, plate.output, before, before], &push, &[[0, 0, push.size[0].div_ceil(GROUP), push.size[1].div_ceil(GROUP)]], |_, _| ())
}

fn plate_push(now: &xr::Seen, before: Option<&xr::Seen>, source: [u32; 2]) -> Result<PlatePush, &'static str> {
    // One over metres for a unit of stored depth, and texels a unit of tangent.
    let terms = |seen: &xr::Seen| {
        let v = &seen.values;
        let p = projection_from(v.near, v.far, v.fov, v.metres, v.upscaler_flags);
        let (a, b) = maths::depth_terms(&p);
        let metres = if p.metres.is_finite() && p.metres > 0.0 { p.metres } else { 1.0 };
        let focal = 0.5 * v.render[1] as f32 / (0.5 * p.fov_y).tan();
        (b > 0.0 && focal.is_finite() && focal > 0.0).then_some((a, 1.0 / (b * metres), focal)).ok_or("a depth the plate does not know")
    };
    let (a, inverse, focal) = terms(now)?;
    let view = |seen: &xr::Seen| View { rows: seen.camera.0, position: seen.camera.1 };
    let was = before
        .filter(|before| before.values.render == now.values.render)
        .and_then(|before| Some((step(&view(now), &view(before))?, terms(before).ok()?)));
    let (to_before, (_, inverse_before, focal_before)) = was.unwrap_or(([[0.0; 4]; 3], (0.0, 0.0, 0.0)));
    // Half the usual eye distance: what counts is only which steps open a hole, not by how much.
    let shift = inverse * focal * maths::DEFAULT_IPD_MM / 2000.0;
    Ok(PlatePush {
        to_before,
        size: now.values.render,
        focal: [focal, focal_before],
        jitter: usable_jitter(now.values.jitter),
        a,
        inverse,
        inverse_before,
        shift,
        known: u32::from(was.is_some()),
        unused: 0,
        source_size: source,
        origin: [0; 2],
    })
}

/// The groups the lens shows (`vr.lens_mask`), with some degrees more for the head turning after the warp; empty for all.
fn shown(eye: &xr::Eye, target: &xr::Target) -> Vec<[u32; 4]> {
    const MARGIN: f32 = 0.03;
    if !pengvin_loader::settings::settings().lens_mask {
        return Vec::new();
    }
    let [left, right, up, down] = target.tangents;
    let fov = Fov { left, right, up, down };
    let bands = xr::with_outlines(|outlines| {
        shown_bands(&outlines[usize::from(eye.sign > 0.0)], &fov, target.size, GROUP, 8, MARGIN * target.size[0] as f32)
    })
    .unwrap_or_default();
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        let all = target.size[0].div_ceil(GROUP) * target.size[1].div_ceil(GROUP);
        tracing::info!(bands = bands.len(), groups = bands.iter().map(|b| b[2] * b[3]).sum::<u32>(), all, "vr.openxr: what the warp makes of an eye");
    }
    bands
}

fn eye_push(eye: &xr::Eye, source: [u32; 2], target: &xr::Target) -> Result<Push, &'static str> {
    let cfg = pengvin_loader::settings::settings();
    let v = eye.values;
    let ipd_mm = if cfg.late_split_ipd_mm > 0.0 { cfg.late_split_ipd_mm } else { target.ipd_mm };
    let ipd_mm = vixr_core::comfort::scale::scale_ipd(ipd_mm, cfg.world_scale);
    let p = projection_from(v.near, v.far, v.fov, v.metres, v.upscaler_flags);
    let (sigma, ipd_mm, max_px) = from_beside(eye.sign, ipd_mm, eye.aside_m, cfg.late_split_max_px);
    let (mut push, w) = plan(LateSplit::Eye2, cfg.late_split_holes, cfg.late_split_fill, ipd_mm, max_px, &p, source, v.render, 0)?;
    push.sigma = sigma;
    push.out_size = pair(target.size);
    push.to_source = maths::eye_homography(source, w.focal_px, target.tangents, target.size, target.turn)
        .ok_or("invalid XR eye field of view")?;
    push.jitter = usable_jitter(v.jitter);
    if let Some(finer) = &eye.finer {
        push.box_at = finer.at;
        push.box_scale = finer.scale;
        push.box_size = pair(finer.size);
        // The soft edge, told in degrees at the middle of the view; never more than a third of the box.
        let least = finer.size[0].min(finer.size[1]) as f32 / finer.scale[0];
        push.box_edge = (cfg.inset_blend_deg.max(0.0).to_radians().tan() * w.focal_px).clamp(1.0, least / 3.0);
    }
    Ok(push)
}

/// The warp to an eye from a camera `aside_m` metres right of the middle between them: which way, for which eye
/// distance (twice the way from the camera to the eye) and the greatest shift, so that the depth goes flat as near as from
/// the middle.
fn from_beside(sign: f32, ipd_mm: f32, aside_m: f32, max_px: u32) -> (f32, f32, u32) {
    let max_px = if max_px == 0 { 96 } else { max_px };
    if aside_m == 0.0 || !(ipd_mm > 0.0) {
        return (sign, ipd_mm, max_px);
    }
    let way = sign * ipd_mm - 2000.0 * aside_m;
    // Not nothing, which is no eye distance: a hundredth of a millimetre moves no pixel.
    let far = way.abs().max(0.01);
    let most = (max_px as f32 * far / ipd_mm).ceil().clamp(1.0, maths::MAX_SEARCH_PX as f32);
    (if way < 0.0 { -1.0 } else { 1.0 }, far, most as u32)
}

/// The camera's sub-pixel move, in rendered pixels, which are the depth's texels: a texel's centre samples the scene at
/// centre - jitter (as in `external::dlss`). Anything beyond a pixel is no jitter.
fn usable_jitter(jitter: [f32; 2]) -> [f32; 2] {
    if jitter.iter().all(|j| j.abs() <= 1.0) { jitter } else { [0.0; 2] }
}

/// Preserve framing on the virtual screen. The far plane is on the
/// screen and nearer surfaces come forward by at most 12 px per eye.
/// Invalid projection metadata leaves the complete mono picture intact.
fn screen_push(eye: &xr::Eye, source: [u32; 2], out: [u32; 2]) -> Push {
    let mut push = flat_push(source, out);
    let v = eye.values;
    let p = projection_from(v.near, v.far, v.fov, v.metres, v.upscaler_flags);
    // Small effective baseline for the title's long camera lenses.
    if let Ok(w) = maths::warp(&p, source[1], 12.0, 12)
        && !v.render.contains(&0) && w.k.is_finite() && w.a.is_finite()
    {
        push.depth_size = pair(v.render);
        push.sigma = eye.sign;
        push.k = w.k;
        push.a = w.a;
        push.max_px = w.max_px;
        push.jitter = usable_jitter(v.jitter);
        push.mark |= MIRROR;
    }
    push
}

/// The whole picture over the whole target: nothing moves, so what is bound as depth has no effect.
fn flat_push(source: [u32; 2], out: [u32; 2]) -> Push {
    let scale = |i: usize| source[i] as f32 / out[i].max(1) as f32;
    Push {
        out_size: pair(out),
        depth_size: pair(source),
        k: 0.0,
        a: 0.0,
        max_px: 0,
        sigma: 1.0,
        mark: 0,
        source_size: pair(source),
        origin: [0; 2],
        transfer: 0,
        white: 0.0,
        to_source: [[scale(0), 0.0, 0.0, 0.0], [0.0, scale(1), 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        jitter: [0.0; 2],
        first: [0; 2],
        box_at: [0.0; 2],
        box_scale: [1.0; 2],
        box_size: [0; 2],
        box_edge: 0.0,
    }
}

pub(super) struct Pipeline {
    layout: VkPipelineLayout,
    pipeline: VkPipeline,
    sampler: VkSampler,
}

fn pipeline() -> Result<&'static Pipeline, &'static str> {
    static MADE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    made(MADE.get_or_init(|| build(SPV, "VI-XR late split: an eye warped from the centre view")))
}

fn plates() -> Result<&'static Pipeline, &'static str> {
    static MADE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    made(MADE.get_or_init(|| build(PLATE_SPV, "VI-XR late split: the background behind near things")))
}

pub(super) fn made(pipeline: &'static Result<Pipeline, String>) -> Result<&'static Pipeline, &'static str> {
    pipeline.as_ref().map_err(|e| {
        static SAID: OnceLock<()> = OnceLock::new();
        if SAID.set(()).is_ok() {
            tracing::warn!(%e, "vr.late_split: no pipeline");
        }
        "no pipeline"
    })
}

pub(super) fn build(spv: &[u8], what: &'static str) -> Result<Pipeline, String> {
    let vk = backend::get().ok_or("no Vulkan backend")?;
    let ctx = vk.ctx;
    if !ctx.extensions.push_descriptor || ctx.dev.cmd_push_descriptor_set_khr.is_none() {
        return Err("VK_KHR_push_descriptor is missing".into());
    }
    let binding = |n: u32, kind| VkDescriptorSetLayoutBinding {
        binding: n,
        descriptorType: kind,
        descriptorCount: 1,
        stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
        pImmutableSamplers: std::ptr::null(),
    };
    let bindings = [
        binding(0, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE),
        binding(1, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE),
        binding(2, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE),
        binding(3, VK_DESCRIPTOR_TYPE_SAMPLER),
        binding(4, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE),
        binding(5, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE),
    ];
    let dsl_info = VkDescriptorSetLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        pNext: std::ptr::null(),
        flags: VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT,
        bindingCount: bindings.len() as u32,
        pBindings: bindings.as_ptr(),
    };
    let mut set_layout = VK_NULL_HANDLE;
    // SAFETY: the device is live; the structs live for the call.
    if unsafe { (ctx.dev.create_descriptor_set_layout)(ctx.device, &dsl_info, std::ptr::null(), &mut set_layout) }
        != VK_SUCCESS
    {
        return Err("vkCreateDescriptorSetLayout failed".into());
    }
    let range = VkPushConstantRange {
        stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
        offset: 0,
        size: size_of::<Push>() as u32,
    };
    let pl_info = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        pNext: std::ptr::null(),
        flags: 0,
        setLayoutCount: 1,
        pSetLayouts: &set_layout,
        pushConstantRangeCount: 1,
        pPushConstantRanges: &range,
    };
    let mut layout = VK_NULL_HANDLE;
    // SAFETY: as above; the set layout is no longer needed once the pipeline layout holds it.
    let made = unsafe { (ctx.dev.create_pipeline_layout)(ctx.device, &pl_info, std::ptr::null(), &mut layout) };
    // SAFETY: made above and used by nothing else.
    unsafe { (ctx.dev.destroy_descriptor_set_layout)(ctx.device, set_layout, std::ptr::null()) };
    if made != VK_SUCCESS {
        return Err("vkCreatePipelineLayout failed".into());
    }
    let code: Vec<u32> = spv.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
    let sm_info = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        pNext: std::ptr::null(),
        flags: 0,
        codeSize: code.len() * 4,
        pCode: code.as_ptr(),
    };
    let mut module = VK_NULL_HANDLE;
    // SAFETY: the code lives for the call.
    if unsafe { (ctx.dev.create_shader_module)(ctx.device, &sm_info, std::ptr::null(), &mut module) } != VK_SUCCESS {
        // SAFETY: made above and used by nothing else.
        unsafe { (ctx.dev.destroy_pipeline_layout)(ctx.device, layout, std::ptr::null()) };
        return Err("vkCreateShaderModule failed".into());
    }
    let cp_info = VkComputePipelineCreateInfo {
        sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        pNext: std::ptr::null(),
        flags: 0,
        stage: VkPipelineShaderStageCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            pNext: std::ptr::null(),
            flags: 0,
            stage: VK_SHADER_STAGE_COMPUTE_BIT,
            module,
            pName: c"main".as_ptr(),
            pSpecializationInfo: std::ptr::null(),
        },
        layout,
        basePipelineHandle: VK_NULL_HANDLE,
        basePipelineIndex: -1,
    };
    let mut pipeline = VK_NULL_HANDLE;
    // SAFETY: as above.
    let made = unsafe {
        (ctx.dev.create_compute_pipelines)(ctx.device, ctx.pipeline_cache(), 1, &cp_info, std::ptr::null(), &mut pipeline)
    };
    // SAFETY: the pipeline, if made, no longer needs the module.
    unsafe { (ctx.dev.destroy_shader_module)(ctx.device, module, std::ptr::null()) };
    if made != VK_SUCCESS {
        // SAFETY: made above and used by nothing else.
        unsafe { (ctx.dev.destroy_pipeline_layout)(ctx.device, layout, std::ptr::null()) };
        return Err("vkCreateComputePipelines failed".into());
    }
    // Only gathers read through it.
    let sampler_info = VkSamplerCreateInfo {
        sType: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
        addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        // SAFETY: plain data; zero is nearest filtering, no comparison and no level of detail.
        ..unsafe { std::mem::zeroed() }
    };
    let mut sampler = VK_NULL_HANDLE;
    // SAFETY: as above.
    if unsafe { (ctx.dev.create_sampler)(ctx.device, &sampler_info, std::ptr::null(), &mut sampler) } != VK_SUCCESS {
        return Err("vkCreateSampler failed".into());
    }
    crate::vk::probe::ours(what, false, pipeline, true);
    Ok(Pipeline { layout, pipeline, sampler })
}

fn dispatch(
    cmd: VkCommandBuffer,
    colour: VkImageView,
    depth: VkImageView,
    eye_view: VkImageView,
    [plate, finer]: [Option<VkImageView>; 2],
    push: &Push,
    bands: &[[u32; 4]],
) -> Result<(), &'static str> {
    let whole = [[0, 0, u32::from(push.out_size[0]).div_ceil(GROUP), u32::from(push.out_size[1]).div_ceil(GROUP)]];
    // Without a plate or a finer box nothing reads what is bound for it.
    let views = [colour, depth, eye_view, plate.unwrap_or(colour), finer.unwrap_or(colour)];
    run(cmd, pipeline()?, views, push, if bands.is_empty() { &whole } else { bands }, |push, first| push.first = pair(first))
}

/// Runs a pass over `bands` of groups (x, y, wide, high) with these images: colour, depth, what it writes, and two that
/// only it knows. `at` puts a band's first group into the constants.
pub(super) fn run<P: Copy>(
    cmd: VkCommandBuffer,
    p: &Pipeline,
    [colour, depth, output, more, last]: [VkImageView; 5],
    push: &P,
    bands: &[[u32; 4]],
    at: impl Fn(&mut P, [u32; 2]),
) -> Result<(), &'static str> {
    const { assert!(size_of::<P>() <= size_of::<Push>()) };
    let vk = backend::get().ok_or("no Vulkan backend")?;
    let ctx = vk.ctx;
    let push_set = ctx.dev.cmd_push_descriptor_set_khr.ok_or("vkCmdPushDescriptorSetKHR is missing")?;
    let info = |view| VkDescriptorImageInfo { sampler: VK_NULL_HANDLE, imageView: view, imageLayout: VK_IMAGE_LAYOUT_GENERAL };
    let sampler = VkDescriptorImageInfo { sampler: p.sampler, ..info(VK_NULL_HANDLE) };
    let images = [info(colour), info(depth), info(output), sampler, info(more), info(last)];
    let kinds = [
        VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
        VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
        VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
        VK_DESCRIPTOR_TYPE_SAMPLER,
        VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
        VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
    ];
    let writes: [VkWriteDescriptorSet; 6] = std::array::from_fn(|n| VkWriteDescriptorSet {
        sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
        pNext: std::ptr::null(),
        dstSet: VK_NULL_HANDLE,
        dstBinding: n as u32,
        dstArrayElement: 0,
        descriptorCount: 1,
        descriptorType: kinds[n],
        pImageInfo: &images[n],
        pBufferInfo: std::ptr::null(),
        pTexelBufferView: std::ptr::null(),
    });
    sync::memory_barrier(cmd);
    // SAFETY: `cmd` is the title's list or the present's, recording outside a render pass (as for the upscaler); the
    // images are held until it has run; the structs live for the calls.
    unsafe {
        (ctx.dev.cmd_bind_pipeline)(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, p.pipeline);
        push_set(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, p.layout, 0, writes.len() as u32, writes.as_ptr());
        for &[x, y, wide, high] in bands {
            let mut push = *push;
            at(&mut push, [x, y]);
            (ctx.dev.cmd_push_constants)(
                cmd,
                p.layout,
                VK_SHADER_STAGE_COMPUTE_BIT,
                0,
                size_of::<P>() as u32,
                (&raw const push).cast(),
            );
            (ctx.dev.cmd_dispatch)(cmd, wide, high, 1);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Projection {
        projection_from(0.1, 10000.0, 60f32.to_radians(), 1.0, FFX_DEPTH_INVERTED | FFX_DEPTH_INFINITE)
    }

    #[test]
    fn each_group_is_made_once_at_one_rate() {
        let bands = [[3, 0, 20, 8], [0, 8, 41, 8], [1, 16, 39, 5]];
        let sharp = [10, 4, 12, 14];
        let (fine, coarse) = by_rate(&bands, sharp);
        let mut made = [[0u8; 48]; 24];
        for (list, per) in [(&fine, 1), (&coarse, 2)] {
            for &[x, y, w, h] in list {
                for (r, row) in made.iter_mut().enumerate() {
                    for (c, n) in row.iter_mut().enumerate() {
                        let (c, r) = (c as u32, r as u32);
                        if (x * per..(x + w) * per).contains(&c) && (y * per..(y + h) * per).contains(&r) {
                            *n += 1;
                            assert_eq!(per == 1, (10..22).contains(&c) && (4..18).contains(&r), "{c} {r}");
                        }
                    }
                }
            }
        }
        for &[x, y, w, h] in &bands {
            assert!((y..y + h).all(|r| (x..x + w).all(|c| made[r as usize][c as usize] == 1)));
        }
        assert!(made.as_flattened().iter().all(|&n| n <= 1));
        // A dispatch of no groups at all is none: the whole eye may be outside.
        assert!(by_rate(&bands, [46, 22, 2, 2]).0.is_empty());
    }

    #[test]
    fn the_sharp_part_holds_the_box_in_the_eye() {
        let (source, tangents, out) = ([3072, 2048], [-1.5, 1.205, 0.833, -1.2], [4268, 3180]);
        let mut push = flat_push(source, out);
        push.to_source = maths::eye_homography(source, 1024.0, tangents, out, [0.05, -0.08, 0.0, 0.9955]).unwrap();
        (push.box_at, push.box_scale, push.box_size) = ([1100.0, 600.0], [2.0; 2], [1900, 1900]);
        let [x, y, w, h] = sharp_part(&push).unwrap();
        assert!([x, y, w, h].iter().all(|n| n % 2 == 0));
        let m = push.to_source;
        let mut inside = 0;
        for row in (0..out[1]).step_by(40) {
            for col in (0..out[0]).step_by(40) {
                let [u, v, z] = [0, 1, 2].map(|r| m[r][0] * col as f32 + m[r][1] * row as f32 + m[r][2]);
                if z > 0.0 && (1100.0..2050.0).contains(&(u / z)) && (600.0..1550.0).contains(&(v / z)) {
                    inside += 1;
                    assert!((x * 8..(x + w) * 8).contains(&col) && (y * 8..(y + h) * 8).contains(&row), "{col} {row}");
                }
            }
        }
        assert!(inside > 200, "{inside}");
    }

    #[test]
    fn only_a_side_the_view_cuts_goes_dark() {
        // The left eye of a Steam Frame cut to a view of 90 degrees and 3:2: its nose side ends with the lens.
        assert_eq!(dark_sides([-1.5, 1.205, 0.833, -1.2], [3072, 2048], 90.0), DARK_LEFT);
        assert_eq!(dark_sides([-1.2, 1.5, 0.833, -1.2], [3072, 2048], 90.0), DARK_RIGHT);
        assert_eq!(dark_sides([-1.2, 1.2, 1.0, -1.0], [3072, 2048], 90.0), 0);
    }

    #[test]
    fn screen_keeps_framing_and_only_splits_valid_depth() {
        let values = xr::Prepare {
            render: [2048, 1360], jitter: [0.2, -0.3], motion_scale: [0.0; 2], near: 10000.0, far: 0.15,
            fov: 28f32.to_radians(), upscaler_flags: FFX_DEPTH_INVERTED | FFX_DEPTH_INFINITE,
            camera: None, frame_ms: 0.0, metres: 1.0, reset: false,
        };
        let size = [3072, 2048];
        let flat = flat_push(size, size);
        for sign in [-1.0, 1.0] {
            let mut eye = xr::Eye { depth: Default::default(), values, sign, aside_m: 0.0, plate: None, finer: None };
            let push = screen_push(&eye, size, size);
            assert_eq!(push.to_source, flat.to_source);
            assert_eq!((push.sigma, push.max_px, push.mark, push.box_size), (sign, 12, MIRROR, [0; 2]));
            assert_eq!(push.depth_size, [2048, 1360]);
            eye.values.fov = f32::NAN;
            assert_eq!(screen_push(&eye, size, size), flat);
            eye.values = xr::Prepare { render: [0; 2], ..values };
            assert_eq!(screen_push(&eye, size, size), flat);
        }
    }

    #[test]
    fn a_plate_follows_the_camera_and_starts_anew_without_one() {
        let values = xr::Prepare {
            render: [1920, 1280], jitter: [0.2, -0.3], motion_scale: [0.0; 2], near: 10000.0, far: 0.15,
            fov: 90f32.to_radians(), upscaler_flags: FFX_DEPTH_INVERTED | FFX_DEPTH_INFINITE, camera: None, frame_ms: 0.0, metres: 1.0, reset: false,
        };
        let rows = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let now = xr::Seen { values, camera: (rows, [10.0, 0.0, 0.0]) };
        let first = plate_push(&now, None, [3840, 2560]).unwrap();
        assert_eq!((first.known, first.size, first.a), (0, [1920, 1280], 0.0));
        // At one metre the stored depth is the near plane: a texel moves by half the eye distance times the focal length.
        assert!((0.15 * first.inverse - 1.0).abs() < 1e-5 && (first.focal[0] - 640.0).abs() < 0.01);
        assert!((0.15 * first.shift - 640.0 * 0.0315).abs() < 0.01);
        let before = xr::Seen { camera: (rows, [9.0, 0.0, 0.0]), ..now };
        let next = plate_push(&now, Some(&before), [3840, 2560]).unwrap();
        // A metre ahead: what is here now was a metre farther.
        assert_eq!((next.known, next.to_before[2]), (1, [0.0, 0.0, 1.0, 1.0]));
        let resized = xr::Seen { values: xr::Prepare { render: [1280, 854], ..values }, ..before };
        assert_eq!(plate_push(&now, Some(&resized), [3840, 2560]).unwrap().known, 0);
        let forward = xr::Seen { values: xr::Prepare { upscaler_flags: 0, near: 0.15, far: 10000.0, ..values }, ..now };
        assert!(plate_push(&forward, None, [3840, 2560]).is_err());
    }

    #[test]
    fn a_camera_beside_the_head_is_as_far_from_each_eye_as_it_is() {
        for sign in [-1.0, 1.0] {
            assert_eq!(from_beside(sign, 63.0, 0.0, 0), (sign, 63.0, 96));
        }
        // On the right eye, a whole eye distance from the left one.
        let (_, near, most) = from_beside(1.0, 63.0, 0.0315, 96);
        assert!(near <= 0.011 && most == 1, "{near} {most}");
        let (sigma, far, most) = from_beside(-1.0, 63.0, 0.0315, 96);
        assert!(sigma == -1.0 && (far - 126.0).abs() < 0.01 && (192..=193).contains(&most), "{far} {most}");
        // Beyond the right eye that eye too is to the left; the search has an end.
        let (sigma, far, most) = from_beside(1.0, 63.0, 0.042, 96);
        assert!(sigma == -1.0 && (far - 21.0).abs() < 0.01 && (32..=33).contains(&most), "{far} {most}");
        assert_eq!(from_beside(-1.0, 63.0, 0.042, 200).2, 256);
    }

    #[test]
    fn off_plans_nothing() {
        assert_eq!(
            plan(LateSplit::Off, LateSplitHoles::Fill, LateSplitFill::Smear, 63.0, 96, &p(), [3840, 2160], [1920, 1080], 0).map(|_| ()),
            Err("off")
        );
    }

    #[test]
    fn modes_choose_eye_and_layout() {
        let go = |mode, frame| plan(mode, LateSplitHoles::Mark, LateSplitFill::Smear, 63.0, 96, &p(), [3840, 2160], [1920, 1080], frame).unwrap().0;
        let e = go(LateSplit::Eye2, 0);
        assert_eq!((e.sigma, e.mark), (1.0, MARK));
        let mirrored = plan(LateSplit::Eye2, LateSplitHoles::Fill, LateSplitFill::Mirror, 63.0, 96, &p(), [3840, 2160], [1920, 1080], 0);
        assert_eq!(mirrored.unwrap().0.mark, MIRROR);
        assert_eq!(go(LateSplit::Sbs, 0).mark, MARK | SBS);
        assert_eq!(go(LateSplit::Wiggle, 0).sigma, 1.0);
        assert_eq!(go(LateSplit::Wiggle, WIGGLE_PERIOD).sigma, -1.0);
    }

    #[test]
    fn flags_pick_the_depth_convention_and_match_pengvins_projection() {
        let q = p();
        assert!(q.inverted && q.infinite);
        let (a, b) = maths::depth_terms(&q);
        let m = crate::vk::dlssg::view_to_clip(q.fov_y, 16.0 / 9.0, q.near, q.far, true, true);
        assert_eq!((a, b), (m[2][2], m[3][2]));
        let fin = projection_from(0.1, 1000.0, 1.0, 1.0, 0);
        let (a, b) = maths::depth_terms(&fin);
        let m = crate::vk::dlssg::view_to_clip(1.0, 1.0, 0.1, 1000.0, false, false);
        assert!((a - m[2][2]).abs() < 1e-6 && (b - m[3][2]).abs() < 1e-6);
    }

    #[test]
    fn defaults_fill_in_for_zero_settings_and_bad_projection_is_refused() {
        let (push, _) = plan(LateSplit::Eye2, LateSplitHoles::Fill, LateSplitFill::Smear, 0.0, 0, &p(), [3840, 2160], [1920, 1080], 0).unwrap();
        assert_eq!(push.max_px, 96);
        let mut bad = p();
        bad.near = 0.0;
        assert!(plan(LateSplit::Eye2, LateSplitHoles::Fill, LateSplitFill::Smear, 63.0, 96, &bad, [3840, 2160], [1920, 1080], 0).is_err());
        assert_eq!(
            plan(LateSplit::Eye2, LateSplitHoles::Fill, LateSplitFill::Smear, 63.0, 96, &p(), [3840, 2160], [0, 1080], 0).map(|_| ()),
            Err("empty depth")
        );
    }

    #[test]
    fn push_layout_matches_the_shader() {
        // Vulkan promises 128 bytes of push constants.
        assert_eq!(size_of::<Push>(), 128);
        assert_eq!(std::mem::offset_of!(Push, first), 16);
        assert_eq!(std::mem::offset_of!(Push, k), 32);
        assert_eq!(std::mem::offset_of!(Push, to_source), 48);
        assert_eq!(std::mem::offset_of!(Push, jitter), 96);
        assert_eq!(std::mem::offset_of!(Push, box_size), 120);
    }

    #[test]
    fn only_a_sub_pixel_jitter_is_taken_out() {
        assert_eq!(usable_jitter([0.3, -0.5]), [0.3, -0.5]);
        assert_eq!(usable_jitter([f32::NAN, 0.0]), [0.0; 2]);
        assert_eq!(usable_jitter([0.0, 40.0]), [0.0; 2]);
    }

    #[test]
    fn a_flat_picture_fills_its_target_and_moves_nothing() {
        let p = flat_push([2560, 1440], [2048, 1152]);
        assert_eq!((p.k, p.max_px, p.depth_size, p.source_size), (0.0, 0, [2560, 1440], [2560, 1440]));
        let last = |row: usize, n: f32| p.to_source[row][row] * (n - 0.5);
        assert!(last(0, 2048.0) < 2560.0 && last(0, 2048.0) > 2558.0);
        assert!(last(1, 1152.0) < 1440.0 && last(1, 1152.0) > 1438.0);
        assert_eq!(p.to_source[2], [0.0, 0.0, 1.0, 0.0]);
    }

    /// E1-RESULT-3 item 4: `sbs` and `eye2` must warp with the same `k`/`focal_px` (logical,
    /// unsqueezed resolution). The SBS pack halves the *coordinate scale* (`x = p.x * 2`) but a
    /// block-match done in each half's own local coordinates (as `disparity.py` does) measures the
    /// same quantity eye2 does directly: the single-eye shift `S(z)`, not the doubled L-R
    /// separation. So both modes' disparities convert to depth with the *same* constant,
    /// `depth_for_shift(1.0)` (`one_px_at` in the log) — not `flat_beyond` (`depth_for_shift(0.5)`,
    /// 2x `one_px_at`) for sbs. Using `flat_beyond` for sbs, as E1-RESULT-2.md's writeup did, is
    /// exactly a 2x error (confirmed: 93.8/31 = 3.03 m vs eye2's 93.8/32 = 2.93 m for the same red
    /// box — agreement, once both use `one_px_at`).
    #[test]
    fn scale_is_mode_independent() {
        let (sbs, wsbs) = plan(LateSplit::Sbs, LateSplitHoles::Fill, LateSplitFill::Smear, 63.0, 96, &p(), [3840, 2160], [1920, 1080], 0).unwrap();
        let (eye2, weye2) = plan(LateSplit::Eye2, LateSplitHoles::Fill, LateSplitFill::Smear, 63.0, 96, &p(), [3840, 2160], [1920, 1080], 0).unwrap();
        assert_eq!(sbs.k, eye2.k);
        assert_eq!(sbs.a, eye2.a);
        assert_eq!(wsbs.depth_for_shift(1.0), weye2.depth_for_shift(1.0));
        // Same local-coordinate disparity -> same depth in both modes, with one_px_at.
        let one_px_at = wsbs.depth_for_shift(1.0);
        let z_sbs = one_px_at / 31.0;
        let z_eye2 = one_px_at / 32.0;
        assert!((z_sbs - z_eye2).abs() / z_eye2 < 0.1, "z_sbs={z_sbs} z_eye2={z_eye2}");
        // The error E1-RESULT-2.md made: dividing sbs by `flat_beyond` (2x `one_px_at`) instead.
        let flat_beyond = wsbs.depth_for_shift(0.5);
        assert_eq!(flat_beyond, 2.0 * one_px_at);
        let wrong_z_sbs = flat_beyond / 31.0;
        assert!((wrong_z_sbs - z_eye2).abs() / z_eye2 > 0.9, "the 2x mismatch should reproduce here");
    }

    #[test]
    fn inverted_depth_planes_arrive_swapped_and_are_ordered() {
        // What the title hands over, as logged on a run: near=10000, far=0.15, flags = HDR | inverted.
        let q = projection_from(10000.0, 0.15, 0.6, 0.0, 9);
        assert!(q.inverted && !q.infinite);
        assert_eq!((q.near, q.far), (0.15, 10000.0));
        let (a, b) = vixr_core::stereo::late_split::depth_terms(&q);
        // Depth 1 at the near plane, 0 at the far plane.
        assert!((a + b / 0.15 - 1.0).abs() < 1e-4);
        assert!((a + b / 10000.0).abs() < 1e-4);
        // An already ordered pair is left alone.
        let r = projection_from(0.15, 10000.0, 0.6, 1.0, 9);
        assert_eq!((r.near, r.far), (0.15, 10000.0));
    }
}
