//! An eye is identified by the camera stamp on this dispatch, never by the latest camera or call parity.
use pengvin_gpu::external::stereo3::{Frame, Motion, local_bytes};
use super::*;

#[derive(Default)]
pub(super) struct Stereo {
    right: Option<Amd>,
    pub(super) motion: Motion,
    pub(super) inset: inset::Second,
    last: Option<(Frame, f32)>,
    failed: bool,
    pub(super) stats: Stats,
}

impl Stereo {
    pub(super) fn retire(&mut self, retired: &mut Vec<Retired>) {
        retired.extend(self.right.take().map(Retired::Amd));
        retired.extend(self.inset.retire());
        *self = Self::default();
    }

    pub(super) fn begin(&mut self, host: &Host, ctx: &Context, left: &Amd, title: &mut DispatchUpscale) -> Option<Frame> {
        let s = pengvin_loader::settings::settings();
        let f = |i: usize| f32::from_bits(title.settings[i]);
        let frame = (s.openxr && s.stereo3 && left.name.starts_with("4.")).then(|| {
            Frame::tagged(title.render_size, title.jitter, title.motion_scale, [f(5), f(6), f(7), f(8)], ctx.description.flags)
        }).flatten();
        let Some(now) = frame else {
            // Centre picture (including flat zoom) reuses the primary provider. Do not mix its history with an eye.
            if self.last.take().is_some() {
                self.motion.reset();
                title.settings[4] |= 1;
            }
            return None;
        };
        let ms = f(2);
        if self.right.is_none() && !self.failed {
            let before = local_bytes();
            match make_amd(host, ctx.description, false, Vec::new()) {
                Ok(right) if right.name == left.name && right.model == left.model => {
                    let delta = before.zip(local_bytes()).map(|(a, b)| (b as i64 - a as i64) as f64 / 1048576.);
                    tracing::info!(render = ?ctx.description.max_render, output = ?ctx.description.max_output,
                        local_delta_mib = ?delta, "vr.stereo3: second FSR context created");
                    self.right = Some(right);
                }
                _ => {
                    tracing::error!("vr.stereo3: no matching right provider, resetting every frame");
                    self.failed = true;
                }
            }
        }
        let previous = self.last.replace((now, ms));
        if title.settings[4] & 0xff != 0 || self.failed || !previous.is_some_and(|(p, _)| now.follows(p)) {
            self.motion.reset();
        } else if let Some((_, last_ms)) = previous {
            // The held tick can be much shorter than the other. Sum actual title steps.
            let elapsed = last_ms + ms;
            if elapsed.is_finite() && elapsed > 0.0 {
                title.settings[2] = elapsed.to_bits();
            }
        }
        if now.ordinal < 12 || now.ordinal % 300 < 2 {
            tracing::info!(turn = now.ordinal, eye = now.eye, title_ms = ms, fsr_ms = f32::from_bits(title.settings[2]),
                split = self.right.is_some(), "vr.stereo3: tagged dispatch");
        }
        Some(now)
    }

    pub(super) fn provider<'a>(&'a self, left: &'a Amd, eye: usize) -> &'a Amd {
        if eye == 1 { self.right.as_ref().unwrap_or(left) } else { left }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_providers_are_retired_with_their_lists() {
        let left = super::super::tests::provider(1);
        let mut stereo = Stereo { right: Some(super::super::tests::provider(1)), ..Default::default() };
        let l = stereo.provider(&left, 0);
        let r = stereo.provider(&left, 1);
        assert!(!Arc::ptr_eq(&l.lifetime, &r.lifetime));
        let list = Arc::clone(&r.lifetime);
        let mut retired = Vec::new();
        stereo.retire(&mut retired);
        assert!(retired[0].in_use());
        drop(list);
        assert!(!retired[0].in_use());
    }
}


#[derive(Default)]
pub(super) struct Stats {
    since: Option<std::time::Instant>,
    frames: [u32; 2],
    resets: [u32; 2],
    title_ms: [f32; 2],
}

impl Stats {
    pub(super) fn sent(&mut self, now: Frame, ms: f32, reset: bool) {
        let eye = now.eye;
        self.frames[eye] += 1;
        self.resets[eye] += u32::from(reset);
        self.title_ms[eye] += ms;
        let at = std::time::Instant::now();
        let elapsed = at.duration_since(*self.since.get_or_insert(at)).as_secs_f32();
        if elapsed >= 1.0 {
            let mean = [0, 1].map(|i| self.title_ms[i] / self.frames[i].max(1) as f32);
            tracing::info!(frames = ?self.frames, resets = ?self.resets, title_ms = ?mean, elapsed,
                "vr.stereo3: recorded by eye");
            *self = Self { since: Some(at), ..Self::default() };
        }
    }
}
