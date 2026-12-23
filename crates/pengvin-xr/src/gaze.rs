//! Where the wearer looks, from the runtime's gaze (`XR_EXT_eye_gaze_interaction`) to what is drawn finer there.
//!
//! The input's thread puts samples in, once a title frame; the upscaler's record asks. The filter is
//! `vixr_core::fovea::gaze`'s: it holds through a blink and goes back to the middle when the gaze is gone.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::head::Rendered;
use vixr_core::fovea::gazecam::Script;
use vixr_core::fovea::{FovAngles, FoveaConfig, FoveaMode, GazeFilter, GazeSample};

/// Without a sample for this long nothing asks the runtime any more: the middle is right then.
const STALE: Duration = Duration::from_millis(500);

struct Look {
    filter: GazeFilter,
    direction: [f32; 3],
    at: Instant,
    seen: bool,
}

static LOOK: Mutex<Option<Look>> = Mutex::new(None);

/// This frame's gaze as a direction of the head's space; none while the eyes are closed or not tracked.
pub(crate) fn put(direction: Option<[f32; 3]>, now: Instant) {
    let mut look = LOOK.lock().unwrap_or_else(|e| e.into_inner());
    let look = look.get_or_insert_with(|| Look { filter: GazeFilter::new(), direction: [0.0, 0.0, -1.0], at: now, seen: false });
    look.step(direction, now);
}

impl Look {
    fn step(&mut self, direction: Option<[f32; 3]>, now: Instant) {
        let sample = direction.map(|dir_view| GazeSample { dir_view, confidence: 1.0, valid: true, tracked: true, ..GazeSample::default() });
        let config = FoveaConfig { mode: FoveaMode::Eye, ..FoveaConfig::default() };
        let seconds = now.saturating_duration_since(self.at).as_secs_f32();
        let state = self.filter.update(sample, seconds, &config, FovAngles::symmetric_vfov(1.6, 1.0));
        self.seen |= direction.is_some();
        (self.direction, self.at) = (state.dir_view, now);
    }
}

/// `[vr] gaze_test`: looks to test with, in place of the runtime's; from the first one asked for on.
static SCRIPT: Mutex<Option<(Script, Option<Instant>, usize)>> = Mutex::new(None);

pub fn script(looks: Script) {
    *SCRIPT.lock().unwrap_or_else(|e| e.into_inner()) = Some((looks, None, usize::MAX));
}

fn scripted() -> Option<[f32; 3]> {
    let mut script = SCRIPT.lock().unwrap_or_else(|e| e.into_inner());
    let (looks, since, told) = script.as_mut()?;
    let (direction, stop) = looks.look(since.get_or_insert_with(Instant::now).elapsed().as_secs_f32());
    if std::mem::replace(told, stop) != stop {
        tracing::info!(stop, ?direction, "vr.gaze_test: looks");
    }
    Some(direction)
}

/// Where the wearer looks now, a direction of the head's space; none without a gaze.
pub fn looks() -> Option<[f32; 3]> {
    direction().map(|(direction, _)| direction)
}

/// Where the wearer looks, a direction of the head's space, and the sample's age; none until the runtime told a gaze, or
/// when it stopped.
fn direction() -> Option<([f32; 3], Duration)> {
    if let Some(direction) = scripted() {
        return Some((direction, Duration::ZERO));
    }
    let look = LOOK.lock().unwrap_or_else(|e| e.into_inner());
    let look = look.as_ref().filter(|look| look.seen)?;
    let age = look.at.elapsed();
    (age < STALE).then_some((look.direction, age))
}

/// Where that is in the picture of a frame, as tangents of its camera, and the gaze's age in milliseconds. Straight ahead of
/// the head without a gaze, which is not the picture's middle: the camera may look lower than the head.
pub fn in_picture(frame: &Rendered, by_gaze: bool) -> ([f32; 2], Option<f32>) {
    let gaze = by_gaze.then(direction).flatten();
    let ahead = gaze.map_or([0.0, 0.0, -1.0], |(direction, _)| direction);
    let at = vixr_core::fovea::inset::in_picture(frame.head.orientation, frame.drawn, ahead);
    (at.unwrap_or([0.0; 2]), gaze.map(|(_, age)| 1000.0 * age.as_secs_f32()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_is_followed_held_through_a_blink_and_let_go() {
        let start = Instant::now();
        let mut look = Look { filter: GazeFilter::new(), direction: [0.0, 0.0, -1.0], at: start, seen: false };
        let ms = |n: u64| start + Duration::from_millis(n);
        look.step(None, ms(10));
        assert!(!look.seen && look.direction[0].abs() < 1e-6);
        let right = [0.3, 0.0, -0.954];
        for n in 2..12 {
            look.step(Some(right), ms(10 * n));
        }
        assert!(look.seen && (look.direction[0] - 0.3).abs() < 0.02, "{:?}", look.direction);
        look.step(None, ms(210));
        assert!((look.direction[0] - 0.3).abs() < 0.02, "a blink");
        for n in 22..400 {
            look.step(None, ms(10 * n));
        }
        assert!(look.direction[0].abs() < 0.01, "{:?}", look.direction);
    }
}
