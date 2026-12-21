//! Edge fill: never black beyond the rendered field of view.
//!
//! In alternate-eye rendering each eye image is ~111 ms old (p50) when shown and the compositor
//! (SteamVR) reprojects it by rotation only. Wherever that rotation runs past the tangent rect the
//! projection view reports, the runtime has no pixels and shows black (a logged run showed a third
//! of all display slots). Two parts fix it:
//!
//! * a **guard band**: each eye image covers its headset rect widened by `guard_deg` on every side
//!   (the layer reports the widened rect), the image grown by the same tangent ratio so the
//!   pixels per tangent in the visible part stay as they were;
//! * an **edge fill** in the warp: every eye pixel whose ray leaves the title's picture shows the
//!   picture's nearest edge colour (clamp-to-edge, a stretched colour) instead of black.
//!
//! Pure math (no clock, no I/O, no D3D12 types); env parsing takes the value, not the process env.

/// Default guard band per side (degrees). In a logged run, pose error > 5 deg in 17.1 % of slots, > 10 deg
/// in 7.8 %; 6 deg turns most of the black slots into edge colour for ~1.25x the warp's pixels per
/// axis (the eye image grows to keep its pixels per tangent). `VIXR_EDGE_GUARD_DEG` tunes it.
pub const GUARD_DEG_DEFAULT: f32 = 6.0;
/// Upper bound for `VIXR_EDGE_GUARD_DEG` (a wider band costs warp pixels for little gain).
pub const GUARD_DEG_MAX: f32 = 30.0;
/// A rect edge never goes past this angle from the view axis (tangents explode near 90 deg).
pub const EDGE_LIMIT_DEG: f32 = 80.0;

/// `VIXR_EDGE_FILL` (default on): clamp-to-edge colour instead of black outside the picture.
pub fn fill_from_env(v: Option<&str>) -> bool {
    !matches!(v.map(str::trim), Some("0" | "off" | "false"))
}

/// `VIXR_EDGE_GUARD_DEG` (default [`GUARD_DEG_DEFAULT`]; `0` off), clamped to `0..=GUARD_DEG_MAX`.
/// Unparsable values fall back to the default.
pub fn guard_deg_from_env(v: Option<&str>) -> f32 {
    match v.map(str::trim) {
        Some("off" | "false") => 0.0,
        Some(s) => s
            .parse::<f32>()
            .ok()
            .filter(|d| d.is_finite())
            .map_or(GUARD_DEG_DEFAULT, |d| d.clamp(0.0, GUARD_DEG_MAX)),
        None => GUARD_DEG_DEFAULT,
    }
}

/// `rect` (left, right, up, down tangents; left/down negative) widened by `deg` degrees on each side,
/// each edge kept within [`EDGE_LIMIT_DEG`] of the axis. `deg <= 0` returns `rect` unchanged.
pub fn guard_rect(rect: [f32; 4], deg: f32) -> [f32; 4] {
    if !(deg > 0.0) {
        return rect;
    }
    let g = deg.to_radians();
    let lim = EDGE_LIMIT_DEG.to_radians();
    let out = |t: f32, sign: f32| (t.atan() + sign * g).clamp(-lim, lim).tan();
    [
        out(rect[0], -1.0),
        out(rect[1], 1.0),
        out(rect[2], 1.0),
        out(rect[3], -1.0),
    ]
}

/// How much wider and taller (tangent span ratio) the guarded rect is than `rect`: the eye image's
/// size factor that keeps its pixels per tangent. `(1, 1)` for an empty rect.
pub fn guard_scale(rect: [f32; 4], guarded: [f32; 4]) -> (f32, f32) {
    let (w0, h0) = (rect[1] - rect[0], rect[2] - rect[3]);
    if !(w0 > 0.0 && h0 > 0.0) {
        return (1.0, 1.0);
    }
    (
        ((guarded[1] - guarded[0]) / w0).max(1.0),
        ((guarded[2] - guarded[3]) / h0).max(1.0),
    )
}

/// The larger size factor of both eyes (one eye texture size serves both eyes).
pub fn guard_scale_both(rects: [[f32; 4]; 2], deg: f32) -> (f32, f32) {
    let a = guard_scale(rects[0], guard_rect(rects[0], deg));
    let b = guard_scale(rects[1], guard_rect(rects[1], deg));
    (a.0.max(b.0), a.1.max(b.1))
}

/// Whether a reprojection turned by `err_deg` about any axis stays inside a guard of `guard_deg`
/// (rotation-only reprojection moves an edge by about the turn angle).
pub fn guard_holds(err_deg: f32, guard_deg: f32) -> bool {
    err_deg <= guard_deg
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_L: [f32; 4] = [-1.71, 1.21, 1.18, -1.73];

    #[test]
    fn env_defaults() {
        assert!(fill_from_env(None));
        assert!(fill_from_env(Some("1")));
        assert!(!fill_from_env(Some("0")));
        assert!(!fill_from_env(Some(" off ")));
        assert_eq!(guard_deg_from_env(None), GUARD_DEG_DEFAULT);
        assert_eq!(guard_deg_from_env(Some("0")), 0.0);
        assert_eq!(guard_deg_from_env(Some("off")), 0.0);
        assert_eq!(guard_deg_from_env(Some("4.5")), 4.5);
        assert_eq!(guard_deg_from_env(Some("99")), GUARD_DEG_MAX);
        assert_eq!(guard_deg_from_env(Some("-3")), 0.0);
        assert_eq!(guard_deg_from_env(Some("x")), GUARD_DEG_DEFAULT);
        assert_eq!(guard_deg_from_env(Some("NaN")), GUARD_DEG_DEFAULT);
    }

    #[test]
    fn zero_guard_is_identity() {
        assert_eq!(guard_rect(FRAME_L, 0.0), FRAME_L);
        assert_eq!(guard_rect(FRAME_L, -1.0), FRAME_L);
        assert_eq!(guard_scale(FRAME_L, FRAME_L), (1.0, 1.0));
    }

    #[test]
    fn guard_widens_each_edge_by_the_angle() {
        let g = guard_rect(FRAME_L, 10.0);
        for (i, sign) in [(0, -1.0f32), (1, 1.0), (2, 1.0), (3, -1.0)] {
            let d = (g[i].atan() - FRAME_L[i].atan()).to_degrees() * sign;
            assert!((d - 10.0).abs() < 1e-3, "edge {i}: {d}");
        }
        assert!(g[0] < FRAME_L[0] && g[1] > FRAME_L[1] && g[2] > FRAME_L[2] && g[3] < FRAME_L[3]);
    }

    #[test]
    fn guard_keeps_edges_short_of_ninety_degrees() {
        let g = guard_rect([-5.0, 5.0, 5.0, -5.0], GUARD_DEG_MAX);
        let lim = EDGE_LIMIT_DEG.to_radians().tan();
        for v in g {
            assert!(v.is_finite() && v.abs() <= lim * 1.0001, "{v}");
        }
    }

    #[test]
    fn scale_matches_the_span_ratio() {
        let g = guard_rect(FRAME_L, 10.0);
        let (sx, sy) = guard_scale(FRAME_L, g);
        assert!((sx - (g[1] - g[0]) / (FRAME_L[1] - FRAME_L[0])).abs() < 1e-6);
        assert!((sy - (g[2] - g[3]) / (FRAME_L[2] - FRAME_L[3])).abs() < 1e-6);
        // Steam Frame-like rect, 10 deg each side: a sizeable but bounded growth.
        assert!(sx > 1.2 && sx < 1.8, "{sx}");
        assert!(sy > 1.2 && sy < 1.8, "{sy}");
        assert_eq!(guard_scale([0.0; 4], g), (1.0, 1.0));
    }

    #[test]
    fn both_eyes_take_the_larger_factor() {
        let r = [-1.21, 1.71, 1.18, -1.73];
        let (sx, sy) = guard_scale_both([FRAME_L, r], 10.0);
        let a = guard_scale(FRAME_L, guard_rect(FRAME_L, 10.0));
        let b = guard_scale(r, guard_rect(r, 10.0));
        assert_eq!((sx, sy), (a.0.max(b.0), a.1.max(b.1)));
    }

    #[test]
    fn logged_pose_errors_share_covered() {
        // Logged pose-error quantiles: p50 1.0, p90 8.1, p95 13.8 deg.
        assert!(guard_holds(5.0, GUARD_DEG_DEFAULT));
        assert!(!guard_holds(13.8, GUARD_DEG_DEFAULT));
        assert!(guard_holds(1.0, 2.1));
    }
}
