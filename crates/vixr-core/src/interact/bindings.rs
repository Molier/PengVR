//! What each control of the headset's controllers sends to the title, by what the player is doing.
//!
//! A control's number is its bit in `pengvin-xr`'s `Raw::buttons`; the first sixteen are the title pad's own, in the
//! same order, so a controller that has them all needs no chord. The grips are over: by default they send nothing and
//! are left to holsters and two-handed guns.

/// The controls by name. The first [`PAD`] are also what a control can send.
pub const CONTROLS: [&str; 18] = [
    "menu",
    "view",
    "a",
    "b",
    "x",
    "y",
    "up",
    "down",
    "left",
    "right",
    "left_bumper",
    "right_bumper",
    "left_stick",
    "right_stick",
    "left_trigger",
    "right_trigger",
    "left_grip",
    "right_grip",
];
pub const PAD: usize = 16;
pub const LEFT_TRIGGER: usize = 14;
pub const RIGHT_TRIGGER: usize = 15;
pub const LEFT_GRIP: usize = 16;
pub const RIGHT_GRIP: usize = 17;

/// An analogue control as a button: pressed above the first, let go below the second.
const PRESSED: f32 = 0.55;
const LET_GO: f32 = 0.35;

#[derive(Clone, Copy, Debug, Default)]
pub struct Latch(bool);

impl Latch {
    pub fn step(&mut self, level: f32) -> bool {
        self.0 = level > if self.0 { LET_GO } else { PRESSED };
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Foot,
    Wheel,
    Vehicle,
    /// The phone is out, on foot or in a vehicle.
    Phone,
    Menu,
}

pub const MODES: [(&str, Mode); 5] = [
    ("foot", Mode::Foot),
    ("wheel", Mode::Wheel),
    ("vehicle", Mode::Vehicle),
    ("phone", Mode::Phone),
    ("menu", Mode::Menu),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sends {
    Nothing,
    /// Controls of the title's pad, all at once: a bit each, by their numbers.
    Pad(u32),
    Recentre,
}

/// `left_grip`, or `vehicle.left_grip` for one mode only.
pub fn control(name: &str) -> Option<(Option<Mode>, usize)> {
    let (mode, name) = match name.split_once('.') {
        Some((mode, name)) => (Some(MODES.iter().find(|m| m.0 == mode)?.1), name),
        None => (None, name),
    };
    Some((mode, CONTROLS.iter().position(|c| *c == name)?))
}

/// `a`, or `left_stick+right_stick` for what the title wants pressed together.
pub fn sends(name: &str) -> Option<Sends> {
    match name {
        "none" => Some(Sends::Nothing),
        "recentre" => Some(Sends::Recentre),
        names => names
            .split('+')
            .try_fold(0, |all, name| {
                Some(all | 1 << CONTROLS[..PAD].iter().position(|c| *c == name.trim())?)
            })
            .map(Sends::Pad),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bindings([[Sends; CONTROLS.len()]; MODES.len()]);

impl Default for Bindings {
    fn default() -> Self {
        Self(
            [std::array::from_fn(|n| {
                if n < PAD {
                    Sends::Pad(1 << n)
                } else {
                    Sends::Nothing
                }
            }); MODES.len()],
        )
    }
}

impl Bindings {
    /// The defaults with these changes; one for a single mode wins over one for all. Names nobody knows change nothing.
    pub fn changed<'a>(changes: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> Self {
        let mut all = Self::default();
        for single in [false, true] {
            for (name, to) in changes.clone() {
                if let (Some((mode, control)), Some(to)) = (control(name), sends(to))
                    && mode.is_some() == single
                {
                    for (_, m) in MODES.iter().filter(|m| mode.is_none_or(|mode| mode == m.1)) {
                        all.0[*m as usize][control] = to;
                    }
                }
            }
        }
        all
    }

    pub fn of(&self, mode: Mode, control: usize) -> Sends {
        self.0[mode as usize][control]
    }
}

/// The title's pad as bound, sticks aside.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bound {
    pub buttons: u32,
    pub triggers: [f32; 2],
    /// On the poll that asks for it.
    pub recentre: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Binder {
    held: [Option<Mode>; CONTROLS.len()],
    pressed: [Latch; CONTROLS.len()],
}

impl Binder {
    /// One poll. `levels`: how far each control is pressed, 0 to 1. A control keeps the meaning it was pressed with
    /// until it is let go, whatever the title does meanwhile.
    pub fn step(
        &mut self,
        bindings: &Bindings,
        mode: Mode,
        levels: &[f32; CONTROLS.len()],
    ) -> Bound {
        let mut out = Bound::default();
        for (control, ((&level, held), pressed)) in levels
            .iter()
            .zip(&mut self.held)
            .zip(&mut self.pressed)
            .enumerate()
        {
            let level = if level.is_finite() {
                level.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let was = *held;
            let before = pressed.0;
            let down = pressed.step(level);
            // A trigger's meaning holds from its first touch, a button's from its press.
            *held = (level > if was.is_some() { 0.02 } else { 0.05 }).then(|| was.unwrap_or(mode));
            let Some(mode) = *held else { continue };
            match bindings.of(mode, control) {
                Sends::Pad(all) => {
                    for (side, to) in out.triggers.iter_mut().enumerate() {
                        if all >> (LEFT_TRIGGER + side) & 1 != 0 {
                            *to = to.max(level);
                        }
                    }
                    if down {
                        out.buttons |= all & ((1 << LEFT_TRIGGER) - 1);
                    }
                }
                Sends::Recentre => out.recentre |= down && !before,
                Sends::Nothing => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(names: &[(&str, f32)]) -> [f32; CONTROLS.len()] {
        let mut levels = [0.0; CONTROLS.len()];
        for (name, level) in names {
            levels[control(name).unwrap().1] = *level;
        }
        levels
    }

    #[test]
    fn by_default_every_pad_control_has_one_control_of_its_own_in_every_mode() {
        let all = Bindings::default();
        for (_, mode) in MODES {
            for pad in 0..PAD {
                let from: Vec<_> = (0..CONTROLS.len())
                    .filter(|&c| all.of(mode, c) == Sends::Pad(1 << pad))
                    .collect();
                assert_eq!(from, [pad], "{mode:?} {}", CONTROLS[pad]);
            }
            assert_eq!(
                [LEFT_GRIP, RIGHT_GRIP].map(|c| all.of(mode, c)),
                [Sends::Nothing; 2]
            );
        }
        for (n, name) in CONTROLS.iter().enumerate() {
            let out = Binder::default().step(&all, Mode::Foot, &pressed(&[(name, 1.0)]));
            assert_eq!(
                out.buttons,
                if n < LEFT_TRIGGER { 1 << n } else { 0 },
                "{name}"
            );
            assert_eq!(
                out.triggers,
                [n == LEFT_TRIGGER, n == RIGHT_TRIGGER].map(|on| f32::from(u8::from(on))),
                "{name}"
            );
        }
    }

    #[test]
    fn a_change_for_one_mode_wins_over_one_for_all() {
        let changes = [
            ("vehicle.left_grip", "a"),
            ("left_grip", "right_bumper"),
            ("x", "none"),
            ("nose", "a"),
            ("y", "nose"),
        ];
        let all = Bindings::changed(changes.iter().copied());
        assert_eq!(all.of(Mode::Vehicle, LEFT_GRIP), Sends::Pad(1 << 2));
        assert_eq!(all.of(Mode::Foot, LEFT_GRIP), Sends::Pad(1 << 11));
        assert_eq!(all.of(Mode::Menu, 4), Sends::Nothing);
        assert_eq!(all.of(Mode::Foot, 5), Sends::Pad(1 << 5));
        assert_eq!((control("boat.a"), sends("left_grip")), (None, None));
    }

    #[test]
    fn one_control_sends_what_the_title_wants_together() {
        let changes = [("left_grip", "left_stick+right_stick"), ("phone.a", "b + right_trigger")];
        let all = Bindings::changed(changes.into_iter());
        let mut binder = Binder::default();
        assert_eq!(binder.step(&all, Mode::Foot, &pressed(&[("left_grip", 0.7)])).buttons, 0x3000);
        let phone = Binder::default().step(&all, Mode::Phone, &pressed(&[("a", 1.0)]));
        assert_eq!((phone.buttons, phone.triggers), (1 << 3, [0.0, 1.0]));
        assert_eq!([sends("a+"), sends("a+nose"), sends("a+none")], [None; 3]);
    }

    #[test]
    fn a_held_control_keeps_its_meaning_when_the_mode_changes() {
        let all = Bindings::changed([("vehicle.a", "b")].into_iter());
        let mut binder = Binder::default();
        let a = pressed(&[("a", 1.0)]);
        assert_eq!(binder.step(&all, Mode::Foot, &a).buttons, 1 << 2);
        assert_eq!(binder.step(&all, Mode::Vehicle, &a).buttons, 1 << 2);
        assert_eq!(binder.step(&all, Mode::Vehicle, &pressed(&[])).buttons, 0);
        assert_eq!(binder.step(&all, Mode::Vehicle, &a).buttons, 1 << 3);
    }

    #[test]
    fn a_grip_is_a_button_with_play_and_a_trigger_stays_analogue() {
        let all = Bindings::changed(
            [("left_grip", "recentre"), ("right_grip", "left_trigger")].into_iter(),
        );
        let mut binder = Binder::default();
        let mut step = |level| {
            binder.step(
                &all,
                Mode::Foot,
                &pressed(&[("left_grip", level), ("right_grip", 0.3)]),
            )
        };
        let asked: Vec<bool> = [0.5, 0.6, 0.5, 0.3, 0.6].map(|l| step(l).recentre).to_vec();
        assert_eq!(asked, [false, true, false, false, true]);
        assert_eq!(step(0.0).triggers, [0.3, 0.0]);
    }
}
