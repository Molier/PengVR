//! The HUD and the gun laser on their own OpenXR quad layers.
//!
//! In alternate-eye rendering the title's interface plane and the laser were drawn only into the
//! eye updated on a title frame (~14.5 Hz per eye); the other eye kept an older HUD/beam, and the
//! two fused as half opacity. As compositor quad layers submitted at every display slot for both
//! eyes they are the same in both eyes, at the display rate.
//!
//! Placement math for `larp-gpu` `vr::xr` (OpenXR LOCAL: x right, y up, -z forward). An
//! `XrCompositionLayerQuad` lies in its pose's XY plane with its front face on +Z (only the front
//! is drawn: see [`super::quad`], whose `rotate`/`front_facing_dot` this reuses). The basis-to-
//! quaternion step reuses `crate::motion::vec64::from_axes` (cyberpunk-vr-port, MIT, see
//! vr-mod/NOTICE.md). Pure math, no clock, no I/O.

use super::quad::rotate;

pub type V3 = [f32; 3];
pub type Quat = [f32; 4];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
fn normalize(a: V3) -> Option<V3> {
    let l = len(a);
    (l > 1e-6 && l.is_finite()).then(|| scale(a, 1.0 / l))
}

/// The rotation whose columns are the orthonormal `x`, `y`, `z` (f32 front for
/// `motion::vec64::from_axes`).
pub fn quat_from_axes(x: V3, y: V3, z: V3) -> Quat {
    let f = |v: V3| v.map(f64::from);
    crate::motion::vec64::from_axes(f(x), f(y), f(z)).map(|c| c as f32)
}

/// A quad layer's placement: pose (orientation, centre) and size (width, height) in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuadPlace {
    pub orientation: Quat,
    pub position: V3,
    pub size: [f32; 2],
}

/// The HUD quad from the interface panel's centre and half axes (LOCAL; `play::hud_panel` with an
/// identity view at the origin gives exactly these): front face toward the viewer (+Z = -forward).
/// `None` for degenerate axes.
pub fn hud_quad(centre: V3, half_u: V3, half_v: V3) -> Option<QuadPlace> {
    let (wu, wv) = (len(half_u), len(half_v));
    let x = normalize(half_u)?;
    let y0 = normalize(half_v)?;
    // The plane's normal toward the viewer (the panel is built with u x v = -forward).
    let z = normalize(cross(x, y0))?;
    let y = cross(z, x);
    Some(QuadPlace {
        orientation: quat_from_axes(x, y, z),
        position: centre,
        size: [2.0 * wu, 2.0 * wv],
    })
}

/// The laser beam as a thin quad: from `origin` along unit `dir` for `length` m, `width` m wide,
/// turned about the beam so its face looks at `eye` (the head centre; both eyes then see the same
/// flat ribbon). Local +X runs along the beam (u = 0 at the origin). `None` if degenerate.
pub fn beam_quad(origin: V3, dir: V3, length: f32, width: f32, eye: V3) -> Option<QuadPlace> {
    if !(length > 1e-3) || !(width > 0.0) {
        return None;
    }
    let x = normalize(dir)?;
    let centre = add(origin, scale(x, 0.5 * length));
    let to_eye = sub(eye, centre);
    // The face's normal: the eye direction without its along-beam part; any perpendicular if the
    // eye looks straight down the beam.
    let z = normalize(sub(to_eye, scale(x, dot(to_eye, x))))
        .or_else(|| normalize(cross(x, [0.0, 1.0, 0.0])))
        .or_else(|| normalize(cross(x, [1.0, 0.0, 0.0])))?;
    let y = cross(z, x);
    Some(QuadPlace {
        orientation: quat_from_axes(x, y, z),
        position: centre,
        size: [length, width],
    })
}

/// A square quad of side `size` m at `at`, its front toward `eye` (the laser's dot), its up kept
/// near world up. `None` if `eye` is at `at`.
pub fn dot_quad(at: V3, size: f32, eye: V3) -> Option<QuadPlace> {
    let z = normalize(sub(eye, at))?;
    let x =
        normalize(cross([0.0, 1.0, 0.0], z)).or_else(|| normalize(cross([0.0, 0.0, -1.0], z)))?;
    let y = cross(z, x);
    Some(QuadPlace {
        orientation: quat_from_axes(x, y, z),
        position: at,
        size: [size, size],
    })
}

/// The laser's beam length (m): the resolved hit if any, else `fallback`, clamped to `0.05..=max`.
pub fn beam_length(hit: Option<f32>, fallback: f32, max: f32) -> f32 {
    hit.filter(|h| h.is_finite() && *h > 0.0)
        .unwrap_or(fallback)
        .clamp(0.05, max.max(0.05))
}

/// The dot's side (m) at `dist` m: the eye shader's glow radius `2.2 * (0.0025 + 0.0022 d)`, doubled.
pub fn dot_size(dist: f32) -> f32 {
    2.0 * 2.2 * (0.0025 + 0.0022 * dist.max(0.0))
}

/// Width and height of the laser swapchain image; the top `BEAM_ROWS` rows are the beam's profile,
/// the `DOT_SIDE` square below them the dot.
pub const LASER_TEX_W: u32 = 64;
pub const BEAM_ROWS: u32 = 16;
pub const DOT_SIDE: u32 = 32;
pub const LASER_TEX_H: u32 = BEAM_ROWS + DOT_SIDE;

/// The laser image (RGBA8, premultiplied alpha, rows of `LASER_TEX_W * 4` bytes): the beam (the eye
/// shader's colour, fading along u like its `exp(-s/6)` over a 6 m quad and soft across v) over the
/// dot (a bright core and a glow, as the shader's dot).
pub fn laser_texels() -> Vec<u8> {
    let (w, h) = (LASER_TEX_W as usize, LASER_TEX_H as usize);
    let mut px = vec![0u8; w * h * 4];
    let mut put = |x: usize, y: usize, rgb: [f32; 3], a: f32| {
        let a = a.clamp(0.0, 1.0);
        let i = (y * w + x) * 4;
        for c in 0..3 {
            px[i + c] = (rgb[c] * a * 255.0).round() as u8;
        }
        px[i + 3] = (a * 255.0).round() as u8;
    };
    for y in 0..BEAM_ROWS as usize {
        let v = (y as f32 + 0.5) / BEAM_ROWS as f32 * 2.0 - 1.0;
        let across = (1.0 - v.abs()).max(0.0);
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            put(x, y, [1.0, 0.16, 0.10], 0.7 * across * (-u).exp());
        }
    }
    let side = DOT_SIDE as usize;
    for y in 0..side {
        for x in 0..side.min(w) {
            let d = (((x as f32 + 0.5) / side as f32 - 0.5).powi(2)
                + ((y as f32 + 0.5) / side as f32 - 0.5).powi(2))
            .sqrt()
                * 2.0
                * 2.2;
            // d in units of the core radius (the quad spans the glow radius 2.2 r).
            let a = if d < 1.0 {
                (1.4 * (1.0 - d)).min(1.0).max(0.6)
            } else if d < 2.2 {
                0.22 * (1.0 - d / 2.2)
            } else {
                0.0
            };
            put(x, BEAM_ROWS as usize + y, [1.0, 0.30, 0.25], a);
        }
    }
    px
}

/// Holds the HUD layer up across title frames that come without an interface plane (alternate-eye
/// frames sometimes have none for a frame): hidden only after `hold_ms` without one.
#[derive(Clone, Copy, Debug, Default)]
pub struct HudHold {
    last_seen_ms: Option<u64>,
}

impl HudHold {
    /// Records a picture at `now_ms` with (`true`) or without an interface plane; returns whether
    /// the HUD layer shows.
    pub fn update(&mut self, now_ms: u64, has_over: bool, hold_ms: u64) -> bool {
        if has_over {
            self.last_seen_ms = Some(now_ms);
        }
        self.visible(now_ms, hold_ms)
    }

    pub fn visible(&self, now_ms: u64, hold_ms: u64) -> bool {
        self.last_seen_ms
            .is_some_and(|t| now_ms.saturating_sub(t) <= hold_ms)
    }
}

/// `VIXR_HUD_LAYER` / `VIXR_LASER_LAYER` style flag: default on, `0`/`off`/`false` off.
pub fn flag_default_on(v: Option<&str>) -> bool {
    !matches!(v.map(str::trim), Some("0" | "off" | "false"))
}

/// The quad's front-normal (+Z) direction: for checks that the runtime sees the front face.
pub fn front_normal(q: Quat) -> V3 {
    rotate(q, [0.0, 0.0, 1.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: V3, b: V3, eps: f32) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < eps)
    }

    #[test]
    fn axes_round_trip() {
        let x = normalize([1.0, 0.2, -0.3]).unwrap();
        let z = normalize(cross(x, [0.0, 1.0, 0.0])).unwrap();
        let y = cross(z, x);
        let q = quat_from_axes(x, y, z);
        assert!(near(rotate(q, [1.0, 0.0, 0.0]), x, 1e-5));
        assert!(near(rotate(q, [0.0, 1.0, 0.0]), y, 1e-5));
        assert!(near(rotate(q, [0.0, 0.0, 1.0]), z, 1e-5));
    }

    #[test]
    fn hud_faces_the_head_and_keeps_its_size() {
        // A panel 2.5 m ahead (-z), 1.5 m half width, 0.84 half height, built like `play::hud_panel`.
        let dir = [0.0, 0.0, -1.0];
        let right = normalize(cross(dir, [0.0, 1.0, 0.0])).unwrap();
        let up = cross(right, dir);
        let p = hud_quad(scale(dir, 2.5), scale(right, 1.5), scale(up, 0.84)).unwrap();
        assert!(near(p.position, [0.0, 0.0, -2.5], 1e-6));
        assert!((p.size[0] - 3.0).abs() < 1e-5 && (p.size[1] - 1.68).abs() < 1e-5);
        assert!(super::super::quad::front_facing_dot(p.orientation, p.position, [0.0; 3]) > 0.99);
        // Right stays right (no mirrored HUD), up stays up.
        assert!(near(
            rotate(p.orientation, [1.0, 0.0, 0.0]),
            [1.0, 0.0, 0.0],
            1e-5
        ));
        assert!(near(
            rotate(p.orientation, [0.0, 1.0, 0.0]),
            [0.0, 1.0, 0.0],
            1e-5
        ));
    }

    #[test]
    fn hud_turned_left_still_faces_the_head() {
        let yaw = 50f32.to_radians();
        let dir = [-yaw.sin(), -0.2, -yaw.cos()];
        let dir = normalize(dir).unwrap();
        let right = normalize(cross(dir, [0.0, 1.0, 0.0])).unwrap();
        let up = cross(right, dir);
        let p = hud_quad(scale(dir, 2.5), scale(right, 1.2), scale(up, 0.7)).unwrap();
        assert!(super::super::quad::front_facing_dot(p.orientation, p.position, [0.0; 3]) > 0.99);
        assert!(hud_quad([0.0; 3], [0.0; 3], [0.0, 1.0, 0.0]).is_none());
    }

    #[test]
    fn beam_runs_from_the_origin_and_faces_the_eye() {
        let o = [0.2, -0.3, -0.4];
        let d = normalize([0.1, 0.0, -1.0]).unwrap();
        let eye = [0.0, 0.0, 0.0];
        let q = beam_quad(o, d, 10.0, 0.004, eye).unwrap();
        // The quad's -X end is the origin.
        let start = sub(
            q.position,
            scale(rotate(q.orientation, [1.0, 0.0, 0.0]), 0.5 * q.size[0]),
        );
        assert!(near(start, o, 1e-4), "{start:?}");
        assert!(near(rotate(q.orientation, [1.0, 0.0, 0.0]), d, 1e-5));
        // Front face toward the eye.
        let n = front_normal(q.orientation);
        assert!(dot(n, sub(eye, q.position)) > 0.0);
        assert!(dot(n, d).abs() < 1e-5);
        assert_eq!(q.size, [10.0, 0.004]);
    }

    #[test]
    fn beam_straight_at_the_eye_is_still_placed() {
        let q = beam_quad(
            [0.0, 0.0, -1.0],
            [0.0, 0.0, 1.0],
            0.5,
            0.004,
            [0.0, 0.0, 0.0],
        )
        .unwrap();
        assert!(q.orientation.iter().all(|v| v.is_finite()));
        assert!(beam_quad([0.0; 3], [0.0, 0.0, -1.0], 0.0, 0.004, [0.0; 3]).is_none());
        assert!(beam_quad([0.0; 3], [0.0; 3], 1.0, 0.004, [0.0; 3]).is_none());
    }

    #[test]
    fn dot_faces_the_eye() {
        let at = [1.0, 0.5, -8.0];
        let q = dot_quad(at, 0.05, [0.0, 0.0, 0.0]).unwrap();
        assert!(super::super::quad::front_facing_dot(q.orientation, q.position, [0.0; 3]) > 0.999);
        assert!(dot_quad(at, 0.05, at).is_none());
        // Straight below: still a valid basis.
        assert!(dot_quad([0.0, -2.0, 0.0], 0.05, [0.0; 3]).is_some());
    }

    #[test]
    fn lengths_and_sizes() {
        assert_eq!(beam_length(Some(12.0), 20.0, 60.0), 12.0);
        assert_eq!(beam_length(None, 20.0, 60.0), 20.0);
        assert_eq!(beam_length(Some(-3.0), 20.0, 60.0), 20.0);
        assert_eq!(beam_length(Some(f32::NAN), 20.0, 60.0), 20.0);
        assert_eq!(beam_length(Some(500.0), 20.0, 60.0), 60.0);
        assert!((dot_size(10.0) - 4.4 * (0.0025 + 0.022)).abs() < 1e-6);
    }

    #[test]
    fn laser_image_is_premultiplied() {
        let px = laser_texels();
        assert_eq!(px.len(), (LASER_TEX_W * LASER_TEX_H * 4) as usize);
        for p in px.chunks(4) {
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "{p:?}");
        }
        // The beam's centre row is brightest at u = 0 and fades along u; the dot's centre is opaque-ish.
        let row = (BEAM_ROWS / 2) as usize;
        let a = |x: usize, y: usize| px[(y * LASER_TEX_W as usize + x) * 4 + 3];
        assert!(a(0, row) > a(63, row));
        assert!(a(0, row) > 100);
        let c = BEAM_ROWS as usize + DOT_SIDE as usize / 2;
        assert!(a(DOT_SIDE as usize / 2, c) > 150);
        assert_eq!(a(0, BEAM_ROWS as usize), 0);
    }

    #[test]
    fn hud_hold_bridges_frames_without_a_plane() {
        let mut h = HudHold::default();
        assert!(!h.update(0, false, 200));
        assert!(h.update(10, true, 200));
        assert!(h.update(70, false, 200));
        assert!(h.update(210, false, 200));
        assert!(!h.update(211, false, 200));
        assert!(h.update(300, true, 200));
    }

    #[test]
    fn flags() {
        assert!(flag_default_on(None));
        assert!(flag_default_on(Some("1")));
        assert!(!flag_default_on(Some("0")));
        assert!(!flag_default_on(Some("off")));
    }
}
