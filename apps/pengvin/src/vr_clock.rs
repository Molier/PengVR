// The title's clock update, its addresses and prologue, and holding it by its last count are from bvrmods/larp-vr,
// crates/larp-game/src/hooks.rs (`GameTimer`) and apps/larp/src/hooks.rs (`timer_updated`) (GPL-3.0). See THIRD-PARTY.md.
//! `[vr] reference_still`: the world stands still from the left eye's shown picture to the right's, so that both eyes see
//! the same moment. It goes on while the camera is at the left eye, by the time that was held back as well.
//!
//! Once a frame, on its own thread, the title takes the time since the count it kept and steps its clocks by it, at least
//! 1/3000 s and at most 1/15 s. We move the count it kept.

#![allow(unsafe_code)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use pengvin_loader::settings::settings;

const UPDATE: usize = 0x0222_64D0;
/// `push rsi; push rdi; push rbx; sub rsp, 70h`.
const PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x70];
/// The count it kept, an `i64`.
const LAST_COUNT: usize = 0x0744_6270;
/// The address of the counter it reads (`QueryPerformanceCounter`).
const COUNTER: usize = 0x0679_3550;
/// Counts a second: `pengvin_win32::time`.
const FREQUENCY: i64 = 10_000_000;
/// The title's own longest step.
const LONGEST: i64 = FREQUENCY / 15;
/// Time held back beyond this is dropped: the world then runs slower than life.
const MOST_BEHIND: i64 = FREQUENCY / 2;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);
static BEHIND: Mutex<i64> = Mutex::new(0);

/// The count to keep in place of `last`, and the time then held back.
fn kept(still: bool, last: i64, now: i64, behind: i64) -> (i64, i64) {
    let passed = (now - last).clamp(0, FREQUENCY);
    if still {
        return (now, (behind + passed).min(MOST_BEHIND));
    }
    let step = (passed + behind).min(LONGEST.max(passed));
    (now - step, passed + behind - step)
}

unsafe extern "win64" fn hook() {
    let s = settings();
    let base = BASE.load(Ordering::Acquire);
    if s.reference && s.reference_still && base != 0 {
        let mut behind = BEHIND.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the title's counter function by its own pointer, and its last count, which only this thread writes,
        // inside the original below.
        unsafe {
            let counter: unsafe extern "win64" fn(*mut i64) -> i32 = std::mem::transmute(((base + COUNTER) as *const usize).read_volatile());
            let mut now = 0;
            counter(&raw mut now);
            let at = (base + LAST_COUNT) as *mut i64;
            let phase = if s.stereo3 {
                pengvin_xr::head::stereo3_still().filter(|_| !vixr_play::in_menu())
            } else {
                pengvin_xr::head::world_still(s.reference_hold)
            };
            match phase {
                Some(still) => {
                    let last = at.read_volatile();
                    let (count, left) = kept(still, last, now, *behind);
                    if s.stereo3 {
                        static TICKS: AtomicUsize = AtomicUsize::new(0);
                        let tick = TICKS.fetch_add(1, Ordering::Relaxed);
                        if tick < 12 || tick % 300 < 2 {
                            tracing::info!(tick, still, elapsed_us = (now - last) / 10, step_us = (now - count) / 10,
                                "vr.stereo3: title clock request");
                        }
                    }
                    at.write_volatile(count);
                    *behind = left;
                }
                // No eyes in turn now: a menu, a scene, loading.
                None => *behind = 0,
            }
        }
    }
    // SAFETY: set by the detour before the hook can be reached.
    unsafe {
        let original: unsafe extern "win64" fn() = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
        original();
    }
}

/// # Safety
/// `base` is the title's image, `size` bytes, mapped, and none of its code has run yet.
pub unsafe fn install(base: usize, size: usize) {
    let s = settings();
    if !s.openxr || !s.reference || UPDATE + PROLOGUE.len() > size || LAST_COUNT + 8 > size {
        return;
    }
    BASE.store(base, Ordering::Release);
    // SAFETY: by contract; the detour compares the prologue, whole instructions without relative operands.
    match unsafe { pengvin_loader::detour::detour(base + UPDATE, &PROLOGUE, &[], hook as *const () as usize, &ORIGINAL) } {
        Ok(()) => tracing::info!(still = s.reference_still, "vr.reference: the title's clock is hooked"),
        Err(why) => tracing::warn!(%why, "vr.reference: the title's clock is not hooked; the eyes see different moments"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_pair_returns_two_ticks_of_wall_time() {
        let tick = FREQUENCY / 45;
        let (count, debt) = kept(true, 0, tick, 0);
        assert_eq!((count, debt), (tick, tick));
        assert_eq!(kept(false, tick, tick * 2, debt), (0, 0));
    }

    #[test]
    fn time_held_back_is_given_back_in_steps_the_title_takes() {
        let ms = FREQUENCY / 1000;
        // Two frames of 30 ms still: no time passes for the title.
        let (count, behind) = kept(true, 0, 30 * ms, 0);
        assert_eq!((count, behind), (30 * ms, 30 * ms));
        let (count, behind) = kept(true, count, 60 * ms, behind);
        assert_eq!((count, behind), (60 * ms, 60 * ms));
        // The next one takes what fits into 1/15 s, the one after the rest.
        let (count, behind) = kept(false, count, 90 * ms, behind);
        assert_eq!((90 * ms - count, behind), (LONGEST, 90 * ms - LONGEST));
        let (count, left) = kept(false, 90 * ms, 120 * ms, behind);
        assert_eq!((120 * ms - count, left), (30 * ms + behind, 0));
        // Never without end, and a slow frame of its own is the title's to cut.
        assert_eq!(kept(true, 0, FREQUENCY, MOST_BEHIND).1, MOST_BEHIND);
        assert_eq!(kept(false, 0, 200 * ms, 0), (0, 0));
    }
}
