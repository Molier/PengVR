//! fovea-aer: per-eye canted cameras for alternate-eye rendering (AER, `VIXR_AER_CANT`).
//!
//! Under AER each title frame renders one eye with that eye's own camera, but with the symmetric
//! `cover` frustum that holds BOTH eyes' asymmetric tangent rects (the Steam Frame's left eye spans
//! about -59..+50 deg horizontally and +50..-60 deg vertically). Much of each picture then lies
//! outside the eye that sees it. The title only renders symmetric frusta, but it renders any camera
//! orientation: turning each eye's camera (a small yaw and pitch, the "cant") so that its symmetric
//! frustum sits on that eye's own rect lets a narrower FOV hold the rect. Same pixels, fewer degrees:
//! more pixels per degree everywhere, the gaze included. The eye warp turns each eye pixel's ray by the
//! inverse cant before it reads the picture, so what the eye sees is unchanged apart from the sharpness.
//!
//! Conventions (OpenXR view space): x right, y up, -z forward. Eye rects are `[left, right, up, down]`
//! tangents (left and down negative). `yaw` turns the camera about +y (positive: to the left), then
//! `pitch` about the turned x (positive: up); [`rotation`] is the camera-to-eye matrix `Ry(yaw) Rx(pitch)`.
//! No Windows or D3D12 types; no `unsafe`.

/// One eye's cant and the half tangents its symmetric frustum needs to hold the eye's rect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cant {
    /// Radians about +y (positive turns the camera to the left).
    pub yaw: f32,
    /// Radians about the turned x (positive turns the camera up).
    pub pitch: f32,
    /// Half tangents (x, y) of the smallest symmetric frustum (at the asked aspect) holding the rect.
    pub tanx: f32,
    pub tany: f32,
}

impl Cant {
    pub const NONE: Cant = Cant {
        yaw: 0.0,
        pitch: 0.0,
        tanx: 0.0,
        tany: 0.0,
    };

    /// Camera-to-eye rotation, row-major: `v_eye = R * v_cam`.
    pub fn rotation(&self) -> [[f32; 3]; 3] {
        rotation(self.yaw, self.pitch)
    }

    /// The cant as a quaternion `[x, y, z, w]` (`qy * qx`), to post-multiply an eye's orientation.
    pub fn quat(&self) -> [f32; 4] {
        let (sy, cy) = (self.yaw * 0.5).sin_cos();
        let (sp, cp) = (self.pitch * 0.5).sin_cos();
        [cy * sp, sy * cp, -sy * sp, cy * cp]
    }
}

/// Camera-to-eye rotation `Ry(yaw) Rx(pitch)`, row-major.
pub fn rotation(yaw: f32, pitch: f32) -> [[f32; 3]; 3] {
    let (sa, ca) = yaw.sin_cos();
    let (sb, cb) = pitch.sin_cos();
    // Ry = [[ca,0,sa],[0,1,0],[-sa,0,ca]], Rx = [[1,0,0],[0,cb,-sb],[0,sb,cb]]
    [
        [ca, sa * sb, sa * cb],
        [0.0, cb, -sb],
        [-sa, ca * sb, ca * cb],
    ]
}

/// Eye-space tangents `(tx, ty)` to the canted camera's tangents (`None` behind the camera).
pub fn eye_to_camera(r: &[[f32; 3]; 3], tx: f32, ty: f32) -> Option<(f32, f32)> {
    let v = [tx, ty, -1.0];
    // R^T v
    let c: [f32; 3] = std::array::from_fn(|i| r[0][i] * v[0] + r[1][i] * v[1] + r[2][i] * v[2]);
    (c[2] < -1e-4).then(|| (c[0] / -c[2], c[1] / -c[2]))
}

/// The half tangents (x, y) a camera canted by `yaw`, `pitch` needs to hold `rect`. A rotation maps
/// straight lines in tangent space to straight lines, so the rect's four corners suffice.
pub fn needed(rect: &[f32; 4], yaw: f32, pitch: f32) -> Option<(f32, f32)> {
    let r = rotation(yaw, pitch);
    let [l, rr, u, d] = *rect;
    let mut need = (0f32, 0f32);
    for (x, y) in [(l, u), (l, d), (rr, u), (rr, d)] {
        let (cx, cy) = eye_to_camera(&r, x, y)?;
        need.0 = need.0.max(cx.abs());
        need.1 = need.1.max(cy.abs());
    }
    Some(need)
}

/// `rect` widened by `margin_deg` on each side (in angle).
pub fn widen(rect: &[f32; 4], margin_deg: f32) -> [f32; 4] {
    let m = margin_deg.max(0.0).to_radians();
    let lim = 89f32.to_radians();
    let w = |t: f32, s: f32| (t.atan() + s * m).clamp(-lim, lim).tan();
    [
        w(rect[0], -1.0),
        w(rect[1], 1.0),
        w(rect[2], 1.0),
        w(rect[3], -1.0),
    ]
}

/// The cant (within +-`max_deg`) whose symmetric frustum of aspect `aspect` (tanx / tany) holding
/// `rect` (widened by `margin_deg`) has the smallest tany. A coarse grid, then two finer ones.
pub fn solve(rect: &[f32; 4], aspect: f32, margin_deg: f32, max_deg: f32) -> Cant {
    let rect = widen(rect, margin_deg);
    let aspect = aspect.max(0.1);
    let cost = |yaw: f32, pitch: f32| needed(&rect, yaw, pitch).map(|(nx, ny)| ny.max(nx / aspect));
    let lim = max_deg.clamp(0.0, 30.0).to_radians();
    let (mut by, mut bp) = (0.0f32, 0.0f32);
    let mut best = cost(0.0, 0.0).unwrap_or(f32::INFINITY);
    let mut span = lim;
    for _ in 0..4 {
        let (cy, cp) = (by, bp);
        for i in -10..=10 {
            for j in -10..=10 {
                let yaw = (cy + span * i as f32 / 10.0).clamp(-lim, lim);
                let pitch = (cp + span * j as f32 / 10.0).clamp(-lim, lim);
                if let Some(c) = cost(yaw, pitch)
                    && c < best - 1e-7
                {
                    best = c;
                    by = yaw;
                    bp = pitch;
                }
            }
        }
        span /= 5.0;
    }
    Cant {
        yaw: by,
        pitch: bp,
        tanx: best * aspect,
        tany: best,
    }
}

/// Both eyes' cants (eye 0 the left) sharing one FOV (the title sets one vertical FOV): each eye's
/// own cant, then the larger tany of the two for both.
pub fn solve_pair(eyes: &[[f32; 4]; 2], aspect: f32, margin_deg: f32, max_deg: f32) -> [Cant; 2] {
    let mut c = [
        solve(&eyes[0], aspect, margin_deg, max_deg),
        solve(&eyes[1], aspect, margin_deg, max_deg),
    ];
    let ty = c[0].tany.max(c[1].tany);
    for e in &mut c {
        e.tany = ty;
        e.tanx = ty * aspect.max(0.1);
    }
    c
}

/// The vertical FOV (degrees) of a half tangent.
pub fn vfov_deg(tany: f32) -> f32 {
    (2.0 * tany.atan()).to_degrees()
}

/// Pixels per degree at the eye's straight-ahead ray for a picture `height_px` tall at half tangent
/// `tany`, the camera canted by `cant` (the ray sits off the picture's centre there).
pub fn px_per_deg_ahead(height_px: f32, cant: &Cant) -> f32 {
    let f = height_px * 0.5 / cant.tany.max(1e-4);
    // The straight-ahead eye ray in the camera: angle `th` off the camera's axis; px/deg there is
    // f * (1 + tan^2 th) * pi / 180 radially and f / cos th tangentially: the smaller (tangential) is quoted.
    let r = cant.rotation();
    let v = eye_to_camera(&r, 0.0, 0.0).unwrap_or((0.0, 0.0));
    let t2 = v.0 * v.0 + v.1 * v.1;
    f * (1.0 + t2).sqrt() * std::f32::consts::PI / 180.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Steam Frame's located tangents (left eye; the right mirrors it), from a Bosie run log.
    fn frame_eyes() -> [[f32; 4]; 2] {
        let l = [
            (-1.0325792f32).tan(),
            0.87816209f32.tan(),
            0.86442477f32.tan(),
            (-1.0457079f32).tan(),
        ];
        let r = [-l[1], -l[0], l[2], l[3]];
        [l, r]
    }

    #[test]
    fn identity_rotation_keeps_tangents() {
        let r = rotation(0.0, 0.0);
        let (x, y) = eye_to_camera(&r, 0.3, -0.7).unwrap();
        assert!((x - 0.3).abs() < 1e-6 && (y + 0.7).abs() < 1e-6);
    }

    #[test]
    fn positive_yaw_turns_left_positive_pitch_up() {
        // A camera turned left sees an eye ray that points left near its centre.
        let r = rotation(0.2, 0.0);
        let (x, _) = eye_to_camera(&r, (-0.2f32).tan(), 0.0).unwrap();
        assert!(x.abs() < 1e-5, "{x}");
        let r = rotation(0.0, 0.2);
        let (_, y) = eye_to_camera(&r, 0.0, 0.2f32.tan()).unwrap();
        assert!(y.abs() < 1e-5, "{y}");
    }

    #[test]
    fn quat_matches_matrix() {
        let c = Cant {
            yaw: 0.07,
            pitch: -0.09,
            ..Cant::NONE
        };
        let q = c.quat();
        let r = c.rotation();
        // rotate x axis with q: v' = q v q*
        let rot = |v: [f32; 3]| {
            let [x, y, z, w] = q;
            let u = [x, y, z];
            let cross = |a: [f32; 3], b: [f32; 3]| {
                [
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ]
            };
            let t = cross(u, v).map(|e| 2.0 * e);
            let c2 = cross(u, t);
            std::array::from_fn::<f32, 3, _>(|i| v[i] + w * t[i] + c2[i])
        };
        for (k, axis) in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
            .into_iter()
            .enumerate()
        {
            let v = rot(axis);
            for i in 0..3 {
                assert!(
                    (v[i] - r[i][k]).abs() < 1e-5,
                    "axis {k} row {i}: {} vs {}",
                    v[i],
                    r[i][k]
                );
            }
        }
    }

    #[test]
    fn cant_holds_the_rect_and_beats_cover() {
        let eyes = frame_eyes();
        let aspect = 1.10;
        let c = solve_pair(&eyes, aspect, 0.5, 15.0);
        // cover (the current AER frustum): symmetric, both eyes' up/down, +0.5 deg.
        let cover_ty = (eyes[0][2].max(-eyes[0][3]).atan() + 0.5f32.to_radians()).tan();
        assert!(
            c[0].tany < cover_ty * 0.9,
            "cant {} cover {}",
            c[0].tany,
            cover_ty
        );
        for e in 0..2 {
            let (nx, ny) = needed(&widen(&eyes[e], 0.5), c[e].yaw, c[e].pitch).unwrap();
            assert!(nx <= c[e].tanx + 1e-4 && ny <= c[e].tany + 1e-4);
        }
        // left eye turns left and down; the right eye mirrors the yaw.
        assert!(c[0].yaw > 0.0 && c[0].pitch < 0.0);
        assert!((c[0].yaw + c[1].yaw).abs() < 2e-3 && (c[0].pitch - c[1].pitch).abs() < 2e-3);
    }

    #[test]
    fn centred_rect_needs_no_cant() {
        let c = solve(&[-1.0, 1.0, 1.0, -1.0], 1.0, 0.0, 10.0);
        assert!(c.yaw.abs() < 1e-4 && c.pitch.abs() < 1e-4 && (c.tany - 1.0).abs() < 1e-4);
    }

    #[test]
    fn px_per_deg_rises_with_cant() {
        let eyes = frame_eyes();
        let c = solve_pair(&eyes, 1.10, 0.5, 15.0);
        let cover_ty = (eyes[0][2].max(-eyes[0][3]).atan() + 0.5f32.to_radians()).tan();
        let cover = Cant {
            tany: cover_ty,
            tanx: cover_ty * 1.1,
            ..Cant::NONE
        };
        let g = px_per_deg_ahead(2114.0, &c[0]) / px_per_deg_ahead(2114.0, &cover);
        eprintln!(
            "cant {:?} vfov {:.2} cover vfov {:.2} gain {g:.3}",
            c[0],
            vfov_deg(c[0].tany),
            vfov_deg(cover_ty)
        );
        assert!(g > 1.12, "gain {g}");
    }
}
