//! HUD head-locking policy while aiming.
//!
//! While the player aims, a head-locked HUD is easier to read than one that
//! follows the head with lag, so [`AimHudLock`] temporarily upgrades
//! [`HudMode::Follow`] to [`HudMode::HeadLocked`] and keeps it there for a
//! short release tail after the aim ends. The policy is pure state: no clock,
//! no allocation, no unsafe.

#![forbid(unsafe_code)]

/// How the HUD is placed relative to the view.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HudMode {
    /// Drawn flat in view space (already head-locked by construction).
    Flat = 0,
    /// Follows the head with the usual lag.
    #[default]
    Follow = 1,
    /// Rigidly attached to the head.
    HeadLocked = 2,
}

impl HudMode {
    /// Parse the persisted menu choice; unknown values fall back to
    /// [`HudMode::Follow`].
    pub fn from_choice(choice: usize) -> Self {
        match choice {
            0 => Self::Flat,
            2 => Self::HeadLocked,
            _ => Self::Follow,
        }
    }
}

/// Aim-triggered head lock with a release tail.
#[derive(Clone, Copy, Debug)]
pub struct AimHudLock {
    tail_s: f32,
    tail_left_s: f32,
    locked: bool,
}

impl Default for AimHudLock {
    fn default() -> Self {
        Self::new()
    }
}

impl AimHudLock {
    /// Release tail used by [`AimHudLock::new`], in seconds.
    pub const DEFAULT_RELEASE_TAIL_S: f32 = 0.15;

    /// A lock with the default release tail.
    pub fn new() -> Self {
        Self::with_release_tail(Self::DEFAULT_RELEASE_TAIL_S)
    }

    /// A lock with a custom release tail. Negative or non-finite tails clamp
    /// to `0.0`.
    pub fn with_release_tail(tail_s: f32) -> Self {
        let tail_s = if tail_s.is_finite() {
            tail_s.max(0.0)
        } else {
            0.0
        };
        Self {
            tail_s,
            tail_left_s: 0.0,
            locked: false,
        }
    }

    /// Advance one frame and return the effective HUD mode.
    ///
    /// `base` is the live menu choice. With `lock_enabled` off the lock state
    /// is cleared and `base` is returned unchanged. While aiming (or during
    /// the release tail) [`HudMode::Follow`] is reported as
    /// [`HudMode::HeadLocked`]; [`HudMode::Flat`] and [`HudMode::HeadLocked`]
    /// pass through. After the tail expires `base` is returned directly, so a
    /// live menu change is never overwritten. Non-finite or negative `dt_s`
    /// counts as zero (the tail simply holds).
    pub fn update(
        &mut self,
        base: HudMode,
        lock_enabled: bool,
        aim_active: bool,
        dt_s: f32,
    ) -> HudMode {
        if !lock_enabled {
            self.reset();
            return base;
        }
        if aim_active {
            self.locked = true;
            self.tail_left_s = self.tail_s;
        } else if self.locked {
            let dt = if dt_s.is_finite() && dt_s > 0.0 {
                dt_s
            } else {
                0.0
            };
            self.tail_left_s -= dt;
            if self.tail_left_s <= 0.0 {
                self.locked = false;
                self.tail_left_s = 0.0;
            }
        }
        if !self.locked {
            return base;
        }
        match base {
            HudMode::Follow => HudMode::HeadLocked,
            other => other,
        }
    }

    /// Whether the aim lock is engaged (aiming, or holding the release tail
    /// while enabled).
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Clear the lock and the release tail.
    pub fn reset(&mut self) {
        self.locked = false;
        self.tail_left_s = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_choice_maps_known_values_and_falls_back() {
        assert_eq!(HudMode::from_choice(0), HudMode::Flat);
        assert_eq!(HudMode::from_choice(1), HudMode::Follow);
        assert_eq!(HudMode::from_choice(2), HudMode::HeadLocked);
        assert_eq!(HudMode::from_choice(7), HudMode::Follow);
        assert_eq!(HudMode::default(), HudMode::Follow);
    }

    #[test]
    fn release_tail_clamps_negative_and_non_finite() {
        assert_eq!(AimHudLock::with_release_tail(-0.5).tail_s, 0.0);
        assert_eq!(AimHudLock::with_release_tail(f32::NAN).tail_s, 0.0);
        assert_eq!(AimHudLock::with_release_tail(f32::INFINITY).tail_s, 0.0);
        assert_eq!(AimHudLock::new().tail_s, AimHudLock::DEFAULT_RELEASE_TAIL_S);
    }

    #[test]
    fn aim_locks_follow_to_head_locked() {
        let mut lock = AimHudLock::new();
        assert_eq!(
            lock.update(HudMode::Follow, true, true, 1.0 / 90.0),
            HudMode::HeadLocked
        );
        assert!(lock.is_locked());
    }

    #[test]
    fn release_tail_restores_follow() {
        let mut lock = AimHudLock::with_release_tail(0.15);
        lock.update(HudMode::Follow, true, true, 0.016);
        assert_eq!(
            lock.update(HudMode::Follow, true, false, 0.1),
            HudMode::HeadLocked
        );
        assert!(lock.is_locked());
        assert_eq!(
            lock.update(HudMode::Follow, true, false, 0.1),
            HudMode::Follow
        );
        assert!(!lock.is_locked());
    }

    #[test]
    fn disabled_lock_never_overrides_base() {
        let mut lock = AimHudLock::new();
        lock.update(HudMode::Follow, true, true, 0.016);
        assert_eq!(
            lock.update(HudMode::Follow, false, true, 0.016),
            HudMode::Follow
        );
        assert!(!lock.is_locked());
        assert_eq!(
            lock.update(HudMode::HeadLocked, false, true, 0.016),
            HudMode::HeadLocked
        );
        assert!(!lock.is_locked());
    }

    #[test]
    fn flat_and_head_locked_pass_through_while_aiming() {
        let mut lock = AimHudLock::new();
        assert_eq!(lock.update(HudMode::Flat, true, true, 0.016), HudMode::Flat);
        assert_eq!(
            lock.update(HudMode::HeadLocked, true, true, 0.016),
            HudMode::HeadLocked
        );
        assert!(lock.is_locked());
    }

    #[test]
    fn live_base_change_is_respected_after_unlock() {
        let mut lock = AimHudLock::with_release_tail(0.05);
        lock.update(HudMode::Follow, true, true, 0.016);
        assert_eq!(
            lock.update(HudMode::Follow, true, false, 0.06),
            HudMode::Follow
        );
        assert_eq!(
            lock.update(HudMode::Flat, true, false, 0.016),
            HudMode::Flat
        );
        assert_eq!(
            lock.update(HudMode::HeadLocked, true, false, 0.016),
            HudMode::HeadLocked
        );
    }

    #[test]
    fn zero_negative_and_non_finite_dt_hold_the_tail() {
        let mut lock = AimHudLock::with_release_tail(0.1);
        lock.update(HudMode::Follow, true, true, 0.016);
        for dt in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                lock.update(HudMode::Follow, true, false, dt),
                HudMode::HeadLocked,
                "dt {dt}"
            );
            assert!(lock.is_locked());
        }
        assert_eq!(
            lock.update(HudMode::Follow, true, false, 0.1),
            HudMode::Follow
        );
    }

    #[test]
    fn reset_clears_lock_and_tail() {
        let mut lock = AimHudLock::new();
        lock.update(HudMode::Follow, true, true, 0.016);
        lock.reset();
        assert!(!lock.is_locked());
        assert_eq!(lock.tail_left_s, 0.0);
        assert_eq!(
            lock.update(HudMode::Follow, true, false, 0.016),
            HudMode::Follow
        );
    }

    #[test]
    fn zero_tail_unlocks_on_the_release_frame() {
        let mut lock = AimHudLock::with_release_tail(0.0);
        assert_eq!(
            lock.update(HudMode::Follow, true, true, 0.016),
            HudMode::HeadLocked
        );
        assert_eq!(
            lock.update(HudMode::Follow, true, false, 0.016),
            HudMode::Follow
        );
        assert!(!lock.is_locked());
    }
}
