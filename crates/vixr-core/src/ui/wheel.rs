//! live-diag2: the title's weapon / radio wheel reads its selection from the RIGHT stick (larp-hle
//! `mousehook`: "while the weapon / radio wheel is open ... the mouse goes to the right stick"; the VR pick
//! by pointing writes `right_x/right_y` for the same reason). In VR the wheel is opened by the controller's
//! LB (the Frame's bumper, `bumper_left`), but `comfort::pad` zeroes the right stick's y outside the
//! stick-button wheel (no stick pitch) and the left stick is not read by the wheel at all: neither stick
//! could move the selection (live session 12/13 report).
//!
//! While LB is held the wheel gets the raw right stick, or the left stick when the right one rests (the
//! left stick is then held back from walking). Pure math, no clock, no I/O.

/// Dead zone below which a stick counts as resting.
pub const REST: f32 = 0.25;

/// `(left, right)` sticks to hand to the title while the wheel button (LB) is held. `raw_right` is the
/// right stick before the comfort layer (snap turn / pitch zeroing) touched it.
pub fn wheel_sticks(left: [f32; 2], raw_right: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    let mag = |v: [f32; 2]| v[0].hypot(v[1]);
    if mag(raw_right) >= REST || mag(left) < REST {
        // The right stick picks (as on the pad); the left keeps walking.
        (left, raw_right)
    } else {
        // The left stick picks: the title sees it on the right stick, and the player does not walk off.
        ([0.0, 0.0], left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_stick_moves_the_selection_when_the_right_rests() {
        let (l, r) = wheel_sticks([0.0, 1.0], [0.0, 0.0]);
        assert_eq!(
            r,
            [0.0, 1.0],
            "the wheel (title: right stick) sees the left stick's up"
        );
        assert_eq!(l, [0.0, 0.0], "no walking while picking");
    }

    #[test]
    fn raw_right_stick_y_reaches_the_wheel() {
        // comfort::pad zeroed right y (no stick pitch): the wheel must get the raw value.
        let (l, r) = wheel_sticks([0.0, 0.0], [0.1, -0.9]);
        assert_eq!(r, [0.1, -0.9]);
        assert_eq!(l, [0.0, 0.0]);
    }

    #[test]
    fn right_stick_wins_and_resting_sticks_pass_through() {
        assert_eq!(
            wheel_sticks([0.8, 0.0], [0.0, 0.7]),
            ([0.8, 0.0], [0.0, 0.7])
        );
        assert_eq!(
            wheel_sticks([0.1, 0.0], [0.05, 0.0]),
            ([0.1, 0.0], [0.05, 0.0])
        );
    }
}
