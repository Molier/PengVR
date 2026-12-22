//! Per-hand haptic pulse queue, pattern mixer and heavy/light blend.
//!
//! VI-XR's own code. The per-hand priority rule follows cyberpunk-vr-port
//! (https://github.com/dariulone/cyberpunk-vr-port, commit d0b863ba, MIT, Copyright (c) 2026 dariulone;
//! `rust/crates/cvr-rig/src/vrik/haptics.rs`), whose code is bound to a global clock, a mutex and
//! `extern "C"` OpenXR/PSVR2 sinks and is not taken. There a new event
//! replaces what is playing unless that has a higher priority and is still
//! running; here each hand keeps a small fixed queue and the highest-priority
//! pulse wins the frame.
//!
//! The heavy/light two-channel mix idea comes from GTAVXR's gamepad-rumble
//! haptics (idea only, no code): a continuous "floor" channel and an event
//! channel, cross-bled into each hand. The blend here is a normalized
//! cross-fade, so it conserves the total and never needs clipping.
//!
//! Everything is pure state: no clock, no allocation, no I/O, no unsafe.

#![forbid(unsafe_code)]

/// Pulse slots per hand.
pub const CHANNEL_CAPACITY: usize = 8;

/// A named haptic event with a default pulse shape.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HapticEvent {
    /// A weapon shot.
    Shot,
    /// One step of a reload (magazine out/in, bolt).
    ReloadStep,
    /// A hand touched something.
    Contact,
    /// A menu/UI tick.
    UiTick,
    /// A low-health warning beat.
    LowHealth,
    /// Anything else, identified by a caller-defined id.
    Custom(u8),
}

impl HapticEvent {
    /// The default `(amplitude_0_1, duration_ms)` for this event.
    pub const fn default_pulse(self) -> (f32, u32) {
        match self {
            Self::Shot => (0.9, 90),
            Self::ReloadStep => (0.5, 45),
            Self::Contact => (0.6, 60),
            Self::UiTick => (0.25, 20),
            Self::LowHealth => (0.35, 120),
            Self::Custom(_) => (0.5, 50),
        }
    }
}

/// A clamped amplitude: non-finite and negative values become zero.
fn sanitize_amplitude(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// One queued pulse.
#[derive(Clone, Copy, Debug)]
struct Pulse {
    event: HapticEvent,
    /// Sanitized initial amplitude.
    amplitude: f32,
    /// Total length, at least one millisecond.
    duration_ms: u32,
    remaining_ms: u32,
    priority: u8,
    /// Insertion order, for deterministic tie-breaks.
    seq: u64,
}

impl Pulse {
    /// Linear fade: full amplitude when fresh, zero at expiry.
    fn current_amplitude(&self) -> f32 {
        self.amplitude * (self.remaining_ms as f32 / self.duration_ms as f32)
    }
}

/// One hand's pulse queue.
///
/// [`HapticChannel::push`] queues a pulse, [`HapticChannel::tick`] advances
/// time and reports the single pulse the runtime should play. Amplitudes fade
/// linearly over the pulse's duration. The highest priority wins; equal
/// priorities prefer the louder current amplitude, then the older pulse.
#[derive(Clone, Copy, Debug)]
pub struct HapticChannel {
    slots: [Option<Pulse>; CHANNEL_CAPACITY],
    next_seq: u64,
    /// Sub-millisecond time carried between ticks so fractional frame times
    /// do not drift.
    partial_ms: f32,
}

impl Default for HapticChannel {
    fn default() -> Self {
        Self::new()
    }
}

impl HapticChannel {
    /// An empty channel.
    pub fn new() -> Self {
        Self {
            slots: [None; CHANNEL_CAPACITY],
            next_seq: 0,
            partial_ms: 0.0,
        }
    }

    /// Queue `event` at `amplitude` with `priority` (higher wins).
    ///
    /// `amplitude` is sanitized and clamped to `[0, 1]`; a zero result is
    /// ignored. The duration is the event's [`HapticEvent::default_pulse`]
    /// length. When all slots are full the lowest-priority pending pulse (then
    /// the one closest to expiry, then the oldest) is evicted; if the incoming
    /// pulse is not strictly higher priority than that one it is dropped
    /// instead.
    pub fn push(&mut self, event: HapticEvent, amplitude: f32, priority: u8) {
        let amplitude = sanitize_amplitude(amplitude);
        if amplitude <= 0.0 {
            return;
        }
        let (_, duration_ms) = event.default_pulse();
        let pulse = Pulse {
            event,
            amplitude,
            duration_ms: duration_ms.max(1),
            remaining_ms: duration_ms.max(1),
            priority,
            seq: self.next_seq,
        };
        let index = match self.slots.iter().position(Option::is_none) {
            Some(index) => index,
            None => {
                let Some(index) = self.eviction_index() else {
                    return;
                };
                let lowest = self.slots[index].map_or(0, |pulse| pulse.priority);
                if priority <= lowest {
                    return;
                }
                index
            }
        };
        self.slots[index] = Some(pulse);
        self.next_seq = self.next_seq.wrapping_add(1);
    }

    /// Advance `dt_ms` and report `(amplitude, remaining_ms)` for the pulse to
    /// play this frame, or `None` when nothing is active.
    ///
    /// Non-finite or negative `dt_ms` counts as zero (the pulses hold).
    /// Fractional milliseconds are accumulated across ticks. Expired pulses
    /// are removed, so the next priority is returned as soon as the top one
    /// ends.
    pub fn tick(&mut self, dt_ms: f32) -> Option<(f32, u32)> {
        let dt = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms
        } else {
            0.0
        };
        self.partial_ms += dt;
        let whole = self.partial_ms.floor();
        self.partial_ms -= whole;
        let step = whole as u32;
        if step > 0 {
            for slot in &mut self.slots {
                if let Some(pulse) = slot {
                    pulse.remaining_ms = pulse.remaining_ms.saturating_sub(step);
                    if pulse.remaining_ms == 0 {
                        *slot = None;
                    }
                }
            }
        }
        self.best()
            .map(|pulse| (pulse.current_amplitude(), pulse.remaining_ms))
    }

    /// The pulse [`HapticChannel::tick`] would report, without advancing time:
    /// `(event, amplitude, remaining_ms)`.
    pub fn peek(&self) -> Option<(HapticEvent, f32, u32)> {
        self.best()
            .map(|pulse| (pulse.event, pulse.current_amplitude(), pulse.remaining_ms))
    }

    /// Number of queued pulses.
    pub fn len(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    /// Whether no pulse is queued.
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    /// Drop every pulse and the carried sub-millisecond time.
    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// The slot that would be evicted on overflow: lowest priority, then the
    /// least remaining time, then the oldest.
    fn eviction_index(&self) -> Option<usize> {
        let mut best: Option<(usize, u8, u32, u64)> = None;
        for (index, slot) in self.slots.iter().enumerate() {
            let Some(pulse) = slot else {
                continue;
            };
            let replace = match best {
                None => true,
                Some((_, priority, remaining, seq)) => {
                    (pulse.priority, pulse.remaining_ms, pulse.seq) < (priority, remaining, seq)
                }
            };
            if replace {
                best = Some((index, pulse.priority, pulse.remaining_ms, pulse.seq));
            }
        }
        best.map(|(index, _, _, _)| index)
    }

    /// The pulse to play: highest priority, then loudest, then oldest.
    fn best(&self) -> Option<&Pulse> {
        let mut best: Option<&Pulse> = None;
        for pulse in self.slots.iter().flatten() {
            let better = match best {
                None => true,
                Some(current) => {
                    pulse.priority > current.priority
                        || (pulse.priority == current.priority
                            && (pulse.current_amplitude() > current.current_amplitude()
                                || (pulse.current_amplitude() == current.current_amplitude()
                                    && pulse.seq < current.seq)))
                }
            };
            if better {
                best = Some(pulse);
            }
        }
        best
    }
}

/// Mix a heavy (floor) and light (event) channel into the two motors.
///
/// `cross_bleed` is clamped to `[0, 1]`; inputs are sanitized like amplitudes
/// and outputs are clamped to `[0, 1]`. The mix is a normalized cross-fade:
/// `out_heavy = heavy * (1 - x) + light * x` and the mirror for the light
/// channel, so the pair always sums to the (clamped) input total, `x = 0`
/// passes through and `x = 1` swaps the channels.
pub fn blend_heavy_light(heavy: f32, light: f32, cross_bleed: f32) -> (f32, f32) {
    let heavy = sanitize_amplitude(heavy);
    let light = sanitize_amplitude(light);
    let cross = if cross_bleed.is_finite() {
        cross_bleed.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mixed_heavy = (heavy * (1.0 - cross) + light * cross).clamp(0.0, 1.0);
    let mixed_light = (light * (1.0 - cross) + heavy * cross).clamp(0.0, 1.0);
    (mixed_heavy, mixed_light)
}

/// How strong and how high a haptic waveform is, read block by block: what a motor driven by strength and pitch can
/// give of a track made for a voice coil.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wave {
    level: f32,
    /// Of the last sample not near zero.
    positive: bool,
    crossings: f32,
    seconds: f32,
}

impl Wave {
    /// Below this a sample is silence, not a side of zero.
    const FLOOR: f32 = 0.01;
    /// The strength falls to a third in this long after the wave stops; it rises at once.
    const FALL_S: f32 = 0.025;
    /// The pitch is that of about this much of the wave.
    const PITCH_S: f32 = 0.08;

    /// Strength (0 to 1) and pitch (Hz, 0 while silent) after `samples`, `rate` a second.
    pub fn read(&mut self, samples: impl Iterator<Item = f32>, rate: f32) -> (f32, f32) {
        let (mut peak, mut n, mut crossings) = (0.0f32, 0u32, 0u32);
        for sample in samples {
            n += 1;
            let size = sanitize_amplitude(sample.abs());
            peak = peak.max(size);
            if size > Self::FLOOR && (sample > 0.0) != self.positive {
                self.positive = !self.positive;
                crossings += 1;
            }
        }
        let seconds = n as f32 / rate.max(1.0);
        let keep = (-seconds / Self::PITCH_S).exp();
        self.crossings = self.crossings * keep + crossings as f32;
        self.seconds = self.seconds * keep + seconds;
        self.level = peak.max(self.level * (-seconds / Self::FALL_S).exp());
        if self.level < Self::FLOOR || self.seconds <= 0.0 {
            return (0.0, 0.0);
        }
        (self.level, self.crossings / (2.0 * self.seconds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wave_is_read_as_its_strength_and_pitch() {
        for hz in [60.0f32, 170.0, 300.0] {
            let mut wave = Wave::default();
            let mut read = (0.0, 0.0);
            for block in 0..25 {
                let at = |i: i32| {
                    (std::f32::consts::TAU * hz * (block * 384 + i) as f32 / 48_000.0).sin() * 0.6
                };
                read = wave.read((0..384).map(at), 48_000.0);
            }
            assert!(
                (read.0 - 0.6).abs() < 0.05 && (read.1 / hz - 1.0).abs() < 0.12,
                "{hz}: {read:?}"
            );
            // Silence ends it within a tenth of a second.
            for _ in 0..13 {
                read = wave.read((0..384).map(|_| 0.0), 48_000.0);
            }
            assert_eq!(read, (0.0, 0.0));
        }
        assert_eq!(
            Wave::default().read([f32::NAN, 0.001].into_iter(), 48_000.0),
            (0.0, 0.0)
        );
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn event_defaults_are_in_range() {
        let events = [
            HapticEvent::Shot,
            HapticEvent::ReloadStep,
            HapticEvent::Contact,
            HapticEvent::UiTick,
            HapticEvent::LowHealth,
            HapticEvent::Custom(0),
            HapticEvent::Custom(255),
        ];
        for event in events {
            let (amplitude, duration_ms) = event.default_pulse();
            assert!((0.0..=1.0).contains(&amplitude), "{event:?}");
            assert!(duration_ms > 0, "{event:?}");
        }
    }

    #[test]
    fn tick_returns_the_pushed_pulse_undecayed_at_dt_zero() {
        let mut channel = HapticChannel::new();
        channel.push(HapticEvent::Shot, 0.8, 2);
        assert_eq!(channel.len(), 1);
        let (amplitude, remaining) = channel.tick(0.0).unwrap();
        assert!(close(amplitude, 0.8));
        assert_eq!(remaining, HapticEvent::Shot.default_pulse().1);
    }

    #[test]
    fn tick_decays_linearly_and_expires() {
        let mut channel = HapticChannel::new();
        let (_, duration) = HapticEvent::Shot.default_pulse();
        channel.push(HapticEvent::Shot, 0.8, 2);
        let (amplitude, remaining) = channel.tick(duration as f32 / 2.0).unwrap();
        assert_eq!(remaining, duration / 2);
        assert!(close(amplitude, 0.4));
        assert_eq!(channel.tick(duration as f32), None);
        assert!(channel.is_empty());
    }

    #[test]
    fn overflow_evicts_the_lowest_priority_pulse() {
        let mut channel = HapticChannel::new();
        for priority in 1..=CHANNEL_CAPACITY as u8 {
            channel.push(HapticEvent::UiTick, 0.5, priority);
        }
        assert_eq!(channel.len(), CHANNEL_CAPACITY);
        channel.push(HapticEvent::Shot, 0.5, 9);
        assert_eq!(channel.len(), CHANNEL_CAPACITY);
        let priorities: Vec<u8> = channel.slots.iter().flatten().map(|p| p.priority).collect();
        assert!(!priorities.contains(&1));
        assert!(priorities.contains(&9));
    }

    #[test]
    fn overflow_discards_the_incoming_pulse_when_it_is_lowest() {
        let mut channel = HapticChannel::new();
        for _ in 0..CHANNEL_CAPACITY {
            channel.push(HapticEvent::UiTick, 0.5, 5);
        }
        channel.push(HapticEvent::Shot, 0.5, 1);
        assert_eq!(channel.len(), CHANNEL_CAPACITY);
        assert!(channel.slots.iter().flatten().all(|p| p.priority == 5));
    }

    #[test]
    fn simultaneous_events_pick_the_highest_priority() {
        let mut channel = HapticChannel::new();
        channel.push(HapticEvent::UiTick, 0.2, 0);
        channel.push(HapticEvent::Contact, 0.4, 1);
        channel.push(HapticEvent::Shot, 0.9, 3);
        let (amplitude, remaining) = channel.tick(0.0).unwrap();
        assert!(close(amplitude, 0.9));
        assert_eq!(remaining, HapticEvent::Shot.default_pulse().1);
    }

    #[test]
    fn equal_priority_prefers_the_louder_pulse() {
        let mut channel = HapticChannel::new();
        channel.push(HapticEvent::UiTick, 0.2, 1);
        channel.push(HapticEvent::UiTick, 0.7, 1);
        let (amplitude, _) = channel.tick(0.0).unwrap();
        assert!(close(amplitude, 0.7));
    }

    #[test]
    fn non_finite_and_negative_amplitudes_are_sanitized() {
        let mut channel = HapticChannel::new();
        for amplitude in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 0.0] {
            channel.push(HapticEvent::Shot, amplitude, 1);
        }
        assert!(channel.is_empty());
        channel.push(HapticEvent::Shot, 5.0, 1);
        let (amplitude, _) = channel.tick(0.0).unwrap();
        assert!(close(amplitude, 1.0));
    }

    #[test]
    fn non_finite_and_negative_dt_hold_the_pulse() {
        let mut channel = HapticChannel::new();
        let (_, duration) = HapticEvent::Shot.default_pulse();
        channel.push(HapticEvent::Shot, 0.8, 1);
        for dt in [0.0, -5.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (_, remaining) = channel.tick(dt).unwrap();
            assert_eq!(remaining, duration, "dt {dt}");
        }
    }

    #[test]
    fn fractional_dt_accumulates_without_drift() {
        let mut channel = HapticChannel::new();
        let (_, duration) = HapticEvent::Shot.default_pulse();
        channel.push(HapticEvent::Shot, 0.5, 1);
        for _ in 0..4 {
            channel.tick(0.25).unwrap();
        }
        let (_, remaining) = channel.tick(0.0).unwrap();
        assert_eq!(remaining, duration - 1);
    }

    #[test]
    fn after_the_top_pulse_expires_the_next_priority_is_returned() {
        let mut channel = HapticChannel::new();
        channel.push(HapticEvent::UiTick, 0.3, 1); // 20 ms
        channel.push(HapticEvent::Shot, 0.9, 3); // 90 ms
        let (amplitude, _) = channel.tick(0.0).unwrap();
        assert!(close(amplitude, 0.9));
        let (amplitude, remaining) = channel.tick(20.0).unwrap();
        assert!(close(amplitude, 0.9 * 70.0 / 90.0));
        assert_eq!(remaining, 70);
        assert_eq!(channel.tick(70.0), None);
    }

    #[test]
    fn clear_empties_the_channel() {
        let mut channel = HapticChannel::new();
        channel.push(HapticEvent::Shot, 0.5, 1);
        channel.tick(10.0);
        channel.clear();
        assert!(channel.is_empty());
        assert_eq!(channel.len(), 0);
        assert_eq!(channel.tick(1.0), None);
    }

    #[test]
    fn blend_passes_through_at_zero_and_swaps_at_one() {
        let (heavy, light) = blend_heavy_light(0.8, 0.2, 0.0);
        assert!(close(heavy, 0.8) && close(light, 0.2));
        let (heavy, light) = blend_heavy_light(0.8, 0.2, 1.0);
        assert!(close(heavy, 0.2) && close(light, 0.8));
    }

    #[test]
    fn blend_is_symmetric_in_the_two_channels() {
        for (heavy, light, cross) in [(0.9, 0.1, 0.35), (0.2, 0.6, 0.5), (0.0, 1.0, 0.75)] {
            let (a, b) = blend_heavy_light(heavy, light, cross);
            let (c, d) = blend_heavy_light(light, heavy, cross);
            assert!(close(a, d) && close(b, c));
        }
    }

    #[test]
    fn blend_clamps_cross_bleed_and_outputs() {
        for cross in [-1.0, 2.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (heavy, light) = blend_heavy_light(2.0, -3.0, cross);
            assert!(
                heavy.is_finite() && (0.0..=1.0).contains(&heavy),
                "cross {cross}"
            );
            assert!(
                light.is_finite() && (0.0..=1.0).contains(&light),
                "cross {cross}"
            );
        }
    }

    #[test]
    fn blend_preserves_the_total_amplitude() {
        let (heavy, light) = blend_heavy_light(0.7, 0.3, 0.35);
        assert!(close(heavy + light, 1.0));
    }
}
