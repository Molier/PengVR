// The rules and numbers of the Source engine, which Titanfall 2 is built on, as ValveSoftware/source-sdk-2013 at 20709ee has
// them (behaviour and numbers; written anew): src/game/server/player.cpp `CBasePlayer::GetAutoaimScore` (a target is a disc
// across the line of aim; its share is 1 at the middle and 0 at the rim, 1 - r²/R²), `AutoaimDeflection` (the best share
// wins, nothing past `autoaim_max_deflect`, a straight hit is left alone), `autoaim_max_dist` (2160 inches) and
// src/game/server/baseentity.cpp `GetAutoAimRadius` (24 inches, 48 with a pad). In place of its stick damping
// (src/game/client/in_joystick.cpp `AutoAimDampening`), which a hand has none of, the aim goes slower than the hand inside
// the disc: how much slower is ours.
//! The gun sticks a little to people: near one the aim follows the hand at a part of its speed, so it lingers there.

use super::qmath::{cross3, dot3, quat_mul, quat_rotate_vec};

pub type V3 = [f32; 3];
pub type Q = [f32; 4];

/// 48 and 24 inches.
const DISC_M: [f32; 2] = [1.2192, 0.6096];
/// 2160 inches.
const FAR_M: f32 = 54.864;
/// Nearer than this the hand needs no help and a small step is a large angle.
const NEAR_M: f32 = 1.5;
/// The cosine 0.99.
const MOST_OFF_DEG: f32 = 8.11;
/// The aim is never further from the hand than this.
const MOST_DEG: f32 = 1.5;
/// So near the middle of a body the round hits by itself.
const BODY_M: f32 = 0.12;
/// Seconds in which the help follows a change of target.
const EASE_S: f32 = 0.08;

/// Someone to hit, from the head, in the room's axes and metres: the middle of the chest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub id: u64,
    pub at: V3,
}

/// The help as it is now: a turn of the gun, by its axis times the angle, and whom it is for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Help {
    turn: V3,
    pub on: Option<u64>,
}

fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}

fn length(a: V3) -> f32 {
    dot3(&a, &a).sqrt()
}

/// How far the aim is turned toward `at`, and the target's share: `way` is a unit vector.
fn pull(from: V3, way: V3, at: V3, sighted: bool, strength: f32) -> Option<(V3, f32)> {
    let to = sub(at, from);
    let far = length(to);
    let ahead = dot3(&to, &way);
    if !(NEAR_M..FAR_M).contains(&far) || ahead <= 0.0 {
        return None;
    }
    // The nearest point of the line of aim, as the donor measures it.
    let beside = length(sub(to, way.map(|c| c * ahead)));
    let disc = DISC_M[usize::from(sighted)].min(ahead * MOST_OFF_DEG.to_radians().tan());
    let share = 1.0 - (beside / disc).powi(2);
    if share <= 0.0 {
        return None;
    }
    let off = (beside - BODY_M).max(0.0).atan2(ahead);
    let angle = (off * share * strength).min(MOST_DEG.to_radians());
    let axis = cross3(&way, &to);
    let n = length(axis);
    Some((if n > 1e-6 { axis.map(|c| c / n * angle) } else { [0.0; 3] }, share))
}

impl Help {
    /// The gun's orientation with the help in it. `from`: the muzzle from the head; `strength`: 0 none, 1 the aim would
    /// stand still at a body's middle. `sighted`: aimed by its sights, where the donor's narrower disc is enough.
    pub fn step(&mut self, gun: Q, from: V3, people: &[Target], sighted: bool, strength: f32, dt: f32) -> Q {
        let way = quat_rotate_vec(&gun, &[0.0, 0.0, -1.0]);
        let best = people
            .iter()
            .filter_map(|t| pull(from, way, t.at, sighted, strength.clamp(0.0, 0.9)).map(|(turn, share)| (t.id, turn, share)))
            .max_by(|a, b| a.2.total_cmp(&b.2));
        self.on = best.map(|(id, ..)| id);
        let goal = best.map_or([0.0; 3], |(_, turn, _)| turn);
        let k = 1.0 - (-dt.clamp(0.0, 0.1) / EASE_S).exp();
        self.turn = std::array::from_fn(|i| self.turn[i] + (goal[i] - self.turn[i]) * k);
        let angle = length(self.turn);
        if !angle.is_finite() {
            self.turn = [0.0; 3];
            return gun;
        }
        if angle < 1e-6 {
            return gun;
        }
        let (s, c) = (angle * 0.5).sin_cos();
        let turn = self.turn.map(|v| v / angle * s);
        quat_mul(&[turn[0], turn[1], turn[2], c], &gun)
    }

    pub fn degrees(&self) -> f32 {
        length(self.turn).to_degrees()
    }
}

/// How the controller is turned to have the gun point along `wanted` when the hand meant that: pitch and yaw to add, degrees.
/// `None` when they are too far off to be a natural hold.
pub fn hold_of(controller: Q, wanted: V3) -> Option<[f32; 2]> {
    const MOST: f32 = 40.0;
    let back = [-controller[0], -controller[1], -controller[2], controller[3]];
    let own = quat_rotate_vec(&back, &wanted);
    let yaw = (-own[0]).atan2(-own[2]).to_degrees();
    let pitch = own[1].atan2(own[0].hypot(own[2])).to_degrees();
    (pitch.abs() <= MOST && yaw.abs() <= MOST).then_some([pitch, yaw])
}

/// The turn that [`hold_of`]'s pitch and yaw are, in the controller's own axes: after the controller's orientation.
pub fn hold_turn([pitch, yaw]: [f32; 2]) -> Q {
    let half = |deg: f32| (deg.to_radians() * 0.5).sin_cos();
    let ((sy, cy), (sp, cp)) = (half(yaw), half(pitch));
    quat_mul(&[0.0, sy, 0.0, cy], &[sp, 0.0, 0.0, cp])
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::qmath::quat_from_to;

    fn aimed(deg: f32) -> Q {
        hold_turn([0.0, deg])
    }

    fn yaw(q: Q) -> f32 {
        let d = quat_rotate_vec(&q, &[0.0, 0.0, -1.0]);
        (-d[0]).atan2(-d[2]).to_degrees()
    }

    fn settled(deg: f32, people: &[Target], sighted: bool) -> (f32, Help) {
        let mut help = Help::default();
        let mut out = aimed(deg);
        for _ in 0..200 {
            out = help.step(aimed(deg), [0.0; 3], people, sighted, 0.5, 1.0 / 90.0);
        }
        (yaw(out), help)
    }

    #[test]
    fn the_aim_lingers_near_someone_and_is_the_hands_elsewhere() {
        let someone = [Target { id: 7, at: [0.0, 0.0, -10.0] }];
        let at = |deg| settled(deg, &someone, false).0;
        assert!((at(0.0)).abs() < 1e-3);
        assert!((at(0.5) - 0.5).abs() < 0.01, "on the body nothing is added: {}", at(0.5));
        assert!((1.0..1.95).contains(&at(2.0)), "{}", at(2.0));
        assert!((at(9.0) - 9.0).abs() < 1e-3, "out of the disc");
        assert_eq!(settled(9.0, &someone, false).1.on, None);
        // Never back past what the hand did before, never more than the most.
        let sweep: Vec<f32> = (0..90).map(|i| at(i as f32 * 0.1)).collect();
        assert!(sweep.array_windows().all(|[a, b]| b > a), "{sweep:?}");
        assert!((0..90).all(|i| (sweep[i] - i as f32 * 0.1).abs() <= MOST_DEG + 1e-3));
    }

    #[test]
    fn the_nearest_to_the_line_wins_and_who_is_behind_or_far_is_nobody() {
        let people = [Target { id: 1, at: [-0.8, 0.0, -12.0] }, Target { id: 2, at: [0.4, 0.0, -12.0] }];
        assert_eq!(settled(0.0, &people, false).1.on, Some(2));
        for at in [[0.0, 0.0, 10.0], [0.0, 0.0, -80.0], [0.0, 0.0, -1.0]] {
            assert_eq!(settled(0.0, &[Target { id: 3, at }], false).1, Help::default());
        }
        assert_eq!(settled(4.5, &[Target { id: 1, at: [0.0, 0.0, -10.0] }], true).1.on, None, "the sights' disc is half as wide");
    }

    #[test]
    fn the_help_comes_and_goes_without_a_jump() {
        let mut help = Help::default();
        let people = [Target { id: 1, at: [0.0, 0.0, -10.0] }];
        let mut was = 0.0;
        for i in 0..60 {
            help.step(aimed(2.5), [0.0; 3], if i < 30 { &people } else { &[] }, false, 0.5, 1.0 / 90.0);
            assert!((help.degrees() - was).abs() < 0.2, "{} after {was}", help.degrees());
            was = help.degrees();
        }
        assert!(was < 0.05);
    }

    #[test]
    fn a_natural_hold_is_taken_out_and_an_odd_one_is_refused() {
        // The controller points 20 degrees over and 5 to the left of what the hand means.
        let wanted = quat_rotate_vec(&aimed(30.0), &[0.0, 0.0, -1.0]);
        let controller = quat_mul(&quat_from_to(&[0.0, 0.0, -1.0], &wanted), &quat_mul(&aimed(5.0), &hold_turn([20.0, 0.0])));
        let hold = hold_of(controller, wanted).unwrap();
        assert!((hold[0] + 20.0).abs() < 1.0, "{hold:?}");
        let gun = quat_mul(&controller, &hold_turn(hold));
        assert!(dot3(&quat_rotate_vec(&gun, &[0.0, 0.0, -1.0]), &wanted) > 0.99999);
        assert_eq!(hold_of([0.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0]), None);
        assert_eq!(hold_of([0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0]), None);
    }
}
