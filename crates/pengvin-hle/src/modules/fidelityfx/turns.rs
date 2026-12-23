//! The upscaler's side of the gaze camera by turns (`[vr] gaze_cam`). The title has one upscaler and thinks it draws one
//! view. The narrow view keeps that one, the wide view gets another of the same kind, and each is told the angle its frame
//! was drawn with, vectors to that view's own last frame, and the time since.

use pengvin_gpu::external::turns::{Maker, Moves, Seen};
use pengvin_gpu::external::{Image, Upscale};

use super::*;

const NARROW: usize = 0;
const WIDE: usize = 1;

/// A frame of ours and which one it was.
#[derive(Clone, Copy)]
struct Past {
    seen: Seen,
    tick: u32,
}

#[derive(Default)]
pub(super) struct Views {
    wide: Option<(Amd, bool, u32)>,
    maker: Maker,
    held: [Option<Past>; 2],
    last: Option<Past>,
    tick: u32,
    resets: u32,
}

/// What an upscaling is given in place of the title's own.
pub(super) struct Given {
    /// Another context than the title's, and what a list that uses it holds.
    pub context: Option<(usize, Arc<()>)>,
    pub motion: Option<Image>,
    pub ticks: u32,
    pub reset: bool,
}

/// The angle the frame with these planes was drawn with, when the gaze camera drew it: the title names one it does not
/// change from frame to frame.
pub(super) fn fov_y(near: f32, far: f32) -> Option<f32> {
    frame(near, far).map(|(seen, _)| seen.fov_y)
}

fn frame(near: f32, far: f32) -> Option<(Seen, bool)> {
    let (rendered, exact) = pengvin_gpu::external::turns::seen(near, far)?;
    let (seen, turn) = Seen::of(&rendered)?;
    exact.then_some((seen, turn.wide))
}

impl Views {
    pub(super) fn retire(&mut self) -> Option<Retired> {
        (self.held, self.last) = ([None; 2], None);
        self.wide.take().map(|(amd, ..)| Retired::Amd(amd))
    }

    /// None for a frame that is no turn of ours, or that the title's own upscaler takes as it is.
    pub(super) fn give(&mut self, host: &Host, u: &Upscale, title: &DispatchUpscale, create: CreateUpscale, fsr3: bool, retired: &mut Vec<Retired>) -> Option<Given> {
        let f = |i: usize| f32::from_bits(title.settings[i]);
        let Some((seen, wide)) = frame(f(5), f(6)) else {
            let ended = self.last.is_some();
            retired.extend(self.retire());
            // The title's own upscaler last saw another view.
            return ended.then_some(Given { context: None, motion: None, ticks: 1, reset: true });
        };
        self.tick = self.tick.wrapping_add(1);
        if title.settings[4] & 0xff != 0 {
            (self.held, self.last) = ([None; 2], None);
        }
        let context = if wide {
            let generation = models::generation();
            if self.wide.as_ref().is_none_or(|(_, made, at)| (*made, *at) != (fsr3, generation)) {
                retired.extend(self.wide.take().map(|(amd, ..)| Retired::Amd(amd)));
                self.held[WIDE] = None;
                match make_amd(host, create, fsr3, Vec::new()) {
                    Ok(amd) => self.wide = Some((amd, fsr3, generation)),
                    Err(code) => {
                        once!(warn, code, "vr.gaze_cam: no upscaler of its own for the wide view; it starts anew every time");
                        self.held = [None; 2];
                    }
                }
            }
            self.wide.as_ref().map(|(amd, ..)| (amd.handle, Arc::clone(&amd.lifetime)))
        } else {
            None
        };
        let which = if wide { WIDE } else { NARROW };
        let now = Past { seen, tick: self.tick };
        let (held, last) = (self.held[which].replace(now), self.last.replace(now));
        let made = match (held, last) {
            (Some(held), Some(last)) if create.flags & (1 << 1) == 0 => {
                let ticks = self.tick.wrapping_sub(held.tick);
                let moves = Moves {
                    wide,
                    now: seen,
                    last: last.seen,
                    held: held.seen,
                    ticks,
                    render: title.render_size,
                    scale: title.motion_scale,
                    jitter: title.jitter,
                    planes: [f(5), f(6), f(8)],
                    flags: create.flags,
                };
                match pengvin_gpu::vk::dlssg::xr_inset::context() {
                    Some(ctx) => self.maker.motion(ctx, u, &moves).map(|motion| motion.map(|motion| (motion, ticks))),
                    None => Err("no device".to_owned()),
                }
            }
            _ => Ok(None),
        };
        let made = made.unwrap_or_else(|why| {
            once!(warn, why, "vr.gaze_cam: no vectors to a view's own last frame");
            None
        });
        if made.is_none() {
            self.resets += 1;
            if self.resets.is_power_of_two() {
                tracing::info!(resets = self.resets, wide, "vr.gaze_cam: an upscaler starts anew");
            }
        }
        let (motion, ticks) = made.map_or((None, 1), |(motion, ticks)| (Some(motion), ticks));
        Some(Given { context, reset: motion.is_none(), motion, ticks })
    }
}

impl Given {
    /// Puts it into a dispatch that has the title's own.
    pub(super) fn into(self, dispatch: &mut DispatchUpscale, state: u32) {
        if let Some(motion) = self.motion {
            dispatch.resources[2] = Resource { resource: motion.image as usize as *mut c_void, description: motion.description, state };
            dispatch.motion_scale = [1.0; 2];
        }
        dispatch.settings[2] = (f32::from_bits(dispatch.settings[2]) * self.ticks as f32).to_bits();
        if self.reset {
            dispatch.settings[4] |= 1;
        }
    }
}
