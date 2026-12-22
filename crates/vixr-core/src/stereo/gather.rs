//! The late split's search along a scanline, as `pengvin-gpu/src/external/late_split.comp` does it: the reference the
//! tests judge. Keep the two in step.
//!
//! All lengths are depth texels. A texel at `c` with shift `S(c)` lands at `c - dir * S(c)` in the eye (`dir` +1 the
//! right eye, -1 the left). For an eye pixel at `x` the walk goes from `x` towards `dir` and follows
//!
//! ```text
//!   f(c) = S(c) - dir * (c - x)      how far past x, towards the near side, the texel lands
//!
//!   f >= 0, then f < 0, smooth       the surface passes x between the two texels: a hit
//!   f >= 0, then f < 0, a step down  a near surface ends before x, the far one starts after it: a hole
//!   f < 0, then f >= 0               a near surface begins over a far one: nothing to see there
//! ```
//!
//! `S >= 0` makes `f >= 0` at the start, so without a hit there is a step down (or the picture's edge). Of several
//! hits the last is the nearest surface, because a hit's distance is its shift. A step has no surface between its two
//! texels; each texel then reaches half a texel, as it does in the picture.

/// A larger difference between neighbours, in texels of shift, is a step. A smooth surface stays below: a wall `d`
/// metres beside the eyes' path changes by `half_ipd / d` a texel, 0.3 at a decimetre.
pub const STEP: f32 = 1.0;
/// How far beyond a step the fill reads: past the texel whose colour the edge's anti-aliasing mixed with the near one.
pub const FILL_PAST: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Found {
    /// The place in the row the eye sees.
    Surface(f32),
    /// Nothing in the picture lands here; the place in the row of the far side beside the hole.
    Hole(f32),
}

impl Found {
    pub fn place(self) -> f32 {
        match self {
            Self::Surface(at) | Self::Hole(at) => at,
        }
    }
}

/// `shift` with near surfaces a texel wider at a step. An upscaled picture's edge is mixed over about a pixel and the
/// depth is a jittered sample at a lower resolution, so the pixels beside a near edge hold its colour but often the
/// far depth: they would stay behind as an outline. Taking a texel of the far side along with the near one shows less.
fn widened(row: &dyn Fn(i32) -> f32, i: i32) -> f32 {
    let own = row(i);
    let near = own.max(row(i - 1)).max(row(i + 1));
    if near - own > STEP { near } else { own }
}

/// What the eye pixel at `x` of a row of `width` texels sees, looking at most `reach` texels away. `row` is each
/// texel's shift, at least 0 and at most `reach`, and is asked inside the row only.
pub fn gather(row: &dyn Fn(i32) -> f32, width: i32, x: f32, dir: i32, reach: f32) -> Found {
    let row = |i: i32| row(i.clamp(0, width - 1));
    let ahead = dir as f32;
    let centre = |i: i32| i as f32 + 0.5;
    // The last texel centre not beyond x.
    let mut i = if dir > 0 { (x - 0.5).floor() } else { (x - 0.5).ceil() } as i32;
    let mut s = widened(&row, i);
    let mut f = s - ahead * (centre(i) - x);
    let mut hit = None;
    let mut fill = None;
    for _ in 0..reach.ceil() as i32 + 2 {
        let j = i + dir;
        let inside = (0..width).contains(&j);
        let sj = if inside { widened(&row, j) } else { s };
        let fj = sj - ahead * (centre(j) - x);
        if (sj - s).abs() <= STEP {
            if f >= 0.0 && fj < 0.0 {
                hit = Some(centre(i) + ahead * f / (f - fj));
            }
        } else {
            if (0.0..=0.5).contains(&f) {
                hit = Some(centre(i) + ahead * f);
            }
            if (-0.5..0.0).contains(&fj) {
                hit = Some(centre(j) + ahead * fj);
            }
            if f >= 0.0 && fj < 0.0 && fill.is_none() {
                fill = Some(centre(j) + ahead * FILL_PAST);
            }
        }
        if !inside {
            break;
        }
        (i, s, f) = (j, sj, fj);
    }
    let edge = |at: f32| at.clamp(0.5, width as f32 - 0.5);
    match (hit, fill) {
        (Some(at), _) => Found::Surface(edge(at)),
        (None, Some(at)) => Found::Hole(edge(at)),
        (None, None) => Found::Hole(edge(x + ahead * f.max(0.0))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: i32 = 400;
    const REACH: f32 = 64.0;

    /// A near object over a far surface, texels `from..to`.
    fn over(near: f32, far: f32, from: i32, to: i32) -> impl Fn(i32) -> f32 {
        move |i| if (from..to).contains(&i) { near } else { far }
    }

    fn at(row: &dyn Fn(i32) -> f32, x: f32, dir: i32) -> Found {
        gather(row, WIDTH, x, dir, REACH)
    }

    fn close(found: Found, want: f32) {
        assert!(matches!(found, Found::Surface(_)) && (found.place() - want).abs() < 1e-3, "{found:?} is not {want}");
    }

    #[test]
    fn a_flat_wall_moves_by_its_shift_to_a_fraction_of_a_texel() {
        for (shift, x) in [(0.0, 100.5), (0.3, 100.5), (7.4, 100.9), (31.0, 100.1), (64.0, 90.0)] {
            close(at(&|_| shift, x, 1), x + shift);
            close(at(&|_| shift, x, -1), x - shift);
        }
    }

    #[test]
    fn every_pixel_of_a_near_object_shows_the_object_and_the_hole_beside_it_the_far_side() {
        // Texels 150..210 shifted by 31.3, over a far surface shifted by 1.2. Widened by one on both sides.
        let row = over(31.3, 1.2, 150, 210);
        for dir in [1, -1] {
            let lands = |c: f32, s: f32| c - dir as f32 * s;
            let mut holes = 0;
            for n in 60..300 {
                let x = n as f32 + 0.25;
                let found = at(&row, x, dir);
                let on_object = x > lands(149.0, 31.3) && x < lands(211.0, 31.3);
                if on_object {
                    close(found, x + dir as f32 * 31.3);
                } else if let Found::Hole(place) = found {
                    holes += 1;
                    assert!(!(149.0..211.0).contains(&place), "{x}: filled with the object, {place}");
                    let edge = if dir > 0 { 211.0 } else { 149.0 };
                    assert!((place - edge).abs() < 2.0, "{x}: {place} is not beside the object");
                } else {
                    close(found, x + dir as f32 * 1.2);
                }
            }
            // The gap is the difference of the shifts.
            assert!((29..=31).contains(&holes), "{holes}");
        }
    }

    #[test]
    fn far_picture_is_seen_past_a_thin_pole() {
        // The pole lands to the left of x and the far texel at x itself is visible, although the pole stands between
        // x and the end of the walk.
        let row = over(20.0, 0.0, 105, 110);
        close(at(&row, 100.5, 1), 100.5);
        // Where the pole lands, it hides what is behind.
        close(at(&row, 87.5, 1), 107.5);
    }

    #[test]
    fn the_nearest_of_several_surfaces_wins() {
        let row = |i: i32| match i {
            110..130 => 10.0,
            130..170 => 40.0,
            _ => 1.0,
        };
        // Both the middle and the near surface land at 105.5.
        close(at(&row, 105.5, 1), 145.5);
    }

    #[test]
    fn a_slanted_surface_has_no_holes_and_no_stairs() {
        let row = |i: i32| 5.0 + 0.2 * (i as f32 - 100.0).clamp(0.0, 150.0);
        let mut last = None;
        for n in 0..400 {
            let x = 100.0 + n as f32 * 0.25;
            let Found::Surface(place) = at(&row, x, 1) else { panic!("a hole at {x}") };
            if let Some(last) = last {
                // Steady: a quarter pixel in the eye is 0.25 / (1 - 0.2) texels here, 0.25 on the flat part.
                let step: f32 = place - last;
                assert!((0.24..0.33).contains(&step), "{x}: {step}");
            }
            last = Some(place);
        }
    }

    #[test]
    fn past_the_edge_of_the_picture_the_last_texel_stands() {
        assert_eq!(at(&|_| 20.0, 395.0, 1), Found::Hole(399.5));
        assert_eq!(at(&|_| 20.0, 5.0, -1), Found::Hole(0.5));
    }

    /// What was merged before (`1537b5e`) dropped any match with the shift found at the pixel itself. Beside its edge
    /// that is the object's own, right match.
    #[test]
    fn the_object_beside_its_edge_is_no_self_reference() {
        let row = over(31.0, 0.0, 150, 210);
        close(at(&row, 170.5, 1), 201.5);
    }
}
