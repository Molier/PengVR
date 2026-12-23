//! Camera comfort wired from `vixr-core`: `[vr] blink` and `[vr] smooth_steps`.
//!
//! - `blink`: closes the view through `pengvin_xr::overlay::from_black` when the title's camera rotates, falls,
//!   translates at rest, or changes vehicle seat without the wearer asking.
//! - `smooth_steps`: limits stair/kerb lift rate on the camera's world base height (`body[3][2]` when available,
//!   so `steady_view`'s head-over-body smoothing is never doubled).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use pengvin_loader::settings::settings;
use pengvin_loader::stereo::CameraBase;
use vixr_core::comfort::blink::{Blink, BlinkSample};
use vixr_core::comfort::step_smooth::StepSmooth;

use crate::vr_arms::Matrix;

/// Fade-back time after the last frame `Blink::closed()` holds the view black.
const BLINK_FADE: Duration = Duration::from_millis(350);
/// Minimum stair/kerb offset (metres) to report in the log.
const STEP_LOG_M: f32 = 0.02;
const STEP_END_M: f32 = 0.005;

#[derive(Default)]
struct BlinkState {
    blink: Blink,
    origin_steps: Option<[i32; 2]>,
    last: Option<Instant>,
    was_closed: bool,
}

#[derive(Default)]
struct StepState {
    smooth: StepSmooth,
    last: Option<Instant>,
    logged: bool,
}

static BLINK: Mutex<Option<BlinkState>> = Mutex::new(None);
static STEPS: Mutex<Option<StepState>> = Mutex::new(None);

fn unpack_steps(packed: u32) -> [i32; 2] {
    [i32::from(packed as i16), i32::from((packed >> 16) as i16)]
}

fn yaw_from(fwd: [f32; 3]) -> f32 {
    (-fwd[0]).atan2(fwd[1])
}

fn pitch_from(fwd: [f32; 3]) -> f32 {
    fwd[2].atan2(fwd[0].hypot(fwd[1]))
}

impl BlinkState {
    fn ground(&mut self, pos: [f32; 3], steps: u32) -> [f32; 2] {
        let s = unpack_steps(steps);
        let origin = *self.origin_steps.get_or_insert(s);
        [
            pos[0] + 32.0 * (s[0] - origin[0]) as f32,
            pos[1] + 32.0 * (s[1] - origin[1]) as f32,
        ]
    }

    fn observe_sample(
        &mut self,
        enabled: bool,
        pos: [f32; 3],
        steps: u32,
        yaw_fwd: [f32; 3],
        pitch_fwd: [f32; 3],
        inputs: vixr_play::BlinkInputs,
        in_vehicle: bool,
        levelled: bool,
        dt: f32,
    ) -> (bool, Option<bool>, f32) {
        if !enabled {
            let changed = std::mem::replace(&mut self.was_closed, false).then_some(false);
            self.blink = Blink::default();
            self.origin_steps = None;
            return (false, changed, 0.0);
        }
        let sample = BlinkSample {
            ground: self.ground(pos, steps),
            height: pos[2],
            yaw: yaw_from(yaw_fwd),
            pitch: pitch_from(pitch_fwd),
            move_stick: inputs.move_stick,
            turn_stick_x: inputs.turn_stick_x,
            snapping: inputs.snapping,
            seat_button: inputs.seat_button,
            in_vehicle,
            in_play: inputs.in_play,
            // Scripted cameras call leave_play instead.
            scripted: false,
            held: inputs.held,
            levelled,
        };
        self.blink.observe(&sample, dt);
        let closed = self.blink.closed();
        let changed = (std::mem::replace(&mut self.was_closed, closed) != closed).then_some(closed);
        (closed, changed, self.blink.ground_speed())
    }
}

impl StepState {
    fn step_height(&mut self, enabled: bool, base_z: f32, smooth: bool, dt: f32) -> (f32, Option<f32>) {
        if !enabled {
            self.smooth = StepSmooth::default();
            self.logged = false;
            return (0.0, None);
        }
        let next = self.smooth.step(base_z, smooth, dt);
        let delta = next - base_z;
        let report = if delta.abs() >= STEP_LOG_M && !self.logged {
            self.logged = true;
            Some(delta)
        } else {
            if delta.abs() < STEP_END_M {
                self.logged = false;
            }
            None
        };
        (delta, report)
    }
}

/// A scripted camera has no continuity with either adjacent gameplay camera.
pub fn leave_play() {
    BLINK.lock().unwrap_or_else(|e| e.into_inner()).take();
    STEPS.lock().unwrap_or_else(|e| e.into_inner()).take();
    pengvin_xr::overlay::clear_black();
}

/// Observes the title's camera BEFORE head pose / steady_view / step_smooth and holds the view black while
/// `Blink::closed()` is active.
pub fn blink(title_pos: [f32; 3], title_steps: u32, yaw_fwd: [f32; 3], pitch_fwd: [f32; 3]) {
    let s = settings();
    let enabled = s.openxr && s.vr_play.blink;
    let inputs = if enabled { vixr_play::blink_inputs() } else { Default::default() };
    let in_vehicle = enabled && vixr_play::in_vehicle();
    let levelled = s.camera_base == CameraBase::Level;
    let now = Instant::now();
    let (closed, changed, ground_mps) = {
        let mut guard = BLINK.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.get_or_insert_with(BlinkState::default);
        let dt = st.last.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32());
        st.observe_sample(enabled, title_pos, title_steps, yaw_fwd, pitch_fwd, inputs, in_vehicle, levelled, dt)
    };
    if let Some(now_closed) = changed {
        if now_closed {
            tracing::info!(
                in_vehicle,
                seat_button = inputs.seat_button,
                ground_mps,
                "vr.comfort: blink closed"
            );
        } else {
            tracing::info!("vr.comfort: blink opened");
        }
    }
    if closed {
        pengvin_xr::overlay::from_black(BLINK_FADE);
    }
}

/// Height offset (metres) to add to the camera's Z to rate-limit stairs and kerbs on foot.
/// Uses the body's world Z (`stands[3][2]`) when available so `steady_view` (which smooths `camera_z - body_z`)
/// is never smoothed twice.
pub fn step_smooth(stands: Option<&Matrix>, title_z: f32, raised: f32, on_foot_fp: bool) -> f32 {
    let s = settings();
    let enabled = s.openxr && s.vr_play.smooth_steps;
    let base_z = stands.map_or(title_z + raised, |body| body[3][2]);
    let now = Instant::now();
    let (delta, report) = {
        let mut guard = STEPS.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.get_or_insert_with(StepState::default);
        let dt = st.last.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32());
        st.step_height(enabled, base_z, on_foot_fp, dt)
    };
    if let Some(delta_m) = report {
        tracing::info!(delta_cm = delta_m * 100.0, base_z, "vr.comfort: smooth_steps");
    }
    delta
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 90.0;
    const NORTH: [f32; 3] = [0.0, 1.0, 0.0];

    fn play_inputs() -> vixr_play::BlinkInputs {
        vixr_play::BlinkInputs { in_play: true, ..Default::default() }
    }

    #[test]
    fn blink_closes_on_seat_change_and_fall_and_crosses_sector_seam_cleanly() {
        let mut st = BlinkState::default();
        // Settle past AFTER_LOAD_S (1.5 s).
        for _ in 0..180 {
            let (closed, _, _) = st.observe_sample(true, [31.5, 0.0, 10.0], 0, NORTH, NORTH, play_inputs(), false, true, DT);
            assert!(!closed);
        }
        // Cross a 32 m sector boundary smoothly at walking speed (~1.8 m/s): must NOT blink.
        for i in 1..=45 {
            let x = 31.5 + i as f32 * 0.02;
            let (pos_x, step_x) = if x >= 32.0 { (x - 32.0, 1u32) } else { (x, 0u32) };
            let (closed, _, _) = st.observe_sample(true, [pos_x, 0.0, 10.0], step_x, NORTH, NORTH, play_inputs(), false, true, DT);
            assert!(!closed, "sector crossing should be continuous");
        }
        // Entering a vehicle closes the view and reports the transition once.
        let (closed, changed, _) = st.observe_sample(true, [0.4, 0.0, 10.0], 1, NORTH, NORTH, play_inputs(), true, true, DT);
        assert!(closed);
        assert_eq!(changed, Some(true));
        // Disabling resets cleanly and reports opening.
        let (closed, changed, _) = st.observe_sample(false, [0.4, 0.0, 10.0], 1, NORTH, NORTH, play_inputs(), true, true, DT);
        assert!(!closed);
        assert_eq!(changed, Some(false));
    }

    #[test]
    fn step_smooth_limits_kerb_lift_and_passes_falls_and_disabled() {
        let mut st = StepState::default();
        assert_eq!(st.step_height(true, 10.0, true, DT), (0.0, None));
        // 0.25 m kerb step: smoothed (negative delta pulls camera back toward previous height) and logged once.
        let (d1, log1) = st.step_height(true, 10.25, true, DT);
        assert!(d1 < -0.20 && d1 > -0.25, "{d1}");
        assert!(log1.is_some());
        // Next frame still smoothing, does not re-log.
        let (d2, log2) = st.step_height(true, 10.25, true, DT);
        assert!(d2 < 0.0 && d2 > d1);
        assert!(log2.is_none());
        // Large fall (> 0.457 m): passes through immediately.
        let (d_fall, _) = st.step_height(true, 8.0, true, DT);
        assert_eq!(d_fall, 0.0);
        // Disabled: zero offset.
        assert_eq!(st.step_height(false, 8.2, true, DT), (0.0, None));
    }
}
