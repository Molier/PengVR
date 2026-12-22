// Adapted from egaliTechnology/larp-vr crates/larp-hle/src/arm_ik.rs at 9ead949 (GPL-3.0), itself adapted from
// kestrel-next (GPL-3.0-or-later). `solve` is upstream lines 596-625, `share_roll` lines 627-646; their unit tests
// `elbow_plane_survives_pose_switch` (:1201) and `roll_reaches_both_segments_without_changing_reach_or_hand` (:1178)
// are ported below with the same poses. `qmul`/`conj`/`unit` are our `qmath` helpers.
// VI-XR changes: none to the arithmetic; the bone-palette reads/writes around it stay with the host.
//! Model-space two-bone IK and wrist twist sharing for a skeletal rig whose joint poses are known in model space.
//!
//! Unlike [`super::ik::solve_arm`] (the VRArmIK swivel model our engine-side arm uses), this is upstream's rig
//! solver: it takes the three joints as they are animated, moves the shoulder a little (forward at full extension,
//! back when the animation pushes it into the tracked wrist, never stretching a limb), and places the elbow in a
//! pose-independent plane biased outward and down. [`share_roll`] then spreads a hand's twist onto the forearm and,
//! to a lesser degree, the upper arm, with a periodic limit on extreme rolls.

use super::aim::normalize;
use super::qmath::{dot3, quat_conj, quat_mul, quat_norm};

pub type V3 = [f32; 3];
pub type Q = [f32; 4];

fn sub(a: &V3, b: &V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: &V3, b: &V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: &V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn length(a: &V3) -> f32 {
    dot3(a, a).sqrt()
}

/// Accepted rest segment lengths, metres (`arm_ik.rs:599`).
const SEGMENT_MIN_M: f32 = 0.05;
const SEGMENT_MAX_M: f32 = 0.65;
/// Shoulder advance at full extension, cap 0.12 m (`arm_ik.rs:605`).
const EXTENSION_MAX_M: f32 = 0.12;
/// Shoulder retreat when the animation pushes into the tracked hand, cap 0.09 m (`arm_ik.rs:606`).
const RETREAT_MAX_M: f32 = 0.09;
/// Roll share weights: forearm 1.0, upper arm 0.30 (`arm_ik.rs:640`).
const UPPER_ROLL_WEIGHT: f32 = 0.30;
const LOWER_ROLL_WEIGHT: f32 = 1.0;

/// `arm_ik.rs:596-625` (`solve`): given the animated joints `[shoulder, elbow, wrist]` and the tracked wrist goal,
/// all in model space, the solved `[shoulder, elbow, wrist]`. None when a segment length is implausible (outside
/// 0.05..0.65 m), the segment lengths are degenerate, or the goal sits on the shoulder.
pub fn solve(joints: [V3; 3], goal: V3) -> Option<[V3; 3]> {
    solve_with(joints, goal, |_| None)
}

/// [`solve`] with the elbow on the side `side_of` gives for the arm's direction, where it gives one (VI-XR).
pub fn solve_with([s, e, w]: [V3; 3], goal: V3, side_of: impl Fn(V3) -> Option<V3>) -> Option<[V3; 3]> {
    let a = length(&sub(&e, &s));
    let b = length(&sub(&w, &e));
    if ![a, b]
        .iter()
        .all(|x| (SEGMENT_MIN_M..SEGMENT_MAX_M).contains(x))
    {
        return None;
    }
    let dir = normalize(sub(&goal, &s))?;
    let reach = length(&sub(&goal, &s));
    // Small shoulder excursion at full extension, never stretch a limb.
    // Let the shoulder retreat slightly when the animation pushes it
    // into the tracked wrist, keeping a minimum comfortable bend radius.
    let extension = (reach - a - b + 0.001).clamp(0.0, EXTENSION_MAX_M);
    let retreat = (0.42 * (a + b) - reach).clamp(0.0, RETREAT_MAX_M);
    let shoulder = add(&s, &scale(&dir, extension - retreat));
    let d = length(&sub(&goal, &shoulder)).clamp((a - b).abs() + 0.001, a + b - 0.001);
    let pole = |v: &V3| normalize(sub(v, &scale(&dir, dot3(v, &dir))));
    // A straight or folded animation has an unstable elbow plane.
    // Bias toward the actor's outside and down, independently of that clip.
    let side = if s[0] > 0.0 { 1.0 } else { -1.0 };
    let bend = side_of(dir).or_else(|| pole(&[side * 0.62, -0.24, -1.0])).or_else(|| pole(&[side, 0.0, 0.0]))?;
    let along = (a * a + d * d - b * b) / (2.0 * d);
    let height = (a * a - along * along).max(0.0).sqrt();
    Some([
        shoulder,
        add(&shoulder, &add(&scale(&dir, along), &scale(&bend, height))),
        add(&shoulder, &scale(&dir, d)),
    ])
}

/// `arm_ik.rs:627-646` (`share_roll`): `turns` are the three absolute segment turns `[upper, fore, hand]` (model
/// space, hand keeping the tracked transform) for joints `[shoulder, elbow, wrist]`. The hand's twist about the
/// forearm axis, with its reach swing removed, is spread onto the forearm (weight 1.0) and the upper arm (0.30)
/// with a periodic limit on extreme rolls; the hand turn is left untouched. None when a segment is degenerate.
pub fn share_roll(turns: &mut [Q; 3], [s, e, w]: [V3; 3]) -> Option<()> {
    let lower = normalize(sub(&w, &e))?;
    let upper = normalize(sub(&e, &s))?;
    // Remove the forearm's reach swing, then project the remaining
    // quaternion onto its long axis. Pure wrist flexion has no twist.
    let diff = quat_mul(&turns[2], &quat_conj(&turns[1]));
    let [x, y, z, real] = diff;
    let axial = dot3(&[x, y, z], &lower);
    let norm = axial * axial + real * real;
    // Smoothly limit extreme rolls. This periodic response is identical
    // for q and -q and has no discontinuity at a half turn.
    let sin = 2.0 * axial * real / norm.max(0.05);
    let cos = (real * real - axial * axial) / norm.max(0.05);
    let roll = sin * (1.20 - 0.40 * cos);
    for (i, axis, weight) in [
        (0, &upper, UPPER_ROLL_WEIGHT),
        (1, &lower, LOWER_ROLL_WEIGHT),
    ] {
        let (sn, cs) = (0.5 * weight * roll).sin_cos();
        let [a, b, c] = scale(axis, sn);
        let mut q = quat_mul(&[a, b, c, cs], &turns[i]);
        quat_norm(&mut q);
        turns[i] = q;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::qmath::quat_rotate_vec;

    fn close(a: V3, b: V3) -> bool {
        length(&sub(&a, &b)) < 1e-4
    }

    /// `arm_ik.rs:1201-1216` (`elbow_plane_survives_pose_switch`).
    #[test]
    fn elbow_plane_survives_pose_switch() {
        for side in [-1.0f32, 1.0] {
            let s = [0.19 * side, 0.0, 1.4];
            let w = [s[0], 0.4, 1.4];
            let goal = [s[0], 0.18, 1.4];
            let pose = |x: f32| solve([s, [s[0] + x, 0.2, 1.4], w], goal).unwrap();
            let a = pose(-0.2);
            let b = pose(0.2);
            assert!(close(a[1], b[1]), "{:?} {:?}", a[1], b[1]);
            assert!(close(a[2], goal));
            assert!(a[1][2] < s[2] && (a[1][0] - s[0]) * side > 0.0);
            assert!(a[0][1] < 0.0);
        }
    }

    /// `arm_ik.rs:1267-1285` (`lengths_preserved_across_near_far_and_crossed_targets`).
    #[test]
    fn lengths_preserved_across_near_far_and_crossed_targets() {
        let old = [[0.2, 0.0, 1.3], [0.35, 0.0, 1.04], [0.25, 0.3, 1.12]];
        for i in -100..100 {
            let target = [i as f32 * 0.006, 0.3, 1.25];
            let new = solve(old, target).unwrap();
            for j in 0..2 {
                assert!(
                    (length(&sub(&old[j], &old[j + 1])) - length(&sub(&new[j], &new[j + 1]))).abs()
                        < 0.0001
                );
            }
            assert!(length(&sub(&new[0], &old[0])) <= 0.12001);
            if length(&sub(&target, &old[0])) < 0.7 {
                assert!(close(target, new[2]));
            }
        }
        assert!(solve(old, [f32::NAN; 3]).is_none());
        assert!(solve([[0.0; 3]; 3], [1.0; 3]).is_none());
    }

    #[test]
    fn shoulder_retreats_when_the_animation_pushes_into_the_hand_never_stretches() {
        let s = [0.2, 0.0, 1.4];
        let old = [s, [0.2, 0.02, 1.13], [0.2, 0.28, 1.13]];
        let goal = [0.2, 0.15, 1.25];
        let a = length(&sub(&old[1], &old[0]));
        let b = length(&sub(&old[2], &old[1]));
        let reach = length(&sub(&goal, &old[0]));
        let new = solve(old, goal).unwrap();
        // Retreat: 0.42 * (a+b) - reach, capped at 0.09 m, moves the shoulder back along -dir.
        let expected_back = (0.42 * (a + b) - reach).clamp(0.0, 0.09);
        assert!(expected_back > 0.001, "pose must trigger a retreat");
        let back = length(&sub(&old[0], &new[0]));
        assert!(
            (back - expected_back).abs() < 2e-4,
            "retreat {back} vs {expected_back}"
        );
        // Segments keep their animated lengths (d clamped inside |a-b|..a+b).
        assert!((length(&sub(&new[1], &new[0])) - a).abs() < 1e-3);
        assert!((length(&sub(&new[2], &new[1])) - b).abs() < 1e-3);
        // A far goal advances the shoulder at most 12 cm.
        let far = [0.2, 1.2, 1.4];
        let new = solve(old, far).unwrap();
        assert!((length(&sub(&new[0], &old[0])) - 0.12).abs() < 1e-4);
    }

    #[test]
    fn degenerate_goals_and_implausible_segments_are_refused() {
        let old = [[0.2, 0.0, 1.3], [0.35, 0.0, 1.04], [0.25, 0.3, 1.12]];
        // Goal on the shoulder.
        assert!(solve(old, old[0]).is_none());
        // Short segments (outside 0.05..0.65 m).
        assert!(
            solve(
                [[0.0; 3], [0.01, 0.0, 0.0], [0.02, 0.0, 0.0]],
                [0.0, 0.1, 0.0]
            )
            .is_none()
        );
        // NaN goal.
        assert!(solve(old, [f32::NAN, 0.0, 0.0]).is_none());
    }

    /// `arm_ik.rs:1178-1199` (`roll_reaches_both_segments_without_changing_reach_or_hand`).
    #[test]
    fn roll_reaches_both_segments_without_changing_reach_or_hand() {
        let id = [0.0, 0.0, 0.0, 1.0];
        for side in [-1.0f32, 1.0] {
            let arm = [[0.0; 3], [side, 0.0, 0.0], [side, 1.0, 0.0]];
            for sign in [-1.0f32, 1.0] {
                let k = sign * core::f32::consts::FRAC_1_SQRT_2;
                let hand = [0.0, side * k, 0.0, k];
                let mut turns = [id, id, hand];
                share_roll(&mut turns, arm).unwrap();
                assert_eq!(turns[2], hand);
                assert!(close(quat_rotate_vec(&turns[0], &arm[1]), arm[1]));
                assert!(close(
                    quat_rotate_vec(&turns[1], &[0.0, 1.0, 0.0]),
                    [0.0, 1.0, 0.0]
                ));
                let normal = [0.0, 0.0, 1.0];
                assert!(quat_rotate_vec(&turns[0], &normal)[1] < -0.3);
                assert!(quat_rotate_vec(&turns[1], &normal)[0] * side > 0.9);
            }
            let mut flex = [id, id, [0.6, 0.0, 0.0, 0.8]];
            share_roll(&mut flex, arm).unwrap();
            assert_eq!(flex[..2], [id, id]);
        }
    }

    #[test]
    fn share_roll_refuses_degenerate_segments_and_stays_finite() {
        let id = [0.0, 0.0, 0.0, 1.0];
        let mut turns = [id, id, id];
        assert!(share_roll(&mut turns, [[0.0; 3], [0.0; 3], [1.0, 0.0, 0.0]]).is_none());
        assert!(share_roll(&mut turns, [[0.0; 3], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]).is_none());
        // Near-half-turn hand roll: periodic limit keeps both turns finite.
        let mut turns = [id, id, [1.0, 0.0, 0.0, 0.0001]];
        share_roll(&mut turns, [[0.0; 3], [0.0, 0.0, 1.0], [0.0, 1.0, 1.0]]).unwrap();
        assert!(turns.iter().all(|q| q.iter().all(|v| v.is_finite())));
    }
}
