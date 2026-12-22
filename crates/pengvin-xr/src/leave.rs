//! The session's end when the process ends. A process that just exits may do so while one of its threads is inside the
//! runtime, holding what it shares with the compositor. So whoever runs the frame loop takes the session to its end,
//! and the exit waits a moment for that.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use openxr as xr;

use crate::pacer::Frames;
use crate::{G, frame, head, input};

/// For the runtime's way from a running session to its exit.
const LIMIT: Duration = Duration::from_millis(1200);

struct Leave {
    /// Sessions with a frame loop.
    open: u32,
    asked: Option<Instant>,
}

static LEAVE: Mutex<Leave> = Mutex::new(Leave { open: 0, asked: None });
static LEFT: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, Leave> {
    LEAVE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn opened() {
    lock().open += 1;
}

pub(crate) fn closed() {
    let mut leave = lock();
    leave.open = leave.open.saturating_sub(1);
    LEFT.notify_all();
}

/// Whether the frame loop is to end the session.
pub(crate) fn asked() -> bool {
    lock().asked.is_some()
}

/// Asks for the session's end, without waiting.
pub fn ask() {
    lock().asked.get_or_insert_with(Instant::now);
}

/// Waits until the session has ended, for a little over [`LIMIT`] after [`ask`].
pub fn wait() {
    let leave = lock();
    let Some(asked) = leave.asked.filter(|_| leave.open > 0) else { return };
    let left = (LIMIT + Duration::from_millis(100)).saturating_sub(asked.elapsed());
    let (leave, _) = LEFT.wait_timeout_while(leave, left, |l| l.open > 0).unwrap_or_else(|e| e.into_inner());
    if leave.open > 0 {
        tracing::warn!("vr.openxr: the process ends before its session has");
    }
}

/// Runs empty frames until the runtime has let the session go. The caller owns the frame loop and does not enter the
/// runtime afterwards.
pub(crate) fn run<L>(
    frames: &mut Frames,
    session: &xr::Session<G>,
    blend: xr::EnvironmentBlendMode,
    lock: &impl Fn() -> L,
) {
    let since = Instant::now();
    input::stop();
    head::stop();
    // Fails only when the session does not run, which then needs no end.
    if session.request_exit().is_ok() {
        // The session's exit is an error to the frame loop, as is everything else that ends it.
        while since.elapsed() < LIMIT && frames.poll(session, lock).is_ok() {
            if !frames.machine.should_render() {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            let Ok(state) = frame::wait(&mut frames.waiter) else { break };
            let _queue = lock();
            if frame::begin(&mut frames.stream).and_then(|()| frame::end_empty(&mut frames.stream, &state, blend)).is_err() {
                break;
            }
        }
    }
    tracing::info!(state = ?frames.machine.state(), ms = since.elapsed().as_millis() as u64, "vr.openxr: session left");
    closed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_waits_for_an_open_session_only() {
        let since = Instant::now();
        wait();
        opened();
        wait();
        assert!(!asked());
        ask();
        assert!(asked());
        let loop_ = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(30));
            closed();
        });
        wait();
        let took = since.elapsed();
        loop_.join().unwrap();
        assert!((Duration::from_millis(25)..LIMIT).contains(&took), "{took:?}");
        wait();
    }
}
