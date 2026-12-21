//! Melee and shove resolution: swept-segment versus capsule intersection,
//! swing-speed gating, a velocity-to-damage curve, a shove cone and
//! per-entity cooldowns.
//!
//! The weapon sweep is a segment between the previous and current blade
//! positions; a target is a capsule (a segment inflated by a radius). The
//! closest distance between the two segments decides the hit, so a fast swing
//! cannot tunnel through a thin target between two frames.

use super::vec3;

/// Below this swing speed (m/s) a swing does nothing.
pub const MIN_SWING_SPEED: f32 = 1.5;
/// The speed at which a swing reaches full damage.
pub const MAX_SWING_SPEED: f32 = 12.0;
/// Damage at [`MAX_SWING_SPEED`] and above.
pub const MAX_SWING_DAMAGE: f32 = 100.0;
/// Below this hand speed (m/s) a shove does nothing.
pub const MIN_SHOVE_SPEED: f32 = 1.0;
/// The speed at which a shove reaches full strength.
pub const MAX_SHOVE_SPEED: f32 = 6.0;
/// Entities tracked for the refractory cooldown.
pub const COOLDOWN_SLOTS: usize = 16;

/// A swept-segment hit against a capsule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepHit {
    /// Closest distance between the two segments.
    pub distance: f32,
    /// Where on the weapon segment, `0..=1`.
    pub segment_t: f32,
    /// Where on the capsule's core segment, `0..=1`.
    pub capsule_t: f32,
}

/// A swing that connected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swing {
    /// Swing speed, m/s.
    pub speed: f32,
    /// Damage from [`swing_damage`].
    pub damage: f32,
    /// The geometry of the hit.
    pub hit: SweepHit,
}

/// The closest points between segments `p1..q1` and `p2..q2`.
///
/// Returns `(s, t, distance)` with `s` on the first segment and `t` on the
/// second, both clamped to `0..=1`. Handles zero-length and parallel
/// segments.
pub fn closest_segment_segment(
    p1: [f32; 3],
    q1: [f32; 3],
    p2: [f32; 3],
    q2: [f32; 3],
) -> (f32, f32, f32) {
    const EPS: f32 = 1e-8;
    let d1 = vec3::sub(q1, p1);
    let d2 = vec3::sub(q2, p2);
    let r = vec3::sub(p1, p2);
    let a = vec3::dot(d1, d1);
    let e = vec3::dot(d2, d2);
    let f = vec3::dot(d2, r);

    let (mut s, mut t);
    if a <= EPS && e <= EPS {
        return (0.0, 0.0, vec3::length(r));
    }
    if a <= EPS {
        s = 0.0;
        t = (f / e).clamp(0.0, 1.0);
    } else {
        let c = vec3::dot(d1, r);
        if e <= EPS {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = vec3::dot(d1, d2);
            let denom = a * e - b * b;
            s = if denom > EPS {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                // Parallel: any s has the same distance; start at the first end.
                0.0
            };
            t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
        }
    }
    let c1 = vec3::add(p1, vec3::scale(d1, s));
    let c2 = vec3::add(p2, vec3::scale(d2, t));
    (s, t, vec3::length(vec3::sub(c1, c2)))
}

/// A swept segment against a capsule of `radius` around `capsule_start..
/// capsule_end`, or `None` for a miss or invalid input.
pub fn segment_capsule(
    segment_start: [f32; 3],
    segment_end: [f32; 3],
    capsule_start: [f32; 3],
    capsule_end: [f32; 3],
    radius: f32,
) -> Option<SweepHit> {
    let finite = [segment_start, segment_end, capsule_start, capsule_end]
        .iter()
        .all(|p| vec3::is_finite(*p));
    if !finite || !radius.is_finite() || radius <= 0.0 {
        return None;
    }
    let (segment_t, capsule_t, distance) =
        closest_segment_segment(segment_start, segment_end, capsule_start, capsule_end);
    (distance <= radius).then_some(SweepHit {
        distance,
        segment_t,
        capsule_t,
    })
}

/// Whether a swing speed clears the minimum gate.
pub fn swing_speed_ok(speed: f32) -> bool {
    speed.is_finite() && speed >= MIN_SWING_SPEED
}

/// Damage for a swing speed: zero below [`MIN_SWING_SPEED`], ease-out up to
/// [`MAX_SWING_DAMAGE`], clamped above [`MAX_SWING_SPEED`].
pub fn swing_damage(speed: f32) -> f32 {
    if !swing_speed_ok(speed) {
        return 0.0;
    }
    let u = ((speed - MIN_SWING_SPEED) / (MAX_SWING_SPEED - MIN_SWING_SPEED)).clamp(0.0, 1.0);
    // Ease-out: u * (2 - u), 0 at the gate, 1 at full speed, monotonic.
    (u * (2.0 - u) * MAX_SWING_DAMAGE).clamp(0.0, MAX_SWING_DAMAGE)
}

/// Resolve a swing against a capsule: geometry and speed gate, then damage.
pub fn resolve_swing(
    segment_start: [f32; 3],
    segment_end: [f32; 3],
    capsule_start: [f32; 3],
    capsule_end: [f32; 3],
    radius: f32,
    speed: f32,
) -> Option<Swing> {
    if !swing_speed_ok(speed) {
        return None;
    }
    let hit = segment_capsule(
        segment_start,
        segment_end,
        capsule_start,
        capsule_end,
        radius,
    )?;
    Some(Swing {
        speed,
        damage: swing_damage(speed),
        hit,
    })
}

/// A shove's aim and speed gates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShoveCone {
    /// Where the shove is aimed (normalized on use).
    pub forward: [f32; 3],
    /// Half-angle in radians, `0..=π`.
    pub half_angle: f32,
    /// Minimum hand speed, m/s.
    pub min_speed: f32,
}

impl ShoveCone {
    /// A cone with the default speed gates.
    pub fn new(forward: [f32; 3], half_angle: f32) -> Self {
        Self {
            forward,
            half_angle,
            min_speed: MIN_SHOVE_SPEED,
        }
    }

    fn cosine(&self) -> Option<f32> {
        if !self.half_angle.is_finite() || !(0.0..=std::f32::consts::PI).contains(&self.half_angle)
        {
            return None;
        }
        Some(self.half_angle.cos())
    }
}

/// A shove that connected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shove {
    /// How well the target lines up with the cone, `0..=1`.
    pub alignment: f32,
    /// Speed-scaled strength, `0..=1`.
    pub strength: f32,
}

/// Resolve a shove of `target_dir` at `hand_speed`.
///
/// `None` when the target is outside the cone, the hand is too slow, or an
/// input is degenerate. `alignment` maps the cone edge to 0 and dead centre
/// to 1; `strength` is the speed ramp times the alignment.
pub fn resolve_shove(cone: &ShoveCone, target_dir: [f32; 3], hand_speed: f32) -> Option<Shove> {
    let cos_limit = cone.cosine()?;
    let forward = vec3::normalize(cone.forward)?;
    let target = vec3::normalize(target_dir)?;
    if !hand_speed.is_finite()
        || !cone.min_speed.is_finite()
        || cone.min_speed < 0.0
        || cone.min_speed >= MAX_SHOVE_SPEED
        || hand_speed < cone.min_speed
    {
        return None;
    }
    let cos = vec3::dot(forward, target).clamp(-1.0, 1.0);
    if cos < cos_limit {
        return None;
    }
    let alignment = if cos_limit < 1.0 {
        ((cos - cos_limit) / (1.0 - cos_limit)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let speed_ramp =
        ((hand_speed - cone.min_speed) / (MAX_SHOVE_SPEED - cone.min_speed)).clamp(0.0, 1.0);
    Some(Shove {
        alignment,
        strength: speed_ramp * alignment,
    })
}

/// Per-entity refractory cooldowns, in a fixed 16-entry table.
///
/// A hit on an entity is refused until `cooldown` seconds have passed since
/// its last hit. When the table is full a new entity evicts the least
/// recently hit one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cooldowns {
    entries: [Option<(u64, f32)>; COOLDOWN_SLOTS],
}

impl Cooldowns {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget every cooldown.
    pub fn clear(&mut self) {
        self.entries = [None; COOLDOWN_SLOTS];
    }

    /// Entries currently tracked.
    pub fn len(&self) -> usize {
        self.entries.iter().filter(|e| e.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Seconds left before `entity` may be hit again; zero when ready.
    ///
    /// Non-finite `now`/`cooldown` or a negative cooldown reports not ready
    /// (a full cooldown), because a bad clock must not grant free hits. A
    /// clock that went backwards does the same.
    pub fn remaining(&self, entity: u64, now: f32, cooldown: f32) -> f32 {
        if !now.is_finite() || !cooldown.is_finite() || cooldown < 0.0 {
            return f32::MAX;
        }
        match self.entries.iter().flatten().find(|(id, _)| *id == entity) {
            None => 0.0,
            Some((_, last)) => {
                let elapsed = now - last;
                if elapsed < 0.0 {
                    cooldown
                } else {
                    (cooldown - elapsed).max(0.0)
                }
            }
        }
    }

    /// Whether `entity` may be hit at `now`.
    pub fn is_ready(&self, entity: u64, now: f32, cooldown: f32) -> bool {
        self.remaining(entity, now, cooldown) == 0.0
    }

    /// Record a hit on `entity` at `now` if it is ready; `true` if it was.
    pub fn try_trigger(&mut self, entity: u64, now: f32, cooldown: f32) -> bool {
        if !self.is_ready(entity, now, cooldown) {
            return false;
        }
        self.record(entity, now);
        true
    }

    /// Record a hit on `entity` at `now` regardless of readiness.
    pub fn force_trigger(&mut self, entity: u64, now: f32) {
        if now.is_finite() {
            self.record(entity, now);
        }
    }

    fn record(&mut self, entity: u64, now: f32) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .flatten()
            .find(|(id, _)| *id == entity)
        {
            entry.1 = now;
            return;
        }
        if let Some(free) = self.entries.iter_mut().find(|e| e.is_none()) {
            *free = Some((entity, now));
            return;
        }
        // Full: evict the least recently hit entity.
        let mut oldest = 0;
        let mut oldest_time = f32::INFINITY;
        for (i, entry) in self.entries.iter().enumerate() {
            if let Some((_, last)) = entry
                && *last < oldest_time
            {
                oldest_time = *last;
                oldest = i;
            }
        }
        self.entries[oldest] = Some((entity, now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn closest_points_on_crossing_segments() {
        // x-axis segment and z-axis segment cross at the origin.
        let (s, t, d) = closest_segment_segment(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, 1.0],
        );
        assert!(close(s, 0.5));
        assert!(close(t, 0.5));
        assert!(close(d, 0.0));
    }

    #[test]
    fn closest_points_on_parallel_segments() {
        let (_, _, d) = closest_segment_segment(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 5.0],
            [2.0, 0.0, 0.0],
            [2.0, 0.0, 5.0],
        );
        assert!(close(d, 2.0));
    }

    #[test]
    fn closest_points_on_degenerate_segments() {
        let (s, t, d) =
            closest_segment_segment([1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0; 3], [2.0, 0.0, 0.0]);
        assert_eq!(s, 0.0);
        assert!(close(t, 0.5));
        assert!(close(d, 0.0));
    }

    #[test]
    fn swept_capsule_head_on_hit() {
        let hit = segment_capsule(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -0.5],
            [0.0, 0.0, 0.5],
            0.25,
        )
        .expect("crosses the capsule");
        assert!(hit.distance <= 0.25);
        assert!(close(hit.segment_t, 0.5));
        assert!(close(hit.capsule_t, 0.5));
    }

    #[test]
    fn swept_capsule_misses_when_too_far() {
        assert!(
            segment_capsule(
                [-1.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 0.0, -0.5],
                [0.0, 0.0, 0.5],
                0.25,
            )
            .is_none()
        );
    }

    #[test]
    fn swept_capsule_radius_is_inclusive() {
        // The weapon passes exactly one radius away.
        let hit = segment_capsule(
            [-1.0, 0.25, 0.0],
            [1.0, 0.25, 0.0],
            [0.0, 0.0, -0.5],
            [0.0, 0.0, 0.5],
            0.25,
        );
        assert!(hit.is_some(), "distance == radius counts as a hit");
    }

    #[test]
    fn swept_capsule_handles_parallel_and_point_weapons() {
        // Parallel: capsule along z, weapon along z offset by 0.1.
        let hit = segment_capsule(
            [0.1, 0.0, -2.0],
            [0.1, 0.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, 1.0],
            0.2,
        );
        assert!(hit.is_some());
        // A point weapon inside the capsule.
        let hit = segment_capsule(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0; 3],
            [0.0, 0.0, 1.0],
            0.3,
        );
        assert!(hit.is_some());
        assert_eq!(hit.unwrap().segment_t, 0.0);
    }

    #[test]
    fn swept_capsule_rejects_bad_input() {
        let a = [0.0; 3];
        let b = [1.0, 0.0, 0.0];
        assert!(segment_capsule(a, b, a, b, 0.0).is_none());
        assert!(segment_capsule(a, b, a, b, -1.0).is_none());
        assert!(segment_capsule(a, b, a, b, f32::NAN).is_none());
        assert!(segment_capsule([f32::NAN; 3], b, a, b, 1.0).is_none());
        assert!(segment_capsule(a, b, a, [f32::INFINITY; 3], 1.0).is_none());
    }

    #[test]
    fn swing_speed_gate() {
        assert!(!swing_speed_ok(MIN_SWING_SPEED - 0.01));
        assert!(swing_speed_ok(MIN_SWING_SPEED));
        assert!(!swing_speed_ok(f32::NAN));
        assert!(!swing_speed_ok(f32::INFINITY));
    }

    #[test]
    fn damage_curve_rises_and_clamps() {
        assert_eq!(swing_damage(0.0), 0.0);
        assert_eq!(swing_damage(MIN_SWING_SPEED), 0.0);
        assert_eq!(swing_damage(MAX_SWING_SPEED), MAX_SWING_DAMAGE);
        assert_eq!(swing_damage(MAX_SWING_SPEED * 10.0), MAX_SWING_DAMAGE);
        assert_eq!(swing_damage(f32::NAN), 0.0);
        let mid = swing_damage((MIN_SWING_SPEED + MAX_SWING_SPEED) * 0.5);
        assert!(mid > 0.0 && mid < MAX_SWING_DAMAGE, "{mid}");
        let mut previous = 0.0;
        for step in 0..100 {
            let speed = MIN_SWING_SPEED + step as f32 * 0.2;
            let damage = swing_damage(speed);
            assert!(damage >= previous, "monotonic at {speed}");
            previous = damage;
        }
    }

    #[test]
    fn resolve_swing_needs_both_speed_and_contact() {
        let hit = resolve_swing(
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -0.5],
            [0.0, 0.0, 0.5],
            0.25,
            MAX_SWING_SPEED,
        )
        .expect("fast and on target");
        assert_eq!(hit.damage, MAX_SWING_DAMAGE);
        // Too slow.
        assert!(
            resolve_swing(
                [-1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, -0.5],
                [0.0, 0.0, 0.5],
                0.25,
                0.5,
            )
            .is_none()
        );
        // Fast but a miss.
        assert!(
            resolve_swing(
                [-1.0, 5.0, 0.0],
                [1.0, 5.0, 0.0],
                [0.0, 0.0, -0.5],
                [0.0, 0.0, 0.5],
                0.25,
                MAX_SWING_SPEED,
            )
            .is_none()
        );
    }

    #[test]
    fn shove_cone_alignment_and_speed() {
        let cone = ShoveCone::new([0.0, 0.0, 1.0], std::f32::consts::FRAC_PI_4);
        let dead_centre = resolve_shove(&cone, [0.0, 0.0, 1.0], MAX_SHOVE_SPEED).unwrap();
        assert!(close(dead_centre.alignment, 1.0));
        assert!(close(dead_centre.strength, 1.0));

        let edge = resolve_shove(
            &cone,
            [45f32.to_radians().sin(), 0.0, 45f32.to_radians().cos()],
            MAX_SHOVE_SPEED,
        )
        .unwrap();
        assert!(edge.alignment < 0.01, "{edge:?}");

        // Outside the cone.
        assert!(resolve_shove(&cone, [1.0, 0.0, 0.0], MAX_SHOVE_SPEED).is_none());
        // Too slow.
        assert!(resolve_shove(&cone, [0.0, 0.0, 1.0], 0.5).is_none());
        // Half speed is half strength at dead centre.
        let half = resolve_shove(
            &cone,
            [0.0, 0.0, 1.0],
            (MIN_SHOVE_SPEED + MAX_SHOVE_SPEED) * 0.5,
        )
        .unwrap();
        assert!(close(half.strength, 0.5));
    }

    #[test]
    fn shove_cone_rejects_degenerate_inputs() {
        let cone = ShoveCone::new([0.0; 3], std::f32::consts::FRAC_PI_4);
        assert!(resolve_shove(&cone, [0.0, 0.0, 1.0], 3.0).is_none());
        let cone = ShoveCone::new([0.0, 0.0, 1.0], f32::NAN);
        assert!(resolve_shove(&cone, [0.0, 0.0, 1.0], 3.0).is_none());
        let cone = ShoveCone::new([0.0, 0.0, 1.0], std::f32::consts::FRAC_PI_4);
        assert!(resolve_shove(&cone, [0.0; 3], 3.0).is_none());
    }

    #[test]
    fn cooldown_gates_a_second_hit_until_it_expires() {
        let mut cd = Cooldowns::new();
        assert!(cd.is_ready(7, 0.0, 1.0));
        assert!(cd.try_trigger(7, 0.0, 1.0));
        assert!(!cd.try_trigger(7, 0.5, 1.0));
        assert!(!cd.is_ready(7, 0.999, 1.0));
        assert!(close(cd.remaining(7, 0.25, 1.0), 0.75));
        // Exactly at the cooldown boundary it is ready again.
        assert!(cd.is_ready(7, 1.0, 1.0));
        assert!(cd.try_trigger(7, 1.0, 1.0));
    }

    #[test]
    fn cooldowns_are_per_entity() {
        let mut cd = Cooldowns::new();
        assert!(cd.try_trigger(1, 0.0, 1.0));
        assert!(cd.is_ready(2, 0.0, 1.0));
        assert!(!cd.is_ready(1, 0.0, 1.0));
        assert_eq!(cd.len(), 1);
    }

    #[test]
    fn zero_cooldown_never_gates() {
        let mut cd = Cooldowns::new();
        assert!(cd.try_trigger(3, 0.0, 0.0));
        assert!(cd.try_trigger(3, 0.0, 0.0));
        assert_eq!(cd.remaining(3, 0.0, 0.0), 0.0);
    }

    #[test]
    fn cooldown_remaining_clamps_and_survives_a_backwards_clock() {
        let mut cd = Cooldowns::new();
        assert!(cd.try_trigger(5, 10.0, 2.0));
        assert_eq!(cd.remaining(5, 20.0, 2.0), 0.0);
        // A clock that jumped backwards must not grant a free hit.
        assert_eq!(cd.remaining(5, 9.0, 2.0), 2.0);
        assert!(!cd.is_ready(5, 9.0, 2.0));
    }

    #[test]
    fn cooldown_rejects_nan_clock_and_negative_cooldown() {
        let mut cd = Cooldowns::new();
        assert!(!cd.try_trigger(1, f32::NAN, 1.0));
        assert!(!cd.is_ready(1, 0.0, -1.0));
        assert!(!cd.is_ready(1, 0.0, f32::NAN));
        assert_eq!(cd.len(), 0);
    }

    #[test]
    fn cooldown_table_evicts_the_least_recent() {
        let mut cd = Cooldowns::new();
        for i in 0..COOLDOWN_SLOTS as u64 {
            assert!(cd.try_trigger(i, i as f32, 100.0));
        }
        assert_eq!(cd.len(), COOLDOWN_SLOTS);
        // A new entity evicts the oldest (entity 0, hit at t=0).
        assert!(cd.try_trigger(999, 50.0, 100.0));
        assert_eq!(cd.len(), COOLDOWN_SLOTS);
        assert!(cd.is_ready(0, 50.0, 100.0), "entity 0 was evicted");
        assert!(!cd.is_ready(1, 50.0, 100.0), "entity 1 is still tracked");
        assert!(!cd.is_ready(999, 50.0, 100.0));
    }

    #[test]
    fn cooldown_clear_forgets_everything() {
        let mut cd = Cooldowns::new();
        assert!(cd.try_trigger(1, 0.0, 10.0));
        cd.clear();
        assert!(cd.is_empty());
        assert!(cd.is_ready(1, 0.0, 10.0));
    }
}
