// The rule of jokinclown1's gta6-vr-mod, src/vrprobe.c at 7f11c8d (MIT License, Copyright (c) 2026 jokinclown1),
// `cl71_learn` and `cl71_best`: a clothing bone that keeps its place against an arm while it moves against the trunk
// rides on that arm. VI-XR changes: written anew with fewer candidates, and a guess by nearness until it is known; its
// smoothing of the drape is not taken. See THIRD-PARTY.md.
//! Which of the loose poses of a skeleton (clothes: places no bone of it names) go with an arm.
//!
//! The title moves its clothes with the animated arm. When the drawn arm goes elsewhere the sleeve must follow, or it
//! hangs in the air and the arm ends in a torn edge where the cloth hid that there is no more of it.

#![forbid(unsafe_code)]

use super::qmath::{dot3, quat_conj, quat_rotate_vec};

type V = [f32; 3];
type Q = [f32; 4];

/// Poses in a window; how much less a rider moves against its arm than against the trunk, which moves at least so far.
const WINDOW: u32 = 90;
const RIGID: f32 = 0.45;
const TELLS_M: f32 = 0.04;
/// So many windows in a row change what is known, or a point of the cloth would jump to and fro.
const DOUBTS: u8 = 4;
/// Nearer to the bone's line than this is on it, until it is known; further than the second it cannot be.
const NEAR_M: f32 = 0.10;
const FAR_M: f32 = 0.22;

/// A bone of the animated pose: its turn and place, and where the next joint is.
#[derive(Clone, Copy, Debug)]
pub struct Limb {
    pub turn: Q,
    pub at: V,
    pub to: V,
}

impl Limb {
    /// Metres from its line, and how far along it (0 to 1).
    fn from_line(&self, p: V) -> (f32, f32) {
        let (along, off): (V, V) = (std::array::from_fn(|i| self.to[i] - self.at[i]), std::array::from_fn(|i| p[i] - self.at[i]));
        let t = (dot3(&off, &along) / dot3(&along, &along).max(1e-6)).clamp(0.0, 1.0);
        let away: V = std::array::from_fn(|i| off[i] - along[i] * t);
        (dot3(&away, &away).sqrt(), t)
    }

    fn within(&self, p: V) -> V {
        quat_rotate_vec(&quat_conj(&self.turn), &std::array::from_fn(|i| p[i] - self.at[i]))
    }
}

#[derive(Clone, Copy, Debug)]
struct Track {
    low: [V; 3],
    high: [V; 3],
    rides: Option<bool>,
    /// Windows in a row that said otherwise.
    doubts: u8,
}

impl Track {
    fn new() -> Self {
        Self { low: [[f32::MAX; 3]; 3], high: [[f32::MIN; 3]; 3], rides: None, doubts: 0 }
    }

    fn span(&self, of: usize) -> f32 {
        let by: V = std::array::from_fn(|i| self.high[of][i] - self.low[of][i]);
        dot3(&by, &by).sqrt()
    }
}

/// One arm's sleeve: for each loose pose, by its number.
#[derive(Clone, Debug, Default)]
pub struct Sleeve {
    seen: u32,
    tracks: Vec<(usize, Track)>,
}

impl Sleeve {
    /// The loose poses that go with the arm in this pose of the title's, and with which part (0 the upper arm, 1 the
    /// forearm). `limbs`: the upper arm, the forearm and the trunk.
    pub fn riders(&mut self, loose: &[(usize, V)], limbs: &[Limb; 3]) -> Vec<(usize, usize)> {
        if self.tracks.len() != loose.len() || self.tracks.iter().zip(loose).any(|(a, b)| a.0 != b.0) {
            *self = Self { seen: 0, tracks: loose.iter().map(|&(i, _)| (i, Track::new())).collect() };
        }
        self.seen += 1;
        let done = self.seen >= WINDOW;
        let mut out = Vec::new();
        for ((_, track), &(i, p)) in self.tracks.iter_mut().zip(loose) {
            for (of, limb) in limbs.iter().enumerate() {
                let at = limb.within(p);
                for k in 0..3 {
                    track.low[of][k] = track.low[of][k].min(at[k]);
                    track.high[of][k] = track.high[of][k].max(at[k]);
                }
            }
            let [upper, fore] = [0, 1].map(|part| limbs[part].from_line(p));
            let part = usize::from(fore.0 < upper.0);
            if done {
                let trunk = track.span(2);
                if trunk >= TELLS_M {
                    let says = track.span(0).min(track.span(1)) < trunk * RIGID;
                    track.doubts = if track.rides.is_some_and(|rides| rides != says) { track.doubts + 1 } else { 0 };
                    if track.rides.is_none() || track.doubts >= DOUBTS {
                        (track.rides, track.doubts) = (Some(says), 0);
                    }
                }
                *track = Track { rides: track.rides, doubts: track.doubts, ..Track::new() };
            }
            let near = upper.0.min(fore.0);
            // At the very shoulder the shirt is the trunk's.
            let on = track.rides.unwrap_or(near < NEAR_M && (part == 1 || upper.1 > 0.15));
            if on && near < FAR_M {
                out.push((i, part));
            }
        }
        if done {
            self.seen = 0;
        }
        out
    }

    /// How many are known to ride, and how many known not to.
    pub fn known(&self) -> [usize; 2] {
        [true, false].map(|is| self.tracks.iter().filter(|(_, t)| t.rides == Some(is)).count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleeve_is_told_from_the_shirt_beside_it_once_the_arm_has_moved() {
        let mut sleeve = Sleeve::default();
        let mut last = Vec::new();
        for frame in 0..200 {
            // The arm swings 40 degrees to and fro about the shoulder, ahead and back.
            let a = (frame as f32 * 0.1).sin() * 0.7;
            let turn = [(a * 0.5).sin(), 0.0, 0.0, (a * 0.5).cos()];
            let arm = |v: V| -> V {
                let v = quat_rotate_vec(&turn, &v);
                [0.2 + v[0], v[1], 1.4 + v[2]]
            };
            let limbs = [
                Limb { turn, at: arm([0.0; 3]), to: arm([0.0, 0.0, -0.3]) },
                Limb { turn, at: arm([0.0, 0.0, -0.3]), to: arm([0.0, 0.0, -0.55]) },
                Limb { turn: [0.0, 0.0, 0.0, 1.0], at: [0.0, 0.0, 1.2], to: [0.0, 0.0, 1.4] },
            ];
            // The sleeve's hem flutters a little; the shirt's side is within its reach; the last is the other arm's.
            let flutter = 0.008 * (frame as f32 * 0.9).sin();
            let loose = [(700, arm([0.09 + flutter, 0.0, -0.2])), (701, [0.12, 0.0, 1.2]), (702, [-0.3, 0.0, 1.2])];
            last = sleeve.riders(&loose, &limbs);
            if frame == 0 {
                assert_eq!(last, [(700, 0), (701, 0)], "by nearness only");
            }
        }
        assert_eq!(last, [(700, 0)]);
        assert_eq!(sleeve.known()[0], 1);
        assert_eq!(sleeve.riders(&[], &[Limb { turn: [0.0, 0.0, 0.0, 1.0], at: [0.0; 3], to: [0.0; 3] }; 3]), []);
    }
}
