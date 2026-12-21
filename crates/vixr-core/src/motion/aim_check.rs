//! vr-next6 (live16 analysis item 5, "aiming terrible"): evidence for why direct aim is refused.
//!
//! Direct aim (`larp-gpu` `vr::cam::gameplay_camera`) accepts the gameplay camera only if its stored
//! heading/pitch lie within a tolerance of the forward row of the frame it built. live16 logged
//! refusals with heading differences of 40-170 deg (mode 160), far beyond spring lag. This module
//! classifies every comparison against the convention hypotheses that would explain such a spread,
//! so one 30 s capture tells them apart:
//!
//! - `as_is`: heading = atan2(fw.y, fw.x) - 90 deg (the convention the check assumes);
//! - `mirrored`: the heading turns the other way (dh = -heading - want; a mirror gives a difference
//!   of twice the facing angle: a wide spread that depends on where the player faces);
//! - `flipped`: 180 deg off (the forward row is the camera's back vector).
//!
//! Pure math: no clock, no I/O.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Wraps an angle to (-pi, pi].
pub fn wrap(a: f32) -> f32 {
    let w = (a + PI).rem_euclid(TAU) - PI;
    if w <= -PI { w + TAU } else { w }
}

/// The heading/pitch the check derives from a frame's forward row (`fw`: x, y, z; z up).
pub fn want(fw: [f32; 3]) -> (f32, f32) {
    (fw[1].atan2(fw[0]) - FRAC_PI_2, fw[2].clamp(-1.0, 1.0).asin())
}

/// One comparison of the camera's stored heading/pitch with its frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AimCheck {
    pub want_h: f32,
    pub want_p: f32,
    /// heading - want (the check's own difference).
    pub dh: f32,
    pub dp: f32,
    /// The mirrored-convention difference (-heading - want).
    pub dh_mirrored: f32,
    /// The 180-deg-off difference (heading - want - pi).
    pub dh_flipped: f32,
}

pub fn check(heading: f32, pitch: f32, fw: [f32; 3]) -> AimCheck {
    let (want_h, want_p) = want(fw);
    AimCheck {
        want_h,
        want_p,
        dh: wrap(heading - want_h),
        dp: pitch - want_p,
        dh_mirrored: wrap(-heading - want_h),
        dh_flipped: wrap(heading - want_h - PI),
    }
}

/// Which convention a comparison fits within `tol` (radians), the check's own first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    AsIs,
    Mirrored,
    Flipped,
    None,
}

impl AimCheck {
    pub fn fit(&self, tol: f32) -> Fit {
        if self.dh.abs() < tol {
            Fit::AsIs
        } else if self.dh_mirrored.abs() < tol {
            Fit::Mirrored
        } else if self.dh_flipped.abs() < tol {
            Fit::Flipped
        } else {
            Fit::None
        }
    }
}

/// Per-second tallies for the `VIXR_AIM_CHECK` log line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AimTally {
    pub accepted: u32,
    pub refused: u32,
    /// Refusals by the convention they fit: as-is (pitch or copies refused it), mirrored, flipped, none.
    pub refused_fit: [u32; 4],
    /// Refused |dh| histogram: < 20, 20-60, 60-120, 120-180 deg.
    pub dh_hist: [u32; 4],
    pub dh_abs_max_deg: f32,
}

impl AimTally {
    pub fn add(&mut self, c: &AimCheck, accepted: bool, tol_h: f32) {
        if accepted {
            self.accepted += 1;
            return;
        }
        self.refused += 1;
        let i = match c.fit(tol_h) {
            Fit::AsIs => 0,
            Fit::Mirrored => 1,
            Fit::Flipped => 2,
            Fit::None => 3,
        };
        self.refused_fit[i] += 1;
        let d = c.dh.abs().to_degrees();
        self.dh_hist[if d < 20.0 {
            0
        } else if d < 60.0 {
            1
        } else if d < 120.0 {
            2
        } else {
            3
        }] += 1;
        self.dh_abs_max_deg = self.dh_abs_max_deg.max(d);
    }
}

/// `VIXR_AIM_LOG`: `1`/`on` logs every refusal (default off: the per-second tally always logs while refusals happen).
pub fn every_refusal_from_env(v: Option<&str>) -> bool {
    matches!(v.map(str::trim), Some("1" | "on" | "true"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fw_of(heading: f32) -> [f32; 3] {
        // heading 0 = +y; the check's convention: want = atan2(y, x) - 90 deg.
        let a = heading + FRAC_PI_2;
        [a.cos(), a.sin(), 0.0]
    }

    #[test]
    fn as_is_matches_the_checks_convention() {
        for deg in [-170.0f32, -90.0, 0.0, 33.0, 179.0] {
            let h = deg.to_radians();
            let c = check(h, 0.0, fw_of(h));
            assert!(c.dh.abs() < 1e-4, "{deg}: {c:?}");
            assert_eq!(c.fit(20f32.to_radians()), Fit::AsIs);
        }
    }

    #[test]
    fn a_mirrored_heading_spreads_with_facing_and_is_classified() {
        // The camera stores -heading: the check's dh is twice the facing angle (live16's 40-170 deg spread).
        let h = 80f32.to_radians();
        let c = check(-h, 0.0, fw_of(h));
        assert!((c.dh.abs().to_degrees() - 160.0).abs() < 1e-2, "{c:?}");
        assert_eq!(c.fit(20f32.to_radians()), Fit::Mirrored);
    }

    #[test]
    fn a_flipped_frame_is_classified() {
        let h = 30f32.to_radians();
        let c = check(h + PI, 0.0, fw_of(h));
        assert_eq!(c.fit(20f32.to_radians()), Fit::Flipped);
    }

    #[test]
    fn tally_counts_and_histograms() {
        let tol = 20f32.to_radians();
        let mut t = AimTally::default();
        let h = 80f32.to_radians();
        t.add(&check(h, 0.0, fw_of(h)), true, tol);
        t.add(&check(-h, 0.0, fw_of(h)), false, tol);
        t.add(&check(h + 1.0, 0.0, fw_of(h)), false, tol);
        assert_eq!((t.accepted, t.refused), (1, 2));
        assert_eq!(t.refused_fit, [0, 1, 0, 1]);
        assert_eq!(t.dh_hist, [0, 1, 0, 1]);
        assert!((t.dh_abs_max_deg - 160.0).abs() < 1e-2);
    }

    #[test]
    fn wrap_and_env() {
        assert!((wrap(3.0 * PI) - PI).abs() < 1e-5);
        assert!((wrap(-PI) - PI).abs() < 1e-5);
        assert!(every_refusal_from_env(Some("1")));
        assert!(!every_refusal_from_env(None));
    }
}
