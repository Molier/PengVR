// Ported from vilaherba-design's gta6-vr, vivr/src/lead.rs (`calibrate`, `scales`; GPL-3.0). Added: the floor's own
// measure of the eyes, and one scale for the whole world instead of one for the head's movements.
//! The player's body measured against the character's: how large the world must be for the floor to be where it is in
//! the room, and how far a hand reaches.

#![forbid(unsafe_code)]

/// From the grip in the palm to the finger tips, and from the wrist to the grip, metres.
const GRIP_TO_TIP_M: f32 = 0.11;
const WRIST_TO_GRIP_M: f32 = 0.08;
/// The shoulder joints' distance and the eyes' height, as parts of the height: adult averages.
const SHOULDERS_OF_HEIGHT: f32 = 0.19;
const EYES_OF_HEIGHT: f32 = 0.936;
/// The floor's measure of the eyes is taken when it is this close to what the arms say: a room never set up has none.
const FLOOR_FITS: f32 = 0.12;
/// Beyond these something was measured wrong.
const WORLD: std::ops::RangeInclusive<f32> = 0.8..=1.25;
const REACH: std::ops::RangeInclusive<f32> = 0.75..=1.35;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    /// Eyes over the floor, metres.
    pub eyes: f32,
    /// Shoulder to wrist, metres.
    pub arm: f32,
}

/// How the title is fitted to a player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fitted {
    /// As everywhere here: above 1 the world seems larger.
    pub world_scale: f32,
    /// How much further than the hand the character's reaches, from the shoulder.
    pub reach: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// No headset or controller.
    Unseen,
    /// The hands are not a person's span apart.
    Span,
    /// A hand is not at the shoulders' height.
    Level,
    /// The character's size is not known.
    Character,
}

/// The player, from the headset and both grips (`y` up, metres) with the arms stretched out to the sides. `floor` is the
/// eyes' height over the runtime's floor, when it has one.
pub fn measure(head: [f32; 3], hands: [[f32; 3]; 2], floor: Option<f32>) -> Result<Body, Why> {
    let [left, right] = hands;
    if [head, left, right].iter().flatten().any(|v| !v.is_finite()) {
        return Err(Why::Unseen);
    }
    let span = (0..3).map(|i| (left[i] - right[i]).powi(2)).sum::<f32>().sqrt();
    if !(1.0..=2.4).contains(&span) {
        return Err(Why::Span);
    }
    if hands.iter().any(|hand| !(-0.05..=0.6).contains(&(head[1] - hand[1]))) {
        return Err(Why::Level);
    }
    // A person is about as tall as the arms are wide.
    let height = span + 2.0 * GRIP_TO_TIP_M;
    let arm = span * 0.5 - height * SHOULDERS_OF_HEIGHT * 0.5 - WRIST_TO_GRIP_M;
    let guess = height * EYES_OF_HEIGHT;
    let eyes = floor.filter(|floor| (floor / guess - 1.0).abs() < FLOOR_FITS).unwrap_or(guess);
    Ok(Body { eyes, arm })
}

pub fn fit(player: Body, character: Body) -> Result<Fitted, Why> {
    if !(1.2..2.2).contains(&character.eyes) || !(0.35..0.9).contains(&character.arm) {
        return Err(Why::Character);
    }
    let round = |v: f32| (v * 100.0).round() / 100.0;
    let world_scale = round(player.eyes / character.eyes).clamp(*WORLD.start(), *WORLD.end());
    let reach = round(character.arm * world_scale / player.arm).clamp(*REACH.start(), *REACH.end());
    Ok(Fitted { world_scale, reach })
}

/// Where the character's hand goes for the player's: `hand` is from the eye, `y` up, in the title's metres.
pub fn reach(hand: [f32; 3], reach: f32) -> [f32; 3] {
    /// The shoulders below the eyes.
    const SHOULDERS: f32 = -0.22;
    if !(REACH.contains(&reach)) || reach == 1.0 {
        return hand;
    }
    [hand[0] * reach, SHOULDERS + (hand[1] - SHOULDERS) * reach, hand[2] * reach]
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: [f32; 3] = [0.0, 0.0, 0.0];
    fn arms(span: f32, below: f32) -> [[f32; 3]; 2] {
        [[-span / 2.0, -below, 0.0], [span / 2.0, -below, 0.0]]
    }

    #[test]
    fn arms_out_give_the_height_and_the_floor_corrects_it() {
        let body = measure(HEAD, arms(1.53, 0.15), None).unwrap();
        assert!((body.eyes - 1.638).abs() < 0.01 && (body.arm - 0.519).abs() < 0.01, "{body:?}");
        assert_eq!(measure(HEAD, arms(1.53, 0.15), Some(1.70)).unwrap().eyes, 1.70);
        // A floor at the headset, or two metres down, is none.
        for floor in [0.0, 2.2] {
            assert_eq!(measure(HEAD, arms(1.53, 0.15), Some(floor)).unwrap(), body);
        }
    }

    #[test]
    fn another_stance_is_refused() {
        assert_eq!(measure(HEAD, arms(0.4, 0.6), None), Err(Why::Span));
        assert_eq!(measure(HEAD, arms(1.4, 0.9), None), Err(Why::Level));
        assert_eq!(measure(HEAD, [[f32::NAN; 3], [0.7, -0.1, 0.0]], None), Err(Why::Unseen));
    }

    #[test]
    fn the_floor_and_the_reach_meet_the_players() {
        let (player, character) = (Body { eyes: 1.75, arm: 0.60 }, Body { eyes: 1.67, arm: 0.55 });
        let fitted = fit(player, character).unwrap();
        // The character's eyes seem as high as the player's are, and a stretched arm is a stretched arm.
        assert!((character.eyes * fitted.world_scale - player.eyes).abs() < 0.01);
        assert!((player.arm / fitted.world_scale * fitted.reach - character.arm).abs() < 0.01);
        assert_eq!(fit(player, Body { eyes: 0.0, arm: 0.55 }), Err(Why::Character));
    }

    #[test]
    fn reach_grows_from_the_shoulders() {
        assert_eq!(reach([0.1, -0.3, -0.5], 1.0), [0.1, -0.3, -0.5]);
        let far = reach([0.0, -0.22, -0.5], 1.1);
        assert!((far[1] + 0.22).abs() < 1e-6 && (far[2] + 0.55).abs() < 1e-6);
    }
}
