//! VI-XR's tests for the ported ladder climber (`ladder.rs` from cyberpunk-vr-port ships without tests). Kept out of
//! `ladder.rs` so that file can be regenerated from the upstream source unchanged.

use super::ladder::{closest, Climber, Frame, Geometry, Vec};

fn v(x: f32, y: f32, z: f32) -> Vec {
    Vec { x, y, z }
}

/// A 5 m ladder at the origin, +z up, its face toward -y (the climber stands on the -y side), rail half-width 0.3 m.
fn ladder() -> Geometry {
    let mut g = Geometry {
        position: v(0.0, 0.0, 0.0),
        up: v(0.0, 0.0, 1.0),
        normal: v(0.0, -1.0, 0.0),
        height: 5.0,
        identity: 1,
        ..Geometry::default()
    };
    assert!(g.prepare());
    g
}

/// Frame `n` (11.1 ms apart) with both hands at `hands` in world and tracking space and the given grips.
fn frame(n: u64, hands: [Vec; 2], grip: [f32; 2], height: f32) -> Frame {
    Frame {
        tracking: hands,
        world: hands,
        grip,
        height,
        hand_valid: [true; 2],
        valid: true,
        sequence: n,
        origin: 7,
        stamp: 1_000_000 + n * 11_111,
        ..Frame::default()
    }
}

fn now(f: &Frame) -> u64 {
    f.stamp
}

const RUNG_L: Vec = Vec {
    x: -0.1,
    y: -0.03,
    z: 1.2,
};
const RUNG_R: Vec = Vec {
    x: 0.1,
    y: -0.03,
    z: 1.2,
};

fn gripped(c: &mut Climber, g: &Geometry, height: f32) -> u64 {
    let f = frame(1, [RUNG_L, RUNG_R], [0.0; 2], height);
    assert_eq!(c.update(g, &f, now(&f), true), 0.0);
    let f = frame(2, [RUNG_L, RUNG_R], [1.0; 2], height);
    assert_eq!(c.update(g, &f, now(&f), true), 0.0);
    assert!(c.held(0) && c.held(1));
    2
}

#[test]
fn prepare_derives_right_from_up_and_normal() {
    let g = ladder();
    assert!((g.right.x - 1.0).abs() < 1e-6 && g.right.y.abs() < 1e-6 && g.right.z.abs() < 1e-6);
    let mut bad = Geometry {
        up: v(0.0, 0.0, 0.0),
        normal: v(0.0, -1.0, 0.0),
        height: 5.0,
        identity: 1,
        ..Geometry::default()
    };
    assert!(!bad.prepare());
}

#[test]
fn closest_prefers_the_rung_in_the_middle_and_the_rail_at_the_side() {
    let g = ladder();
    let rung = closest(&g, v(0.0, -0.03, 1.21));
    assert_eq!(rung.kind, 2);
    assert!(
        (rung.point.z - 1.2).abs() < 1e-5,
        "snaps to the 1.2 m rung: {:?}",
        rung.point
    );
    let rail = closest(&g, v(0.29, -0.03, 1.0));
    assert_eq!(rail.kind, 1);
    assert!((rail.point.x - 0.3).abs() < 1e-6 && (rail.point.z - 1.0).abs() < 1e-6);
    assert_eq!(closest(&g, v(f32::NAN, 0.0, 1.0)).kind, 0);
}

#[test]
fn pulling_the_hands_down_climbs_up() {
    let g = ladder();
    let mut c = Climber::default();
    let n = gripped(&mut c, &g, 1.0);
    let down = [
        v(RUNG_L.x, RUNG_L.y, RUNG_L.z - 0.05),
        v(RUNG_R.x, RUNG_R.y, RUNG_R.z - 0.05),
    ];
    let f = frame(n + 1, down, [1.0; 2], 1.0);
    let out = c.update(&g, &f, now(&f), true);
    // Two hands each 5 cm down average to a 5 cm pull; the input is that debt over the 0.12 s minimum horizon.
    assert!((c.debt() - 0.05).abs() < 1e-5, "debt {}", c.debt());
    assert!((out - 0.05 / 0.12).abs() < 1e-4, "out {out}");
    // Pushing the hands up climbs down.
    let f = frame(n + 2, [RUNG_L, RUNG_R], [1.0; 2], 1.05);
    let out = c.update(&g, &f, now(&f), true);
    assert!(out < 0.0, "out {out}");
}

#[test]
fn grip_has_press_release_hysteresis() {
    let g = ladder();
    let mut c = Climber::default();
    let n = gripped(&mut c, &g, 1.0);
    let f = frame(n + 1, [RUNG_L, RUNG_R], [0.5, 0.5], 1.0);
    c.update(&g, &f, now(&f), true);
    assert!(
        c.held(0) && c.held(1),
        "0.5 is inside the 0.35..0.65 band: still held"
    );
    let f = frame(n + 2, [RUNG_L, RUNG_R], [0.3, 0.5], 1.0);
    c.update(&g, &f, now(&f), true);
    assert!(!c.held(0) && c.held(1));
}

#[test]
fn a_far_grab_does_not_hold() {
    let g = ladder();
    let mut c = Climber::default();
    let away = [v(-0.1, -0.5, 1.2), v(0.1, -0.5, 1.2)];
    let f = frame(1, away, [0.0; 2], 1.0);
    c.update(&g, &f, now(&f), true);
    let f = frame(2, away, [1.0; 2], 1.0);
    c.update(&g, &f, now(&f), true);
    assert!(
        !c.held(0) && !c.held(1),
        "0.47 m from the rung is beyond the 0.11 m reach"
    );
}

#[test]
fn a_tracking_jump_releases_the_hand_instead_of_climbing() {
    let g = ladder();
    let mut c = Climber::default();
    let n = gripped(&mut c, &g, 1.0);
    let jump = [
        v(RUNG_L.x, RUNG_L.y, RUNG_L.z - 0.3),
        v(RUNG_R.x, RUNG_R.y, RUNG_R.z),
    ];
    let f = frame(n + 1, jump, [1.0; 2], 1.0);
    c.update(&g, &f, now(&f), true);
    assert!(!c.held(0) && c.held(1));
    assert!(
        c.debt().abs() < 1e-6,
        "the jump contributed no pull: {}",
        c.debt()
    );
}

#[test]
fn invalid_input_releases_everything() {
    let g = ladder();
    let mut c = Climber::default();
    let n = gripped(&mut c, &g, 1.0);
    let f = frame(n + 1, [RUNG_L, RUNG_R], [1.0; 2], f32::NAN);
    assert_eq!(c.update(&g, &f, now(&f), true), 0.0);
    assert!(!c.held(0) && !c.held(1));
    let mut c = Climber::default();
    let n = gripped(&mut c, &g, 1.0);
    let f = frame(n + 1, [RUNG_L, RUNG_R], [1.0; 2], 1.0);
    assert_eq!(c.update(&g, &f, now(&f), false), 0.0, "not allowed");
    assert!(!c.held(0));
    let mut c = Climber::default();
    let n = gripped(&mut c, &g, 1.0);
    let f = frame(n + 1, [RUNG_L, RUNG_R], [1.0; 2], 1.0);
    assert_eq!(
        c.update(&g, &f, now(&f) + 300_000, true),
        0.0,
        "a frame older than 250 ms is stale"
    );
}

#[test]
fn an_intentional_pull_near_the_top_hands_the_exit_to_the_game() {
    let g = ladder();
    let mut c = Climber::default();
    // 0.6 m below the 5 m exit plane: inside the default 1 m finish distance.
    let h = 4.4;
    let mut n = gripped(&mut c, &g, h);
    let mut z = RUNG_L.z;
    let mut out = 0.0;
    for _ in 0..2 {
        z -= 0.03;
        n += 1;
        let f = frame(
            n,
            [v(RUNG_L.x, RUNG_L.y, z), v(RUNG_R.x, RUNG_R.y, z)],
            [1.0; 2],
            h,
        );
        out = c.update(&g, &f, now(&f), true);
    }
    assert!(c.finishing(), "6 cm of upward intent passes the 5 cm gate");
    assert_eq!(out, 0.65);
    // The same pull far below the top only climbs.
    let mut c = Climber::default();
    let mut n = gripped(&mut c, &g, 1.0);
    let mut z = RUNG_L.z;
    for _ in 0..2 {
        z -= 0.03;
        n += 1;
        let f = frame(
            n,
            [v(RUNG_L.x, RUNG_L.y, z), v(RUNG_R.x, RUNG_R.y, z)],
            [1.0; 2],
            1.0,
        );
        c.update(&g, &f, now(&f), true);
    }
    assert!(!c.finishing());
}
