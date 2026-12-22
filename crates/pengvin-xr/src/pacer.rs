//! `[vr] pacing = "refresh"`: the headset's frame loop on a thread of its own, at the headset's rate. Every frame
//! shows the newest finished pair with the poses it was drawn for, so a title slower than the headset neither waits
//! for it nor falls behind the runtime's clock.
//!
//! The lock of the session's queue orders everything: whoever releases images and names their poses holds it, as the
//! thread does while it ends a frame. That queue has to be one with graphics, also when the card has free compute
//! queues: a runtime may record graphics commands for it, and those hang a compute queue. Images go back only when the
//! card has finished them, so that no frame shows a pair that is still being drawn.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use openxr as xr;

use crate::{G, SessionStateMachine, XrError, frame, head, session, swapchain, views};

/// Takes the lock of the session's queue; the returned guard holds it.
pub type QueueLock = Arc<dyn Fn() -> Box<dyn Any> + Send + Sync>;

/// What the frames of a [`Pacer`] need of the host.
#[derive(Clone)]
pub struct Host {
    pub queue: QueueLock,
    /// The last point of the host's own clock that the card has reached; every pair is finished at one.
    pub reached: Arc<dyn Fn() -> u64 + Send + Sync>,
}

/// Pairs the card may still be drawing. Each has swapchains of its own: the runtime lets only one image of a swapchain
/// be waited for and not yet released.
pub(crate) const PENDING: usize = 3;

/// What of the runtime's frame loop only one thread may use.
pub(crate) struct Frames {
    pub waiter: xr::FrameWaiter,
    pub stream: xr::FrameStream<G>,
    pub machine: SessionStateMachine,
}

impl Frames {
    /// Follows the session's state. True when a new LOCAL space makes the poses shown before worthless.
    pub(crate) fn poll<L>(&mut self, session: &xr::Session<G>, lock: &impl Fn() -> L) -> Result<bool, XrError> {
        let mut buffer = xr::EventDataBuffer::new();
        let mut moved = false;
        while let Some(event) = session
            .instance()
            .poll_event(&mut buffer)
            .map_err(|r| XrError::from_call("xrPollEvent", r))?
        {
            match event {
                xr::Event::SessionStateChanged(e) => {
                    let state = e.state().into();
                    tracing::info!(?state, "vr.openxr: state");
                    let _queue = lock();
                    match self.machine.on_state_changed(state) {
                        session::Action::BeginSession => {
                            session.begin(views::VIEW_TYPE).map_err(|r| XrError::from_call("xrBeginSession", r))?;
                            head::set_outlines(crate::present::outlines(session));
                        }
                        session::Action::EndSession => {
                            session.end().map_err(|r| XrError::from_call("xrEndSession", r))?;
                        }
                        session::Action::Exit => {
                            return Err(XrError::Unsupported("session exited"));
                        }
                        session::Action::None => {}
                    }
                }
                xr::Event::ReferenceSpaceChangePending(e)
                    if e.reference_space_type() == xr::ReferenceSpaceType::LOCAL =>
                {
                    head::space_changed();
                    moved = true;
                }
                xr::Event::InstanceLossPending(_) => {
                    return Err(XrError::Unsupported("instance loss pending"));
                }
                _ => {}
            }
        }
        Ok(moved)
    }
}

/// A picture in images that are released before it is shown.
pub(crate) enum Shown {
    Views { views: Vec<xr::View>, local: bool, chains: [Arc<xr::Swapchain<G>>; 2], extents: [xr::Extent2Di; 2] },
    Quad { chain: Arc<xr::Swapchain<G>>, extent: xr::Extent2Di, pose: xr::Posef, size: xr::Extent2Df },
}

/// The two spaces a picture is shown in: fixed to the head, and to the room.
pub(crate) struct Spaces {
    pub head: xr::Space,
    pub room: xr::Space,
}

impl Shown {
    fn release(&self) -> Result<(), XrError> {
        match self {
            Self::Views { chains: [left, right], .. } => swapchain::release(left).and(swapchain::release(right)),
            Self::Quad { chain, .. } => swapchain::release(chain),
        }
    }

    pub(crate) fn end(
        &self,
        stream: &mut xr::FrameStream<G>,
        state: &xr::FrameState,
        blend: xr::EnvironmentBlendMode,
        spaces: &Spaces,
    ) -> Result<(), XrError> {
        match self {
            Self::Views { views, local, chains: [left, right], extents } => frame::end_projection(
                stream,
                state,
                blend,
                if *local { &spaces.room } else { &spaces.head },
                views,
                &[left, right],
                extents,
            ),
            Self::Quad { chain, extent, pose, size } => {
                frame::end_quad(stream, state, blend, &spaces.head, chain, *extent, *pose, *size)
            }
        }
    }
}

/// The thread's frames since they were last read, for the log.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Ends {
    pub frames: u32,
    pub empty: u32,
    pub wait_us: u64,
    pub queue_us: u64,
    pub end_us: u64,
    pub end_most_us: u64,
    /// The longest time between two frames' ends.
    pub gap_most_us: u64,
    /// Pairs shown for the first time, those passed over for a newer one, and the times between the first.
    pub pairs: u32,
    pub passed: u32,
    /// 1, 2, 3 or more refreshes, and the longest.
    pub pair_gaps: [u32; 4],
    pub pair_gap_most_us: u64,
}

/// What comes next on the headset, once the card has reached `point`.
struct Next {
    /// Its images are ours until then.
    drawn: Option<Shown>,
    visible: bool,
    point: u64,
}

#[derive(Default)]
struct Clock {
    /// The newest frame of the runtime while the session runs.
    state: Option<xr::FrameState>,
    failed: Option<XrError>,
    session: Option<session::SessionState>,
    ends: Ends,
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// New pictures since the last frame ended.
    new: AtomicU32,
    clock: Mutex<Clock>,
    /// Taken with the queue lock held, never the other way round.
    screen: Mutex<Screen>,
}

#[derive(Default)]
struct Screen {
    shown: Option<Shown>,
    next: VecDeque<Next>,
}

impl Screen {
    /// Takes what the card has finished, with the queue lock held. The number of new pictures.
    fn settle(&mut self, reached: u64) -> Result<u32, XrError> {
        let mut new = 0;
        while let Some(next) = self.next.pop_front_if(|n| n.point <= reached) {
            if let Some(drawn) = &next.drawn {
                drawn.release()?;
            }
            self.shown = next.drawn.filter(|_| next.visible);
            new += u32::from(self.shown.is_some());
        }
        Ok(new)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) struct Pacer {
    shared: Arc<Shared>,
    pub host: Host,
    thread: Option<JoinHandle<()>>,
}

impl Pacer {
    pub(crate) fn start(
        frames: Frames,
        session: xr::Session<G>,
        spaces: Arc<Spaces>,
        blend: xr::EnvironmentBlendMode,
        host: Host,
    ) -> Result<Self, XrError> {
        let shared = Arc::new(Shared::default());
        let (theirs, hosts) = (Arc::clone(&shared), host.clone());
        let thread = std::thread::Builder::new()
            .name("vr-pacer".into())
            .spawn(move || {
                let result = run(frames, &session, &theirs, &spaces, blend, &hosts);
                let mut clock = lock(&theirs.clock);
                clock.state = None;
                clock.failed = result.err();
            })
            .map_err(|_| XrError::Unsupported("no thread for the headset's frames"))?;
        tracing::info!("vr.pacer: the headset's frames run at its own rate");
        Ok(Self { shared, host, thread: Some(thread) })
    }

    /// The runtime's newest frame, or none while the session does not run.
    pub(crate) fn state(&self) -> Result<Option<xr::FrameState>, XrError> {
        let mut clock = lock(&self.shared.clock);
        match clock.failed.take() {
            Some(error) => Err(error),
            None => Ok(clock.state),
        }
    }

    pub(crate) fn session(&self) -> session::SessionState {
        lock(&self.shared.clock).session.unwrap_or(session::SessionState::Unknown)
    }

    pub(crate) fn ends(&self) -> Ends {
        std::mem::take(&mut lock(&self.shared.clock).ends)
    }

    /// Shows a picture from the frame on by which the card has reached `point`; its acquired images are the pacer's now.
    pub(crate) fn show(&self, drawn: Shown, point: u64) {
        lock(&self.shared.screen).next.push_back(Next { drawn: Some(drawn), visible: true, point });
    }

    /// Shows nothing, after what is on its way.
    pub(crate) fn clear(&self) {
        lock(&self.shared.screen).next.push_back(Next { drawn: None, visible: false, point: 0 });
    }

    /// Waits until the card has finished all but fewer than `most` pictures.
    pub(crate) fn make_room(&self, most: usize) -> Result<(), XrError> {
        let since = Instant::now();
        loop {
            {
                let _queue = (self.host.queue)();
                let mut screen = lock(&self.shared.screen);
                if screen.next.len() < most {
                    return Ok(());
                }
                let new = screen.settle((self.host.reached)())?;
                self.shared.new.fetch_add(new, Ordering::Relaxed);
                if screen.next.len() < most {
                    return Ok(());
                }
            }
            if since.elapsed() > Duration::from_secs(5) {
                return Err(XrError::Unsupported("the card does not finish the eyes' pictures"));
            }
            std::thread::sleep(Duration::from_micros(300));
        }
    }

    /// Without waiting for it: the caller may hold the queue lock.
    pub(crate) fn stop(&self) {
        self.shared.stop.store(true, Ordering::Release);
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        self.stop();
        let Some(thread) = self.thread.take() else { return };
        // The runtime may hold the thread in xrWaitFrame; a shutdown does not wait for that for ever.
        let since = Instant::now();
        while !thread.is_finished() && since.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(2));
        }
        if thread.is_finished() {
            let _ = thread.join();
        } else {
            tracing::warn!("vr.pacer: still in a call of the runtime at shutdown");
        }
    }
}

fn run(
    mut frames: Frames,
    session: &xr::Session<G>,
    shared: &Shared,
    spaces: &Spaces,
    blend: xr::EnvironmentBlendMode,
    host: &Host,
) -> Result<(), XrError> {
    let mut ended: Option<Instant> = None;
    let mut renewed: Option<Instant> = None;
    let mut refresh_ns = i64::MAX;
    let queue = &host.queue;
    while !shared.stop.load(Ordering::Acquire) {
        if frames.poll(session, &|| queue())? {
            let mut screen = lock(&shared.screen);
            screen.shown = None;
            screen.next.iter_mut().for_each(|n| n.visible = false);
        }
        lock(&shared.clock).session = Some(frames.machine.state());
        if !frames.machine.should_render() {
            lock(&shared.clock).state = None;
            ended = None;
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let start = Instant::now();
        let state = frame::wait(&mut frames.waiter)?;
        let waited = Instant::now();
        head::waited(state.predicted_display_time.as_nanos());
        lock(&shared.clock).state = Some(state);
        let empty;
        let held;
        let new;
        {
            let _queue = queue();
            held = Instant::now();
            frame::begin(&mut frames.stream)?;
            let mut screen = lock(&shared.screen);
            new = screen.settle((host.reached)())? + shared.new.swap(0, Ordering::Relaxed);
            match screen.shown.as_ref().filter(|_| state.should_render) {
                Some(shown) => {
                    empty = false;
                    shown.end(&mut frames.stream, &state, blend, spaces)?;
                }
                None => {
                    empty = true;
                    frame::end_empty(&mut frames.stream, &state, blend)?;
                }
            }
        }
        let now = Instant::now();
        let us = |from: Instant, to: Instant| to.duration_since(from).as_micros() as u64;
        let ends = &mut lock(&shared.clock).ends;
        ends.frames += 1;
        ends.empty += u32::from(empty);
        ends.wait_us += us(start, waited);
        ends.queue_us += us(waited, held);
        ends.end_us += us(held, now);
        ends.end_most_us = ends.end_most_us.max(us(held, now));
        if let Some(before) = ended.replace(now) {
            ends.gap_most_us = ends.gap_most_us.max(us(before, now));
        }
        if new > 0 && !empty {
            ends.pairs += 1;
            ends.passed += new - 1;
            refresh_ns = refresh_ns.min(state.predicted_display_period.as_nanos().max(1));
            if let Some(before) = renewed.replace(now) {
                let gap = us(before, now);
                ends.pair_gaps[crate::present::step(gap as i64 * 1000, refresh_ns)] += 1;
                ends.pair_gap_most_us = ends.pair_gap_most_us.max(gap);
            }
        }
    }
    Ok(())
}
