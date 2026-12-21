//! Late split: pure maths for making both eyes from the centre view after the upscaler.
//!
//! The title renders one (centre) view. After the upscaler, each eye is the upscaled picture moved
//! sideways by half the eye distance, using the title's depth: a texel at view depth `z` moves
//! `(ipd / 2) * f_px / z` output pixels (left for the right eye, right for the left eye).
//!
//! With the projection's depth row `ndc = a + b / z` (D3D left-handed perspective, the same terms
//! as PengVIn's `dlssg::view_to_clip`), `1 / z = (ndc - a) / b`, so the shift is linear in the
//! stored depth: `shift = k * (ndc - a)` with `k = (ipd / 2) * f_px / b`. The GPU pass needs only
//! `k`, `a` and a clamp.
//!
//! The method is depth-image-based rendering, as in stereo shading reprojection (Oculus, 2017).
//! The maths is ours.

/// Eye distance used when none is configured, in millimetres.
pub const DEFAULT_IPD_MM: f32 = 63.0;
/// Upper bound for the per-eye search, in output pixels.
pub const MAX_SEARCH_PX: u32 = 256;

/// The title's projection as the upscaler gets it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projection {
    pub near: f32,
    pub far: f32,
    /// Vertical field of view, radians.
    pub fov_y: f32,
    /// Metres per view-space unit (FidelityFX's view-space-to-metres factor); 0 or invalid means 1.
    pub metres: f32,
    /// Depth stored 1 at near, 0 at far.
    pub inverted: bool,
    /// Far plane at infinity.
    pub infinite: bool,
}

/// The depth row of the projection: clip z = `a * z_view + b`, clip w = `z_view`.
pub fn depth_terms(p: &Projection) -> (f32, f32) {
    let (near, far) = (p.near, p.far);
    let infinite = p.infinite || !far.is_finite() || far <= near;
    match (p.inverted, infinite) {
        (false, false) => (far / (far - near), -near * far / (far - near)),
        (true, false) => (near / (near - far), -far * near / (near - far)),
        (false, true) => (1.0, -near),
        (true, true) => (0.0, near),
    }
}

/// What the warp pass needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Warp {
    /// Pixels per unit of stored depth.
    pub k: f32,
    /// Stored depth at zero shift.
    pub a: f32,
    /// Clamp, output pixels.
    pub max_px: u32,
    /// Focal length, output pixels (for the log).
    pub focal_px: f32,
    /// Half the eye distance in view units (for the log).
    pub half_ipd_view: f32,
}

/// Why no warp can be made for a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoWarp {
    Near,
    Fov,
    Size,
    Ipd,
}

impl NoWarp {
    pub fn as_str(self) -> &'static str {
        match self {
            NoWarp::Near => "near plane not positive",
            NoWarp::Fov => "field of view outside 0.1..3.0 rad",
            NoWarp::Size => "empty output",
            NoWarp::Ipd => "eye distance not positive",
        }
    }
}

/// The warp for a `out_height`-pixel-high output and an eye distance of `ipd_mm`.
pub fn warp(p: &Projection, out_height: u32, ipd_mm: f32, max_px: u32) -> Result<Warp, NoWarp> {
    if !(p.near.is_finite() && p.near > 0.0) {
        return Err(NoWarp::Near);
    }
    if !(p.fov_y.is_finite() && (0.1..=3.0).contains(&p.fov_y)) {
        return Err(NoWarp::Fov);
    }
    if out_height == 0 {
        return Err(NoWarp::Size);
    }
    if !(ipd_mm.is_finite() && ipd_mm > 0.0) {
        return Err(NoWarp::Ipd);
    }
    let metres = if p.metres.is_finite() && p.metres > 0.0 { p.metres } else { 1.0 };
    let half_ipd_view = ipd_mm * 0.0005 / metres;
    let focal_px = out_height as f32 * 0.5 / (p.fov_y * 0.5).tan();
    let (a, b) = depth_terms(p);
    Ok(Warp { k: half_ipd_view * focal_px / b, a, max_px: max_px.min(MAX_SEARCH_PX), focal_px, half_ipd_view })
}

impl Warp {
    /// Per-eye shift in output pixels of a texel with stored depth `ndc`, clamped to `0..=max_px`.
    pub fn shift_px(&self, ndc: f32) -> f32 {
        (self.k * (ndc - self.a)).clamp(0.0, self.max_px as f32)
    }

    /// View depth at which the per-eye shift is `px` pixels (for the log: where the world is flat).
    pub fn depth_for_shift(&self, px: f32) -> f32 {
        self.half_ipd_view * self.focal_px / px
    }
}

/// Which eye a frame shows when the picture alternates (`wiggle`): +1 the right eye, -1 the left,
/// changing every `period` frames.
pub fn wiggle_sign(frame: u64, period: u64) -> f32 {
    if (frame / period.max(1)).is_multiple_of(2) { 1.0 } else { -1.0 }
}

/// Map normalized eye pixel centres to the symmetric source in pixels. The
/// source has square pixels, +Y down. Tangents are signed, +Y up, in OpenXR
/// left/right/up/down order. Out-of-bounds rays have no centre sample.
pub fn eye_rect(source: [u32; 2], focal_px: f32, [left, right, up, down]: [f32; 4]) -> Option<[f32; 4]> {
    let [cx, cy] = source.map(|n| n as f32 * 0.5);
    let rect = [
        cx + left * focal_px,
        cy - up * focal_px,
        (right - left) * focal_px,
        (up - down) * focal_px,
    ];
    (rect.iter().all(|v| v.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0).then_some(rect)
}

/// [`eye_rect`] for an eye turned against the source picture: rows of the 3x3 matrix that takes an eye pixel centre
/// `(x, y, 1)` to the source pixel, times a weight that is positive in front of the source camera. `turn` rotates a ray
/// of the eye into the source camera (`orient::dst_to_src`). The fourth lanes pad the rows for the shader.
pub fn eye_homography(
    source: [u32; 2],
    focal_px: f32,
    [left, right, up, down]: [f32; 4],
    out: [u32; 2],
    turn: [f32; 4],
) -> Option<[[f32; 4]; 3]> {
    eye_rect(source, focal_px, [left, right, up, down])?;
    if out.contains(&0) {
        return None;
    }
    let [cx, cy] = source.map(|n| n as f32 * 0.5);
    // Linear in the pixel: what one pixel right, one down and the constant add to the eye's ray.
    let columns = [
        [(right - left) / out[0] as f32, 0.0, 0.0],
        [0.0, (down - up) / out[1] as f32, 0.0],
        [left, up, -1.0],
    ]
    .map(|ray| {
        let [x, y, z] = super::orient::qrot(turn, ray);
        [focal_px * x - cx * z, -focal_px * y - cy * z, -z]
    });
    let rows: [[f32; 4]; 3] = std::array::from_fn(|r| [columns[0][r], columns[1][r], columns[2][r], 0.0]);
    rows.as_flattened().iter().all(|v| v.is_finite()).then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(m: &[[f32; 4]; 3], x: f32, y: f32) -> [f32; 3] {
        let [u, v, w] = [0, 1, 2].map(|r| m[r][0] * x + m[r][1] * y + m[r][2]);
        [u / w, v / w, w]
    }

    #[test]
    fn an_unturned_eye_reads_its_rectangle() {
        let (source, tangents) = ([2560, 1440], [-1.6, 1.2, 1.1, -1.7]);
        let rect = eye_rect(source, 600.0, tangents).unwrap();
        let m = eye_homography(source, 600.0, tangents, [2048, 1024], [0.0, 0.0, 0.0, 1.0]).unwrap();
        for (x, y) in [(0.5, 0.5), (1024.0, 512.0), (2047.5, 1000.5)] {
            let [u, v, w] = at(&m, x, y);
            assert!((u - (rect[0] + rect[2] * x / 2048.0)).abs() < 0.01, "{u}");
            assert!((v - (rect[1] + rect[3] * y / 1024.0)).abs() < 0.01, "{v}");
            assert!((w - 1.0).abs() < 1e-6);
        }
        assert!(eye_homography(source, 600.0, tangents, [0, 1024], [0.0, 0.0, 0.0, 1.0]).is_none());
        assert!(eye_homography(source, 600.0, tangents, [1, 1], [f32::NAN; 4]).is_none());
    }

    #[test]
    fn a_head_that_turned_on_reads_the_picture_further_that_way() {
        use crate::stereo::orient::dst_to_src;
        let half = 5f32.to_radians();
        let (left, up) = ([0.0, half.sin(), 0.0, half.cos()], [half.sin(), 0.0, 0.0, half.cos()]);
        let still = [0.0, 0.0, 0.0, 1.0];
        let middle = |now| {
            let m = eye_homography([1000, 1000], 500.0, [-1.0, 1.0, 1.0, -1.0], [100, 100], dst_to_src(still, now));
            at(&m.unwrap(), 50.0, 50.0)
        };
        let shift = 500.0 * 10f32.to_radians().tan();
        let [u, v, _] = middle(left);
        assert!((u - (500.0 - shift)).abs() < 0.01 && (v - 500.0).abs() < 0.01, "{u} {v}");
        let [u, v, _] = middle(up);
        assert!((u - 500.0).abs() < 0.01 && (v - (500.0 - shift)).abs() < 0.01, "{u} {v}");
        // Facing away, nothing is read.
        assert!(middle([0.0, 1.0, 0.0, 0.0])[2] < 0.0);
    }

    #[test]
    fn asymmetric_eye_keeps_the_forward_ray_and_exposes_missing_edges() {
        let rect = eye_rect([1600, 1000], 500.0, [-2.0, 1.0, 1.5, -0.5]).unwrap();
        assert_eq!(rect, [-200.0, -250.0, 1500.0, 1000.0]);
        assert_eq!(rect[0] + rect[2] * (2.0 / 3.0), 800.0);
        assert_eq!(rect[1] + rect[3] * 0.75, 500.0);
        assert!(eye_rect([1600, 1000], 500.0, [0.0; 4]).is_none());
        assert!(eye_rect([1600, 1000], 500.0, [f32::NAN; 4]).is_none());
    }

    fn proj(inverted: bool, infinite: bool) -> Projection {
        Projection { near: 0.1, far: 1000.0, fov_y: 60f32.to_radians(), metres: 1.0, inverted, infinite }
    }

    /// Stored depth of view depth `z` under the projection.
    fn ndc(p: &Projection, z: f32) -> f32 {
        let (a, b) = depth_terms(p);
        a + b / z
    }

    #[test]
    fn shift_is_half_ipd_times_focal_over_depth_for_every_depth_convention() {
        for (inverted, infinite) in [(false, false), (true, false), (false, true), (true, true)] {
            let p = proj(inverted, infinite);
            let w = warp(&p, 2160, 63.0, 256).unwrap();
            let f = 1080.0 / (30f32.to_radians()).tan();
            for z in [0.5f32, 2.0, 10.0, 100.0] {
                let want = 0.0315 * f / z;
                let got = w.shift_px(ndc(&p, z));
                assert!((got - want.min(256.0)).abs() < 0.02 * want.max(1.0), "{inverted} {infinite} z={z}: {got} vs {want}");
            }
        }
    }

    #[test]
    fn sky_and_far_plane_do_not_move() {
        let w = warp(&proj(true, true), 2160, 63.0, 96).unwrap();
        assert_eq!(w.shift_px(0.0), 0.0);
        let w = warp(&proj(false, true), 2160, 63.0, 96).unwrap();
        assert_eq!(w.shift_px(1.0), 0.0);
    }

    #[test]
    fn shift_is_clamped_and_metres_scale_the_eye_distance() {
        let p = proj(true, true);
        let w = warp(&p, 2160, 63.0, 40).unwrap();
        assert_eq!(w.shift_px(1.0), 40.0);
        let mut half = p;
        half.metres = 2.0;
        let (w1, w2) = (warp(&p, 2160, 63.0, 256).unwrap(), warp(&half, 2160, 63.0, 256).unwrap());
        let d = ndc(&p, 20.0);
        assert!((w1.shift_px(d) - 2.0 * w2.shift_px(d)).abs() < 1e-3);
    }

    #[test]
    fn depth_for_shift_inverts_shift() {
        let p = proj(true, true);
        let w = warp(&p, 2160, 63.0, 256).unwrap();
        let z = w.depth_for_shift(1.0);
        assert!((w.shift_px(ndc(&p, z)) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn invalid_projections_are_refused() {
        let mut p = proj(true, true);
        p.near = 0.0;
        assert_eq!(warp(&p, 2160, 63.0, 96), Err(NoWarp::Near));
        let mut p = proj(true, true);
        p.fov_y = 0.0;
        assert_eq!(warp(&p, 2160, 63.0, 96), Err(NoWarp::Fov));
        assert_eq!(warp(&proj(true, true), 0, 63.0, 96), Err(NoWarp::Size));
        assert_eq!(warp(&proj(true, true), 2160, 0.0, 96), Err(NoWarp::Ipd));
    }

    #[test]
    fn wiggle_alternates_by_period() {
        let s: Vec<f32> = (0..16).map(|f| wiggle_sign(f, 4)).collect();
        assert_eq!(&s[..8], &[1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0]);
        assert_eq!(wiggle_sign(5, 0), -1.0);
    }
}
