//! `[vr] tween`: a picture of our own at the refresh between two of the title's. It is drawn with the pair before it, for
//! the refresh after that pair's, and shown right behind it, so the title's next pair is not held back.

use super::*;

/// The images of the picture between, and where the eyes will be then.
pub struct Between {
    pub targets: [Target; 2],
    /// How far on it is: of the way from the title's last frame to this one.
    pub amount: f32,
    views: Vec<xr::View>,
    shown_ns: i64,
}

/// The time between the title's frames, smoothed. The display times a runtime foretells jump about far more than the title's
/// own steps do (0.66 to 1.79 of the step before, against 1.0 to 1.3), and the motion vectors hold the title's.
#[derive(Default)]
pub(super) struct Steps {
    mean_ns: f32,
}

impl Steps {
    /// The part of a frame's step that one refresh is, the title's two newest frames being meant for these times.
    fn amount(&mut self, refresh_ns: i64, before_ns: i64, now_ns: i64) -> Option<f32> {
        let step = now_ns - before_ns;
        // Longer than five refreshes apart: a stall, after which the last step says little.
        if refresh_ns <= 0 || step <= 0 || step > 5 * refresh_ns + refresh_ns / 2 {
            self.mean_ns = 0.0;
            return None;
        }
        self.mean_ns = if self.mean_ns > 0.0 { self.mean_ns + (step as f32 - self.mean_ns) / 8.0 } else { step as f32 };
        Some((refresh_ns as f32 / self.mean_ns).min(1.0))
    }
}

#[derive(Default)]
pub(super) struct Counted {
    pub made: u32,
    pub shown: u32,
    /// Shown at another refresh than drawn for.
    pub late: u32,
    pub wait_us: u64,
    /// By where the runtime puts it after the title's picture, to the nearest half of a refresh:
    /// 0, 0.5, 1 (as drawn for), 1.5, more.
    pub after: [u32; 5],
}

impl Display {
    /// The images for the picture after `pair`; `before` is what the title's frame before was drawn with. None where the
    /// pair is not a 3D picture in the room, or fills every refresh itself.
    pub fn between(&mut self, pair: &Pair, rendered: &Rendered, before: &Rendered) -> Result<Option<Between>, XrError> {
        let Layer::Views { local: true, .. } = &pair.layer else { return Ok(None) };
        if self.pacer.is_some() || self.refresh_ns == i64::MAX || before.epoch != rendered.epoch {
            return Ok(None);
        }
        let Some(amount) = self.tween_steps.amount(self.refresh_ns, before.target_ns, rendered.target_ns).filter(|a| *a < 0.75) else { return Ok(None) };
        let shown_ns = pair.state.predicted_display_time.as_nanos() + self.refresh_ns;
        let state = xr::FrameState { predicted_display_time: xr::Time::from_nanos(shown_ns), ..pair.state };
        let Some(views) = self.locate(&state, &self.spaces.room)? else { return Ok(None) };
        let views = submitted(views, rendered);
        if self.tween_eyes.is_none() {
            let format = swapchain_format(&self.session)?;
            let [left, right] = [0, 1].map(|i| self.eyes[self.set][i].size());
            self.tween_eyes = Some([Eye::new(&self.session, format, left)?, Eye::new(&self.session, format, right)?]);
        }
        let turns = views.map(|v| dst_to_src(rendered.drawn, Pose::from(v.pose).orientation));
        let ipd = ipd_mm(&views);
        let [left, right] = self.tween_eyes.as_mut().expect("made above");
        if left.size() != self.eyes[self.set][0].size() || right.size() != self.eyes[self.set][1].size() {
            return Ok(None);
        }
        let targets = [left.acquire(tangents(views[0].fov), turns[0], ipd, None)?, right.acquire(tangents(views[1].fov), turns[1], ipd, None)?];
        self.tween.made += 1;
        Ok(Some(Between { targets, amount, views: views.to_vec(), shown_ns }))
    }

    /// Shows it at the next refresh, or gives its images back unshown. After [`Display::finish`], without the lock of the
    /// session's queue: the runtime makes us wait here for that refresh.
    pub fn follow<L>(&mut self, between: Between, submitted: bool, lock: impl Fn() -> L) -> Result<(), XrError> {
        {
            let _queue = lock();
            for eye in self.tween_eyes.iter_mut().flatten() {
                eye.release()?;
            }
        }
        if !submitted || self.disabled || self.last.is_none() {
            return Ok(());
        }
        let Some(frames) = self.frames.as_mut().filter(|frames| frames.machine.should_render()) else { return Ok(()) };
        let start = Instant::now();
        let state = frame::wait(&mut frames.waiter)?;
        self.tween.wait_us += start.elapsed().as_micros() as u64;
        let _queue = lock();
        frame::begin(&mut frames.stream)?;
        head::waited(state.predicted_display_time.as_nanos(), state.predicted_display_period.as_nanos());
        if !state.should_render {
            return self.end_empty(&state);
        }
        let late = (state.predicted_display_time.as_nanos() - between.shown_ns).abs() > self.refresh_ns / 2;
        let after = state.predicted_display_time.as_nanos() - (between.shown_ns - self.refresh_ns);
        self.tween.after[((after * 2 + self.refresh_ns / 2) / self.refresh_ns).clamp(0, 4) as usize] += 1;
        self.tween.shown += 1;
        self.tween.late += u32::from(late);
        let eyes = self.tween_eyes.as_ref().expect("drawn into");
        let backdrop = Backdrop::Views {
            views: between.views,
            local: true,
            chains: [0, 1].map(|i| Arc::clone(&eyes[i].chain)),
            extents: [0, 1].map(|i| eyes[i].extent),
        };
        let lens = self.quad.as_ref().filter(|_| self.lens.is_some_and(|at| at.elapsed() < LENS_STAYS));
        let lens = lens.map(|quad| (Arc::clone(&quad.chain), quad.extent));
        self.show(&state, Shown { backdrop, panel: self.interface.panel(), lens }, 0)
    }

    pub(super) fn report_between(&mut self) {
        let c = std::mem::take(&mut self.tween);
        if c.made > 0 {
            tracing::info!(made = c.made, shown = c.shown, late = c.late, after = ?c.after, wait_ms = c.wait_us as f64 / 1e3 / f64::from(c.shown.max(1)), "vr.tween: per second");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_is_a_part_of_the_titles_step() {
        let ms = |n: f64| (n * 1e6) as i64;
        let near = |got: Option<f32>, want: f32| assert!((got.unwrap() - want).abs() < 1e-3, "{got:?}");
        let once = |refresh, before, now| Steps::default().amount(refresh, before, now);
        near(once(ms(11.0), ms(100.0), ms(122.0)), 0.5);
        near(once(ms(11.0), ms(100.0), ms(133.0)), 1.0 / 3.0);
        near(once(ms(11.0), ms(100.0), ms(111.0)), 1.0);
        assert!(once(ms(11.0), ms(100.0), ms(100.0)).is_none());
        assert!(once(0, ms(100.0), ms(122.0)).is_none());
        // One time foretold wrong hardly shows; a stall begins anew.
        let mut steps = Steps::default();
        near(steps.amount(ms(11.0), ms(100.0), ms(122.0)), 0.5);
        near(steps.amount(ms(11.0), ms(122.0), ms(155.0)), 11.0 / 23.375);
        assert!(steps.amount(ms(11.0), ms(155.0), ms(455.0)).is_none());
        near(steps.amount(ms(11.0), ms(455.0), ms(488.0)), 1.0 / 3.0);
    }
}
