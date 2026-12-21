//! vr-tdepth: CPU twin of the warp's temporally stable depth (`larp-gpu` `vr/eyes.rs` `TDEPTH`, keep in step).
//!
//! The title's depth is rendered with the upscaler's subpixel jitter while the upscaled colour is not, so thin near
//! features move by a texel in the depth from frame to frame and the warp's depth search finds or misses them
//! (work/vr-glimmer/REPORT.md). Per render texel, in disparity (1/z): last frame's resolved depth reprojected with the
//! title's motion vectors (bilinear), clamped to the new frame's 3x3 range (disocclusions and moved objects fall outside
//! it, so they leave no trail), then blended with the new sample.

/// How the history and the new sample combine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The frame's own depth (no history).
    Off,
    /// Exponential: `alpha` of the new sample.
    Ema,
    /// As [`Mode::Ema`], never farther than the new sample (a near surface hit in any frame wins at once).
    Near,
}

/// One frame's resolve. `z`: the frame's linear depth (metres, row-major `w` x `h`); `hist`: last frame's output, same
/// size, `None` after a reset; `mv`: per texel, render uv the content moved from (prev uv = uv + mv), `None` = still.
pub fn resolve(
    z: &[f32],
    hist: Option<&[f32]>,
    mv: Option<&[[f32; 2]]>,
    w: usize,
    h: usize,
    mode: Mode,
    alpha: f32,
) -> Vec<f32> {
    let q = |p: &[f32], x: isize, y: isize| {
        let x = x.clamp(0, w as isize - 1) as usize;
        let y = y.clamp(0, h as isize - 1) as usize;
        1.0 / p[y * w + x].max(1e-3)
    };
    let mut out = vec![0.0; w * h];
    for y in 0..h {
        for x in 0..w {
            let (xi, yi) = (x as isize, y as isize);
            let c = q(z, xi, yi);
            let (mut lo, mut hi) = (c, c);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let v = q(z, xi + dx, yi + dy);
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
            let mut o = c;
            if let (Some(hz), false) = (hist, mode == Mode::Off) {
                let m = mv.map_or([0.0, 0.0], |m| m[y * w + x]);
                let up = [
                    (x as f32 + 0.5) / w as f32 + m[0],
                    (y as f32 + 0.5) / h as f32 + m[1],
                ];
                if up.iter().all(|v| (0.0..=1.0).contains(v)) {
                    let t = [up[0] * w as f32 - 0.5, up[1] * h as f32 - 0.5];
                    let b = [t[0].floor(), t[1].floor()];
                    let f = [t[0] - b[0], t[1] - b[1]];
                    let (bx, by) = (b[0] as isize, b[1] as isize);
                    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
                    let hq = lerp(
                        lerp(q(hz, bx, by), q(hz, bx + 1, by), f[0]),
                        lerp(q(hz, bx, by + 1), q(hz, bx + 1, by + 1), f[0]),
                        f[1],
                    );
                    let e = lerp(hq.clamp(lo, hi), c, alpha);
                    o = if mode == Mode::Near { c.max(e) } else { e };
                }
            }
            out[y * w + x] = (1.0 / o.max(1e-6)).min(1e6);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 24;
    const H: usize = 8;
    const BG: f32 = 20.0;
    const NEAR: f32 = 2.0;

    /// A one-texel pole at `x` (sub-texel thin: rasterised at x or x+1 depending on the jitter).
    fn frame(pole: Option<usize>) -> Vec<f32> {
        let mut z = vec![BG; W * H];
        if let Some(px) = pole {
            for y in 0..H {
                z[y * W + px] = NEAR;
            }
        }
        z
    }

    fn disp(z: f32) -> f32 {
        1.0 / z
    }

    /// The jittered pole that hops between two texels (and is missed every third frame) flickers in the raw depth; the
    /// resolved depth at those texels settles and moves far less than the raw one. (`Mode::Near` does not: it snaps to
    /// every hit and is cut back at every miss; measured worse offline too, kept as a knob only.)
    #[test]
    fn a_jittered_thin_pole_is_stable() {
        let seq = [Some(10), Some(11), None];
        for mode in [Mode::Ema] {
            let mut hist: Option<Vec<f32>> = None;
            let (mut raw_jump, mut res_jump) = (0.0f32, 0.0f32);
            let (mut prev_raw, mut prev_res): (Option<Vec<f32>>, Option<Vec<f32>>) = (None, None);
            for i in 0..60 {
                let z = frame(seq[i % 3]);
                let o = resolve(&z, hist.as_deref(), None, W, H, mode, 0.2);
                if i >= 30 {
                    for x in [10, 11] {
                        let at = 3 * W + x;
                        raw_jump = raw_jump
                            .max((disp(z[at]) - disp(prev_raw.as_ref().unwrap()[at])).abs());
                        res_jump = res_jump
                            .max((disp(o[at]) - disp(prev_res.as_ref().unwrap()[at])).abs());
                    }
                }
                prev_raw = Some(z);
                prev_res = Some(o.clone());
                hist = Some(o);
            }
            let full = disp(NEAR) - disp(BG);
            assert!(
                (raw_jump - full).abs() < 1e-4,
                "{mode:?}: raw jumps by the full step"
            );
            assert!(
                res_jump < 0.35 * full,
                "{mode:?}: resolved jump {res_jump} vs full {full}"
            );
            // Far texels (two away from any pole position) stay background.
            let o = prev_res.unwrap();
            assert!((o[3 * W + 5] - BG).abs() < 1e-3);
        }
    }

    /// An object that moves away leaves no trail: two texels behind it the history falls outside the new 3x3 range.
    #[test]
    fn a_moving_object_leaves_no_trail() {
        let mut hist: Option<Vec<f32>> = None;
        for i in 0..10 {
            let px = 2 + 2 * i;
            let z = frame(Some(px));
            // The title's vectors: the object's texels came from 2 to the left, the background is still.
            let mv: Vec<[f32; 2]> = (0..W * H)
                .map(|t| {
                    if t % W == px {
                        [-2.0 / W as f32, 0.0]
                    } else {
                        [0.0, 0.0]
                    }
                })
                .collect();
            let o = resolve(&z, hist.as_deref(), Some(&mv), W, H, Mode::Ema, 0.2);
            if i > 0 {
                for x in 0..W {
                    if x + 2 <= px || x >= px + 2 {
                        assert!(
                            (o[3 * W + x] - BG).abs() < 1e-3,
                            "frame {i}: trail at x={x} (object at {px}): {}",
                            o[3 * W + x]
                        );
                    }
                }
                assert!(
                    (o[3 * W + px] - NEAR).abs() < 1e-3,
                    "the object keeps its depth: {}",
                    o[3 * W + px]
                );
            }
            hist = Some(o);
        }
    }

    /// With the right motion vectors the history follows a panning view (no smear of the pole's resolved depth).
    #[test]
    fn history_follows_the_motion_vectors() {
        let mut hist = resolve(&frame(Some(8)), None, None, W, H, Mode::Ema, 0.2);
        // The view pans: content moves 1 texel right per frame, so prev uv = uv - 1 texel.
        let mv = vec![[-1.0 / W as f32, 0.0]; W * H];
        for i in 1..6 {
            hist = resolve(
                &frame(Some(8 + i)),
                Some(&hist),
                Some(&mv),
                W,
                H,
                Mode::Ema,
                0.2,
            );
        }
        assert!(
            (hist[3 * W + 13] - NEAR).abs() < 1e-3,
            "{}",
            hist[3 * W + 13]
        );
        assert!((hist[3 * W + 11] - BG).abs() < 1e-3);
    }

    /// No history (first frame, reset) or Off: the frame's own depth.
    #[test]
    fn no_history_is_the_raw_depth() {
        let z = frame(Some(5));
        assert_eq!(resolve(&z, None, None, W, H, Mode::Ema, 0.2), z);
        let other = frame(Some(15));
        assert_eq!(resolve(&z, Some(&other), None, W, H, Mode::Off, 0.2), z);
    }
}
