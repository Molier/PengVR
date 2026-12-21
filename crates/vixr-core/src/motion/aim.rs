// Aim math for controller aiming. The two-hand rule (aim along gun hand -> support hand, valid from 10 cm apart, the
// gun hand keeps the roll) and the pistol "steadied, not re-aimed" rule are GTAVXR's published design (ideas only, no
// GTAVXR code; it has no licence). The support-hand steadying filter is cyberpunk-vr-port's two-hand focus filter
// (`OneEuroQuatFilter`, ported unchanged in `filter.rs`; https://github.com/dariulone/cyberpunk-vr-port, commit
// d0b863bac, MIT, see vr-mod/NOTICE.md). The convergence and frame construction are VI-XR's own.
//! Where the gun points, and what the title's aim should be told so the shot lands there.
//!
//! The title fires from its aim frame (the gameplay camera's position and forward). A hand ray starts 30-60 cm away
//! from that point, so simply giving the title the hand's direction misses by that parallax at every range: the
//! shot lands parallel to the laser, not on its dot. [`converge`] turns the hand ray into the direction from the aim
//! frame's origin to the point the hand ray reaches (the laser's hit, from depth, or a fixed distance), which hits the
//! dot at that range and stays within the hand offset everywhere else.

use super::filter::OneEuroQuatFilter;
use super::xr::{Quat, Vec3, multiply_quat, rotate_vector, v3};

pub type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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
/// Unit vector, or None for a zero or non-finite one.
pub fn normalize(a: V3) -> Option<V3> {
    let n = dot(a, a).sqrt();
    (n.is_finite() && n > 1e-6).then(|| [a[0] / n, a[1] / n, a[2] / n])
}

/// Which ray aims.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The gun hand's aim pose (-z).
    Hand,
    /// Gun hand to support hand (a long gun held with both hands).
    TwoHand,
    /// The head (gaze), the fallback with no controller.
    Head,
}

/// The two-hand rule's limits: the support hand at least `min_sep` and at most `max_sep` from the gun hand, within
/// `max_angle_deg` of the gun hand's own ray (so a hand resting elsewhere does not steal the aim).
#[derive(Clone, Copy, Debug)]
pub struct TwoHand {
    pub min_sep: f32,
    pub max_sep: f32,
    pub max_angle_deg: f32,
}
impl Default for TwoHand {
    /// 10 cm (GTAVXR's design) to 75 cm, within 30 degrees (VI-XR's tested values for the separation ceiling and angle).
    fn default() -> Self {
        TwoHand {
            min_sep: 0.10,
            max_sep: 0.75,
            max_angle_deg: 30.0,
        }
    }
}

impl TwoHand {
    /// The two-hand aim direction, or None when the support hand is not on the gun's line.
    pub fn axis(&self, gun: V3, gun_dir: V3, support: V3) -> Option<V3> {
        let d = sub(support, gun);
        let sep = dot(d, d).sqrt();
        if !(sep >= self.min_sep && sep <= self.max_sep) {
            return None;
        }
        let u = normalize(d)?;
        let g = normalize(gun_dir)?;
        (dot(u, g) >= self.max_angle_deg.to_radians().cos()).then_some(u)
    }
}

/// Picks the source for this frame: the two-hand axis when it holds, else the hand, else the head.
pub fn choose(
    hand: Option<(V3, V3)>,
    support: Option<V3>,
    two_hand: Option<&TwoHand>,
    head: (V3, V3),
) -> (Source, V3, V3) {
    if let Some((o, d)) = hand {
        if let (Some(s), Some(th)) = (support, two_hand)
            && let Some(ax) = th.axis(o, d, s)
        {
            return (Source::TwoHand, o, ax);
        }
        if let Some(d) = normalize(d) {
            return (Source::Hand, o, d);
        }
    }
    (
        Source::Head,
        head.0,
        normalize(head.1).unwrap_or([0.0, 0.0, -1.0]),
    )
}

/// The direction from the aim frame's origin `eye` to where the hand ray `(origin, dir)` is at `distance` (the laser's
/// hit; clamp it to a sane range such as 1..300 m). None when the point is (nearly) at the eye.
pub fn converge(eye: V3, origin: V3, dir: V3, distance: f32) -> Option<V3> {
    let d = normalize(dir)?;
    if !(distance.is_finite() && distance > 0.0) {
        return None;
    }
    let p = [
        origin[0] + d[0] * distance,
        origin[1] + d[1] * distance,
        origin[2] + d[2] * distance,
    ];
    normalize(sub(p, eye))
}

/// Heading and pitch (radians) of a direction in a Z-up world with yaw measured from +Y toward -X (counter-clockwise
/// seen from above, the convention of the title family's gameplay camera); pitch positive up.
pub fn heading_pitch_zup(dir: V3) -> Option<(f32, f32)> {
    let d = normalize(dir)?;
    let heading = (-d[0]).atan2(d[1]);
    let pitch = d[2].clamp(-1.0, 1.0).asin();
    Some((heading, pitch))
}

/// A camera-style frame (right, forward, up) with `fwd` as forward and the world `up` as the roll reference; None when
/// `fwd` is (nearly) vertical. Rows as the title's 4x4 camera matrices keep them: right, forward, up.
pub fn frame_from_forward(fwd: V3, up: V3) -> Option<[V3; 3]> {
    let f = normalize(fwd)?;
    if dot(f, up).abs() > 0.995 {
        return None;
    }
    let r = normalize(cross(f, up))?;
    let u = cross(r, f);
    Some([r, f, u])
}

/// The muzzle in world space: the hand's grip pose plus the weapon's muzzle offset in the grip's frame.
pub fn muzzle(grip_pos: Vec3, grip_rot: Quat, offset: Vec3) -> Vec3 {
    let o = rotate_vector(grip_rot, offset);
    v3(grip_pos.x + o.x, grip_pos.y + o.y, grip_pos.z + o.z)
}

/// The gun's orientation steadied by a support hand without being re-aimed by it (a pistol held in both hands): the
/// focus filter runs while `support_on`, and clears smoothly when the hold ends.
#[derive(Clone, Copy, Debug, Default)]
pub struct Steady {
    f: OneEuroQuatFilter,
}
impl Steady {
    pub fn step(&mut self, gun: Quat, support_on: bool, dt: f32) -> Quat {
        self.f.step(gun, support_on, dt)
    }
    pub fn reset(&mut self) {
        self.f.reset();
    }
}

/// A user's pitch trim about the grip's own x axis (controllers' grips differ by 10-40 degrees): `rot * trim`.
pub fn trimmed(rot: Quat, pitch_deg: f32) -> Quat {
    let h = pitch_deg.to_radians() * 0.5;
    let t = Quat {
        x: h.sin(),
        y: 0.0,
        z: 0.0,
        w: h.cos(),
    };
    multiply_quat(rot, t)
}

/// The angle between two orientations' forward (-z) axes, degrees (for hysteresis on source switches).
pub fn forward_angle_deg(a: Quat, b: Quat) -> f32 {
    let fa = rotate_vector(a, v3(0.0, 0.0, -1.0));
    let fb = rotate_vector(b, v3(0.0, 0.0, -1.0));
    (fa.x * fb.x + fa.y * fb.y + fa.z * fb.z)
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: V3, b: V3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4)
    }

    #[test]
    fn two_hand_axis_needs_the_support_hand_on_the_line() {
        let th = TwoHand::default();
        let gun = [0.2, 1.2, -0.3];
        let fwd = [0.0, 0.0, -1.0];
        assert!(close(th.axis(gun, fwd, [0.2, 1.2, -0.7]).unwrap(), fwd));
        assert!(th.axis(gun, fwd, [0.2, 1.2, -0.35]).is_none(), "too close");
        assert!(th.axis(gun, fwd, [0.2, 1.2, -1.2]).is_none(), "too far");
        assert!(
            th.axis(gun, fwd, [-0.2, 1.2, -0.4]).is_none(),
            "off the line"
        );
    }

    #[test]
    fn choose_falls_back_hand_then_head() {
        let head = ([0.0, 1.6, 0.0], [0.0, 0.0, -1.0]);
        let th = TwoHand::default();
        let (s, _, _) = choose(
            Some(([0.2, 1.2, -0.3], [0.0, 0.0, -1.0])),
            Some([0.2, 1.2, -0.7]),
            Some(&th),
            head,
        );
        assert_eq!(s, Source::TwoHand);
        let (s, _, _) = choose(
            Some(([0.2, 1.2, -0.3], [0.0, 0.0, -1.0])),
            Some([-0.3, 1.0, 0.0]),
            Some(&th),
            head,
        );
        assert_eq!(s, Source::Hand);
        let (s, o, d) = choose(None, None, Some(&th), head);
        assert_eq!((s, o, d), (Source::Head, head.0, head.1));
    }

    #[test]
    fn converged_aim_reaches_the_laser_dot() {
        let eye = [0.0, 1.6, 0.0];
        let (o, d) = ([0.25, 1.2, -0.3], [0.0, 0.0, -1.0]);
        let c = converge(eye, o, d, 20.0).unwrap();
        // the eye's ray along `c` passes through the hand ray's point at 20 m
        let p = [0.25, 1.2, -20.3];
        let t = dot(sub(p, eye), c);
        let q = [eye[0] + c[0] * t, eye[1] + c[1] * t, eye[2] + c[2] * t];
        assert!(close(q, p), "{q:?}");
        assert!(converge(eye, eye, d, 0.0).is_none());
    }

    #[test]
    fn heading_and_pitch() {
        let (h, p) = heading_pitch_zup([0.0, 1.0, 0.0]).unwrap();
        assert!(h.abs() < 1e-6 && p.abs() < 1e-6);
        let (h, _) = heading_pitch_zup([-1.0, 0.0, 0.0]).unwrap();
        assert!((h - core::f32::consts::FRAC_PI_2).abs() < 1e-5);
        let (_, p) = heading_pitch_zup([0.0, 1.0, 1.0]).unwrap();
        assert!((p - core::f32::consts::FRAC_PI_4).abs() < 1e-5);
    }

    #[test]
    fn frame_is_orthonormal_and_refuses_vertical() {
        let [r, f, u] = frame_from_forward([0.3, 1.0, 0.2], [0.0, 0.0, 1.0]).unwrap();
        assert!(dot(r, f).abs() < 1e-5 && dot(r, u).abs() < 1e-5 && dot(f, u).abs() < 1e-5);
        assert!(u[2] > 0.0);
        assert!(frame_from_forward([0.0, 0.0, 1.0], [0.0, 0.0, 1.0]).is_none());
    }

    #[test]
    fn muzzle_and_trim() {
        let m = muzzle(v3(1.0, 1.0, 1.0), Quat::IDENTITY, v3(0.0, 0.05, -0.2));
        assert!((m.y - 1.05).abs() < 1e-6 && (m.z - 0.8).abs() < 1e-6);
        let t = trimmed(Quat::IDENTITY, 30.0);
        assert!((forward_angle_deg(Quat::IDENTITY, t) - 30.0).abs() < 1e-3);
    }

    #[test]
    fn steady_passes_through_without_support() {
        let mut s = Steady::default();
        let q = trimmed(Quat::IDENTITY, 10.0);
        let out = s.step(q, false, 1.0 / 90.0);
        assert!(forward_angle_deg(out, q) < 0.01);
    }
}
