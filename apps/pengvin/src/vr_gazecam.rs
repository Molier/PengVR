//! `[vr] gaze_cam`: which of its two views the title draws next, and which way its camera looks for it. The maths is
//! `vixr_core::fovea::gazecam`'s; the views are laid together by `pengvin_gpu::external::turns`.

use std::sync::Mutex;
use std::time::Instant;

use pengvin_loader::settings::settings;
use pengvin_xr::head::{self, Turn};
use vixr_core::fovea::gazecam::{Script, Steer, WIDER_DEG, room, wide};
use vixr_core::stereo::camera::{Cover, pitched};

use crate::vr_arms::{Matrix, between};

/// The title's camera went further than this in one frame: a cut, so the next view is a wide one.
const CUT_M: f32 = 3.0;

/// The title's camera is no further than this from the player's body in first person, over the ground and up or down.
/// Guesses: a head's reach out of a car's window, a man's height.
const HIS_M: [f32; 2] = [1.2, 2.2];

/// Whether the title looks out of the player's own eyes. Its cuts and idle cameras stand off him, and have black bars
/// the narrow view would lay across the middle; what the title says of first person stays true through them.
pub fn his_eyes(body: &Matrix, camera: [f32; 4]) -> bool {
    let [x, y, z] = between(body[3], camera);
    x.hypot(y) < HIS_M[0] && z.abs() < HIS_M[1]
}

#[derive(Default)]
struct State {
    steer: Steer,
    tick: u64,
    place: Option<[f32; 3]>,
    since: Option<Instant>,
    /// Frames, wide ones and moves of the narrow camera since the last line of the log.
    counts: [u32; 3],
    on: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub fn install() {
    let text = &settings().gaze_test;
    match Script::parse(text) {
        Some(script) => pengvin_xr::gaze::script(script),
        None if !text.trim().is_empty() => tracing::warn!(%text, "vr.gaze_test: not looks as right,up,seconds; ..."),
        None => {}
    }
}

/// The next frame's view: its place in the turns and the camera's way from a head, given as a function of the head.
/// None while the gaze camera is off. `cover` is the wide camera as shown, `place` the title's own camera.
pub fn next(cover: Cover, place: [f32; 3], head: [f32; 4]) -> Option<(Turn, impl Fn([f32; 4]) -> [f32; 4] + Copy)> {
    let s = settings();
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = state.get_or_insert_with(State::default);
    // Every frame must tell which view it is: a guess would show the narrow one as large as the wide one.
    if !s.gaze_cam || !head::tags_hold() || !shown(s.gaze_cam_compare_s) {
        state.on = false;
        return None;
    }
    let cut = state.place.replace(place).is_some_and(|was| was.iter().zip(place).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() > CUT_M * CUT_M);
    if cut || !std::mem::replace(&mut state.on, true) {
        state.tick = 0;
    }
    let is_wide = wide(state.tick, s.gaze_cam_every.clamp(3.0, 7.0).round() as u32);
    state.tick += 1;
    let (_, aspect) = head::screen()?;
    let narrow_deg = s.gaze_cam_deg.clamp(30.0, 70.0).min(cover.vfov_deg);
    let looks = pengvin_xr::gaze::looks().unwrap_or_else(|| vixr_core::stereo::orient::qrot(pitched([0.0, 0.0, 0.0, 1.0], cover.pitch_deg), [0.0, 0.0, -1.0]));
    let (aim, moved) = state.steer.follow(looks, cover.pitch_deg, room(cover.vfov_deg, narrow_deg, aspect));
    state.counts = [state.counts[0] + 1, state.counts[1] + u32::from(is_wide), state.counts[2] + u32::from(moved)];
    if state.since.get_or_insert_with(Instant::now).elapsed().as_secs() >= 1 {
        let [frames, wides, moves] = std::mem::take(&mut state.counts);
        state.since = None;
        tracing::info!(frames, wides, moves, right_deg = aim.right, up_deg = aim.up, narrow_deg, wide_deg = cover.vfov_deg + WIDER_DEG, "vr.gaze_cam: the camera, per second");
    }
    let vfov_deg = if is_wide { cover.vfov_deg + WIDER_DEG } else { narrow_deg };
    let turn = Turn { wide: is_wide, fov_y: vfov_deg.to_radians(), wide_drawn: pitched(head, cover.pitch_deg), shown_fov_y: cover.vfov_deg.to_radians() };
    Some((turn, move |head| if is_wide { pitched(head, cover.pitch_deg) } else { aim.on(head) }))
}

/// Whether the comparison is at the half with it.
fn shown(seconds: f32) -> bool {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    static TOLD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
    if !(seconds > 0.0) {
        return true;
    }
    let half = (START.get_or_init(Instant::now).elapsed().as_secs_f32() / seconds) as u64;
    let on = half.is_multiple_of(2);
    if TOLD.swap(half, std::sync::atomic::Ordering::Relaxed) != half {
        tracing::info!(shown = on, "vr.gaze_cam: compared");
    }
    on
}

#[cfg(test)]
mod tests {
    use super::his_eyes;

    #[test]
    fn a_camera_that_stands_off_him_is_not_his_eyes() {
        let mut body = [[0.0; 4]; 4];
        body[3] = [10.0, -20.0, 5.0, 0.0];
        assert!(his_eyes(&body, [10.1, -19.8, 5.7, 0.0]));
        assert!(!his_eyes(&body, [12.0, -18.5, 5.7, 0.0]));
        // The next 32 m step along x.
        assert!(his_eyes(&body, [-21.9, -19.8, 5.7, f32::from_bits(1)]));
    }
}
