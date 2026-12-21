//! Pure parts of the two-pass tests: egali's clock controller, the per-second window and the
//! per-pass interval sums. No title memory is touched here.
//!
//! The controller is a port of egali larp-vr 9ead949, `apps/larp/src/hooks.rs` `ingame_ticking`
//! (the `SYNCED_CTRL` block, GPL-3.0-or-later): every 250 ms or more, the ratio of title-clock
//! milliseconds to wall milliseconds is measured and the multiplier moves 40 % of the way to the
//! value that would have made it 1, clamped to 0.8..=2.2, from a start of 1.45.

/// Multiplier at start, as egali's.
pub const START: f32 = 1.45;
pub const MIN: f32 = 0.8;
pub const MAX: f32 = 2.2;
/// Shortest window between two controller steps.
pub const STEP_NS: u64 = 250_000_000;

/// egali's adaptive clock multiplier for the live pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Controller {
    pub mult: f32,
    last: Option<(u64, u32)>,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    pub const fn new() -> Self {
        Self {
            mult: START,
            last: None,
        }
    }

    /// One look at the clocks (`now_ns` wall, `game_ms` the title's millisecond clock); returns the
    /// multiplier to use for this live tick.
    pub fn step(&mut self, now_ns: u64, game_ms: u32) -> f32 {
        match self.last {
            None => self.last = Some((now_ns, game_ms)),
            Some((t0, g0)) if now_ns.saturating_sub(t0) >= STEP_NS => {
                let wall_ms = (now_ns - t0) as f32 / 1e6;
                let game = game_ms.wrapping_sub(g0) as f32;
                if game > 20.0 && wall_ms > 20.0 {
                    let ratio = game / wall_ms;
                    let target = (self.mult / ratio).clamp(MIN, MAX);
                    self.mult = (self.mult * 0.6 + target * 0.4).clamp(MIN, MAX);
                }
                self.last = Some((now_ns, game_ms));
            }
            Some(_) => {}
        }
        self.mult
    }
}

/// Title milliseconds per wall millisecond; `None` for an empty window. The title's clock is a
/// wrapping u32.
pub fn ratio(game_from: u32, game_to: u32, wall_ns: u64) -> Option<f64> {
    (wall_ns > 0).then(|| f64::from(game_to.wrapping_sub(game_from)) / (wall_ns as f64 / 1e6))
}

/// Events per second over a window.
pub fn per_second(count: u64, wall_ns: u64) -> f64 {
    if wall_ns == 0 {
        0.0
    } else {
        count as f64 * 1e9 / wall_ns as f64
    }
}

/// Mean milliseconds of `n` intervals that sum to `sum_ns`.
pub fn mean_ms(sum_ns: u64, n: u64) -> f64 {
    if n == 0 {
        0.0
    } else {
        sum_ns as f64 / n as f64 / 1e6
    }
}

/// The pass of each title tick under `freeze`: 0 live, 1 frozen, alternating; a paused title
/// keeps its clock and gives no pass (egali's: the pause is left alone).
#[derive(Debug, Default, Clone, Copy)]
pub struct Alternation {
    next: u64,
}

impl Alternation {
    pub const fn new() -> Self {
        Self { next: 0 }
    }

    pub fn pass(&mut self, paused: bool) -> Option<u8> {
        if paused {
            return None;
        }
        let pass = (self.next & 1) as u8;
        self.next += 1;
        Some(pass)
    }
}

/// Per-pass sums of the time from one tick's start to the next one's, attributed to the earlier
/// tick's pass.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Intervals {
    last: Option<(u64, u8)>,
    pub sum_ns: [u64; 2],
    pub count: [u64; 2],
}

impl Intervals {
    pub const fn new() -> Self {
        Self {
            last: None,
            sum_ns: [0; 2],
            count: [0; 2],
        }
    }

    pub fn start(&mut self, now_ns: u64, pass: u8) {
        if let Some((at, p)) = self.last {
            let p = usize::from(p & 1);
            self.sum_ns[p] += now_ns.saturating_sub(at);
            self.count[p] += 1;
        }
        self.last = Some((now_ns, pass));
    }

    /// The sums so far, cleared; the running interval carries on.
    pub fn take(&mut self) -> ([u64; 2], [u64; 2]) {
        let out = (self.sum_ns, self.count);
        self.sum_ns = [0; 2];
        self.count = [0; 2];
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn controller_starts_at_egalis_value_and_waits_a_window() {
        let mut c = Controller::default();
        assert_eq!(c.step(0, 1000), START);
        assert_eq!(c.step(100 * MS, 1050), START, "under 250 ms nothing moves");
    }

    #[test]
    fn controller_moves_towards_a_ratio_of_one_and_settles() {
        // A title whose clock runs at (mult / 2) of wall time: half its frames are frozen.
        let mut c = Controller::default();
        let (mut now, mut game) = (0u64, 0u32);
        c.step(now, game);
        for _ in 0..60 {
            let mult = c.mult;
            now += 250 * MS;
            game = game.wrapping_add((250.0 * mult / 2.0) as u32);
            c.step(now, game);
        }
        assert!(
            (c.mult - 2.0).abs() < 0.02,
            "settles where the ratio is 1: {}",
            c.mult
        );
    }

    #[test]
    fn controller_clamps_and_ignores_tiny_windows() {
        let mut c = Controller::default();
        c.step(0, 0);
        c.step(250 * MS, 10); // 10 ms of title time: ignored
        assert_eq!(c.mult, START);
        for i in 1..50u64 {
            c.step(250 * MS * (i + 1), (i as u32) * 25); // ratio 0.1
        }
        assert!((c.mult - MAX).abs() < 1e-4, "{}", c.mult);
        let mut c = Controller::default();
        c.step(0, 0);
        for i in 1..50u64 {
            c.step(250 * MS * i, (i as u32) * 2500); // ratio 10
        }
        assert!((c.mult - MIN).abs() < 1e-4, "{}", c.mult);
    }

    #[test]
    fn controller_survives_the_clock_wrapping() {
        let mut c = Controller::default();
        c.step(0, u32::MAX - 100);
        let m = c.step(250 * MS, 150); // 251 ms of title time across the wrap
        assert!(m > MIN && m < MAX);
        assert!(
            (m - START).abs() < 0.01,
            "ratio ~1 keeps the multiplier: {m}"
        );
    }

    #[test]
    fn ratio_per_second_and_means() {
        assert_eq!(ratio(0, 500, 1000 * MS), Some(0.5));
        assert_eq!(ratio(u32::MAX, 999, 1000 * MS), Some(1.0));
        assert_eq!(ratio(0, 1, 0), None);
        assert_eq!(per_second(60, 1000 * MS), 60.0);
        assert_eq!(per_second(60, 0), 0.0);
        assert_eq!(mean_ms(30 * MS, 3), 10.0);
        assert_eq!(mean_ms(5, 0), 0.0);
    }

    #[test]
    fn alternation_pairs_and_pauses() {
        let mut a = Alternation::default();
        let got: Vec<_> = [false, false, true, false, false, true, true, false]
            .iter()
            .map(|&p| a.pass(p))
            .collect();
        assert_eq!(
            got,
            [
                Some(0),
                Some(1),
                None,
                Some(0),
                Some(1),
                None,
                None,
                Some(0)
            ]
        );
    }

    #[test]
    fn intervals_go_to_the_earlier_pass() {
        let mut i = Intervals::default();
        i.start(0, 0);
        i.start(10 * MS, 1);
        i.start(14 * MS, 0);
        i.start(24 * MS, 1);
        let (sum, n) = i.take();
        assert_eq!(n, [2, 1]);
        assert_eq!(sum, [20 * MS, 4 * MS]);
        i.start(30 * MS, 0);
        assert_eq!(
            i.take(),
            ([0, 6 * MS], [0, 1]),
            "the running interval survives a take"
        );
    }
}
