//! Wrist-card gaze detection: `[vr] wrist_card`.
//!
//! Watches whether the wearer looks at the back of the left hand like a watch (`vixr_core::ui::wrist_gaze::WristGaze`).
//! Logs on show/hide transitions with the computed card placement; drawing the card itself is deferred until a panel
//! text/card renderer exists.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use pengvin_xr::input::Hand;
use vixr_core::ui::wrist_gaze::WristGaze;

/// Card aspect ratio (height / width): 0.30 m wide by ~0.1875 m tall.
const CARD_ASPECT: f32 = 0.625;

#[derive(Default)]
struct State {
    gaze: WristGaze,
    shown: bool,
    last: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static SHOWN: AtomicBool = AtomicBool::new(false);

impl State {
    fn step(
        &mut self,
        enabled: bool,
        head: Option<[f32; 3]>,
        left: Option<([f32; 4], [f32; 3])>,
        dt: f32,
    ) -> (bool, Option<(bool, Option<[[f32; 3]; 3]>)>) {
        if !enabled {
            self.gaze = WristGaze::default();
            let changed = std::mem::replace(&mut self.shown, false).then_some((false, None));
            return (false, changed);
        }
        let shown = self.gaze.step(head, left, dt);
        let changed = (std::mem::replace(&mut self.shown, shown) != shown).then(|| {
            let card = shown
                .then(|| head.zip(left).and_then(|(h, (_, p))| WristGaze::card(h, p, CARD_ASPECT)))
                .flatten();
            (shown, card)
        });
        (shown, changed)
    }
}

/// Steps the wrist-card gaze detector once per input poll.
/// `enabled` should be false while two-handing, in menus, or when `[vr] wrist_card` is off.
pub(crate) fn update(enabled: bool, head: Option<[f32; 3]>, left: Option<Hand>) {
    let left_grip = left.map(|h| (h.grip.orientation, h.grip.position));
    let now = Instant::now();
    let (shown, changed) = {
        let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.get_or_insert_with(State::default);
        let dt = st.last.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32());
        st.step(enabled, head, left_grip, dt)
    };
    SHOWN.store(shown, Ordering::Relaxed);
    if let Some((now_shown, card)) = changed {
        if now_shown {
            tracing::info!(shown = true, ?card, "vr.wrist: gaze");
        } else {
            tracing::info!(shown = false, "vr.wrist: gaze");
        }
    }
}

/// Whether the wearer is currently looking at the wrist card.
pub fn shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: [f32; 3] = [0.0, 1.6, 0.0];
    const HAND: [f32; 3] = [-0.1, 1.35, -0.3];

    fn facing_grip() -> ([f32; 4], [f32; 3]) {
        let d = [HEAD[0] - HAND[0], HEAD[1] - HAND[1], HEAD[2] - HAND[2]];
        let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let d = d.map(|v| v / l);
        let (axis, w) = ([0.0, -d[2], d[1]], 1.0 + d[0]);
        let n = (axis[1] * axis[1] + axis[2] * axis[2] + w * w).sqrt();
        ([0.0, axis[1] / n, axis[2] / n, w / n], HAND)
    }

    #[test]
    fn shows_after_dwell_reports_card_once_and_hides_when_disabled() {
        let mut st = State::default();
        let grip = facing_grip();
        let mut showed = None;
        for _ in 0..45 {
            let (_, changed) = st.step(true, Some(HEAD), Some(grip), 1.0 / 90.0);
            if let Some(ev) = changed {
                assert!(showed.is_none(), "only one transition");
                showed = Some(ev);
            }
        }
        let (is_shown, card) = showed.expect("wrist card triggered");
        assert!(is_shown);
        assert!(card.is_some());
        // Disabling (e.g. two-handing or menu) hides immediately and reports once.
        let (shown_now, changed) = st.step(false, Some(HEAD), Some(grip), 1.0 / 90.0);
        assert!(!shown_now);
        assert_eq!(changed, Some((false, None)));
        assert_eq!(st.step(false, Some(HEAD), Some(grip), 1.0 / 90.0), (false, None));
    }
}
