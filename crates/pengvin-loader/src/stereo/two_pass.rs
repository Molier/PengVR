//! The title-facing half of `[vr] two_pass`: the detour of the title's in-game tick (both modes:
//! it counts simulation ticks, and under `freeze` it freezes the clock of every other tick) and
//! the second call of the render-phase driver (`phases`).
//!
//! The tick wrapper is a port of egali's `ingame_ticking`, egali larp-vr 9ead949,
//! `apps/larp/src/hooks.rs` (GPL-3.0-or-later), without its time-of-day, head-tracking and reflex
//! parts; see THIRD-PARTY.md. The offsets below are egali's for the retail build, checked against
//! the build's hash here and the tick's first bytes by the detour; where PengVIn's own tree names
//! the same place it is said at the entry.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use super::clock::{self, Alternation, Controller, Intervals};
use super::{TwoPass, TwoPassClock};
use crate::detour::DetourError;

const RETAIL_1_0_2_1_BLAKE3: &str =
    "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// One build's places for the two-pass tests.
#[derive(Debug)]
pub struct Table {
    /// The in-game tick, `fn(state) -> usize`, called once per title frame on the thread that
    /// simulates. egali's `INGAME_TICK`; PengVIn's own mods name the same function's range
    /// (`mods/villain-wear/src/frame.rs`). Its first bytes: `push rsi; sub rsp, 0x30`.
    pub tick: usize,
    pub tick_entry: &'static [u8],
    /// `u8`, non-zero while the player has paused (`mods/villain-wear` reads the same byte).
    pub user_pause: usize,
    /// `f32`, the title's seconds per counter tick; 0 stops its clock.
    pub seconds_per_tick: usize,
    /// `f32` caps on one tick's step, which egali doubles while the live tick carries two frames.
    pub step_caps: [usize; 2],
    /// `u32`, the title's clock in milliseconds (`crates/rico/src/turn.rs` reads the same word).
    pub clock_ms: usize,
    /// The render-phase driver's phase ring in the list it is given: entries at +0x50, write,
    /// read and count words (egali `apps/larp/src/subrender.rs`, `inject_lighting_split`). The
    /// driver pops from it.
    pub ring_count: usize,
}

const RETAIL_1_0_2_1: Table = Table {
    tick: 0x81_2620,
    tick_entry: &[0x56, 0x48, 0x83, 0xEC, 0x30],
    user_pause: 0xABB_E2E0,
    seconds_per_tick: 0x9E4_F5C0,
    step_caps: [0x684_7660, 0x684_9844],
    clock_ms: 0xABB_EF40,
    ring_count: 0x458,
};

pub fn for_build(blake3_hex: &str) -> Option<&'static Table> {
    blake3_hex
        .eq_ignore_ascii_case(RETAIL_1_0_2_1_BLAKE3)
        .then_some(&RETAIL_1_0_2_1)
}

/// What [`install`] would place for these settings; nothing for `off`.
pub fn places(two_pass: TwoPass) -> &'static [&'static str] {
    match two_pass {
        TwoPass::Off => &[],
        TwoPass::Freeze => &["in-game tick"],
        TwoPass::Phases => &["in-game tick", "render-phase driver"],
    }
}

static MODE: AtomicU8 = AtomicU8::new(0);
static CLOCK_ADAPTIVE: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);
static TABLE: std::sync::OnceLock<&'static Table> = std::sync::OnceLock::new();
static TICK: AtomicUsize = AtomicUsize::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// The pass now being drawn: 0, 1, or `NO_PASS`.
static PASS: AtomicU8 = AtomicU8::new(NO_PASS);
const NO_PASS: u8 = u8::MAX;

static TICKS: AtomicU64 = AtomicU64::new(0);
static PASSES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static SECOND_RETURNS: AtomicU64 = AtomicU64::new(0);
static SECOND_SKIPPED: AtomicU64 = AtomicU64::new(0);
static SECOND_NS: AtomicU64 = AtomicU64::new(0);
static BASE_SPT: AtomicU32 = AtomicU32::new(0);
static BASE_CAPS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

struct Live {
    alternation: Alternation,
    controller: Controller,
    intervals: Intervals,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    alternation: Alternation::new(),
    controller: Controller::new(),
    intervals: Intervals::new(),
});

struct Window {
    since_ns: u64,
    clock_ms: u32,
}

static WINDOW: Mutex<Option<Window>> = Mutex::new(None);

fn now_ns() -> u64 {
    static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// The pass being drawn now, for marks in timing output: `Some(0)` live, `Some(1)` repeated.
pub fn pass() -> Option<u8> {
    let p = PASS.load(Ordering::Relaxed);
    (p != NO_PASS).then_some(p)
}

/// Whether a two-pass detour is in place.
pub fn installed() -> bool {
    INSTALLED.load(Ordering::Acquire)
}

fn mark(pass: u8) {
    PASS.store(pass, Ordering::Relaxed);
    PASSES[usize::from(pass & 1)].fetch_add(1, Ordering::Relaxed);
    if let Some(m) = pengvin_core::measurement::metric("vr.pass") {
        m.record(f64::from(pass));
    }
}

unsafe fn read<T: Copy>(at: usize) -> T {
    unsafe { (at as *const T).read_volatile() }
}

unsafe fn write<T>(at: usize, v: T) {
    unsafe { (at as *mut T).write_volatile(v) }
}

/// Once a second at most: passes, ticks, the clock ratio, per-pass tick intervals, and the second
/// driver call's counts.
fn maybe_log(base: usize, t: &Table) {
    let Ok(mut w) = WINDOW.try_lock() else { return };
    let now = now_ns();
    // SAFETY: a word of the mapped image, checked by the build's hash.
    let game_ms: u32 = unsafe { read(base + t.clock_ms) };
    let Some(window) = w.as_mut() else {
        *w = Some(Window {
            since_ns: now,
            clock_ms: game_ms,
        });
        return;
    };
    let wall = now.saturating_sub(window.since_ns);
    if wall < 1_000_000_000 {
        return;
    }
    let ratio = clock::ratio(window.clock_ms, game_ms, wall).unwrap_or(0.0);
    let ticks = TICKS.swap(0, Ordering::Relaxed);
    let p = [
        PASSES[0].swap(0, Ordering::Relaxed),
        PASSES[1].swap(0, Ordering::Relaxed),
    ];
    let (sum, n) = LIVE
        .try_lock()
        .map(|mut l| l.intervals.take())
        .unwrap_or_default();
    let mult = LIVE
        .try_lock()
        .map(|l| l.controller.mult)
        .unwrap_or(f32::NAN);
    let returns = SECOND_RETURNS.swap(0, Ordering::Relaxed);
    let skipped = SECOND_SKIPPED.swap(0, Ordering::Relaxed);
    let second_ns = SECOND_NS.swap(0, Ordering::Relaxed);
    tracing::info!(
        target: "vixr",
        "two_pass {}: passes/s {:.1} (pass0 {:.1}, pass1 {:.1}), sim ticks/s {:.1}, clock ratio {:.3}, mult {:.3}, tick interval ms pass0 {:.2} pass1 {:.2}, second calls returned {} skipped {} mean {:.2} ms",
        if MODE.load(Ordering::Relaxed) == 1 { "freeze" } else { "phases" },
        clock::per_second(p[0] + p[1], wall),
        clock::per_second(p[0], wall),
        clock::per_second(p[1], wall),
        clock::per_second(ticks, wall),
        ratio,
        mult,
        clock::mean_ms(sum[0], n[0]),
        clock::mean_ms(sum[1], n[1]),
        returns,
        skipped,
        clock::mean_ms(second_ns, returns),
    );
    *window = Window {
        since_ns: now,
        clock_ms: game_ms,
    };
}

/// In place of the title's in-game tick.
extern "win64" fn tick(state: usize) -> usize {
    // SAFETY: `install` stored the moved start of a function of this signature before placing.
    let original: extern "win64" fn(usize) -> usize =
        unsafe { std::mem::transmute(TICK.load(Ordering::Acquire)) };
    let base = BASE.load(Ordering::Acquire);
    let Some(&t) = TABLE.get() else {
        return original(state);
    };
    TICKS.fetch_add(1, Ordering::Relaxed);
    if MODE.load(Ordering::Relaxed) == 1 {
        // SAFETY (all reads and writes below): words of the mapped image at the build's places,
        // on the title's simulating thread, as egali's wrapper does.
        let spt_at = base + t.seconds_per_tick;
        let mut spt_bits = BASE_SPT.load(Ordering::Relaxed);
        if spt_bits == 0 {
            let cur: f32 = unsafe { read(spt_at) };
            if cur.is_finite() && cur > 0.0 && cur < 1.0 {
                spt_bits = cur.to_bits();
                BASE_SPT.store(spt_bits, Ordering::Relaxed);
                tracing::info!(target: "vixr", "two_pass freeze: the title's seconds per tick {cur:e}");
            }
        }
        let adaptive = CLOCK_ADAPTIVE.load(Ordering::Relaxed);
        if adaptive {
            for (i, &rva) in t.step_caps.iter().enumerate() {
                let mut cap = BASE_CAPS[i].load(Ordering::Relaxed);
                if cap == 0 {
                    let cur: f32 = unsafe { read(base + rva) };
                    if cur.is_finite() && (0.01..=0.1).contains(&cur) {
                        cap = cur.to_bits();
                        BASE_CAPS[i].store(cap, Ordering::Relaxed);
                    }
                }
                if cap != 0 {
                    unsafe { write(base + rva, f32::from_bits(cap) * 2.0) };
                }
            }
        }
        let paused = unsafe { read::<u8>(base + t.user_pause) } != 0;
        if spt_bits != 0 {
            let now = now_ns();
            let pass = match LIVE.try_lock() {
                Ok(mut live) => {
                    let pass = live.alternation.pass(paused);
                    if let Some(p) = pass {
                        live.intervals.start(now, p);
                    }
                    if pass == Some(0) && adaptive {
                        let game_ms: u32 = unsafe { read(base + t.clock_ms) };
                        let mult = live.controller.step(now, game_ms);
                        unsafe { write(spt_at, f32::from_bits(spt_bits) * mult) };
                    }
                    pass
                }
                Err(_) => None,
            };
            match pass {
                Some(1) => unsafe { write(spt_at, 0.0f32) },
                Some(0) if !adaptive => unsafe { write(spt_at, f32::from_bits(spt_bits)) },
                _ => {}
            }
            match pass {
                Some(p) => mark(p),
                None => PASS.store(NO_PASS, Ordering::Relaxed),
            }
        }
    }
    maybe_log(base, t);
    original(state)
}

/// The render-phase driver's call under `[vr] two_pass = "phases"`: the title's call, then, if it
/// left its phase ring empty, a second one (K2). With the ring not empty a second call would run
/// phases the next frame owns, so it is skipped and counted. Without `phases`, just the call.
pub fn run_phases(
    original: extern "win64" fn(usize, usize, usize, usize) -> u64,
    list: usize,
    b: usize,
    c: usize,
    d: usize,
) -> u64 {
    if MODE.load(Ordering::Relaxed) != 2 {
        return original(list, b, c, d);
    }
    mark(0);
    let result = original(list, b, c, d);
    let Some(&t) = TABLE.get() else { return result };
    // SAFETY: the driver's own list, as it was handed to it; the count word is in its ring header.
    let left: u32 = if list == 0 {
        u32::MAX
    } else {
        unsafe { read(list + t.ring_count) }
    };
    if left == 0 {
        mark(1);
        let at = now_ns();
        original(list, b, c, d);
        SECOND_NS.fetch_add(now_ns() - at, Ordering::Relaxed);
        SECOND_RETURNS.fetch_add(1, Ordering::Relaxed);
    } else {
        SECOND_SKIPPED.fetch_add(1, Ordering::Relaxed);
    }
    PASS.store(NO_PASS, Ordering::Relaxed);
    maybe_log(BASE.load(Ordering::Acquire), t);
    result
}

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("[vr] two_pass has no places for this build ({0})")]
    UnknownBuild(String),
    #[error("[vr] two_pass: the in-game tick not placed: {0}")]
    Tick(DetourError),
    #[error("[vr] two_pass is already placed")]
    AlreadyInstalled,
}

/// Places the two-pass detours the settings ask for; with `off`, none, and returns `Ok(false)`.
/// The render-phase driver is not detoured here: its call goes through [`run_phases`] from the
/// driver's detour, whoever places it.
///
/// # Safety
/// `base` is the mapped image whose hash is `blake3_hex`, and no title thread runs yet.
pub unsafe fn install(
    blake3_hex: &str,
    base: usize,
    two_pass: TwoPass,
    clock: TwoPassClock,
) -> Result<bool, InstallError> {
    if two_pass == TwoPass::Off {
        return Ok(false);
    }
    let t =
        for_build(blake3_hex).ok_or_else(|| InstallError::UnknownBuild(blake3_hex.to_owned()))?;
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return Err(InstallError::AlreadyInstalled);
    }
    let _ = TABLE.set(t);
    BASE.store(base, Ordering::Release);
    CLOCK_ADAPTIVE.store(clock == TwoPassClock::Adaptive, Ordering::Relaxed);
    MODE.store(
        if two_pass == TwoPass::Freeze { 1 } else { 2 },
        Ordering::Release,
    );
    // SAFETY: as this function's contract; the entry bytes are checked by the detour, `tick` has
    // the tick's signature and lives for the process.
    unsafe {
        crate::detour::detour(
            base + t.tick,
            t.tick_entry,
            &[],
            tick as *const () as usize,
            &TICK,
        )
    }
    .map_err(|e| {
        MODE.store(0, Ordering::Release);
        INSTALLED.store(false, Ordering::Release);
        InstallError::Tick(e)
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_places_nothing_and_touches_no_memory() {
        // A base of 0: anything placed or read would fault.
        assert!(places(TwoPass::Off).is_empty());
        assert!(matches!(
            unsafe {
                install(
                    RETAIL_1_0_2_1_BLAKE3,
                    0,
                    TwoPass::Off,
                    TwoPassClock::Adaptive,
                )
            },
            Ok(false)
        ));
        assert!(!installed());
        assert_eq!(pass(), None);
    }

    #[test]
    fn off_passes_the_driver_call_through_once() {
        static CALLS: AtomicU64 = AtomicU64::new(0);
        extern "win64" fn driver(_: usize, _: usize, _: usize, _: usize) -> u64 {
            CALLS.fetch_add(1, Ordering::Relaxed);
            7
        }
        assert_eq!(run_phases(driver, 0, 0, 0, 0), 7);
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(SECOND_RETURNS.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn unknown_build_is_refused_before_any_place() {
        let e = unsafe { install("00", 0, TwoPass::Freeze, TwoPassClock::Off) };
        assert!(matches!(e, Err(InstallError::UnknownBuild(_))));
        assert!(!installed());
    }

    #[test]
    fn the_retail_table_is_found_by_its_hash_in_any_case() {
        assert!(for_build(&RETAIL_1_0_2_1_BLAKE3.to_ascii_uppercase()).is_some());
        assert_eq!(places(TwoPass::Freeze), ["in-game tick"]);
        assert_eq!(places(TwoPass::Phases).len(), 2);
    }
}
