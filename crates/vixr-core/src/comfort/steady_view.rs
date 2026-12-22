// Translated from jokinclown1's gta6-vr-mod, src/vrprobe.c at 7f11c8d (MIT License, Copyright (c) 2026 jokinclown1):
// `va_step` with its v114 height ("the view keeps its place when the gun hand moves"). The numbers are its own. VI-XR
// changes: places come relative to the body, so they stay exact far from the map's origin; the crouch's put-back goes
// in before the smoothing, as its v184 (DP84) does; no title memory here. See THIRD-PARTY.md.
//! The view's place over the body, held still while the character moves its head about.
//!
//! The title's first-person camera sits on the character's head bone, and the character bends and turns its upper body
//! towards its aim. While a hand leads the aim, the head, and the view with it, swings about as the hand moves; walking
//! bobs it. Everything drawn at the hands hangs from that camera, so the world seems to float behind steady arms.
//!
//! ```text
//! level place   the body's place + the head's usual offset from it: a slow average in the body's own axes, laid out
//!               along the heading the picture is drawn from
//! height        the body's height + the camera's over it, smoothed
//! ```
//!
//! The wearer's own movements are added after this. When the camera is far from that place (rolling, falling, climbing)
//! it is left as it is. Metres, seconds, the title's axes (Z up).

#![forbid(unsafe_code)]

/// The time the head's usual offset is averaged over.
const USUAL_S: f32 = 2.0;
/// The height's smoothing, how far it may trail, and the change that is another posture and not a bob.
const HEIGHT_S: f32 = 0.12;
const HEIGHT_BEHIND_M: f32 = 0.3;
const HEIGHT_JUMP_M: f32 = 1.5;
/// A camera further than this from the body's axis is not at its head.
const AT_HEAD_M: f32 = 0.9;
/// Held whole up to the first, not at all from the second on.
const HOLD_M: [f32; 2] = [0.4, 0.6];
const GLIDE_S: f32 = 0.3;

/// One frame of the title.
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    /// The title's camera from the body's place, in the world's axes.
    pub camera: [f32; 3],
    /// The body's own right and ahead, in the world's axes.
    pub body: [[f32; 3]; 2],
    /// Right and ahead of the heading the picture is drawn from.
    pub view: [[f32; 3]; 2],
    /// The character stands as it aims, with its head elsewhere over its feet.
    pub aims: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SteadyView {
    /// Not aiming, and aiming; each with the seconds it was learnt for: its v129.
    usual: [Option<([f32; 2], f32)>; 2],
    /// How far the shown place has gone over to the aiming one.
    aiming: f32,
    height: Option<f32>,
    weight: f32,
}

fn level(v: [f32; 3]) -> Option<[f32; 2]> {
    let n = v[0].hypot(v[1]);
    (n.is_finite() && n >= 0.5).then(|| [v[0] / n, v[1] / n])
}

impl SteadyView {
    /// What to add to the camera's place. `seen` is `None` where the view is the title's: in a vehicle, in a scene.
    pub fn step(&mut self, seen: Option<Seen>, dt: f32) -> [f32; 3] {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        let glide = if seen.is_some() { dt } else { -dt };
        self.weight = (self.weight + glide / GLIDE_S).clamp(0.0, 1.0);
        let Some(seen) = seen else {
            if self.weight <= 0.0 {
                *self = Self::default();
            }
            return [0.0; 3];
        };
        let [x, y, z] = seen.camera;
        let axes = [seen.body[0], seen.body[1], seen.view[0], seen.view[1]].map(level);
        // Lying or tipped over, or the camera is not at this body's head.
        let [Some(right), Some(ahead), Some(view_right), Some(view_ahead)] = axes else { return [0.0; 3] };
        if !(x.hypot(y) <= AT_HEAD_M && z.is_finite()) {
            return [0.0; 3];
        }
        let now = [x * right[0] + y * right[1], x * ahead[0] + y * ahead[1]];
        let first = self.usual == [None; 2];
        let (was, age) = self.usual[usize::from(seen.aims)].unwrap_or((now, 0.0));
        // The mean of what there is until it is `USUAL_S` old, then the slow average.
        let share = if age < USUAL_S { dt / (age + dt).max(1e-4) } else { 1.0 - (-dt / USUAL_S).exp() };
        self.usual[usize::from(seen.aims)] = Some((std::array::from_fn(|i| was[i] + (now[i] - was[i]) * share), age + dt));
        let to = if seen.aims { dt } else { -dt } / GLIDE_S;
        self.aiming = if first { f32::from(u8::from(seen.aims)) } else { (self.aiming + to).clamp(0.0, 1.0) };
        let over = self.aiming * self.aiming * (3.0 - 2.0 * self.aiming);
        let [rest, aimed] = [0, 1].map(|i| self.usual[i].or(self.usual[1 - i]).map_or(now, |(at, _)| at));
        let usual: [f32; 2] = std::array::from_fn(|i| rest[i] + (aimed[i] - rest[i]) * over);
        let by: [f32; 2] =
            std::array::from_fn(|i| usual[0] * view_right[i] + usual[1] * view_ahead[i] - seen.camera[i]);
        let off = by[0].hypot(by[1]);
        let held = ((HOLD_M[1] - off) / (HOLD_M[1] - HOLD_M[0])).clamp(0.0, 1.0);
        let hold = self.weight * self.weight * (3.0 - 2.0 * self.weight) * held;
        let height = match self.height {
            Some(h) if (z - h).abs() <= HEIGHT_JUMP_M => {
                (h + (z - h) * (1.0 - (-dt / HEIGHT_S).exp())).clamp(z - HEIGHT_BEHIND_M, z + HEIGHT_BEHIND_M)
            }
            _ => z,
        };
        self.height = Some(height);
        [by[0] * hold, by[1] * hold, (height - z) * hold]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 45.0;
    const NORTH: [[f32; 3]; 2] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];

    fn turned(deg: f32) -> [[f32; 3]; 2] {
        let (s, c) = deg.to_radians().sin_cos();
        [[c, s, 0.0], [-s, c, 0.0]]
    }
    /// The head 10 cm ahead of the body's axis, in the body's own axes.
    fn head(body: [[f32; 3]; 2], z: f32) -> [f32; 3] {
        [body[1][0] * 0.1, body[1][1] * 0.1, z]
    }
    fn settled() -> SteadyView {
        let mut view = SteadyView::default();
        for _ in 0..200 {
            view.step(Some(Seen { camera: head(NORTH, 0.7), body: NORTH, view: NORTH, aims: false }), DT);
        }
        view
    }

    #[test]
    fn a_body_that_turns_to_the_hand_does_not_carry_the_view_along() {
        let mut view = settled();
        let mut most = 0.0f32;
        for i in 0..45 {
            // The body turns 60 degrees to the hand and leans 15 cm over; the picture's heading stays.
            let body = turned(60.0 * i as f32 / 44.0);
            let mut camera = head(body, 0.7);
            camera[0] -= 0.15 * i as f32 / 44.0;
            let by = view.step(Some(Seen { camera, body, view: NORTH, aims: false }), DT);
            let at = [camera[0] + by[0], camera[1] + by[1]];
            most = most.max(at[0].hypot(at[1] - 0.1));
        }
        // The camera itself went 24 cm.
        assert!(most < 0.05, "{most}");
    }

    #[test]
    fn the_steps_bob_is_taken_off_and_a_fall_is_followed() {
        let mut view = settled();
        let mut span = [f32::MAX, f32::MIN];
        for i in 0..90 {
            // 5 cm up and down, twice a second and a bit.
            let z = 0.7 + 0.05 * (i as f32 * DT * 15.0).sin();
            let by = view.step(Some(Seen { camera: head(NORTH, z), body: NORTH, view: NORTH, aims: false }), DT);
            if i > 20 {
                span = [span[0].min(z + by[2]), span[1].max(z + by[2])];
            }
        }
        assert!(span[1] - span[0] < 0.06, "{span:?}");
        // The body's own fall is not in the camera's height over it: nothing to trail.
        assert!(settled().step(Some(Seen { camera: head(NORTH, 0.7), body: NORTH, view: NORTH, aims: false }), DT)[2].abs() < 1e-3);
    }

    #[test]
    fn a_camera_away_from_the_head_is_the_titles() {
        let mut view = settled();
        for camera in [[0.8, 0.1, 0.7], [2.0, 0.0, 0.7], [f32::NAN, 0.0, 0.7]] {
            assert_eq!(view.step(Some(Seen { camera, body: NORTH, view: NORTH, aims: false }), DT)[..2], [0.0, 0.0], "{camera:?}");
        }
        let lying = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        assert_eq!(view.step(Some(Seen { camera: [0.1, 0.1, 0.2], body: lying, view: NORTH, aims: false }), DT), [0.0; 3]);
    }

    #[test]
    fn it_glides_in_and_forgets_when_it_is_not_wanted() {
        let mut view = SteadyView::default();
        let lean = Seen { camera: [0.0, 0.1, 0.7], body: NORTH, view: turned(90.0), aims: false };
        let first = view.step(Some(lean), DT);
        assert!(first[0].hypot(first[1]) < 0.01, "{first:?}");
        for _ in 0..20 {
            view.step(Some(lean), DT);
        }
        assert!(view.step(Some(lean), DT)[1] < -0.05);
        for _ in 0..20 {
            assert_eq!(view.step(None, DT), [0.0; 3]);
        }
        assert_eq!(view, SteadyView::default());
    }

    #[test]
    fn the_place_over_the_feet_is_learnt_apart_for_aiming() {
        let mut view = SteadyView::default();
        let place = |aims: bool| if aims { [0.0, 0.26, 0.7] } else { [0.0, 0.1, 0.7] };
        let mut shown = |aims: bool, frames: usize| {
            (0..frames).map(|_| {
                let camera = place(aims);
                camera[1] + view.step(Some(Seen { camera, body: NORTH, view: NORTH, aims }), DT)[1]
            }).collect::<Vec<_>>()
        };
        shown(false, 200);
        shown(true, 200);
        // Both known: half a second later it is there, and stays.
        for (aims, at) in [(false, 0.1), (true, 0.26), (false, 0.1)] {
            let seen = shown(aims, 60);
            assert!(seen[22..].iter().all(|y| (y - at).abs() < 0.005), "{seen:?}");
            assert!(seen.windows(2).all(|w| (w[0] - w[1]).abs() < 0.02), "{seen:?}");
        }
    }
}
