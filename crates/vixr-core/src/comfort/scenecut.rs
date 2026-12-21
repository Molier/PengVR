//! Scene-cut view reset detection with hysteresis.
//!
//! Pure state machine: feed it one [`SceneCutSample`] per frame and it returns a
//! [`SceneCutReason`] when the title camera jumped to a different shot *and* the
//! jump settled. It deliberately ignores pure script teleports, normal driving,
//! snap turning and aiming zooms. No dependencies, no unsafe.

#![forbid(unsafe_code)]

/// Tunables for [`SceneCutDetector`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCutConfig {
    /// Minimum position jump (metres) for a shot cut.
    pub pos_jump_m: f32,
    /// Minimum forward-vector angle jump (degrees) paired with `pos_jump_m`, so a
    /// pure position-only script teleport does not fire.
    pub angle_jump_deg: f32,
    /// Standalone orientation-cut threshold (degrees) when not snapping/aiming/driving.
    pub large_angle_jump_deg: f32,
    /// Single-frame vertical FOV step (degrees).
    pub fov_jump_deg: f32,
    /// Consecutive calm frames required after a cut before firing the reset.
    pub stable_frames: u32,
    /// Upper bound on how long a pending cut may wait before it is cancelled.
    pub max_pending_s: f32,
    /// Refractory window after a reset fired.
    pub cooldown_s: f32,
    /// Smallest meaningful frame delta.
    pub min_dt_s: f32,
    /// Gaps longer than this reset the baseline without firing (pause/load).
    pub max_dt_s: f32,
}

impl Default for SceneCutConfig {
    fn default() -> Self {
        Self {
            pos_jump_m: 3.0,
            angle_jump_deg: 35.0,
            large_angle_jump_deg: 70.0,
            fov_jump_deg: 8.0,
            stable_frames: 2,
            max_pending_s: 0.25,
            cooldown_s: 0.75,
            min_dt_s: 1e-4,
            max_dt_s: 0.5,
        }
    }
}

impl SceneCutConfig {
    /// Replaces non-finite/out-of-range tunables with their defaults.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        let positive = |v: f32, def: f32| if v.is_finite() && v > 0.0 { v } else { def };
        let non_negative = |v: f32, def: f32| if v.is_finite() && v >= 0.0 { v } else { def };
        let mut c = Self {
            pos_jump_m: positive(self.pos_jump_m, d.pos_jump_m),
            angle_jump_deg: positive(self.angle_jump_deg, d.angle_jump_deg),
            large_angle_jump_deg: positive(self.large_angle_jump_deg, d.large_angle_jump_deg),
            fov_jump_deg: positive(self.fov_jump_deg, d.fov_jump_deg),
            stable_frames: self.stable_frames,
            max_pending_s: non_negative(self.max_pending_s, d.max_pending_s),
            cooldown_s: non_negative(self.cooldown_s, d.cooldown_s),
            min_dt_s: positive(self.min_dt_s, d.min_dt_s),
            max_dt_s: positive(self.max_dt_s, d.max_dt_s),
        };
        if c.max_dt_s < c.min_dt_s {
            c.max_dt_s = c.min_dt_s;
        }
        c
    }
}

/// One frame of camera state fed to [`SceneCutDetector`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCutSample {
    /// World-space eye position (metres).
    pub pos: [f32; 3],
    /// World-space forward unit-ish vector.
    pub forward: [f32; 3],
    /// Vertical FOV in degrees, when the runtime exposes it.
    pub fov_deg: Option<f32>,
    /// Title director/shot id; `0` means unknown.
    pub director_id: u64,
    pub in_vehicle: bool,
    pub in_play: bool,
    pub theatre: bool,
    pub aiming: bool,
    pub snapping: bool,
    /// Frame delta in seconds.
    pub dt_s: f32,
}

/// Why a scene cut was reported.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SceneCutReason {
    /// The title's director/shot id changed.
    DirectorChange,
    /// The vertical FOV stepped.
    FovJump,
    /// Position *and* orientation (or a large orientation) jumped.
    ShotCut,
    /// Left a theatre/cutscene back to stereo play.
    TheatreExit,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    reason: SceneCutReason,
    stable: u32,
    age: f32,
}

/// Stateful scene-cut detector. Call [`SceneCutDetector::observe`] once per frame.
#[derive(Clone, Copy, Debug)]
pub struct SceneCutDetector {
    config: SceneCutConfig,
    prev: Option<SceneCutSample>,
    was_theatre: bool,
    pending: Option<Pending>,
    cooldown: f32,
}

impl SceneCutDetector {
    #[must_use]
    pub fn new(config: SceneCutConfig) -> Self {
        Self {
            config: config.sanitized(),
            prev: None,
            was_theatre: false,
            pending: None,
            cooldown: 0.0,
        }
    }

    /// Drops the baseline, pending cut, theatre memory and cooldown.
    pub fn reset(&mut self) {
        self.prev = None;
        self.was_theatre = false;
        self.pending = None;
        self.cooldown = 0.0;
    }

    /// Feeds one frame. Returns a reason exactly once per detected (and settled) cut.
    pub fn observe(&mut self, enabled: bool, sample: SceneCutSample) -> Option<SceneCutReason> {
        if !enabled {
            self.reset();
            return None;
        }
        let dt = sample.dt_s;
        if !finite3(sample.pos) || !finite3(sample.forward) || !dt.is_finite() {
            self.prev = None;
            self.pending = None;
            return None;
        }
        // Loading/pause: never fire, and forget where we were.
        if !sample.in_play {
            self.pending = None;
            self.prev = None;
            return None;
        }
        // Theatre/cutscene: no stereo view to reset, but remember we were there.
        if sample.theatre {
            self.was_theatre = true;
            self.pending = None;
            self.prev = Some(sample);
            return None;
        }
        // Leaving the theatre arms a reset; hysteresis settles it.
        if self.was_theatre {
            self.was_theatre = false;
            self.pending = Some(Pending {
                reason: SceneCutReason::TheatreExit,
                stable: 0,
                age: 0.0,
            });
            self.prev = Some(sample);
            return None;
        }
        // Refractory window: swallow everything, keep the baseline fresh.
        self.cooldown = (self.cooldown - dt.clamp(0.0, self.config.max_dt_s)).max(0.0);
        if self.cooldown > 0.0 {
            self.pending = None;
            self.prev = Some(sample);
            return None;
        }
        // A long (or negative) gap is a pause/load, not a cut.
        if dt > self.config.max_dt_s || dt < 0.0 {
            self.prev = None;
            self.pending = None;
            return None;
        }

        let cut = self.prev.and_then(|prev| self.discontinuity(prev, sample));
        self.prev = Some(sample);

        if let Some(reason) = cut {
            if self.config.stable_frames == 0 {
                self.pending = None;
                self.cooldown = self.config.cooldown_s;
                return Some(reason);
            }
            self.pending = Some(Pending {
                reason,
                stable: 0,
                age: 0.0,
            });
            return None;
        }

        if let Some(pending) = self.pending.as_mut() {
            pending.stable += 1;
            pending.age += dt;
            if pending.stable >= self.config.stable_frames {
                let reason = pending.reason;
                self.pending = None;
                self.cooldown = self.config.cooldown_s;
                return Some(reason);
            }
            if pending.age > self.config.max_pending_s {
                self.pending = None;
            }
        }
        None
    }

    fn discontinuity(&self, prev: SceneCutSample, cur: SceneCutSample) -> Option<SceneCutReason> {
        // A real shot change wins everywhere, vehicles included.
        if prev.director_id != 0 && cur.director_id != 0 && prev.director_id != cur.director_id {
            return Some(SceneCutReason::DirectorChange);
        }
        // FOV cuts only when the player is not zooming.
        if !cur.aiming
            && let (Some(a), Some(b)) = (prev.fov_deg, cur.fov_deg)
            && (15.0..=140.0).contains(&a)
            && (15.0..=140.0).contains(&b)
            && (b - a).abs() >= self.config.fov_jump_deg
        {
            return Some(SceneCutReason::FovJump);
        }
        // Position/orientation cuts only for the free stereo camera.
        if !cur.in_vehicle && !cur.aiming && !cur.snapping {
            let pos_jump = distance(prev.pos, cur.pos);
            let angle = angle_deg(prev.forward, cur.forward);
            if (pos_jump >= self.config.pos_jump_m && angle >= self.config.angle_jump_deg)
                || angle >= self.config.large_angle_jump_deg
            {
                return Some(SceneCutReason::ShotCut);
            }
        }
        None
    }
}

fn finite3(v: [f32; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn angle_deg(a: [f32; 3], b: [f32; 3]) -> f32 {
    let la = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let lb = (b[0] * b[0] + b[1] * b[1] + b[2] * b[2]).sqrt();
    if la <= 0.0 || lb <= 0.0 {
        return 0.0;
    }
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let c = (dot / (la * lb)).clamp(-1.0, 1.0);
    if c.is_finite() {
        c.acos().to_degrees()
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fwd(deg: f32) -> [f32; 3] {
        let r = deg.to_radians();
        [r.sin(), 0.0, -r.cos()]
    }

    fn s(pos: [f32; 3], forward: [f32; 3], dt: f32) -> SceneCutSample {
        SceneCutSample {
            pos,
            forward,
            fov_deg: Some(90.0),
            director_id: 0,
            in_vehicle: false,
            in_play: true,
            theatre: false,
            aiming: false,
            snapping: false,
            dt_s: dt,
        }
    }

    fn calm(mut x: SceneCutSample) -> SceneCutSample {
        x.dt_s = 0.016;
        x
    }

    #[test]
    fn director_change_triggers_after_hysteresis() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let mut a = s([0.0; 3], fwd(0.0), 0.016);
        a.director_id = 1;
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.director_id = 2;
        assert_eq!(d.observe(true, b), None, "detected but not settled yet");
        assert_eq!(d.observe(true, b), None, "one calm frame");
        assert_eq!(d.observe(true, b), Some(SceneCutReason::DirectorChange));
    }

    #[test]
    fn fov_jump_triggers() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.fov_deg = Some(100.0);
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), Some(SceneCutReason::FovJump));
    }

    #[test]
    fn shot_cut_position_and_angle_triggers() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.pos = [5.0, 0.0, 0.0];
        b.forward = fwd(90.0);
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), Some(SceneCutReason::ShotCut));
    }

    #[test]
    fn large_orientation_cut_triggers_without_position_jump() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.forward = fwd(80.0);
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), Some(SceneCutReason::ShotCut));
    }

    #[test]
    fn pure_script_teleport_does_not_trigger() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.pos = [200.0, 0.0, 0.0];
        b.forward = fwd(10.0);
        for _ in 0..6 {
            assert_eq!(d.observe(true, b), None);
        }
    }

    #[test]
    fn high_speed_driving_does_not_trigger() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let mut a = s([0.0; 3], fwd(0.0), 0.016);
        a.in_vehicle = true;
        assert_eq!(d.observe(true, a), None);
        for i in 1..=10 {
            let mut b = a;
            b.pos = [0.0, 0.0, -15.0 * i as f32];
            b.forward = fwd(10.0 * i as f32);
            assert_eq!(d.observe(true, b), None);
            a = b;
        }
    }

    #[test]
    fn snap_turn_does_not_trigger() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.snapping = true;
        b.pos = [10.0, 0.0, 0.0];
        b.forward = fwd(80.0);
        for _ in 0..5 {
            assert_eq!(d.observe(true, b), None);
        }
    }

    #[test]
    fn aiming_fov_zoom_does_not_trigger() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.aiming = true;
        b.fov_deg = Some(120.0);
        for _ in 0..5 {
            assert_eq!(d.observe(true, b), None);
        }
    }

    #[test]
    fn theatre_exit_triggers_once() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let mut a = s([0.0; 3], fwd(0.0), 0.016);
        a.theatre = true;
        assert_eq!(d.observe(true, a), None);
        let b = calm(SceneCutSample {
            theatre: false,
            ..a
        });
        assert_eq!(d.observe(true, b), None, "exit arms pending");
        assert_eq!(d.observe(true, b), None, "one calm frame");
        assert_eq!(d.observe(true, b), Some(SceneCutReason::TheatreExit));
        assert_eq!(d.observe(true, b), None, "cooldown blocks a second fire");
    }

    #[test]
    fn cooldown_blocks_rapid_double_fire() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let mut a = s([0.0; 3], fwd(0.0), 0.016);
        a.director_id = 1;
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.director_id = 2;
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), Some(SceneCutReason::DirectorChange));

        let mut c = b;
        c.director_id = 3;
        assert_eq!(d.observe(true, c), None, "still in cooldown");
        for _ in 0..60 {
            assert_eq!(d.observe(true, c), None);
        }
        let mut e = c;
        e.director_id = 4;
        assert_eq!(d.observe(true, e), None);
        assert_eq!(d.observe(true, e), None);
        assert_eq!(d.observe(true, e), Some(SceneCutReason::DirectorChange));
    }

    #[test]
    fn pause_resets_cleanly_without_firing() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.director_id = 5;
        assert_eq!(d.observe(true, b), None, "pending cut");
        let paused = SceneCutSample {
            in_play: false,
            ..b
        };
        assert_eq!(d.observe(true, paused), None);
        assert_eq!(d.observe(true, b), None, "resume re-establishes baseline");
        assert_eq!(d.observe(true, b), None);
    }

    #[test]
    fn long_gap_resets_without_firing() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.pos = [100.0; 3];
        b.forward = fwd(90.0);
        b.dt_s = 2.0;
        assert_eq!(d.observe(true, b), None, "gap resets baseline");
        b.dt_s = 0.016;
        assert_eq!(d.observe(true, b), None);
        assert_eq!(d.observe(true, b), None);
    }

    #[test]
    fn disabled_and_non_finite_samples_reset() {
        let mut d = SceneCutDetector::new(SceneCutConfig::default());
        let a = s([0.0; 3], fwd(0.0), 0.016);
        assert_eq!(d.observe(true, a), None);
        assert_eq!(d.observe(false, a), None);
        assert_eq!(d.observe(true, a), None, "fresh baseline after disable");
        let mut bad = a;
        bad.forward = [f32::NAN, 0.0, 0.0];
        assert_eq!(d.observe(true, bad), None);
        assert_eq!(d.observe(true, a), None, "baseline re-established");
    }

    #[test]
    fn zero_stable_frames_fires_immediately() {
        let config = SceneCutConfig {
            stable_frames: 0,
            ..SceneCutConfig::default()
        };
        let mut d = SceneCutDetector::new(config);
        let mut a = s([0.0; 3], fwd(0.0), 0.016);
        a.director_id = 1;
        assert_eq!(d.observe(true, a), None);
        let mut b = a;
        b.director_id = 2;
        assert_eq!(d.observe(true, b), Some(SceneCutReason::DirectorChange));
    }

    #[test]
    fn sanitized_replaces_bad_config_values() {
        let config = SceneCutConfig {
            pos_jump_m: f32::NAN,
            angle_jump_deg: -1.0,
            large_angle_jump_deg: f32::INFINITY,
            fov_jump_deg: 0.0,
            stable_frames: 7,
            max_pending_s: -2.0,
            cooldown_s: f32::NAN,
            min_dt_s: 0.0,
            max_dt_s: -3.0,
        };
        let got = config.sanitized();
        let d = SceneCutConfig::default();
        assert_eq!(got.pos_jump_m, d.pos_jump_m);
        assert_eq!(got.angle_jump_deg, d.angle_jump_deg);
        assert_eq!(got.large_angle_jump_deg, d.large_angle_jump_deg);
        assert_eq!(got.fov_jump_deg, d.fov_jump_deg);
        assert_eq!(got.stable_frames, 7);
        assert_eq!(got.max_pending_s, d.max_pending_s);
        assert_eq!(got.cooldown_s, d.cooldown_s);
        assert_eq!(got.min_dt_s, d.min_dt_s);
        assert_eq!(got.max_dt_s, d.max_dt_s);
    }
}
