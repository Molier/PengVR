//! vr-edges: does the one centre picture cover what both eyes are shown?
//!
//! Depth stereo draws both eyes from one symmetric picture rendered from the point between the
//! eyes. An eye pixel reads the scene along its own ray (its eye's tangent rect, as located by
//! OpenXR) and then a further horizontal parallax shift towards its own side: the right eye reads
//! to the right, the left eye to the left. In tangent units the shift of a surface at depth `z` is
//! `(ipd / 2) / z`, so a near surface at an eye's outer edge needs picture beyond that edge. Where
//! the picture ends the warp used to read clamped edge pixels (vertical / horizontal streaks, seen
//! in live-run frame dumps: the right eye's outer ~100 columns and the bottom ~300 rows).
//!
//! Vertically a symmetric camera at the up+down sum (`VICTORY_VR_FOV` unset: the headset's) misses
//! the larger side: 5.2 deg at the Steam Frame's bottom. [`cover_vfov_deg`] is the symmetric
//! vertical FOV that holds both eyes' up and down edges; [`cover_aspect`] the output aspect that
//! then holds both outer edges plus the parallax of a surface at `near_m`.
//!
//! Eye rects are `[left, right, up, down]` tangents (left and down negative), eye 0 the left.
//! No Windows or D3D12 types; no `unsafe`.

/// Tangent shift of a surface `near_m` metres away for an eye `ipd_m / 2` off the centre.
pub fn parallax_tan(ipd_m: f32, near_m: f32) -> f32 {
    (ipd_m.max(0.0) * 0.5) / near_m.max(1e-3)
}

/// The half-window `[left, right, up, down]` (all positive tangents) the centre picture must hold
/// so both eyes' rects plus the parallax at `near_m` are inside: the left eye's left edge and the
/// right eye's right edge grow by the parallax (each eye reads towards its own side); the inner
/// edges read inwards and need nothing extra; vertically there is no parallax.
pub fn needed_window(eyes: &[[f32; 4]; 2], ipd_m: f32, near_m: f32) -> [f32; 4] {
    let p = parallax_tan(ipd_m, near_m);
    let [l, r] = eyes;
    [
        (-l[0] + p).max(-r[0] - p).max(0.0),
        (r[1] + p).max(l[1] - p).max(0.0),
        l[2].max(r[2]).max(0.0),
        (-l[3]).max(-r[3]).max(0.0),
    ]
}

/// Per eye, per edge (`[left, right, up, down]`): whether a symmetric picture of half tangents
/// `tanx`, `tany` holds that edge including the parallax at `near_m`.
pub fn covered(
    eyes: &[[f32; 4]; 2],
    tanx: f32,
    tany: f32,
    ipd_m: f32,
    near_m: f32,
) -> [[bool; 4]; 2] {
    let p = parallax_tan(ipd_m, near_m);
    let eps = 1e-4;
    std::array::from_fn(|e| {
        // Eye 0 (left) reads to the left (-p), eye 1 (right) to the right (+p).
        let s = if e == 0 { -p } else { p };
        let r = eyes[e];
        [
            r[0] + s.min(0.0) >= -tanx - eps,
            r[1] + s.max(0.0) <= tanx + eps,
            r[2] <= tany + eps,
            r[3] >= -tany - eps,
        ]
    })
}

/// Bit mask of [`covered`] (bit `eye * 4 + edge` set when covered); `0xff` = all covered.
pub fn covered_mask(c: &[[bool; 4]; 2]) -> u32 {
    let mut m = 0;
    for (e, edges) in c.iter().enumerate() {
        for (i, ok) in edges.iter().enumerate() {
            if *ok {
                m |= 1 << (e * 4 + i);
            }
        }
    }
    m
}

/// The symmetric vertical FOV (degrees) holding both eyes' up and down edges, each widened by
/// `margin_deg`.
pub fn cover_vfov_deg(eyes: &[[f32; 4]; 2], margin_deg: f32) -> f32 {
    let w = needed_window(eyes, 0.0, 1.0);
    let half = w[2].max(w[3]).atan() + margin_deg.max(0.0).to_radians();
    (2.0 * half).to_degrees().clamp(5.0, 170.0)
}

/// The output aspect (`tan x / tan y`) a symmetric camera of `vfov_deg` needs to hold both
/// eyes' outer edges plus the parallax at `near_m` plus `margin_deg`, clamped to `[min, max]`.
pub fn cover_aspect(
    eyes: &[[f32; 4]; 2],
    vfov_deg: f32,
    ipd_m: f32,
    near_m: f32,
    margin_deg: f32,
    min: f32,
    max: f32,
) -> f32 {
    let w = needed_window(eyes, ipd_m, near_m);
    let half_x = (w[0].max(w[1]).atan() + margin_deg.max(0.0).to_radians()).min(89f32.to_radians());
    let ty = (vfov_deg.to_radians() * 0.5).tan().max(1e-3);
    (half_x.tan() / ty).clamp(min, max)
}

/// The nearest depth (metres) whose parallax a picture of half tangent `tanx` still holds at the
/// eyes' outer edges (`f32::INFINITY` when not even the eyes' own edges are held).
pub fn nearest_covered_m(eyes: &[[f32; 4]; 2], tanx: f32, ipd_m: f32) -> f32 {
    let outer = (-eyes[0][0]).max(eyes[1][1]);
    let room = tanx - outer;
    if room <= 0.0 {
        f32::INFINITY
    } else {
        (ipd_m.max(0.0) * 0.5) / room
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Steam Frame's located FOVs (radians) from live run 4, as tangents.
    fn frame() -> [[f32; 4]; 2] {
        let a = [
            [-1.0325792f32, 0.8781621, 0.86442477, -1.045708],
            [-0.87682676, 1.0321136, 0.8663101, -1.0417538],
        ];
        a.map(|e| e.map(f32::tan))
    }
    const IPD: f32 = 0.0618584;

    #[test]
    fn live_run_4_misses_the_bottom_and_the_outer_edges_at_near_depth() {
        // Run 4: VICTORY_VR_FOV unset (109.44 deg), VIXR_ASPECT_CROP=1.26 (3232x2560).
        let tany = (109.44f32.to_radians() * 0.5).tan();
        let tanx = tany * 3232.0 / 2560.0;
        let c = covered(&frame(), tanx, tany, IPD, 0.15);
        // Bottom missed in both eyes, top held.
        assert!(!c[0][3] && !c[1][3]);
        assert!(c[0][2] && c[1][2]);
        // Outer edges (left eye's left, right eye's right) missed at zmin 0.15 m, inner held.
        assert!(!c[0][0] && !c[1][1]);
        assert!(c[0][1] && c[1][0]);
        // The outer edges hold the eyes' own rays and about 0.27 m of parallax, not 0.15 m.
        let n = nearest_covered_m(&frame(), tanx, IPD);
        assert!((0.2..0.35).contains(&n), "{n}");
    }

    #[test]
    fn cover_fov_and_aspect_hold_everything() {
        let eyes = frame();
        let v = cover_vfov_deg(&eyes, 0.5);
        // max(up, down) = 59.92 deg, +0.5 deg margin each side.
        assert!((v - 120.84).abs() < 0.1, "{v}");
        let a = cover_aspect(&eyes, v, IPD, 0.3, 0.0, 1.0, 16.0 / 9.0);
        let tany = (v.to_radians() * 0.5).tan();
        let c = covered(&eyes, tany * a, tany, IPD, 0.3);
        assert_eq!(covered_mask(&c), 0xff);
        // About 1.0 at 0.3 m, wider for 0.15 m.
        assert!((0.99..1.03).contains(&a), "{a}");
        let a15 = cover_aspect(&eyes, v, IPD, 0.15, 0.0, 1.0, 16.0 / 9.0);
        assert!(a15 > a && a15 < 1.1, "{a15}");
    }

    #[test]
    fn inner_edges_need_no_parallax_and_zero_ipd_is_the_rects() {
        let eyes = frame();
        let w0 = needed_window(&eyes, 0.0, 0.3);
        assert!((w0[1] - 1.0321136f32.tan()).abs() < 1e-5);
        let w = needed_window(&eyes, IPD, 0.3);
        assert!((w[1] - (w0[1] + parallax_tan(IPD, 0.3))).abs() < 1e-5);
        assert_eq!(w[2], w0[2]);
        assert_eq!(covered_mask(&covered(&eyes, 10.0, 10.0, IPD, 0.3)), 0xff);
    }
}
