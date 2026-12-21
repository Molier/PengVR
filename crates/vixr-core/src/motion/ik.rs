// Adapted from cyberpunk-vr-port (https://github.com/dariulone/cyberpunk-vr-port), commit d0b863bac,
// `rust/crates/cvr-rig/src/vrik/arm.rs` (`VRIK_SolveArm`, lines 190-860; `project_perp` from `vrik/mod.rs:197`).
// MIT License, Copyright (c) 2026 dariulone; see vr-mod/NOTICE.md.
// VI-XR changes: the pure geometry lifted out of the engine-bound function. Kept, in the original's order and with its
// constants: stable/stretched segment lengths, the extension snap, the shoulder protraction, the VRArmIK elbow swivel
// zone model, the anti-forward-bend clamp, the cross-body swing, the pole swivel, the near-extension relax, the elbow
// separation and the relaxed-elbow policy with its hanging-arm cap, and the law-of-cosines placement at the hand.
// Dropped (engine state): the bone buffer reads/writes, the captured anatomical twist axes, the combat/cyberware elbow
// families, the rifle-elbow A/B mode, the reload/ladder/grip girdle, debug stores. The caller writes bones.
//! Two-bone arm IK for a tracked hand: where the elbow goes.
//!
//! All vectors are in one space (the caller's model or world space), metres. `body_right`, `body_up`, `body_fwd` are
//! the torso's orthonormal axes in that space. The solve follows the F4VR convention: it works from the hand towards
//! the shoulder (`x_dir`), finds the bend direction (`y_dir`, perpendicular to it) and places the elbow at
//! `hand + x_dir * x_dist + y_dir * y_dist`, where the triangle's angle at the hand comes from the law of cosines.

use super::cmath::{clamp, cos, sin, sqrt};
use super::qmath::{cross3, dot3, norm3, quat_from_to, quat_rotate_vec};

pub type V3 = [f32; 3];

fn sub3(a: &V3, b: &V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `v` with its component along the unit `axis` removed.
pub fn project_perp(v: &V3, axis: &V3) -> V3 {
    let d = v[0] * axis[0] + v[1] * axis[1] + v[2] * axis[2];
    [v[0] - axis[0] * d, v[1] - axis[1] * d, v[2] - axis[2] * d]
}

/// The torso's axes (orthonormal), in the solve's space.
#[derive(Clone, Copy, Debug)]
pub struct Body {
    pub right: V3,
    pub up: V3,
    pub fwd: V3,
}

/// Tuning of one solve.
#[derive(Clone, Copy, Debug)]
pub struct ArmParams {
    /// Extra elbow swivel about the shoulder-hand line, radians (the original's elbow pole slider); faded out as the
    /// arm straightens.
    pub pole_angle: f32,
    /// How far a bent arm reaching across the body swings its elbow outwards, 0..1.
    pub swing_gain: f32,
    /// The relaxed-elbow policy (a near hand lets the elbow hang down and back; a low hand never lifts the elbow
    /// above the shoulder line). The original's `CyberpunkVR_VrikElbowPolicy`.
    pub relaxed_elbow: bool,
}

impl Default for ArmParams {
    fn default() -> Self {
        ArmParams {
            pole_angle: 0.0,
            swing_gain: 0.5,
            relaxed_elbow: true,
        }
    }
}

/// The result of a solve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArmSolve {
    pub elbow: V3,
    /// The segment lengths used (stretched past full reach, eased near it).
    pub upper_len: f32,
    pub fore_len: f32,
    /// Shoulder-to-hand distance over the arm's length, clamped to 1.
    pub reach: f32,
}

/// The shoulder's protraction for a reaching hand (the original writes it into the upper arm's rest translation): up to
/// 6 cm forward and 1.5 cm outward once the hand is past 90% of the arm's length straight ahead. Returns the offset to add
/// to the rest shoulder position `base`.
pub fn shoulder_protraction(
    base: &V3,
    target: &V3,
    body: &Body,
    arm_len: f32,
    is_left: bool,
) -> V3 {
    let to_t = sub3(target, base);
    let dist = sqrt(dot3(&to_t, &to_t));
    if dist <= 1e-4 || arm_len <= 1e-4 {
        return [0.0; 3];
    }
    let fwdness = (dot3(&to_t, &body.fwd) / dist).max(0.0);
    let need = clamp((dist / arm_len - 0.90) * (1.0 / 0.12), 0.0, 1.0);
    let pr = need * fwdness;
    let out_s = if is_left { 1.0f32 } else { -1.0 };
    let mut d = [0.0f32; 3];
    for k in 0..3 {
        d[k] = (body.fwd[k] * 0.06 - out_s * body.right[k] * 0.015) * pr;
    }
    d
}

/// Solves one arm: `shoulder` the upper arm's root, `target` where the wrist should be, `upper_len`/`fore_len` the
/// rest lengths. None when the geometry is degenerate (hand on the shoulder, zero-length segments).
pub fn solve_arm(
    shoulder: &V3,
    target: &V3,
    upper_len: f32,
    fore_len: f32,
    body: &Body,
    is_left: bool,
    p: &ArmParams,
) -> Option<ArmSolve> {
    if !(upper_len > 1e-4 && fore_len > 1e-4) {
        return None;
    }
    let (body_right, body_up, body_fwd) = (body.right, body.up, body.fwd);
    let hand_to_shoulder = sub3(shoulder, target);
    let hs_len = sqrt(dot3(&hand_to_shoulder, &hand_to_shoulder));
    if !(hs_len >= 1e-4) {
        return None;
    }
    let x_dir = [
        hand_to_shoulder[0] / hs_len,
        hand_to_shoulder[1] / hs_len,
        hand_to_shoulder[2] / hs_len,
    ];

    // STRETCH instead of clamp (per F4VR): past the rest length both segments lengthen proportionally.
    let (mut up_l, mut fore_l) = (upper_len, fore_len);
    if hs_len > up_l + fore_l {
        let diff = hs_len - up_l - fore_l;
        let ratio = fore_l / (fore_l + up_l);
        fore_l += ratio * diff;
        up_l += (1.0 - ratio) * diff;
    }
    // Hand far closer than |up-fore|: no solution; equalise to keep the solver stable.
    if hs_len < (up_l - fore_l).abs() + 1e-3 {
        let avg = (up_l + fore_l) * 0.5;
        up_l = avg;
        fore_l = avg;
    }
    // EXTENSION SNAP: within the last reach percents the segments ease toward exactly the distance.
    {
        let sum0 = up_l + fore_l;
        if sum0 > 1e-4 && hs_len < sum0 {
            let r = hs_len / sum0;
            let s = ((r - 0.90) * (1.0 / 0.06)).min(1.0);
            if s > 0.0 {
                let f = 1.0 + (r - 1.0) * s;
                up_l *= f;
                fore_l *= f;
            }
        }
    }

    let side_sign = if is_left { 1.0f32 } else { -1.0 };
    let back_ref = [-body_fwd[0], -body_fwd[1], -body_fwd[2]];
    let out_ref = [
        -side_sign * body_right[0],
        -side_sign * body_right[1],
        -side_sign * body_right[2],
    ];
    // CRITICAL anti-forward-bend clamp (the original's combat blend is 0 here: always applied).
    let strip_forward_bend = |dir: &mut V3| {
        let fc = dot3(dir, &body_fwd);
        if fc > 0.0 {
            for k in 0..3 {
                dir[k] -= body_fwd[k] * fc;
            }
        }
        *dir = project_perp(dir, &x_dir);
    };
    let mut o_perp = project_perp(&out_ref, &x_dir);

    // The VRArmIK swivel model: a synthetic symmetric neutral swung onto the target direction, deviated by the zone
    // model in body-normalised coordinates.
    let mut y_dir = [0.0f32; 3];
    let mut y_from_vrarmik = false;
    {
        let dir_n0 = [-x_dir[0], -x_dir[1], -x_dir[2]];
        let mut arm_rest = [0.0f32; 3];
        let mut bend_rest = [0.0f32; 3];
        for k in 0..3 {
            arm_rest[k] = -body_up[k] + 0.15 * body_fwd[k] + 0.10 * out_ref[k];
            bend_rest[k] = -0.90 * body_fwd[k] + 0.35 * out_ref[k] - 0.25 * body_up[k];
        }
        norm3(&mut arm_rest);
        norm3(&mut bend_rest);
        let qsw = quat_from_to(&arm_rest, &dir_n0);
        let rf = quat_rotate_vec(&qsw, &bend_rest);
        let mut ref_p = project_perp(&rf, &x_dir);
        if norm3(&mut ref_p) > 0.2 {
            let ax_len = upper_len + fore_len;
            let v = [
                -hand_to_shoulder[0],
                -hand_to_shoulder[1],
                -hand_to_shoulder[2],
            ];
            let nx = dot3(&v, &body_right) / ax_len;
            let ny = dot3(&v, &body_up) / ax_len;
            let nz = dot3(&v, &body_fwd) / ax_len;
            let inward = nx * (if is_left { 1.0 } else { -1.0 });
            let mut dev = -60.0 * ny;
            let z_gate = (0.6 - nz).max(0.0);
            dev += if ny > 0.0 {
                70.0 * z_gate * ny
            } else {
                -100.0 * z_gate * (-ny)
            };
            let x_t = (inward + 0.1).max(0.0);
            dev += -50.0 * x_t;
            let dev = clamp(dev, -60.0, 25.0);
            let a = dev * 0.01745329252 * (if is_left { 1.0 } else { -1.0 });
            let cxv = cross3(&x_dir, &ref_p);
            let (ca, sa) = (cos(a), sin(a));
            for k in 0..3 {
                y_dir[k] = ref_p[k] * ca + cxv[k] * sa;
            }
            y_from_vrarmik = true;
        }
    }
    if !y_from_vrarmik {
        let mir = if is_left { -1.0f32 } else { 1.0 };
        let dir_n = [-x_dir[0], -x_dir[1], -x_dir[2]];
        let d_c = [
            dot3(&dir_n, &body_right) * mir,
            dot3(&dir_n, &body_fwd),
            dot3(&dir_n, &body_up),
        ];
        let f0 = [0.0f32, 0.0, -1.0];
        let mut t0 = [d_c[0], d_c[1] + 1.0, d_c[2]];
        if norm3(&mut t0) < 1e-3 {
            t0 = d_c;
        }
        let q0 = quat_from_to(&f0, &t0);
        let b_c = quat_rotate_vec(&q0, &[0.0, -1.0, 0.0]);
        let mut b = [0.0f32; 3];
        for k in 0..3 {
            b[k] = body_right[k] * b_c[0] * mir
                + body_fwd[k] * b_c[1]
                + body_up[k] * b_c[2]
                + dir_n[k];
        }
        y_dir = project_perp(&b, &x_dir);
    }
    strip_forward_bend(&mut y_dir);
    if norm3(&mut y_dir) < 0.3 {
        if norm3(&mut o_perp) > 0.3 {
            y_dir = o_perp;
        } else {
            let mut fb = [0.0f32, 0.0, 1.0];
            if x_dir[2].abs() > 0.9 {
                fb = [1.0, 0.0, 0.0];
            }
            y_dir = project_perp(&fb, &x_dir);
            norm3(&mut y_dir);
        }
    }
    // Cross-body swing toward the own side, faded off toward full extension and above the shoulder line.
    let arm_len = up_l + fore_l;
    let reach01 = if arm_len > 1e-4 {
        (hs_len / arm_len).min(1.0)
    } else {
        0.0
    };
    let straight_fade = clamp((reach01 - 0.92) * (1.0 / 0.08), 0.0, 1.0);
    let pole_weight = 1.0 - straight_fade;
    let shoulder_to_hand = [
        -hand_to_shoulder[0],
        -hand_to_shoulder[1],
        -hand_to_shoulder[2],
    ];
    let lateral = dot3(&shoulder_to_hand, &body_right) * side_sign;
    let cross_amount = if lateral > 0.0 {
        lateral / arm_len
    } else {
        0.0
    };
    if norm3(&mut o_perp) > 1e-3 && pole_weight > 0.0 {
        let bend_factor = clamp((0.90 - reach01) * (1.0 / 0.35), 0.0, 1.0);
        let cross_gate = clamp((cross_amount - 0.05) * (1.0 / 0.10), 0.0, 1.0);
        let up_amt = dot3(&shoulder_to_hand, &body_up) / arm_len;
        let h_gate = clamp(1.0 - (up_amt - 0.05) * (1.0 / 0.30), 0.0, 1.0);
        let f = clamp(
            p.swing_gain * cross_gate * bend_factor * pole_weight * h_gate,
            0.0,
            1.0,
        );
        for k in 0..3 {
            y_dir[k] = (1.0 - f) * y_dir[k] + f * o_perp[k];
        }
    }
    strip_forward_bend(&mut y_dir);
    norm3(&mut y_dir);
    // Optional swivel (elbow pole slider), faded by poleWeight.
    {
        let swivel_rad = p.pole_angle * pole_weight;
        if swivel_rad.abs() > 1e-5 {
            let (c, s) = (cos(swivel_rad), sin(swivel_rad));
            let cr = cross3(&x_dir, &y_dir);
            let ad = dot3(&x_dir, &y_dir);
            let mut y2 = [0.0f32; 3];
            for k in 0..3 {
                y2[k] = y_dir[k] * c + cr[k] * s + x_dir[k] * ad * (1.0 - c);
            }
            y_dir = y2;
            norm3(&mut y_dir);
        }
    }
    strip_forward_bend(&mut y_dir);
    if norm3(&mut y_dir) < 1e-3 {
        y_dir = project_perp(&back_ref, &x_dir);
        if norm3(&mut y_dir) < 1e-3 {
            y_dir = project_perp(&out_ref, &x_dir);
            norm3(&mut y_dir);
        }
    }
    // NEAR-EXTENSION RELAX: a nearly straight arm hangs its elbow sag down (and slightly back).
    {
        let rf = ((reach01 - 0.88) * (1.0 / 0.10)).min(1.0);
        if rf > 0.0 {
            let dn = [
                -body_up[0] - 0.3 * body_fwd[0],
                -body_up[1] - 0.3 * body_fwd[1],
                -body_up[2] - 0.3 * body_fwd[2],
            ];
            let mut dn_p = project_perp(&dn, &x_dir);
            if norm3(&mut dn_p) > 1e-3 {
                for k in 0..3 {
                    y_dir[k] = y_dir[k] * (1.0 - rf) + dn_p[k] * rf;
                }
                if norm3(&mut y_dir) < 1e-3 {
                    y_dir = dn_p;
                }
            }
        }
    }
    // F4VR: wristAngle = acos((fore^2 + hs^2 - up^2) / (2*fore*hs)), the triangle's angle AT THE HAND.
    let cos_wrist = clamp(
        (fore_l * fore_l + hs_len * hs_len - up_l * up_l) / (2.0 * fore_l * hs_len),
        -1.0,
        1.0,
    );
    let sin_wrist = sqrt(0.0f32.max(1.0 - cos_wrist * cos_wrist));
    let x_dist = cos_wrist * fore_l;
    let y_dist = sin_wrist * fore_l;

    // The elbow kept a little out from the body (~7 deg).
    let separate_elbow = |bend: &mut V3, weight: f32| {
        let mut o_p = project_perp(&out_ref, &x_dir);
        if norm3(&mut o_p) > 1e-3 {
            let min_out = 0.12f32;
            let d_out = dot3(bend, &o_p);
            if d_out < min_out {
                let correction = weight * (min_out - d_out);
                for k in 0..3 {
                    bend[k] += o_p[k] * correction;
                }
                *bend = project_perp(bend, &x_dir);
                if norm3(bend) < 1e-3 {
                    *bend = o_p;
                }
            }
        }
    };
    let relaxed_elbow_policy = |bend: &mut V3| {
        if !p.relaxed_elbow || y_dist <= 1e-4 {
            return;
        }
        let arm_len_tot = up_l + fore_l;
        if arm_len_tot > 1e-3 {
            let w = clamp(1.0 - hs_len / (0.5 * arm_len_tot), 0.0, 1.0) * 0.75;
            if w > 0.0 {
                let mut rest = [0.0f32; 3];
                for k in 0..3 {
                    rest[k] = 0.30 * out_ref[k] - body_up[k] - 2.0 * body_fwd[k];
                }
                let mut rp = project_perp(&rest, &x_dir);
                if norm3(&mut rp) > 1e-3 {
                    for k in 0..3 {
                        bend[k] = bend[k] * (1.0 - w) + rp[k] * w;
                    }
                    *bend = project_perp(bend, &x_dir);
                    if norm3(bend) < 1e-3 {
                        *bend = rp;
                    }
                }
            }
        }
        let hand_up = dot3(target, &body_up);
        let sh_up = dot3(shoulder, &body_up);
        if hand_up <= sh_up + 0.05 {
            // arm not raised above the shoulder
            let cap_up = if hand_up < sh_up { hand_up } else { sh_up };
            let mut u = project_perp(&body_up, &x_dir);
            let r = norm3(&mut u);
            if r > 1e-3 {
                let base_up = hand_up + x_dist * dot3(&x_dir, &body_up);
                let mut a_max = (cap_up - base_up) / (y_dist * r);
                // A HANGING ARM: the cap holds only as far as it can be met, and never turns an elbow forward.
                let can_meet = clamp((a_max + 1.0) / 0.5, 0.0, 1.0);
                a_max = 1.0 + (a_max - 1.0) * can_meet;
                if a_max < 1.0 {
                    let mut v = cross3(&x_dir, &u);
                    norm3(&mut v);
                    let a = dot3(bend, &u);
                    if a > a_max {
                        let was = *bend;
                        let b = dot3(bend, &v);
                        let mut b_new = sqrt(0.0f32.max(1.0 - a_max * a_max));
                        if b < 0.0 {
                            b_new = -b_new;
                        }
                        for k in 0..3 {
                            bend[k] = u[k] * a_max + v[k] * b_new;
                        }
                        strip_forward_bend(bend);
                        if norm3(bend) < 1e-3 {
                            *bend = was;
                        }
                    }
                }
            }
        }
    };
    separate_elbow(&mut y_dir, 1.0);
    relaxed_elbow_policy(&mut y_dir);
    let mut elbow = [0.0f32; 3];
    for k in 0..3 {
        elbow[k] = target[k] + x_dir[k] * x_dist + y_dir[k] * y_dist;
    }
    if !elbow.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some(ArmSolve {
        elbow,
        upper_len: up_l,
        fore_len: fore_l,
        reach: reach01,
    })
}

/// The elbow placed, the rotation (shortest arc) that turns the upper arm's rest direction onto shoulder->elbow and
/// the forearm's onto elbow->hand; the caller composes them with the bones' current rotations.
pub fn segment_turns(
    shoulder: &V3,
    elbow: &V3,
    target: &V3,
    cur_upper_dir: &V3,
    cur_fore_dir: &V3,
) -> ([f32; 4], [f32; 4]) {
    let mut up = sub3(elbow, shoulder);
    let mut fore = sub3(target, elbow);
    norm3(&mut up);
    norm3(&mut fore);
    (
        quat_from_to(cur_upper_dir, &up),
        quat_from_to(cur_fore_dir, &fore),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // z up, y forward, x right (the title's model space).
    const BODY: Body = Body {
        right: [1.0, 0.0, 0.0],
        up: [0.0, 0.0, 1.0],
        fwd: [0.0, 1.0, 0.0],
    };

    fn dist(a: &V3, b: &V3) -> f32 {
        let d = sub3(a, b);
        sqrt(dot3(&d, &d))
    }

    #[test]
    fn segments_keep_their_lengths_within_reach() {
        let sh = [0.18, 0.0, 1.45];
        for t in [
            [0.25, 0.35, 1.2],
            [0.0, 0.4, 1.5],
            [0.35, 0.2, 0.95],
            [-0.05, 0.3, 1.3],
        ] {
            let s = solve_arm(&sh, &t, 0.30, 0.27, &BODY, false, &ArmParams::default()).unwrap();
            assert!(
                (dist(&sh, &s.elbow) - s.upper_len).abs() < 2e-3,
                "upper {t:?}"
            );
            assert!((dist(&s.elbow, &t) - s.fore_len).abs() < 2e-3, "fore {t:?}");
        }
    }

    #[test]
    fn a_hand_ahead_bends_the_elbow_down_and_never_forward_of_the_hand_line() {
        let sh = [0.18, 0.0, 1.45];
        let t = [0.22, 0.35, 1.25];
        let s = solve_arm(&sh, &t, 0.30, 0.27, &BODY, false, &ArmParams::default()).unwrap();
        let mid = [
            (sh[0] + t[0]) * 0.5,
            (sh[1] + t[1]) * 0.5,
            (sh[2] + t[2]) * 0.5,
        ];
        assert!(
            s.elbow[2] < mid[2],
            "elbow below the shoulder-hand line: {:?}",
            s.elbow
        );
        // the right elbow points out (to the right) rather than across the body
        assert!(
            s.elbow[0] > mid[0] - 0.01,
            "elbow not inward: {:?}",
            s.elbow
        );
    }

    #[test]
    fn past_full_reach_the_arm_stretches_straight() {
        let sh = [0.18, 0.0, 1.45];
        let t = [0.18, 0.8, 1.45];
        let s = solve_arm(&sh, &t, 0.30, 0.27, &BODY, false, &ArmParams::default()).unwrap();
        assert!((s.upper_len + s.fore_len - 0.8).abs() < 1e-3);
        assert!((s.reach - 1.0).abs() < 1e-6);
        assert!(dist(&s.elbow, &[0.18, 0.8 * 0.30 / 0.57 + 0.0, 1.45]) < 0.02);
    }

    #[test]
    fn left_mirrors_right() {
        let r = solve_arm(
            &[0.18, 0.0, 1.45],
            &[0.25, 0.35, 1.2],
            0.30,
            0.27,
            &BODY,
            false,
            &ArmParams::default(),
        )
        .unwrap();
        let l = solve_arm(
            &[-0.18, 0.0, 1.45],
            &[-0.25, 0.35, 1.2],
            0.30,
            0.27,
            &BODY,
            true,
            &ArmParams::default(),
        )
        .unwrap();
        assert!(
            (r.elbow[0] + l.elbow[0]).abs() < 1e-3
                && (r.elbow[1] - l.elbow[1]).abs() < 1e-3
                && (r.elbow[2] - l.elbow[2]).abs() < 1e-3
        );
    }

    #[test]
    fn degenerate_input_is_refused() {
        assert!(
            solve_arm(
                &[0.0; 3],
                &[0.0; 3],
                0.3,
                0.27,
                &BODY,
                false,
                &ArmParams::default()
            )
            .is_none()
        );
        assert!(
            solve_arm(
                &[0.0; 3],
                &[0.1, 0.0, 0.0],
                0.0,
                0.27,
                &BODY,
                false,
                &ArmParams::default()
            )
            .is_none()
        );
        assert!(
            solve_arm(
                &[0.0; 3],
                &[f32::NAN, 0.0, 0.0],
                0.3,
                0.27,
                &BODY,
                false,
                &ArmParams::default()
            )
            .is_none()
        );
    }

    #[test]
    fn protraction_only_for_a_far_forward_reach() {
        let base = [0.18, 0.0, 1.45];
        assert_eq!(
            shoulder_protraction(&base, &[0.2, 0.3, 1.3], &BODY, 0.57, false),
            [0.0; 3]
        );
        let d = shoulder_protraction(&base, &[0.18, 0.6, 1.45], &BODY, 0.57, false);
        assert!(
            (d[1] - 0.06).abs() < 1e-5 && (d[0] - 0.015).abs() < 1e-5,
            "{d:?}"
        );
    }
}
