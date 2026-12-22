//! Keeps play in first person: the title goes back to third person at every load of a save (seen in a wearer's session:
//! the view state fell from 2 to 0 with the load, and the hands no longer led for the rest of it).

/// How long play must have gone on, and between two steps, seconds.
const SETTLED: f32 = 2.0;
const BETWEEN: f32 = 0.9;
/// The title has fewer cameras than this; if none of them is first person here, it is left alone until the next break.
const STEPS: u32 = 8;
/// A change this soon after a View press is the player's.
const PRESS: f32 = 1.5;

#[derive(Clone, Copy, Debug, Default)]
pub struct Keeper {
    /// The player went to third person.
    left: bool,
    was_first: bool,
    pressed: Option<f32>,
    live_since: Option<f32>,
    asked: Option<f32>,
    steps: u32,
}

impl Keeper {
    /// `live`: on foot, in play, the title's look is moving; `first`: what is shown; `press`: the player presses View.
    /// True to step the title's camera on.
    pub fn step(&mut self, live: bool, first: Option<bool>, press: bool, now: f32) -> bool {
        if press {
            self.pressed = Some(now);
        }
        if !live {
            (self.live_since, self.steps) = (None, 0);
            return false;
        }
        if first == Some(true) {
            (self.left, self.was_first, self.steps) = (false, true, 0);
            return false;
        }
        if std::mem::take(&mut self.was_first) {
            self.left = self.pressed.is_some_and(|at| now - at < PRESS);
            self.live_since = None;
        }
        let since = *self.live_since.get_or_insert(now);
        let waited = self.asked.is_none_or(|at| now - at >= BETWEEN);
        if self.left || self.steps >= STEPS || now - since < SETTLED || !waited {
            return false;
        }
        self.asked = Some(now);
        self.steps += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A title with three cameras, the last of them first person.
    struct Title {
        camera: u32,
        now: f32,
        keeper: Keeper,
    }

    impl Title {
        fn run(&mut self, seconds: f32, live: bool, press: bool) -> u32 {
            let mut asked = 0;
            for i in 0..(seconds * 50.0) as u32 {
                self.now += 0.02;
                let press = press && i == 0;
                self.camera = (self.camera + u32::from(press)) % 3;
                if self.keeper.step(live, Some(self.camera == 2), press, self.now) {
                    self.camera = (self.camera + 1) % 3;
                    asked += 1;
                }
            }
            asked
        }
    }

    #[test]
    fn first_person_comes_back_after_a_load_and_not_against_the_player() {
        let mut t = Title { camera: 0, now: 0.0, keeper: Keeper::default() };
        assert_eq!((t.run(1.9, true, false), t.run(3.0, true, false), t.camera), (0, 2, 2));
        // A load, with some of the title's updates still running when the view falls back.
        t.camera = 0;
        assert_eq!(t.run(0.5, true, false), 0);
        t.run(4.0, false, false);
        assert_eq!((t.run(5.0, true, false), t.camera), (2, 2));
        // View pressed: third person stays, also after the pause menu, until the player steps to first person again.
        assert_eq!((t.run(5.0, true, true), t.camera), (0, 0));
        t.run(4.0, false, false);
        assert_eq!((t.run(5.0, true, false), t.camera), (0, 0));
        assert_eq!((t.run(1.0, true, true), t.run(2.0, true, true), t.camera), (0, 0, 2));
        t.camera = 0;
        assert_eq!((t.run(5.0, true, false), t.camera), (2, 2));
    }

    #[test]
    fn a_place_without_first_person_is_left_alone_after_a_round() {
        let (mut keeper, mut asked) = (Keeper::default(), 0);
        for i in 0..3000 {
            asked += u32::from(keeper.step(true, Some(false), false, i as f32 * 0.02));
        }
        assert_eq!(asked, STEPS);
    }
}
