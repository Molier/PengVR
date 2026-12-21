//! A lock-free single-writer snapshot of a few `u32` words (a sequence lock), so the pacer and
//! present threads read the latest eye-gaze sample and filtered gaze state without taking any
//! lock (VI-XR rule: those threads never wait on a lock another thread may hold across
//! `xrWaitFrame`/`xrEndFrame` or a queue wait).
//!
//! The pattern is the classic seqlock (Linux `include/linux/seqlock.h`, as `larp-gpu`'s
//! `finals.rs` already uses it): the writer makes the sequence odd, stores the words, makes it
//! even again; a reader retries while the sequence is odd or moved. Every word is an atomic,
//! so a torn read is only ever a retry, never UB. `crossbeam_utils::atomic::AtomicCell` was
//! the reuse candidate but its reader falls back to a spin lock under contention, which is
//! what the present thread must not do. Writers are serialized by the caller (one thread, or
//! under the caller's own mutex); a reader gives up after `tries` and the caller falls back.

use std::sync::atomic::{AtomicU32, Ordering, fence};

use super::gaze::{GazeSample, GazeState};

pub struct SeqWords<const N: usize> {
    seq: AtomicU32,
    words: [AtomicU32; N],
}

impl<const N: usize> SeqWords<N> {
    pub const fn new() -> Self {
        Self {
            seq: AtomicU32::new(0),
            words: [const { AtomicU32::new(0) }; N],
        }
    }

    /// Publishes `words`. Callers serialize writes.
    pub fn write(&self, words: [u32; N]) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (a, w) in self.words.iter().zip(words) {
            a.store(w, Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    /// The last complete write; `None` if none yet or a writer kept it busy for `tries` reads.
    pub fn read(&self, tries: u32) -> Option<[u32; N]> {
        for _ in 0..tries.max(1) {
            let s0 = self.seq.load(Ordering::Acquire);
            if s0 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let mut out = [0u32; N];
            for (o, a) in out.iter_mut().zip(&self.words) {
                *o = a.load(Ordering::Relaxed);
            }
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s0 {
                return (s0 != 0).then_some(out);
            }
        }
        None
    }
}

impl<const N: usize> Default for SeqWords<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// A gaze sample and its time (any monotonic microsecond clock; `u64` split in two words).
pub fn encode_sample(s: &GazeSample, at_us: u64) -> [u32; 10] {
    let b = f32::to_bits;
    [
        b(s.dir_view[0]),
        b(s.dir_view[1]),
        b(s.dir_view[2]),
        b(s.origin_view[0]),
        b(s.origin_view[1]),
        b(s.origin_view[2]),
        b(s.confidence),
        u32::from(s.valid) | u32::from(s.tracked) << 1,
        at_us as u32,
        (at_us >> 32) as u32,
    ]
}

pub fn decode_sample(w: [u32; 10]) -> (GazeSample, u64) {
    let f = f32::from_bits;
    (
        GazeSample {
            dir_view: [f(w[0]), f(w[1]), f(w[2])],
            origin_view: [f(w[3]), f(w[4]), f(w[5])],
            confidence: f(w[6]),
            valid: w[7] & 1 != 0,
            tracked: w[7] & 2 != 0,
        },
        u64::from(w[8]) | u64::from(w[9]) << 32,
    )
}

pub fn encode_state(s: &GazeState) -> [u32; 11] {
    let b = f32::to_bits;
    [
        b(s.dir_view[0]),
        b(s.dir_view[1]),
        b(s.dir_view[2]),
        b(s.uv[0]),
        b(s.uv[1]),
        b(s.confidence),
        u32::from(s.active_eye) | u32::from(s.in_saccade) << 1,
        b(s.angular_vel_deg_s),
        b(s.effective_inner_deg),
        b(s.effective_mid_deg),
        0,
    ]
}

pub fn decode_state(w: [u32; 11]) -> GazeState {
    let f = f32::from_bits;
    GazeState {
        dir_view: [f(w[0]), f(w[1]), f(w[2])],
        uv: [f(w[3]), f(w[4])],
        confidence: f(w[5]),
        active_eye: w[6] & 1 != 0,
        in_saccade: w[6] & 2 != 0,
        angular_vel_deg_s: f(w[7]),
        effective_inner_deg: f(w[8]),
        effective_mid_deg: f(w[9]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn empty_until_written_then_last_write() {
        let s = SeqWords::<3>::new();
        assert_eq!(s.read(4), None);
        s.write([1, 2, 3]);
        assert_eq!(s.read(4), Some([1, 2, 3]));
        s.write([4, 5, 6]);
        assert_eq!(s.read(4), Some([4, 5, 6]));
    }

    #[test]
    fn readers_never_see_a_torn_write() {
        let s = Arc::new(SeqWords::<8>::new());
        let stop = Arc::new(AtomicBool::new(false));
        let w = {
            let (s, stop) = (s.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut i = 1u32;
                while !stop.load(Ordering::Relaxed) {
                    s.write([i; 8]);
                    i = i.wrapping_add(1).max(1);
                }
            })
        };
        let mut seen = 0;
        for _ in 0..200_000 {
            if let Some(v) = s.read(16) {
                assert!(v.iter().all(|&x| x == v[0]), "torn read {v:?}");
                seen += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        w.join().unwrap();
        assert!(seen > 0);
    }

    #[test]
    fn sample_and_state_round_trip() {
        let g = GazeSample {
            dir_view: [0.1, -0.2, -0.97],
            origin_view: [0.0, 0.01, 0.0],
            confidence: 0.6,
            valid: true,
            tracked: false,
        };
        let at = 0x1_2345_6789u64;
        let (back, t) = decode_sample(encode_sample(&g, at));
        assert_eq!(t, at);
        assert_eq!(back.dir_view, g.dir_view);
        assert_eq!(back.origin_view, g.origin_view);
        assert_eq!(
            (back.confidence, back.valid, back.tracked),
            (0.6, true, false)
        );
        let st = GazeState {
            dir_view: [0.0, 0.0, -1.0],
            uv: [0.4, 0.55],
            confidence: 1.0,
            active_eye: true,
            in_saccade: true,
            angular_vel_deg_s: 310.0,
            effective_inner_deg: 14.0,
            effective_mid_deg: 26.0,
        };
        assert_eq!(decode_state(encode_state(&st)), st);
    }
}
