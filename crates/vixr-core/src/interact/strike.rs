//! What a moving fist or thing in the hand does when it meets something: stab, punch or swing, and when the same
//! target can be hit again. Speeds m/s.
//!
//! Numbers from PLANCK (activeragdoll, adamhynek) at e5f62cc, `include/config.h` (`hit*` and `hitCooldown*`) and the
//! order of the tests from `src/main.cpp` around line 2262 (GPL-3.0); written anew.

use super::vec3::{dot, length, normalize};

pub const STAB_SPEED: f32 = 2.0;
pub const STAB_DIR: f32 = 0.8;
pub const PUNCH_SPEED: f32 = 2.5;
pub const PUNCH_DIR: f32 = 0.7;
pub const SWING_SPEED: f32 = 5.0;
/// The hand itself must move this fast in the room: walking or turning with the stick hits nothing.
pub const ROOM_SPEED: f32 = 1.0;
/// A target can be hit again this long after contact ended, or this long after the hit at the latest.
pub const REARM_APART_S: f32 = 0.25;
pub const REARM_ALWAYS_S: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strike {
    Stab,
    Punch,
    Swing,
}

/// What is in the hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fist {
    /// Nothing: `fingers` points along the straightened fingers.
    Empty {
        fingers: [f32; 3],
    },
    /// A point: `forward` along the blade.
    Blade {
        forward: [f32; 3],
    },
    Blunt,
}

/// `contact_velocity`: of the point that touched, in the world. `room_velocity`: the controller's in the room.
pub fn classify(contact_velocity: [f32; 3], room_velocity: [f32; 3], fist: Fist) -> Option<Strike> {
    let speed = length(contact_velocity);
    let room = length(room_velocity);
    if !(speed.is_finite() && room.is_finite()) || room < ROOM_SPEED {
        return None;
    }
    let along = |axis: [f32; 3]| match (normalize(room_velocity), normalize(axis)) {
        (Some(a), Some(b)) => dot(a, b),
        _ => -1.0,
    };
    match fist {
        Fist::Blade { forward } if along(forward) > STAB_DIR && speed > STAB_SPEED => {
            Some(Strike::Stab)
        }
        Fist::Empty { fingers } if along(fingers) > PUNCH_DIR && speed > PUNCH_SPEED => {
            Some(Strike::Punch)
        }
        _ => (speed > SWING_SPEED).then_some(Strike::Swing),
    }
}

/// One hand's hit targets, so one stroke hits one thing once.
#[derive(Clone, Copy, Debug, Default)]
pub struct Contacts {
    /// (target, hit at, last touched at)
    hit: [Option<(u64, f32, f32)>; 8],
}

impl Contacts {
    /// Call each frame the hand touches `target`; `strike`: whether this contact would hit. True if it counts.
    pub fn touch(&mut self, target: u64, strike: bool, now: f32) -> bool {
        for slot in &mut self.hit {
            if slot.is_some_and(|(_, at, last)| {
                now - last > REARM_APART_S || now - at >= REARM_ALWAYS_S
            }) {
                *slot = None;
            }
        }
        if let Some(entry) = self.hit.iter_mut().flatten().find(|e| e.0 == target) {
            entry.2 = now;
            return false;
        }
        if !strike {
            return false;
        }
        // Full: forget the oldest.
        let slot = self
            .hit
            .iter()
            .position(Option::is_none)
            .unwrap_or_else(|| {
                (0..self.hit.len())
                    .min_by(|&a, &b| {
                        let at = |i: usize| self.hit[i].map_or(0.0, |e| e.1);
                        at(a).total_cmp(&at(b))
                    })
                    .unwrap_or(0)
            });
        self.hit[slot] = Some((target, now, now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AHEAD: [f32; 3] = [0.0, 0.0, -1.0];

    #[test]
    fn planck_s_thresholds() {
        let v = |z: f32| [0.0, 0.0, -z];
        let blade = Fist::Blade { forward: AHEAD };
        let empty = Fist::Empty { fingers: AHEAD };
        assert_eq!(classify(v(2.1), v(2.1), blade), Some(Strike::Stab));
        assert_eq!(classify(v(2.1), v(2.1), empty), None);
        assert_eq!(classify(v(2.6), v(2.6), empty), Some(Strike::Punch));
        let side = [4.9, 0.0, 0.0];
        assert_eq!(classify(side, side, blade), None);
        let side = [5.1, 0.0, 0.0];
        assert_eq!(classify(side, side, Fist::Blunt), Some(Strike::Swing));
        // The world moving past a still hand hits nothing.
        assert_eq!(classify(side, [0.5, 0.0, 0.0], Fist::Blunt), None);
    }

    #[test]
    fn one_hit_per_stroke() {
        let mut c = Contacts::default();
        assert!(c.touch(1, true, 0.0));
        assert!(!c.touch(1, true, 0.1));
        assert!(!c.touch(1, true, 0.3));
        assert!(c.touch(1, true, 0.56));
        // Held against it: again only after 1.5 s.
        for i in 0..14 {
            assert!(!c.touch(1, true, 0.6 + 0.1 * i as f32), "{i}");
        }
        assert!(c.touch(1, true, 2.1));
        assert!(c.touch(2, true, 2.1));
    }
}
