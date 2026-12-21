//! Alternate-eye rendering (`VIXR_STEREO_MODE=aer`, true-stereo milestone 1): pure logic.
//!
//! The title renders one picture per frame; AER moves its camera by half the IPD along the head's
//! right axis, left on even title frames and right on odd ones, so every picture is a real view
//! from one eye. Each picture is shown only in its own eye (with the pose it was rendered with);
//! the other eye keeps its last picture until its next frame.
//!
//! This module holds what is testable without a GPU:
//! - [`Alternator`]: the eye of each title frame, and the `(pose, eye)` tags carried from the
//!   camera setup to the frame's present ([`TagQueue`]).
//! - [`ShownEyes`]: the pose each eye image was last rendered with (the projection layer's views).
//! - [`HistoryGate`]: when each eye's upscaler history must be reset (M1b).
//! - [`mv_eye_delta_uv`]: the camera-only motion-vector correction (M1b): the title's motion
//!   vectors point at the previous frame, which is the *other* eye; a per-eye upscaler history is
//!   two frames old and seen from the *same* eye.
//!
//! The per-eye upscaler history follows cyberpunk-vr-port's `UpscalerViews` (MIT, (c) 2026
//! dariulone, `src/Stereo/UpscalerViews.cpp` at d0b863ba): one extra context made from the title's
//! own creation description, the second eye's dispatches pointed at it.

use std::collections::VecDeque;

/// One of the two eyes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Eye {
    Left = 0,
    Right = 1,
}

impl Eye {
    /// The eye of the `n`-th title frame (even: left, odd: right).
    pub const fn of_frame(n: u64) -> Self {
        if n % 2 == 0 { Self::Left } else { Self::Right }
    }

    /// The other eye.
    pub const fn other(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    /// -1 for the left eye, +1 for the right (along the head's right axis).
    pub const fn sign(self) -> f32 {
        match self {
            Self::Left => -1.0,
            Self::Right => 1.0,
        }
    }

    /// The array index (0 left, 1 right; the OpenXR view order).
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(i: usize) -> Self {
        if i == 0 { Self::Left } else { Self::Right }
    }

    /// The eye's camera offset along the head's right axis (metres) for an IPD of `ipd`.
    pub fn offset(self, ipd: f32) -> f32 {
        self.sign() * ipd.max(0.0) * 0.5
    }
}

/// Hands out the eye of each title frame set up: strictly alternating.
#[derive(Clone, Debug, Default)]
pub struct Alternator {
    frames: u64,
}

impl Alternator {
    pub const fn new() -> Self {
        Self { frames: 0 }
    }

    /// The eye of the next title frame set up.
    pub fn next_eye(&mut self) -> Eye {
        let e = Eye::of_frame(self.frames);
        self.frames = self.frames.wrapping_add(1);
        e
    }

    /// Frames handed out so far.
    pub const fn frames(&self) -> u64 {
        self.frames
    }
}

/// The tags `(pose, eye)` of frames set up and not yet presented, oldest first (at most `cap`):
/// the camera setup pushes, the title's present pops, and whatever renders in between (the
/// upscaler's dispatch) reads the oldest: the frame being rendered.
#[derive(Clone, Debug)]
pub struct TagQueue<P> {
    /// (pose, eye, presents counted when the tag was pushed).
    q: VecDeque<(Option<P>, Option<Eye>, u64)>,
    cap: usize,
    stats: TagStats,
    last_popped: Option<Eye>,
    pops: u64,
    max_lag: Option<u64>,
}

/// live-fix: how well setups and presents pair up (the queue pairs them by count, not by frame id): a setup that is
/// never presented or a present without a setup shifts every later tag by one, so a picture would be routed with the
/// other eye's tag (pose, cant). Counters since the last [`TagQueue::take_stats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TagStats {
    /// Camera setups (pushes).
    pub pushed: u64,
    /// Presents (pops).
    pub popped: u64,
    /// Oldest tags dropped because the queue was full (setups without a present).
    pub overflow: u64,
    /// Presents with no tag queued (a present without a setup).
    pub empty: u64,
    /// Presents whose eye was the same as the previous present's (AER must alternate L, R, L, ...).
    pub same_eye: u64,
    /// Most tags queued at a push.
    pub max_len: usize,
    /// Per present: how many presents happened between the popped tag's setup and this present (its "lag"). A
    /// steady lag above the title's real pipelining depth means the queue carries a stale backlog (left from setups
    /// without presents, e.g. while loading) and every present gets a tag several frames old; an odd excess also
    /// swaps the eyes. Min / max / sum over the presents with a tag.
    pub lag_min: u64,
    pub lag_max: u64,
    pub lag_sum: u64,
    /// Tags dropped by [`TagQueue::set_max_lag`] (stale backlog trimmed at a present).
    pub trimmed: u64,
}

impl<P: Copy> TagQueue<P> {
    pub fn new(cap: usize) -> Self {
        Self {
            q: VecDeque::new(),
            cap: cap.max(1),
            stats: TagStats::default(),
            last_popped: None,
            pops: 0,
            max_lag: None,
        }
    }

    /// Mitigation (off by default): at a present, tags older than `max_lag` presents are dropped while a newer one is
    /// queued, so a stale backlog cannot persist.
    pub fn set_max_lag(&mut self, max_lag: Option<u64>) {
        self.max_lag = max_lag;
    }

    pub fn push(&mut self, pose: Option<P>, eye: Option<Eye>) {
        self.q.push_back((pose, eye, self.pops));
        self.stats.pushed += 1;
        self.stats.max_len = self.stats.max_len.max(self.q.len());
        while self.q.len() > self.cap {
            self.q.pop_front();
            self.stats.overflow += 1;
        }
    }

    /// At a present: the presented frame's tag.
    pub fn pop(&mut self) -> (Option<P>, Option<Eye>) {
        self.stats.popped += 1;
        if let Some(m) = self.max_lag {
            while self.q.len() > 1 && self.q.front().is_some_and(|t| self.pops - t.2 > m) {
                self.q.pop_front();
                self.stats.trimmed += 1;
            }
        }
        let t = self.q.pop_front();
        match &t {
            None => self.stats.empty += 1,
            Some((_, _, at)) => {
                let lag = self.pops - at;
                let s = &mut self.stats;
                s.lag_min = if s.popped - s.empty == 1 {
                    lag
                } else {
                    s.lag_min.min(lag)
                };
                s.lag_max = s.lag_max.max(lag);
                s.lag_sum += lag;
            }
        }
        self.pops += 1;
        let t = t.map_or((None, None), |(p, e, _)| (p, e));
        if let Some(e) = t.1 {
            self.stats.same_eye += u64::from(self.last_popped == Some(e));
            self.last_popped = Some(e);
        }
        t
    }

    /// The pairing counters since the last call (reset).
    pub fn take_stats(&mut self) -> TagStats {
        std::mem::take(&mut self.stats)
    }

    /// The eye of the oldest frame not yet presented (the one rendering now).
    pub fn rendering_eye(&self) -> Option<Eye> {
        self.q.front().and_then(|t| t.1)
    }

    pub fn len(&self) -> usize {
        self.q.len()
    }

    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }
}

/// The pose each eye image was last rendered with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShownEyes<P> {
    pub poses: [Option<P>; 2],
    /// The title frame each eye image comes from.
    pub frames: [Option<u64>; 2],
}

impl<P: Copy> Default for ShownEyes<P> {
    fn default() -> Self {
        Self {
            poses: [None, None],
            frames: [None, None],
        }
    }
}

impl<P: Copy> ShownEyes<P> {
    /// A new picture of `eye` (title frame `frame`, rendered at `pose`): only that eye changes.
    pub fn update(&mut self, eye: Eye, pose: Option<P>, frame: u64) {
        self.poses[eye.index()] = pose;
        self.frames[eye.index()] = Some(frame);
    }

    /// Both eyes have a picture.
    pub fn complete(&self) -> bool {
        self.poses.iter().all(Option::is_some)
    }
}

/// When each eye's upscaler history is reset: at its first dispatch, after a title reset (a cut:
/// both eyes), and after a gap (the eye's last dispatch more than `max_gap` title frames back).
#[derive(Clone, Debug)]
pub struct HistoryGate {
    last: [Option<u64>; 2],
    pending: [bool; 2],
    max_gap: u64,
}

impl HistoryGate {
    pub const fn new(max_gap: u64) -> Self {
        Self {
            last: [None, None],
            pending: [false, false],
            max_gap,
        }
    }

    /// The dispatch of title frame `frame` for `eye` (title reset flag `title_reset`): whether
    /// this eye's history must be dropped.
    pub fn dispatch(&mut self, eye: Eye, frame: u64, title_reset: bool) -> bool {
        if title_reset {
            self.pending = [true, true];
        }
        let i = eye.index();
        let gap = match self.last[i] {
            None => true,
            Some(l) => frame <= l || frame - l > self.max_gap,
        };
        let reset = std::mem::take(&mut self.pending[i]) || gap;
        self.last[i] = Some(frame);
        reset
    }
}

/// M1b's camera-only motion-vector correction, in uv (0..1 across the picture), for a pixel of the
/// eye `eye` at view depth `z` (metres): add it to the title's motion vector (prev uv = uv + mv) to
/// point at the same eye's picture two frames back instead of the other eye's one frame back.
///
/// The other eye's camera (one frame back) sits `ipd` to the side of this eye's camera two frames
/// back: `x_prev2 = x_prev1 - sign * ipd * f / z`, in uv `- sign * ipd / (2 * tan_x * z)`, where
/// `tan_x` is the tangent of half the horizontal FOV. Head motion over one frame is ignored.
pub fn mv_eye_delta_uv(eye: Eye, ipd: f32, tan_x: f32, z: f32) -> f32 {
    if !(z.is_finite() && z > 0.0 && tan_x > 0.0) {
        return 0.0;
    }
    -eye.sign() * ipd / (2.0 * tan_x * z)
}

/// The stereo disparity (output pixels, left image x minus right image x) of a point at view depth
/// `z` for eyes `ipd` apart and a focal length of `f_px` pixels: `ipd * f / z` (the pass criterion).
pub fn expected_disparity_px(ipd: f32, f_px: f32, z: f32) -> f32 {
    if z > 0.0 { ipd * f_px / z } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eyes_alternate_starting_left() {
        let mut a = Alternator::new();
        let seq: Vec<Eye> = (0..6).map(|_| a.next_eye()).collect();
        assert_eq!(
            seq,
            [
                Eye::Left,
                Eye::Right,
                Eye::Left,
                Eye::Right,
                Eye::Left,
                Eye::Right
            ]
        );
        assert_eq!(a.frames(), 6);
        assert_eq!(Eye::Left.other(), Eye::Right);
        assert_eq!(Eye::from_index(1), Eye::Right);
    }

    #[test]
    fn offsets_are_half_ipd_left_negative() {
        assert_eq!(Eye::Left.offset(0.064), -0.032);
        assert_eq!(Eye::Right.offset(0.064), 0.032);
        assert_eq!(Eye::Right.offset(-1.0), 0.0);
        assert!((Eye::Right.offset(0.064) - Eye::Left.offset(0.064) - 0.064).abs() < 1e-7);
    }

    #[test]
    fn tag_queue_reports_rendering_frame_and_pops_in_order() {
        let mut q: TagQueue<u32> = TagQueue::new(4);
        let mut a = Alternator::new();
        q.push(Some(10), Some(a.next_eye()));
        q.push(Some(11), Some(a.next_eye()));
        // Frame 10 (left) renders while 11 is already set up.
        assert_eq!(q.rendering_eye(), Some(Eye::Left));
        assert_eq!(q.pop(), (Some(10), Some(Eye::Left)));
        assert_eq!(q.rendering_eye(), Some(Eye::Right));
        assert_eq!(q.pop(), (Some(11), Some(Eye::Right)));
        assert_eq!(q.pop(), (None, None));
        assert!(q.is_empty());
    }

    #[test]
    fn tag_queue_stats_show_unpaired_setups_and_presents() {
        let mut q: TagQueue<u32> = TagQueue::new(2);
        let mut a = Alternator::new();
        // Paired: L, R presented in order.
        q.push(Some(1), Some(a.next_eye()));
        q.pop();
        q.push(Some(2), Some(a.next_eye()));
        q.pop();
        assert_eq!(
            q.take_stats(),
            TagStats {
                pushed: 2,
                popped: 2,
                max_len: 1,
                ..TagStats::default()
            }
        );
        // Three setups for one present: the oldest is dropped, the eyes presented next no longer alternate.
        q.push(Some(3), Some(a.next_eye())); // L
        q.push(Some(4), Some(a.next_eye())); // R
        q.push(Some(5), Some(a.next_eye())); // L
        assert_eq!(q.pop(), (Some(4), Some(Eye::Right))); // previous present was R too
        q.pop();
        q.pop(); // a present without a setup
        let s = q.take_stats();
        assert_eq!(
            (
                s.pushed, s.popped, s.overflow, s.empty, s.same_eye, s.max_len
            ),
            (3, 3, 1, 1, 1, 3)
        );
        assert_eq!(q.take_stats(), TagStats::default());
    }

    #[test]
    fn tag_queue_lag_shows_a_stale_backlog_and_max_lag_trims_it() {
        let mut a = Alternator::new();
        for trim in [None, Some(0)] {
            let mut q: TagQueue<u32> = TagQueue::new(4);
            q.set_max_lag(trim);
            // Loading: four setups, no present (backlog of 3 beyond the one in flight).
            for i in 0..4 {
                q.push(Some(i), Some(a.next_eye()));
            }
            q.take_stats();
            // Steady state: one setup, one present.
            let mut got = Vec::new();
            for i in 4..10 {
                q.push(Some(i), Some(a.next_eye()));
                got.push(q.pop().0.unwrap());
            }
            let s = q.take_stats();
            match trim {
                // Each present gets the tag set up three presents earlier: the lag settles at 3.
                None => {
                    assert_eq!(got, vec![1, 2, 3, 4, 5, 6]);
                    assert_eq!((s.lag_min, s.lag_max, s.trimmed), (0, 3, 0));
                    assert_eq!(q.len(), 3);
                }
                // Trimmed: from the second present on, the newest tag (its own frame).
                Some(_) => {
                    assert_eq!(&got[1..], &[5, 6, 7, 8, 9]);
                    assert_eq!((s.trimmed, s.lag_max), (3, 0));
                    assert!(q.len() <= 1);
                }
            }
        }
    }

    #[test]
    fn tag_queue_is_capped() {
        let mut q: TagQueue<u32> = TagQueue::new(2);
        q.push(Some(1), Some(Eye::Left));
        q.push(Some(2), Some(Eye::Right));
        q.push(Some(3), Some(Eye::Left));
        assert_eq!(q.len(), 2);
        assert_eq!(q.pop().0, Some(2));
    }

    #[test]
    fn shown_eyes_keep_the_other_eye() {
        let mut s: ShownEyes<u32> = ShownEyes::default();
        s.update(Eye::Left, Some(1), 100);
        assert!(!s.complete());
        s.update(Eye::Right, Some(2), 101);
        assert!(s.complete());
        s.update(Eye::Left, Some(3), 102);
        assert_eq!(s.poses, [Some(3), Some(2)]);
        assert_eq!(s.frames, [Some(102), Some(101)]);
    }

    #[test]
    fn history_gate_resets_first_cut_and_gap() {
        let mut g = HistoryGate::new(4);
        assert!(g.dispatch(Eye::Left, 10, false), "first left");
        assert!(g.dispatch(Eye::Right, 11, false), "first right");
        assert!(!g.dispatch(Eye::Left, 12, false));
        assert!(!g.dispatch(Eye::Right, 13, false));
        // A cut on a left frame resets both eyes, each at its own next dispatch.
        assert!(g.dispatch(Eye::Left, 14, true));
        assert!(g.dispatch(Eye::Right, 15, false));
        assert!(!g.dispatch(Eye::Left, 16, false));
        // A gap.
        assert!(g.dispatch(Eye::Right, 25, false));
        // Going backwards (a counter restart) resets too.
        assert!(g.dispatch(Eye::Left, 3, false));
    }

    /// Projects a static point through pinhole cameras placed as AER places them and checks that the
    /// correction maps the other eye's previous uv onto the same eye's uv two frames back.
    #[test]
    fn mv_delta_maps_other_eye_onto_same_eye() {
        let (ipd, tan_x) = (0.064f32, 1.2f32);
        let uv = |cam_x: f32, px: f32, z: f32| 0.5 + (px - cam_x) / (z * tan_x) * 0.5;
        for eye in [Eye::Left, Eye::Right] {
            for &(px, z) in &[(0.3f32, 1.0f32), (-2.0, 7.5), (0.0, 0.4)] {
                let same = eye.offset(ipd); // this eye's camera (now and two frames back: static head)
                let other = eye.other().offset(ipd); // one frame back
                let prev1 = uv(other, px, z);
                let prev2 = uv(same, px, z);
                let fixed = prev1 + mv_eye_delta_uv(eye, ipd, tan_x, z);
                assert!(
                    (fixed - prev2).abs() < 1e-6,
                    "{eye:?} px {px} z {z}: {fixed} vs {prev2}"
                );
            }
        }
        assert_eq!(mv_eye_delta_uv(Eye::Left, ipd, tan_x, 0.0), 0.0);
        assert_eq!(mv_eye_delta_uv(Eye::Left, ipd, tan_x, f32::INFINITY), 0.0);
    }

    #[test]
    fn disparity_follows_ipd_f_over_z() {
        assert!((expected_disparity_px(0.064, 1000.0, 2.0) - 32.0).abs() < 1e-4);
        assert_eq!(expected_disparity_px(0.064, 1000.0, 0.0), 0.0);
    }
}
