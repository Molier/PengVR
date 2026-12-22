// Ported from cyberpunk-vr-port (https://github.com/dariulone/cyberpunk-vr-port), commit d0b863bac,
// `rust/crates/cvr-input/src/lib.rs (+ tests.rs)`. MIT License, Copyright (c) 2026 dariulone; see vr-mod/NOTICE.md.
// VI-XR changes: only the `stick` and `trigger` modules and their tests; the process-wide profile atomics dropped.
//! Stick and trigger input (cyberpunk-vr-port `cvr-input`: the `stick` and `trigger` modules): dead zones and the
//! full-travel point, a stick's one tap per push, and the weapon trigger's break/reset hysteresis with per-weapon
//! profiles (semi, full auto, burst, revolver), one press per physical pull.

/// MSVC `std::min(a, b)`: `b < a ? b : a`.
#[inline(always)]
pub fn cpp_min(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}

/// MSVC `std::clamp(v, lo, hi)`: `hi < v ? hi : v < lo ? lo : v`. A NaN `v` passes through, as in C++.
#[inline(always)]
pub fn cpp_clamp(v: f32, lo: f32, hi: f32) -> f32 {
    if hi < v {
        hi
    } else if v < lo {
        lo
    } else {
        v
    }
}

pub mod stick {
    use super::cpp_min;

    pub const DEFAULT_DEADZONE: f32 = 0.15;
    pub const DEFAULT_FULL_INPUT: f32 = 0.90;

    /// The centre deadzone a player may choose, 0..0.30; anything else is the default 0.15.
    #[inline]
    pub fn deadzone(value: f32) -> f32 {
        if value.is_finite() && value >= 0.0 && value <= 0.30 {
            value
        } else {
            DEFAULT_DEADZONE
        }
    }

    /// The raw travel that already gives full input, 0.80..1; anything else is the default 0.90.
    #[inline]
    pub fn full_input(value: f32) -> f32 {
        if value.is_finite() && value >= 0.80 && value <= 1.0 {
            value
        } else {
            DEFAULT_FULL_INPUT
        }
    }

    /// TE6-testing-highlight's ApplyStickRange: each axis remapped on its own from the centre deadzone to the chosen
    /// full-travel point, its sign kept.
    #[inline]
    pub fn analog_axis(value: f32, deadzone_setting: f32, full_input_setting: f32) -> f32 {
        if !value.is_finite() {
            return 0.0;
        }
        let deadzone = deadzone(deadzone_setting);
        let full = full_input(full_input_setting);
        let magnitude = value.abs();
        if magnitude <= deadzone {
            return 0.0;
        }
        cpp_min(1.0, (magnitude - deadzone) / (full - deadzone)).copysign(value)
    }

    /// Analog movement is a mode of walking only: mode 1 on foot. Driving keeps the game's own mapping.
    #[inline]
    pub fn use_analog_movement(mode: i32, vehicle: bool) -> bool {
        mode == 1 && !vehicle
    }

    /// The caller supplies raw travel in analog mode and the legacy deadzoned axis in fixed mode. Scanner ownership
    /// can zero that value before it is tested.
    #[inline]
    pub fn at_full_travel(
        value: f32,
        analog: bool,
        full_input_setting: f32,
        negative: bool,
    ) -> bool {
        if !value.is_finite() {
            return false;
        }
        let value = if negative { -value } else { value };
        if analog {
            value >= full_input(full_input_setting)
        } else {
            value > 0.90
        }
    }

    /// ONE PRESS PER PUSH (main's AnalogStick.hpp StickPulse): a stick held at its stop becomes a single short button
    /// press, re-armed only once the stick comes back under half travel in the same direction. The game's ToggleCrouch
    /// reacts to a tap alone (inputContexts.xml gives it no hold timeout), so a level-held R3 did nothing past a quick
    /// flick. A stick still held when a blocking context (the scanner's zoom, a device screen) ends must come back
    /// first, or leaving that context would press by itself.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct StickPulse {
        armed: bool,
        until: u64,
    }
    impl Default for StickPulse {
        fn default() -> Self {
            StickPulse {
                armed: true,
                until: 0,
            }
        }
    }
    impl StickPulse {
        #[allow(clippy::neg_cmp_op_on_partial_ord)] // a NaN travel re-arms, as in C++
        pub fn update(
            &mut self,
            at_stop: bool,
            travel: f32,
            now_ms: u64,
            pulse_ms: u32,
            allowed: bool,
        ) -> bool {
            if at_stop {
                if self.armed && allowed {
                    self.until = now_ms + u64::from(pulse_ms);
                }
                self.armed = false;
            } else if !(travel >= 0.5) {
                self.armed = true;
            }
            if !allowed {
                self.until = 0;
            }
            now_ms < self.until
        }
    }
}

pub mod trigger {

    /// Per-archetype VR FCG trigger profile: linear analog remap `[remap_lo, remap_hi] -> [0, 1]` followed by
    /// short-reset break/reset thresholds matching VR `VR` / `FireControlGroup` / `Revolver`.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct TriggerProfile {
        pub remap_lo: f32,
        pub remap_hi: f32,
        pub break_pos: f32,
        pub reset_pos: f32,
    }

    impl TriggerProfile {
        /// Semi-auto striker/SA pistol (Unity, Liberty, Nue, Tamayura, Grit, Silverhand): crisp 24% short reset.
        pub const SEMI_PISTOL: Self = Self {
            remap_lo: 0.08,
            remap_hi: 0.94,
            break_pos: 0.72,
            reset_pos: 0.48,
        };
        /// Semi-auto rifle / DMR / shotgun: crisp 2-stage reset.
        pub const SEMI_RIFLE: Self = Self {
            remap_lo: 0.08,
            remap_hi: 0.94,
            break_pos: 0.72,
            reset_pos: 0.45,
        };
        /// Full-auto rifle / SMG / LMG: stops immediately at 0.45 for effortless 2-round bursts.
        pub const FULL_AUTO: Self = Self {
            remap_lo: 0.08,
            remap_hi: 0.94,
            break_pos: 0.68,
            reset_pos: 0.45,
        };
        /// Burst weapons (Kenshin, Ticon, Masamune, Shingen, Omaha).
        pub const BURST: Self = Self {
            remap_lo: 0.08,
            remap_hi: 0.94,
            break_pos: 0.70,
            reset_pos: 0.46,
        };
        /// Charge / Tech weapons (Satara, Nekomata, Burya, Senkoh, Rasetsu).
        pub const CHARGE: Self = Self {
            remap_lo: 0.08,
            remap_hi: 0.94,
            break_pos: 0.65,
            reset_pos: 0.42,
        };
        /// Revolver Double-Action (hammer uncocked).
        pub const REVOLVER_DA: Self = Self {
            remap_lo: 0.10,
            remap_hi: 0.92,
            break_pos: 0.82,
            reset_pos: 0.35,
        };
        /// Revolver Single-Action (thumb-cocked): exact VR `singleActionTriggerPullLength = 0.20` hair trigger!
        pub const REVOLVER_SA: Self = Self {
            remap_lo: 0.10,
            remap_hi: 0.92,
            break_pos: 0.28,
            reset_pos: 0.15,
        };

        /// The break of an adaptive trigger's weapon effect, whose wall is from `start` to `end`, ninths of the travel.
        pub fn of_wall(start: u8, end: u8) -> Self {
            let break_pos = (f32::from(end) / 9.0).clamp(0.35, 0.85);
            let reset_pos = (f32::from(start) / 9.0).clamp(0.15, break_pos - 0.15);
            Self {
                break_pos,
                reset_pos,
                ..Self::SEMI_PISTOL
            }
        }

        #[inline]
        pub fn remap(&self, raw: f32) -> f32 {
            let span = (self.remap_hi - self.remap_lo).max(0.01);
            ((raw - self.remap_lo) / span).clamp(0.0, 1.0)
        }

        pub fn pack(self) -> u64 {
            let q = |v: f32| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u64;
            q(self.remap_lo)
                | (q(self.remap_hi) << 16)
                | (q(self.break_pos) << 32)
                | (q(self.reset_pos) << 48)
        }

        pub fn unpack(bits: u64) -> Self {
            if bits == 0 {
                return Self::SEMI_PISTOL;
            }
            let u = |shift: u32| ((bits >> shift) & 0xFFFF) as f32 / 65535.0;
            Self {
                remap_lo: u(0),
                remap_hi: u(16),
                break_pos: u(32),
                reset_pos: u(48),
            }
        }
    }

    impl Default for TriggerProfile {
        fn default() -> Self {
            Self::SEMI_PISTOL
        }
    }

    /// Mechanical FCG edge events for VR tactile haptics (break wall & disconnector reset click).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum TriggerEvent {
        #[default]
        None,
        Break,
        Reset,
    }

    /// Hysteresis shared by semi-auto, full-auto and charge weapons. A held value stays held; it is never turned
    /// into a repeating pulse train. Same layout as the C++ `cvr::input::WeaponTrigger`.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct WeaponTrigger {
        pub active: bool,
        pub down: bool,
        pub ready: bool,
    }

    impl WeaponTrigger {
        pub const BREAK: f32 = 0.72;
        pub const RESET: f32 = 0.48;

        pub fn update(&mut self, enabled: bool, value: f32) -> bool {
            self.update_with(enabled, value, TriggerProfile::SEMI_PISTOL)
                .0
        }

        pub fn update_with(
            &mut self,
            enabled: bool,
            value: f32,
            profile: TriggerProfile,
        ) -> (bool, TriggerEvent) {
            if !enabled || !value.is_finite() {
                *self = WeaponTrigger::default();
                return (false, TriggerEvent::None);
            }
            let pos = profile.remap(value);
            if !self.active {
                self.active = true;
                self.down = false;
                // VR `triggerInputLockedFromFirstGrab`: if trigger is already past reset on grab, wait for release.
                self.ready = pos <= profile.reset_pos;
            }
            let mut ev = TriggerEvent::None;
            if pos <= profile.reset_pos {
                if self.down {
                    ev = TriggerEvent::Reset;
                }
                self.down = false;
                self.ready = true;
            } else if self.ready && pos >= profile.break_pos {
                self.down = true;
                self.ready = false;
                ev = TriggerEvent::Break;
            }
            (self.down, ev)
        }
    }

    /// The trigger's hysteresis sampled at the XR sync (90-120 Hz): `serial` increments on every physical break,
    /// `last_break_serial` persists across release so fast sub-frame double-taps are never dropped!
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct FingerPull {
        pub trigger: WeaponTrigger,
        pub serial: u64,
        pub last_break_serial: u64,
    }
    impl FingerPull {
        pub fn sample(&mut self, enabled: bool, value: f32) -> u64 {
            self.sample_with(enabled, value, TriggerProfile::SEMI_PISTOL)
                .0
        }
        pub fn sample_with(
            &mut self,
            enabled: bool,
            value: f32,
            profile: TriggerProfile,
        ) -> (u64, TriggerEvent) {
            let held = self.trigger.down;
            let (down, ev) = self.trigger.update_with(enabled, value, profile);
            if !down {
                return (0, ev);
            }
            if !held {
                self.serial = self.serial.wrapping_add(1).max(1);
                self.last_break_serial = self.serial;
            }
            (self.serial, ev)
        }
    }

    /// One press per physical pull as the game polls it (main's FingerButton): a pull already held when the route opens
    /// (or its owner -- the weapon, the hand -- changes) never presses; a reset and re-press between two polls shows
    /// the release first.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct FingerButton {
        pub owner: u64,
        pub previous: u64,
        pub blocked: u64,
        pub active: bool,
        pub down: bool,
    }
    impl FingerButton {
        pub fn poll(&mut self, enabled: bool, source: u64, pull: u64) -> bool {
            if !enabled || !self.active || self.owner != source {
                self.active = enabled;
                self.owner = source;
                self.blocked = pull;
                self.previous = pull;
                self.down = false;
            } else {
                let missed_reset = self.down && pull != self.previous;
                self.down = pull != 0 && pull != self.blocked && !missed_reset;
                self.previous = pull;
            }
            self.down
        }
    }

    /// 1-deep rising-edge pull buffer for crisp VR semi-auto double-taps:
    /// - A brand-new physical trigger break (`break_serial > seen`) while `allowed` is true latches `pending` for 90 ms,
    ///   SURVIVING fast trigger release so rapid 30-60 ms double-taps are NEVER dropped while the slide is cycling.
    /// - Menu, pause, reload, weapon-change, or `SetVRTriggerMode(1)` (`!allowed`) immediately cancels any pending pull
    ///   and blocks any held pull until a brand-new break occurs.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct FingerAction {
        pub seen: u64,
        pub pending: u64,
        pub began: u64,
        pub accepted: bool,
        pub owner: u64,
    }
    impl FingerAction {
        pub const BUFFER_TTL_MS: u64 = 90;

        /// Legacy helper kept for existing unit tests (zeroes when `pull == 0`).
        pub fn sample(&mut self, pull: u64, allowed: bool, now: u64) -> u64 {
            if pull != self.seen {
                self.seen = pull;
                self.began = now;
                self.accepted = allowed && pull != 0;
                self.pending = if self.accepted { pull } else { 0 };
            }
            if !allowed {
                self.accepted = false;
                self.pending = 0;
            }
            if self.accepted && self.pending != 0 && now.wrapping_sub(self.began) <= 100 {
                self.pending
            } else {
                0
            }
        }

        /// VR 1-deep rising-edge buffer: `break_token` is a monotonic non-zero token updated on every XR break
        /// (it does NOT reset to 0 when the finger releases). Fast taps survive release for `BUFFER_TTL_MS` (90 ms).
        pub fn sample_buffered(
            &mut self,
            break_token: u64,
            owner: u64,
            allowed: bool,
            now: u64,
        ) -> u64 {
            if !allowed || self.owner != owner {
                self.owner = owner;
                self.seen = break_token;
                self.pending = 0;
                self.accepted = false;
                return 0;
            }
            if break_token != 0 && break_token != self.seen {
                self.seen = break_token;
                self.pending = break_token;
                self.began = now;
                self.accepted = true;
            }
            if self.accepted
                && self.pending != 0
                && now.wrapping_sub(self.began) <= Self::BUFFER_TTL_MS
            {
                self.pending
            } else {
                self.pending = 0;
                self.accepted = false;
                0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::stick::*;
    use super::trigger::*;

    #[test]
    fn curve() {
        for sign in [-1.0f32, 1.0] {
            assert_eq!(
                analog_axis(sign * 0.14, 0.15, 0.9),
                0.0,
                "centre drift escapes deadzone"
            );
            assert_eq!(
                analog_axis(sign * 0.15, 0.15, 0.9),
                0.0,
                "deadzone boundary moves"
            );
            assert!(
                (analog_axis(sign * 0.525, 0.15, 0.9) - sign * 0.5).abs() < 1e-6,
                "half usable travel"
            );
            assert_eq!(
                analog_axis(sign * 0.9, 0.15, 0.9),
                sign,
                "outer threshold does not give full input"
            );
            assert_eq!(
                analog_axis(sign * 1.1, 0.15, 0.9),
                sign,
                "overshoot exceeds full input"
            );
        }
    }

    #[test]
    fn ranges() {
        for dead in [0.0f32, 0.05, 0.15, 0.30] {
            for full in [0.8f32, 0.9, 1.0] {
                let mut previous = -1.0f32;
                for i in -1000..=1000 {
                    let raw = i as f32 * 0.001;
                    let out = analog_axis(raw, dead, full);
                    assert!(
                        out.is_finite() && out.abs() <= 1.0,
                        "analog output outside range"
                    );
                    assert!(out >= previous, "stick speed is not monotonic");
                    previous = out;
                    assert!(
                        (out + analog_axis(-raw, dead, full)).abs() < 1e-6,
                        "asymmetric response"
                    );
                }
            }
        }
    }

    #[test]
    fn weapon_trigger() {
        let mut t = WeaponTrigger::default();
        assert!(!t.update(true, 0.0), "rest fired");
        // SEMI_PISTOL: remap (0.08..0.94), break 0.72 (~0.699 raw), reset 0.48 (~0.493 raw).
        for v in [0.2f32, 0.5, 0.69] {
            assert!(!t.update(true, v), "early break");
        }
        assert!(t.update(true, 0.72), "break missed");
        for _ in 0..100 {
            assert!(t.update(true, 1.0), "automatic hold interrupted");
        }
        for v in [0.70f32, 0.55, 0.50, 0.9] {
            assert!(t.update(true, v), "hold reset early");
        }
        assert!(!t.update(true, 0.48), "short reset missed");
        for _ in 0..100 {
            assert!(t.update(true, 0.74), "rapid re-press missed");
            assert!(!t.update(true, 0.46), "rapid reset missed");
        }
        assert!(!t.update(false, 1.0), "inactive fired");
        assert!(
            !t.update(true, 1.0) && !t.update(true, 0.55),
            "reentry with held trigger fired"
        );
        assert!(
            !t.update(true, 0.45) && t.update(true, 0.75),
            "reentry did not rearm"
        );
        assert!(!t.update(true, f32::NAN), "invalid input fired");
        assert!(!t.update(true, 1.0), "tracking recovery auto-fired");
    }

    #[test]
    fn finger_pulls_press_once_per_pull() {
        use super::trigger::{FingerAction, FingerButton, FingerPull};
        let mut finger = FingerPull::default();
        let mut button = FingerButton::default();
        let poll = |finger: &mut FingerPull, button: &mut FingerButton, value: f32, weapon: u64| {
            let pull = finger.sample(true, value);
            button.poll(true, weapon, pull)
        };
        assert!(!poll(&mut finger, &mut button, 0.0, 1), "initial release");
        for _ in 0..12 {
            assert!(
                poll(&mut finger, &mut button, 0.85, 1) && poll(&mut finger, &mut button, 0.55, 1),
                "break or hold lost"
            );
            assert!(!poll(&mut finger, &mut button, 0.45, 1), "short reset lost");
        }
        assert!(
            poll(&mut finger, &mut button, 1.0, 1),
            "press before asynchronous reset"
        );
        finger.sample(true, 0.40);
        finger.sample(true, 0.85);
        assert!(
            !poll(&mut finger, &mut button, 0.60, 1) && poll(&mut finger, &mut button, 0.60, 1),
            "XR reset and re-press coalesced by game polls"
        );
        finger.sample(true, 0.0);
        finger.sample(true, 1.0);
        assert!(
            !poll(&mut finger, &mut button, 1.0, 1)
                && !poll(&mut finger, &mut button, 0.0, 1)
                && !poll(&mut finger, &mut button, 0.0, 1),
            "replayed a pull already released"
        );
        assert!(
            poll(&mut finger, &mut button, 1.0, 1)
                && !poll(&mut finger, &mut button, 1.0, 2)
                && !poll(&mut finger, &mut button, 1.0, 2),
            "equip inherited a held trigger"
        );
        assert!(
            !poll(&mut finger, &mut button, 0.0, 2) && poll(&mut finger, &mut button, 1.0, 2),
            "new pull after equip"
        );
        let paused = finger.sample(false, 1.0);
        assert!(!button.poll(false, 2, paused), "pause leaked to gameplay");
        assert!(
            !poll(&mut finger, &mut button, 1.0, 2) && !poll(&mut finger, &mut button, 1.0, 2),
            "resume while held"
        );
        assert!(
            !poll(&mut finger, &mut button, 0.0, 2) && poll(&mut finger, &mut button, 1.0, 2),
            "new pull after resume"
        );
        for _ in 0..100 {
            assert!(
                poll(&mut finger, &mut button, 0.60, 2),
                "continuous hold interrupted"
            );
        }

        let mut action = FingerAction::default();
        assert!(
            action.sample(4, false, 10) == 0 && action.sample(4, true, 11) == 0,
            "blocked pull inherited on resume"
        );
        assert!(
            action.sample(0, false, 12) == 0 && action.sample(5, true, 13) == 5,
            "first fresh action after resume"
        );
        assert!(
            action.sample(5, true, 113) == 5 && action.sample(5, true, 114) == 0,
            "expired action became fresh"
        );
        assert!(
            action.sample(6, true, 115) == 6
                && action.sample(6, false, 116) == 0
                && action.sample(6, true, 117) == 0,
            "reload gate repeated an interrupted action"
        );
        assert!(action.sample(0, true, 118) == 0, "released action queued");
    }

    #[test]
    fn short_reset_double_tap_and_revolver_sa() {
        use super::trigger::{FingerAction, FingerPull, TriggerEvent, TriggerProfile};
        let mut fp = FingerPull::default();
        let mut act = FingerAction::default();
        let prof = TriggerProfile::SEMI_PISTOL;
        // Start with finger off trigger so first_grab_locked arms cleanly.
        assert_eq!(fp.sample_with(true, 0.0, prof), (0, TriggerEvent::None));
        // Double-tap with partial release to 0.44 (never returning to 0.20!) must produce 2 breaks + reset haptic event!
        let (s1, e1) = fp.sample_with(true, 0.78, prof);
        assert!(s1 == 1 && e1 == TriggerEvent::Break);
        let (_, e_rst) = fp.sample_with(true, 0.44, prof);
        assert_eq!(e_rst, TriggerEvent::Reset);
        let (s2, e2) = fp.sample_with(true, 0.78, prof);
        assert!(s2 == 2 && e2 == TriggerEvent::Break);
        // Fast sub-frame tap released immediately must survive in the 90 ms buffer!
        assert_eq!(act.sample_buffered(0, 1, true, 50), 0); // weapon 1 equipped with no prior break
        fp.sample_with(true, 0.0, prof);
        assert_eq!(fp.last_break_serial, 2);
        assert_eq!(act.sample_buffered(fp.last_break_serial, 1, true, 100), 2);
        assert_eq!(act.sample_buffered(fp.last_break_serial, 1, true, 185), 2);
        assert_eq!(act.sample_buffered(fp.last_break_serial, 1, true, 195), 0);
        // Pause/menu/weapon-swap cancels immediately and never fires stale serial on resume!
        assert_eq!(act.sample_buffered(3, 1, true, 200), 3);
        assert_eq!(act.sample_buffered(3, 1, false, 210), 0);
        assert_eq!(act.sample_buffered(3, 1, true, 220), 0);
        // Revolver SA hair-trigger breaks at 0.35 raw (remapped ~0.30 >= 0.28)!
        let mut rev = FingerPull::default();
        assert_eq!(rev.sample_with(true, 0.0, TriggerProfile::REVOLVER_SA).0, 0);
        let (rs, re) = rev.sample_with(true, 0.35, TriggerProfile::REVOLVER_SA);
        assert!(rs == 1 && re == TriggerEvent::Break);
        // Revolver DA does NOT break at 0.35, requires ~0.82 remapped (~0.80 raw)
        let mut rev_da = FingerPull::default();
        assert_eq!(
            rev_da.sample_with(true, 0.0, TriggerProfile::REVOLVER_DA).0,
            0
        );
        assert_eq!(
            rev_da
                .sample_with(true, 0.35, TriggerProfile::REVOLVER_DA)
                .0,
            0
        );
        assert_eq!(
            rev_da
                .sample_with(true, 0.88, TriggerProfile::REVOLVER_DA)
                .0,
            1
        );
    }

    #[test]
    fn stick_pulse_taps_once_per_push() {
        let mut pulse = StickPulse::default();
        assert!(pulse.update(true, 1.0, 1000, 100, true));
        assert!(pulse.update(true, 1.0, 1099, 100, true));
        assert!(
            !pulse.update(true, 1.0, 1100, 100, true),
            "a held stick is one tap"
        );
        assert!(
            !pulse.update(false, 0.7, 1200, 100, true) && !pulse.update(true, 1.0, 1210, 100, true),
            "re-armed above half travel"
        );
        assert!(
            !pulse.update(false, 0.4, 1300, 100, true) && pulse.update(true, 1.0, 1310, 100, true),
            "re-armed under half travel"
        );
        let mut blocked = StickPulse::default();
        assert!(
            !blocked.update(true, 1.0, 0, 100, false),
            "a blocked context presses"
        );
        assert!(
            !blocked.update(true, 1.0, 50, 100, true),
            "leaving the context pressed by itself"
        );
        assert!(
            !blocked.update(false, 0.0, 60, 100, true) && blocked.update(true, 1.0, 70, 100, true)
        );
    }
}
