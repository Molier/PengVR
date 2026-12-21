// Adapted from egaliTechnology/larp-vr crates/larp-gpu/src/vr/cadence.rs at 9ead949 (GPL-3.0)
//! Frame-cadence filters: quantised eye spacing (IPD) and the missed-refresh period filter.
//!
//! Pure state, no clock, no I/O, no unsafe. Units follow the upstream source: eye spacing is
//! observed in millimetres and quantised to tenths of a millimetre (`594` = 59.4 mm); periods
//! are in nanoseconds (`predicted_display_period`, `XrFrameState`).

#![forbid(unsafe_code)]

/// Valid eye-spacing window, millimetres (upstream `cadence.rs:16`).
pub const SPACING_MIN_MM: f32 = 45.0;
/// Valid eye-spacing window, millimetres (upstream `cadence.rs:16`).
pub const SPACING_MAX_MM: f32 = 85.0;
/// Millimetre to tenth-millimetre factor (upstream `cadence.rs:20`: `mm * 10.`).
const SPACING_SCALE: f32 = 10.0;
/// EMA weight for a new eye-spacing sample (upstream `cadence.rs:24`).
const SPACING_EMA: f32 = 0.2;
/// Deadband around the quantised value, in tenths of a millimetre (upstream `cadence.rs:25`: `3.0`).
const SPACING_DEADBAND_X10: f32 = 3.0;
/// Consecutive out-of-band samples before a new value is accepted (upstream `cadence.rs:30`: `6`).
const SPACING_SUSTAINED: u8 = 6;

/// Smallest period the filter reports, nanoseconds (upstream `cadence.rs:135`: `5_000_000`).
const PERIOD_MIN_NS: u64 = 5_000_000;
/// Largest period the filter reports, nanoseconds (upstream `cadence.rs:135`: `25_000_000`).
const PERIOD_MAX_NS: u64 = 25_000_000;
/// How far above the stable period counts as "slower", nanoseconds (upstream `cadence.rs:136`: `200_000`).
const PERIOD_SLOWER_MARGIN_NS: u64 = 200_000;
/// Tolerance around a whole multiple of the stable period, nanoseconds (upstream `cadence.rs:140`: `300_000`).
const PERIOD_MULTIPLE_TOL_NS: u64 = 300_000;
/// Above this raw period a whole multiple is recognised before clamping, nanoseconds
/// (upstream `cadence.rs:140`: `raw > 25_000_000`, the pre-clamp 27.78 ms comment at `:138`).
const PERIOD_RECOGNISE_ABOVE_NS: u64 = 25_000_000;
/// A period may stay slower than the stable one for this many observations (upstream `cadence.rs:141,143`: `30`).
const PERIOD_SLOWER_LIMIT: u32 = 30;

/// Quantises the filtered stereo baseline (IPD) once for both the title and AFW, so small
/// per-refresh eye-pose fluctuations do not invalidate upscaler history.
///
/// Upstream `cadence.rs:5-39` (`EyeSpacing`, `observe` at `:15-38`, test at `:186-199`).
/// `suppressed` counts samples dropped because they differed from the held quantum before a new
/// one was sustained (upstream field `suppressed`, `:12`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EyeSpacing {
    /// Current quantised spacing in tenths of a millimetre (`0` = none yet).
    current: u32,
    /// Filtered spacing in tenths of a millimetre.
    mean: f32,
    /// Consecutive samples away from `current`.
    sustained: u8,
    /// Samples suppressed while a change was not yet sustained.
    suppressed: u32,
}

impl EyeSpacing {
    /// Feeds a raw spacing sample in millimetres. Returns the new quantised spacing (tenths of a
    /// millimetre) on the sample that establishes or changes it, `None` while holding/jittering.
    ///
    /// Upstream `cadence.rs:15-38`.
    pub fn observe(&mut self, mm: f32) -> Option<u32> {
        if !(SPACING_MIN_MM..=SPACING_MAX_MM).contains(&mm) {
            self.sustained = 0;
            return None;
        }
        let sample = mm * SPACING_SCALE;
        if self.current == 0 {
            self.mean = sample;
        } else {
            self.mean += (sample - self.mean) * SPACING_EMA;
            if (self.mean - self.current as f32).abs() < SPACING_DEADBAND_X10 {
                self.sustained = 0;
            } else {
                self.sustained += 1;
            }
            if self.sustained < SPACING_SUSTAINED {
                self.suppressed += u32::from(sample.round() as u32 != self.current);
                return None;
            }
        }
        self.sustained = 0;
        self.current = self.mean.round() as u32;
        Some(self.current)
    }

    /// The held quantised spacing in tenths of a millimetre (`None` before the first sample).
    pub const fn current(&self) -> Option<u32> {
        if self.current == 0 {
            None
        } else {
            Some(self.current)
        }
    }

    /// Samples dropped before a sustained change was accepted (upstream `suppressed`).
    pub const fn suppressed(&self) -> u32 {
        self.suppressed
    }
}

/// Missed-refresh period filter: some runtimes return a multiple of the headset period on a
/// missed refresh; those intermittent doubles must not be fed back into the game's frame limiter.
///
/// Upstream `cadence.rs:126-150` (`Period`, `observe` at `:134-150`, test at `:224-237`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Period {
    /// Last accepted period, nanoseconds (`0` = none yet).
    stable: u64,
    /// Consecutive observations slower than `stable` while the filter is active.
    slower: u32,
}

impl Period {
    /// Observes a raw display period in nanoseconds; `active` is upstream's `aer` flag (the
    /// alternating-eye / frame-generation path is on, so missed-refresh doubling is filtered).
    /// Returns the period to use, clamped to `[5 ms, 25 ms]`.
    ///
    /// Upstream `cadence.rs:134-150`.
    pub fn observe(&mut self, raw: u64, active: bool) -> u64 {
        let next = raw.clamp(PERIOD_MIN_NS, PERIOD_MAX_NS);
        if active && self.stable != 0 && raw > self.stable + PERIOD_SLOWER_MARGIN_NS {
            self.slower += 1;
            // Recognise missed refreshes before clamping 27.78 ms to 25 ms.
            let multiple = (raw + self.stable / 2) / self.stable;
            if (multiple >= 2
                && raw.abs_diff(self.stable * multiple) < PERIOD_MULTIPLE_TOL_NS
                && raw > PERIOD_RECOGNISE_ABOVE_NS)
                || self.slower < PERIOD_SLOWER_LIMIT
            {
                self.slower = self.slower.min(PERIOD_SLOWER_LIMIT);
                return self.stable;
            }
        }
        self.slower = 0;
        self.stable = next;
        next
    }

    /// The last accepted (clamped) period in nanoseconds (`0` before the first observation).
    pub const fn stable(&self) -> u64 {
        self.stable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ported from upstream `cadence.rs:186-199` (`ipd.suppressed` -> accessor).
    #[test]
    fn eye_spacing_rejects_jitter_but_tracks_real_adjustments() {
        let mut ipd = EyeSpacing::default();
        assert_eq!(ipd.observe(f32::NAN), None);
        assert_eq!(ipd.observe(59.4), Some(594));
        for i in 0..300 {
            assert_eq!(ipd.observe([59.3, 59.5, 59.4][i % 3]), None);
        }
        assert_eq!(ipd.suppressed(), 200);
        assert_eq!(ipd.observe(70.0), None);
        for _ in 0..60 {
            ipd.observe(64.0);
        }
        assert!(ipd.current().unwrap().abs_diff(640) <= 3);
        assert_eq!(ipd.observe(0.0), None);
    }

    #[test]
    fn eye_spacing_bounds_and_infinities() {
        let mut ipd = EyeSpacing::default();
        // Outside the 45..=85 mm window: rejected, never a value.
        assert_eq!(ipd.observe(44.99), None);
        assert_eq!(ipd.observe(85.01), None);
        assert_eq!(ipd.observe(f32::INFINITY), None);
        assert_eq!(ipd.observe(f32::NEG_INFINITY), None);
        assert_eq!(ipd.current(), None);
        // Boundaries are inside the window.
        assert_eq!(ipd.observe(45.0), Some(450));
        assert_eq!(ipd.current(), Some(450));
        let mut hi = EyeSpacing::default();
        assert_eq!(hi.observe(85.0), Some(850));
        // A value that leaves the window holds the last quantum rather than clearing it.
        assert_eq!(ipd.observe(1.0), None);
        assert_eq!(ipd.current(), Some(450));
    }

    /// Ported from upstream `cadence.rs:224-237`.
    #[test]
    fn refresh_and_skips() {
        let mut period = Period::default();
        for _ in 0..300 {
            assert_eq!(period.observe(13_888_900, true), 13_888_900);
            assert_eq!(period.observe(27_777_800, true), 13_888_900);
        }
        assert_eq!(period.observe(11_111_111, true), 11_111_111);
        for _ in 0..30 {
            period.observe(13_888_900, true);
        }
        assert_eq!(period.stable(), 13_888_900);
        assert_eq!(period.observe(20_000_000, false), 20_000_000);
    }

    #[test]
    fn period_clamps_to_five_to_twenty_five_milliseconds() {
        let mut p = Period::default();
        assert_eq!(p.observe(1_000_000, false), PERIOD_MIN_NS);
        assert_eq!(p.observe(99_000_000, false), PERIOD_MAX_NS);
        // Inactive path never filters: a 2x period passes through clamped.
        assert_eq!(p.observe(27_777_800, false), PERIOD_MAX_NS);
        assert_eq!(p.stable(), PERIOD_MAX_NS);
    }

    #[test]
    fn period_accepts_two_times_multiple_before_clamping_only_above_25ms() {
        // 11.11 ms stable, then 22.22 ms (a 2x missed refresh at 90 Hz): raw is below 25 ms, so
        // the multiple check does not apply; the slower-counter arm still holds for < 30 calls.
        let mut p = Period::default();
        assert_eq!(p.observe(11_111_111, true), 11_111_111);
        for _ in 0..29 {
            assert_eq!(p.observe(22_222_222, true), 11_111_111);
        }
        // 30th slower observation is accepted as the new stable period.
        assert_eq!(p.observe(22_222_222, true), 22_222_222);
        assert_eq!(p.stable(), 22_222_222);
    }

    #[test]
    fn period_non_multiple_drift_accepted_after_slower_limit() {
        let mut p = Period::default();
        assert_eq!(p.observe(13_888_900, true), 13_888_900);
        // A period that is not a multiple (raw <= 25 ms) is held for 29 calls, then accepted.
        let raw = 20_000_000;
        for _ in 0..29 {
            assert_eq!(p.observe(raw, true), 13_888_900);
        }
        assert_eq!(p.observe(raw, true), raw);
    }

    #[test]
    fn period_holds_through_intermittent_doubles_without_counting_to_limit() {
        let mut p = Period::default();
        assert_eq!(p.observe(13_888_900, true), 13_888_900);
        // 27.78 ms > 25 ms and exactly 2x stable: recognised as a missed refresh and never
        // accumulates the slower counter, so this can repeat indefinitely.
        for _ in 0..1000 {
            assert_eq!(p.observe(27_777_800, true), 13_888_900);
        }
        assert_eq!(p.stable(), 13_888_900);
    }
}
