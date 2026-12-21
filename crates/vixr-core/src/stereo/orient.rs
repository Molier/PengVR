//! aer-orient: one common orientation for both projection views under alternate-eye rendering (AER).
//!
//! Frame-timeline measurements proved that downstream of `xrEndFrame` (SteamVR
//! runtime/compositor/stream) both eyes are reprojected with view 0's orientation; view 1's submitted
//! orientation is ignored. Under AER the two eye images are rendered one title frame apart, so their
//! orientations differ (~0.7-1 deg of head yaw at 30-40 fps): the eye whose own orientation is not
//! view 0's is then shown turned by that difference (a -20 px/deg jump on the panel each frame).
//!
//! The fix: both views are submitted with ONE orientation, the newest render orientation (the eye just
//! drawn), and the other eye's image is turned into it first (rotation only; each eye keeps its own
//! position, eye offset and FOV). The eye warp turns each target pixel's ray into the source image's frame:
//! `d_src = conj(q_src) * q_dst * d_dst`, then projects it onto the source eye's tangent rect.
//!
//! Conventions (OpenXR view space): x right, y up, -z forward; quaternions `[x, y, z, w]`, `v_world = q v_eye`.
//! Rects are `[left, right, up, down]` tangents (left and down negative); uv (0,0) top-left.
//! No Windows or D3D12 types; no `unsafe`.

/// Quaternion product `a * b`.
pub fn qmul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

/// Conjugate (the inverse of a unit quaternion).
pub fn qconj(q: [f32; 4]) -> [f32; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

/// `q v q*` (the same formula as the warp's HLSL).
pub fn qrot(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let u = [q[0], q[1], q[2]];
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let t = cross(u, v).map(|x| 2.0 * x);
    let ut = cross(u, t);
    [
        v[0] + q[3] * t[0] + ut[0],
        v[1] + q[3] * t[1] + ut[1],
        v[2] + q[3] * t[2] + ut[2],
    ]
}

/// Unit quaternion (identity when degenerate).
pub fn qnorm(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n > 1e-8 && n.is_finite() {
        q.map(|x| x / n)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// The rotation that takes a ray in the destination (submitted) eye frame into the source (rendered) eye
/// frame: `conj(q_src) * q_dst`. This is what the warp gets (shortest arc: `w >= 0`).
pub fn dst_to_src(q_src: [f32; 4], q_dst: [f32; 4]) -> [f32; 4] {
    let r = qnorm(qmul(qconj(qnorm(q_src)), qnorm(q_dst)));
    if r[3] < 0.0 { r.map(|x| -x) } else { r }
}

/// The angle (degrees) of a relative rotation.
pub fn angle_deg(rel: [f32; 4]) -> f32 {
    2.0 * rel[3].abs().clamp(0.0, 1.0).acos().to_degrees()
}

/// For destination uv `uv` in `rect` (the eye's tangent rect, the same for source and destination: one eye),
/// the source uv to read (`None`: the ray points behind the source). Outside [0,1] means beyond the source
/// image's edge: the warp clamps (extends the edge texels; ~1 deg of turn is ~1% of the field).
pub fn remap(rel: [f32; 4], rect: [f32; 4], uv: [f32; 2]) -> Option<[f32; 2]> {
    let [l, r, u, d] = rect;
    if r - l <= 0.0 || u - d <= 0.0 {
        return None;
    }
    let tx = l + (r - l) * uv[0];
    let ty = u + (d - u) * uv[1];
    let s = qrot(rel, [tx, ty, -1.0]);
    if s[2] >= -1e-4 {
        return None;
    }
    let (sx, sy) = (s[0] / -s[2], s[1] / -s[2]);
    Some([(sx - l) / (r - l), (u - sy) / (u - d)])
}

/// What the common-orientation step does after eye `new` was drawn with orientation `q_new`, given the
/// orientation the OTHER eye's pristine image was rendered with: `Some(rel)` (the destination-to-source
/// rotation for the other eye's warp) or `None` (nothing to turn: no image yet, or already the same).
pub fn plan(q_new: [f32; 4], q_other: Option<[f32; 4]>) -> Option<[f32; 4]> {
    let rel = dst_to_src(q_other?, q_new);
    (angle_deg(rel) > 1e-4).then_some(rel)
}

/// Which orientation both projection views share (`VIXR_AER_COMMON_ORIENT`).
///
/// Measured on hardware: `Newest` (the eye just drawn) makes view 0's submitted
/// orientation alternate between the left and the right render orientation every title frame; on the panel BOTH eyes
/// then judder (panel-150 L std 25 px, R 19 px) although the submitted orientations are equal. `Left` keeps view 0
/// exactly as without the fix (the left eye's own render orientation: the control's left eye is still, std 0.2 px)
/// and turns only the right image into it, from its pristine copy, at every picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    /// The left eye's newest render orientation (default).
    Left,
    /// The newest render orientation (the eye just drawn; bdcf34f4).
    Newest,
}

/// `VIXR_AER_COMMON_ORIENT`: unset/`1`/`on`/`left` = `Left`, `newest` = `Newest`, `0`/`off`/`false`/`no` = off.
pub fn anchor_from_env(raw: Option<&str>) -> Option<Anchor> {
    if !env_on(raw) {
        return None;
    }
    Some(
        match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("newest") => Anchor::Newest,
            _ => Anchor::Left,
        },
    )
}

/// The eye to turn and the orientation to turn it into, after eye `drawn` (0 left) was drawn; `raw` = the
/// orientation each eye's pristine image was rendered with. `None`: nothing to turn yet.
pub fn turn_target(
    anchor: Anchor,
    drawn: usize,
    raw: [Option<[f32; 4]>; 2],
) -> Option<(usize, [f32; 4])> {
    let drawn = drawn.min(1);
    match anchor {
        Anchor::Newest => {
            let other = 1 - drawn;
            raw[other]?;
            Some((other, raw[drawn]?))
        }
        Anchor::Left => {
            raw[1]?;
            Some((1, raw[0]?))
        }
    }
}

/// `VIXR_AER_COMMON_ORIENT` (default on): `0`/`off`/`false` disables.
pub fn env_on(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaw(deg: f32) -> [f32; 4] {
        let (s, c) = (deg.to_radians() * 0.5).sin_cos();
        [0.0, s, 0.0, c]
    }
    fn pitch(deg: f32) -> [f32; 4] {
        let (s, c) = (deg.to_radians() * 0.5).sin_cos();
        [s, 0.0, 0.0, c]
    }
    // A Steam-Frame-like left eye rect.
    const RECT: [f32; 4] = [-1.6, 1.2, 1.2, -1.7];

    #[test]
    fn anchor_env_and_targets() {
        assert_eq!(anchor_from_env(None), Some(Anchor::Left));
        assert_eq!(anchor_from_env(Some("1")), Some(Anchor::Left));
        assert_eq!(anchor_from_env(Some("left")), Some(Anchor::Left));
        assert_eq!(anchor_from_env(Some(" Newest ")), Some(Anchor::Newest));
        assert_eq!(anchor_from_env(Some("off")), None);
        let (l, r) = (yaw(1.0), yaw(2.0));
        // Left anchor: always the right eye, into the left's orientation, whichever eye was drawn.
        assert_eq!(
            turn_target(Anchor::Left, 0, [Some(l), Some(r)]),
            Some((1, l))
        );
        assert_eq!(
            turn_target(Anchor::Left, 1, [Some(l), Some(r)]),
            Some((1, l))
        );
        assert_eq!(turn_target(Anchor::Left, 1, [None, Some(r)]), None);
        assert_eq!(turn_target(Anchor::Left, 0, [Some(l), None]), None);
        // Newest anchor: the other eye, into the drawn eye's orientation.
        assert_eq!(
            turn_target(Anchor::Newest, 0, [Some(l), Some(r)]),
            Some((1, l))
        );
        assert_eq!(
            turn_target(Anchor::Newest, 1, [Some(l), Some(r)]),
            Some((0, r))
        );
    }
    #[test]
    fn identity_is_identity() {
        let rel = dst_to_src(yaw(12.0), yaw(12.0));
        for uv in [[0.1, 0.2], [0.5, 0.5], [0.9, 0.7]] {
            let s = remap(rel, RECT, uv).unwrap();
            assert!(
                (s[0] - uv[0]).abs() < 1e-5 && (s[1] - uv[1]).abs() < 1e-5,
                "{s:?} {uv:?}"
            );
        }
        assert!(plan(yaw(3.0), Some(yaw(3.0))).is_none());
        assert!(plan(yaw(3.0), None).is_none());
    }

    #[test]
    fn yaw_sign_head_turned_left_reads_further_left() {
        // The source (other eye) was rendered at yaw 0; the common (newest) orientation is turned 1 deg to the
        // LEFT (+yaw about +y). A target pixel's ray points 1 deg more to the left in the world than the same pixel
        // of the source, so it reads the source LEFT of itself: the content moves right on screen as the head turns
        // left, exactly what the runtime would see.
        let rel = dst_to_src(yaw(0.0), yaw(1.0));
        assert!((angle_deg(rel) - 1.0).abs() < 1e-3);
        // uv of the straight-ahead ray (tx = 0, ty = 0).
        let c = [
            (0.0 - RECT[0]) / (RECT[1] - RECT[0]),
            (RECT[2] - 0.0) / (RECT[2] - RECT[3]),
        ];
        let s = remap(rel, RECT, c).unwrap();
        assert!(s[0] < c[0], "{s:?} vs {c:?}");
        // tan(1 deg) of the rect's width.
        let du = (c[0] - s[0]) * (RECT[1] - RECT[0]);
        assert!((du - 1f32.to_radians().tan()).abs() < 1e-4, "{du}");
        assert!((s[1] - c[1]).abs() < 1e-5);
    }

    #[test]
    fn pitch_sign_head_up_reads_higher() {
        // Common orientation pitched 1 deg up: the target reads the source ABOVE itself (smaller v).
        let rel = dst_to_src(pitch(0.0), pitch(1.0));
        let c = [
            (0.0 - RECT[0]) / (RECT[1] - RECT[0]),
            (RECT[2] - 0.0) / (RECT[2] - RECT[3]),
        ];
        let s = remap(rel, RECT, c).unwrap();
        assert!(s[1] < c[1], "{s:?} vs {c:?}");
    }

    #[test]
    fn world_ray_preserved() {
        // The world ray of a target pixel (q_dst d_dst) equals the world ray of the source pixel it reads.
        let (q_src, q_dst) = (
            qnorm(qmul(yaw(30.0), pitch(-4.0))),
            qnorm(qmul(yaw(30.8), pitch(-3.7))),
        );
        let rel = dst_to_src(q_src, q_dst);
        for uv in [[0.2f32, 0.3f32], [0.7, 0.8]] {
            let s = remap(rel, RECT, uv).unwrap();
            let ray = |q: [f32; 4], uv: [f32; 2]| {
                let d = [
                    RECT[0] + (RECT[1] - RECT[0]) * uv[0],
                    RECT[2] + (RECT[3] - RECT[2]) * uv[1],
                    -1.0,
                ];
                let w = qrot(q, d);
                let n = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
                w.map(|x| x / n)
            };
            let (a, b) = (ray(q_dst, uv), ray(q_src, s));
            for i in 0..3 {
                assert!((a[i] - b[i]).abs() < 1e-4, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn edge_coverage_one_degree_is_small() {
        // A 1 deg turn reaches past the source edge by at most ~1-2 % of the rect at its outer edge (clamped there).
        let rel = dst_to_src(yaw(0.0), yaw(1.0));
        let s = remap(rel, RECT, [0.0, 0.5]).unwrap();
        assert!(s[0] < 0.0 && s[0] > -0.03, "{s:?}");
    }

    #[test]
    fn env_default_on() {
        assert!(env_on(None));
        assert!(env_on(Some("1")));
        assert!(!env_on(Some("0")));
        assert!(!env_on(Some(" off ")));
    }
}
