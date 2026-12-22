//! Where the player is in the room against where the character stands: `[vr] roomscale`.
//!
//! ```text
//! title's thread   walked(): each camera frame, before the head is taken: what of the body's way was ours comes off
//!                  the head's offset (the host moves the recentred origin after it)
//! title's thread   drive(): the head's offset -> the stick that walks the body there
//! input poll       stick(): that stick, while the wearer's own rests
//! ```

use std::sync::Mutex;

use pengvin_loader::settings::settings;
use pengvin_loader::stereo::HeadPose;
use vixr_core::comfort::roomscale::{Now, Roomscale};
use vixr_core::motion::steer;

use crate::clock;

/// The wearer's own stick counts as in use beyond this, and this long after it.
const USED: f32 = 0.2;
const USED_S: f32 = 0.3;
/// A drive older than this is of a frame long gone.
const FRESH_S: f32 = 0.15;
/// Further than this between two frames nobody walks: the title put the body elsewhere.
const PUT_M: f32 = 0.2;

#[derive(Default)]
struct Place {
    drive: Roomscale,
    walked: f32,
    /// Right and ahead of the body's heading, and when.
    push: Option<([f32; 2], f32)>,
    used: Option<f32>,
}

static PLACE: Mutex<Option<Place>> = Mutex::new(None);

fn place<R>(with: impl FnOnce(&mut Place) -> R) -> R {
    with(PLACE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Place::default))
}

fn asked() -> bool {
    settings().vr_play.roomscale && settings().head_pose == HeadPose::Full && crate::asked().is_some()
}

impl Place {
    fn walked(&mut self, by: [f32; 2], now: f32) -> Option<[f32; 2]> {
        let far = by[0].hypot(by[1]);
        if !(far < PUT_M && self.drive.owns(now)) || self.uses(now) {
            return None;
        }
        self.walked += far;
        Some(by)
    }

    fn uses(&self, now: f32) -> bool {
        self.used.is_some_and(|at| now - at < USED_S)
    }

    fn drive(&mut self, head: [f32; 2], free: bool, now: f32) {
        let seen = Now { off: head, walked: self.walked, free, stick: self.uses(now) };
        let was = self.drive.walking();
        self.push = self.drive.step(&seen, now).map(|stick| (stick, now));
        if self.drive.walking() != was {
            let ended = if was { self.drive.ended().map(|(_, why)| why) } else { None };
            tracing::info!(off_m = head[0].hypot(head[1]), walked_m = self.walked, walks = !was, ?ended, "vr.place: room-scale step");
        }
    }

    fn stick(&mut self, own: [f32; 2], left: f32, now: f32) -> Option<[f32; 2]> {
        if own[0].hypot(own[1]) > USED {
            self.used = Some(now);
        }
        let (stick, _) = self.push.filter(|(_, at)| now - at < FRESH_S && !self.uses(now))?;
        Some(steer::walk(stick, left))
    }
}

/// The body moved `by` metres (right and ahead of its heading) since the last frame; what of it is to come off the
/// head's offset.
pub fn walked(by: [f32; 2]) -> Option<[f32; 2]> {
    if !asked() {
        return None;
    }
    place(|p| p.walked(by, clock()))
}

/// The head is `head` metres (right and ahead of the body's heading) from where the body stands. `free`: the title's
/// camera is the look's, on foot.
pub fn drive(head: [f32; 2], free: bool) {
    if asked() {
        let free = free && !crate::aiming();
        place(|p| p.drive(head, free, clock()));
    }
}

/// The left stick that walks the body under the head, while the wearer's `own` rests. `left`: how far the body's heading
/// is left of the one the title walks by.
pub(crate) fn stick(own: [f32; 2], left: f32) -> Option<[f32; 2]> {
    if asked() { place(|p| p.stick(own, left, clock())) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_to_the_side_walks_there_whichever_way_the_gun_points() {
        let mut p = Place::default();
        assert_eq!(p.walked([0.01, 0.0], 0.9), None, "the title's own way stays");
        p.drive([0.5, 0.0], true, 1.0);
        let [x, y] = p.stick([0.0; 2], 0.0, 1.01).unwrap();
        assert!(x > 0.4 && y.abs() < 1e-6);
        // The look a quarter turn right of the body: to the body's right is ahead.
        let [x, y] = p.stick([0.0; 2], std::f32::consts::FRAC_PI_2, 1.02).unwrap();
        assert!(x.abs() < 1e-6 && y > 0.4);
        assert_eq!(p.walked([0.02, 0.0], 1.03), Some([0.02, 0.0]));
        assert_eq!(p.walked([3.0, 0.0], 1.04), None, "put elsewhere");
        assert_eq!(p.stick([0.0; 2], 0.0, 1.5), None, "an old frame's");
    }

    #[test]
    fn the_wearers_stick_wins_and_for_a_while_after() {
        let mut p = Place::default();
        p.drive([0.0, 0.6], true, 1.0);
        assert_eq!(p.stick([0.0, 0.9], 0.0, 1.01), None);
        assert_eq!(p.walked([0.0, 0.02], 1.02), None);
        p.drive([0.0, 0.6], true, 1.03);
        assert_eq!(p.stick([0.0; 2], 0.0, 1.04), None);
        p.drive([0.0, 0.6], true, 1.8);
        assert!(p.stick([0.0; 2], 0.0, 1.81).is_some());
    }
}
