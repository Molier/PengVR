//! Keeps the title's idle timer from running out while the
//! player is active in VR.
//!
//! Head and controller motion never reaches the title as pad input, so its idle cinematic camera
//! starts after a minute of standing still even while the player looks around. This decides, from
//! head/controller samples and the real pad's activity, when to hand the title one reading with a
//! sub-deadzone stick value (alternating sign, so the reading changes each time) — the
//! "sub-deadzone synthetic pad event through the pad path we already drive" route of the analysis.
//!
//! Pure logic: the caller passes the clock (ms) and the samples; no I/O.

/// Tunables (`VIXR_IDLE_KEEPALIVE`, `VIXR_IDLE_NUDGE`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeepaliveConfig {
    pub enabled: bool,
    /// The stick value handed in a nudge (kept below the pad's own "pressed" threshold of 0.25).
    pub nudge: f32,
    /// Motion counts as recent this long (ms).
    pub motion_window_ms: u64,
    /// At most one nudge per this long (ms), and only once the real pad has rested this long.
    pub period_ms: u64,
    /// Head rotation (deg) / position (m), controller position (m) between samples that count as motion.
    pub head_deg: f32,
    pub head_m: f32,
    pub hand_m: f32,
}

impl Default for KeepaliveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            nudge: 0.2,
            motion_window_ms: 5_000,
            period_ms: 8_000,
            head_deg: 2.0,
            head_m: 0.02,
            hand_m: 0.03,
        }
    }
}

impl KeepaliveConfig {
    /// From `VIXR_IDLE_KEEPALIVE` (`0`/`off` disables; default on) and `VIXR_IDLE_NUDGE` (0.01..0.24).
    pub fn from_env(keepalive: Option<&str>, nudge: Option<&str>) -> Self {
        let mut c = Self::default();
        c.enabled = !matches!(keepalive.map(str::trim), Some("0" | "off" | "false"));
        if let Some(v) = nudge
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
        {
            c.nudge = v.clamp(0.01, 0.24);
        }
        c
    }
}

/// A head or controller sample: orientation quaternion (x, y, z, w) and position (m).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub head_q: [f32; 4],
    pub head_p: [f32; 3],
    pub hand_p: Option<[f32; 3]>,
}

/// The angle (deg) between two unit quaternions.
pub fn quat_angle_deg(a: [f32; 4], b: [f32; 4]) -> f32 {
    let d: f32 = (0..4).map(|i| a[i] * b[i]).sum::<f32>().abs().min(1.0);
    (2.0 * d.acos()).to_degrees()
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[derive(Clone, Debug, Default)]
pub struct IdleKeepalive {
    cfg: KeepaliveConfig,
    anchor: Option<Sample>,
    last_motion_ms: Option<u64>,
    last_pad_ms: Option<u64>,
    last_nudge_ms: Option<u64>,
    sign: bool,
    pub nudges: u64,
}

impl IdleKeepalive {
    pub fn new(cfg: KeepaliveConfig) -> Self {
        Self {
            cfg,
            ..Default::default()
        }
    }

    /// One poll: `sample` (if tracked), whether the real pad/controllers press anything now. Returns the stick value
    /// to hand the title on this reading, if a nudge is due.
    pub fn poll(&mut self, now_ms: u64, sample: Option<Sample>, pad_pressed: bool) -> Option<f32> {
        if pad_pressed {
            self.last_pad_ms = Some(now_ms);
        }
        if let Some(s) = sample {
            // Motion is measured from an anchor (moved on each detection), so slow continuous motion counts too.
            match self.anchor {
                None => self.anchor = Some(s),
                Some(a) => {
                    let hand = match (a.hand_p, s.hand_p) {
                        (Some(x), Some(y)) => dist(x, y) > self.cfg.hand_m,
                        _ => false,
                    };
                    if quat_angle_deg(a.head_q, s.head_q) > self.cfg.head_deg
                        || dist(a.head_p, s.head_p) > self.cfg.head_m
                        || hand
                    {
                        self.last_motion_ms = Some(now_ms);
                        self.anchor = Some(s);
                    }
                }
            }
        }
        if !self.cfg.enabled || pad_pressed {
            return None;
        }
        let recent = |t: Option<u64>, w: u64| t.is_some_and(|t| now_ms.saturating_sub(t) < w);
        if !recent(self.last_motion_ms, self.cfg.motion_window_ms)
            || recent(self.last_pad_ms, self.cfg.period_ms)
            || recent(self.last_nudge_ms, self.cfg.period_ms)
        {
            return None;
        }
        self.last_nudge_ms = Some(now_ms);
        self.sign = !self.sign;
        self.nudges += 1;
        Some(if self.sign {
            self.cfg.nudge
        } else {
            -self.cfg.nudge
        })
    }

    /// ms since the real pad last pressed anything (for the per-second log), if ever.
    pub fn since_pad_ms(&self, now_ms: u64) -> Option<u64> {
        self.last_pad_ms.map(|t| now_ms.saturating_sub(t))
    }

    /// ms since head/controller motion was last seen, if ever.
    pub fn since_motion_ms(&self, now_ms: u64) -> Option<u64> {
        self.last_motion_ms.map(|t| now_ms.saturating_sub(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(yaw_deg: f32, x: f32) -> Sample {
        let h = (yaw_deg.to_radians() * 0.5).sin_cos();
        Sample {
            head_q: [0.0, h.0, 0.0, h.1],
            head_p: [x, 1.6, 0.0],
            hand_p: None,
        }
    }

    #[test]
    fn head_motion_without_pad_nudges_periodically_with_alternating_sign() {
        let mut k = IdleKeepalive::new(KeepaliveConfig::default());
        assert_eq!(k.poll(0, Some(s(0.0, 0.0)), false), None);
        let mut got = vec![];
        for t in (100..30_000).step_by(100) {
            // Looking around slowly: 1 deg per 100 ms.
            if let Some(v) = k.poll(t, Some(s(t as f32 / 100.0, 0.0)), false) {
                got.push((t, v));
            }
        }
        assert!(got.len() >= 3, "{got:?}");
        assert!(
            got.windows(2)
                .all(|w| w[1].0 - w[0].0 >= 8_000 && w[0].1 == -w[1].1),
            "{got:?}"
        );
        assert!(got.iter().all(|(_, v)| v.abs() < 0.25));
    }

    #[test]
    fn standing_still_or_using_the_pad_never_nudges() {
        let mut k = IdleKeepalive::new(KeepaliveConfig::default());
        for t in (0..60_000).step_by(100) {
            assert_eq!(k.poll(t, Some(s(0.1, 0.001)), false), None);
        }
        let mut k = IdleKeepalive::new(KeepaliveConfig::default());
        for t in (0..60_000).step_by(100) {
            assert_eq!(k.poll(t, Some(s(t as f32 / 100.0, 0.0)), true), None);
        }
        assert_eq!(k.since_pad_ms(60_000), Some(100));
    }

    #[test]
    fn motion_stops_then_nudges_stop() {
        let mut k = IdleKeepalive::new(KeepaliveConfig::default());
        k.poll(0, Some(s(0.0, 0.0)), false);
        assert_eq!(
            k.poll(100, Some(s(10.0, 0.0)), false).map(f32::abs),
            Some(0.2)
        );
        assert_eq!(k.poll(9_000, Some(s(10.0, 0.0)), false), None);
        assert_eq!(k.since_motion_ms(9_000), Some(8_900));
    }

    #[test]
    fn controller_motion_counts() {
        let mut k = IdleKeepalive::new(KeepaliveConfig::default());
        let mut a = s(0.0, 0.0);
        a.hand_p = Some([0.0; 3]);
        k.poll(0, Some(a), false);
        a.hand_p = Some([0.1, 0.0, 0.0]);
        assert!(k.poll(100, Some(a), false).is_some());
    }

    #[test]
    fn env_parsing() {
        let c = KeepaliveConfig::from_env(Some("off"), Some("0.9"));
        assert!(!c.enabled);
        assert_eq!(c.nudge, 0.24);
        let mut k = IdleKeepalive::new(c);
        k.poll(0, Some(s(0.0, 0.0)), false);
        assert_eq!(k.poll(100, Some(s(30.0, 0.0)), false), None);
        assert!(KeepaliveConfig::from_env(None, None).enabled);
        assert!((quat_angle_deg(s(0.0, 0.0).head_q, s(90.0, 0.0).head_q) - 90.0).abs() < 1e-3);
    }
}
