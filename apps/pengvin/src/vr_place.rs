//! The view's place over the player's body: `[vr] steady_view`, and the body's way for `[vr] roomscale`.
//!
//! What the title's camera swings and bobs over the body is measured and logged (`vr.place: per second`) whether
//! `steady_view` takes it off or not. The body's matrix is the one the arms are placed in (`vr_arms`).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use pengvin_loader::settings::settings;
use pengvin_xr::head;
use vixr_core::comfort::scale::unscale_offset;
use vixr_core::comfort::steady_view::{Seen, SteadyView};
use vixr_core::stereo::camera::Basis;

use crate::vr_arms::{Matrix, between};

#[derive(Default)]
struct State {
    view: SteadyView,
    stepped: Option<Instant>,
    /// The body at the last frame, and the heading that frame was drawn from.
    before: Option<([f32; 4], Basis)>,
    said: Option<Instant>,
    /// Least and most of the title's camera over the body since: right, ahead (of the drawn heading), up. And of ours.
    title: Span,
    ours: Span,
}

#[derive(Clone, Copy)]
struct Span([[f32; 2]; 3]);

impl Default for Span {
    fn default() -> Self {
        Self([[f32::INFINITY, f32::NEG_INFINITY]; 3])
    }
}

impl Span {
    fn add(&mut self, at: [f32; 3]) {
        for ([least, most], v) in self.0.iter_mut().zip(at) {
            (*least, *most) = (least.min(v), most.max(v));
        }
    }
    fn cm(&self) -> [f32; 3] {
        self.0.map(|[least, most]| if most >= least { (most - least) * 100.0 } else { 0.0 })
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state<R>(with: impl FnOnce(&mut State) -> R) -> R {
    with(STATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(State::default))
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn axis(row: [f32; 4]) -> [f32; 3] {
    [row[0], row[1], row[2]]
}

/// Before a frame's head is taken: the way the room-scale walk took the body comes off the head's offset.
pub fn body_moved(body: Option<&Matrix>) {
    if !settings().vr_play.roomscale {
        return;
    }
    let Some((was, base)) = state(|s| s.before.take()) else { return };
    let Some(body) = body else { return };
    let by = between(was, body[3]);
    if let Some([right, ahead]) = vixr_play::place::walked([dot(by, base[0]), dot(by, base[1])]) {
        head::move_centre(unscale_offset([right, 0.0, -ahead], settings().world_scale));
    }
}

/// What to add to the title's camera at `place` (with its fourth number), raised by `raised` metres for the wearer's own
/// knees. `base`: the heading the picture is drawn from, `None` where the camera is the title's; `head`: the head's
/// place from the centre, in the title's metres.
pub fn steady(body: Option<&Matrix>, place: [f32; 4], raised: f32, base: Option<&Basis>, head: [f32; 3]) -> [f32; 3] {
    let seen = body.zip(base).map(|(body, base)| {
        let mut camera = between(body[3], place);
        camera[2] += raised;
        Seen { camera, body: [axis(body[0]), axis(body[1])], view: [base[0], base[1]], aims: vixr_play::aiming() }
    });
    let on = settings().vr_play.steady_view;
    let by = state(|s| {
        let now = Instant::now();
        let dt = s.stepped.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32());
        let by = s.view.step(seen, dt);
        s.before = body.zip(base).map(|(body, base)| (body[3], *base));
        if let Some(seen) = seen {
            let flat = |v: [f32; 3]| [dot(v, seen.view[0]), dot(v, seen.view[1]), v[2]];
            s.title.add(flat(seen.camera));
            s.ours.add(flat(std::array::from_fn(|i| seen.camera[i] + by[i])));
        }
        if now.duration_since(*s.said.get_or_insert(now)) >= Duration::from_secs(1) {
            s.said = Some(now);
            let [title, ours] = [std::mem::take(&mut s.title), std::mem::take(&mut s.ours)].map(|span| span.cm());
            // Right, ahead and up: how far each went to and fro over the body within the second.
            tracing::info!(on, title_swing_cm = ?title, steady_swing_cm = ?ours, by_cm = ?by.map(|v| v * 100.0),
                "vr.place: per second");
        }
        by
    });
    vixr_play::place::drive([head[0], -head[2]], seen.is_some());
    if on { by } else { [0.0; 3] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_swing_is_told_in_centimetres_and_an_empty_second_is_none() {
        let mut span = Span::default();
        assert_eq!(span.cm(), [0.0; 3]);
        span.add([0.1, 0.0, 0.70]);
        span.add([-0.05, 0.0, 0.73]);
        assert!(span.cm().iter().zip([15.0, 0.0, 3.0]).all(|(a, b)| (a - b).abs() < 1e-3));
    }
}
