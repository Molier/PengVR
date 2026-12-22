//! What an eye pixel sees in the centre picture, as `pengvin-gpu/src/external/late_split.comp` finds it: the
//! reference the tests judge. Keep the two in step.
//!
//! All lengths are depth texels. A texel at `c` with shift `S(c)` lands at `c - dir * S(c)` in the eye (`dir` +1 the
//! right eye, -1 the left). For an eye pixel at `x` the walk goes along the row from `x` towards `dir` and follows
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
//!
//! The shift is along the rows, but an outline is not: what is near is judged over three rows ([`Shifts::widened`]),
//! the outline is drawn soft between them ([`Shifts::cover`]), and a hole's colour is spread over rows
//! ([`Shifts::taps`]). One row by itself makes a comb: each decides alone where the near surface ends and which one
//! texel to smear over its hole.

/// A larger difference between neighbours, in texels of shift, is a step. A smooth surface stays below: a wall `d`
/// metres beside the eyes' path changes by `half_ipd / d` a texel, 0.3 at a decimetre.
pub const STEP: f32 = 1.0;
/// A far side that ends in a further step down within so many texels is a sliver, not the background.
pub const SLIVER: i32 = 3;
/// Rows a hole's colour is spread over, each way, for each texel of depth into the hole; and at most.
pub const SPREAD: f32 = 0.75;
pub const SPREAD_MOST: f32 = 10.0;
/// A hole filled with its background mirrored ([`Shifts::mirror`]): the mirror stands so many texels past the near
/// surface's edge, because up to there the picture's colour is mixed with the near one's (an upscaler's edge, a moving
/// hand's blur). Seen background nearer to the edge is taken from beyond the mirror too ([`Shifts::rim`]).
pub const RIM: f32 = 4.0;
/// Only an edge that opens a hole wider than this many texels has a rim taken away.
pub const RIM_STEP: f32 = 4.0;
/// Places looked at between the mirror and what it shows.
pub const LOOKS: i32 = 8;

/// The shift of every depth texel, at least 0; asked inside the picture only.
pub struct Shifts<'a> {
    pub at: &'a dyn Fn(i32, i32) -> f32,
    pub size: [i32; 2],
}

/// A place in the pixel's row, how much of the pixel it gives, and the rows its colour is spread over ([`Shifts::taps`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Part {
    pub place: f32,
    pub weight: f32,
    pub spread: f32,
    /// The way from the hole into the background.
    pub away: f32,
}

/// The surface, what is behind it or fills the hole, and the background on the hole's other side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    pub parts: [Part; 3],
    /// Nothing in the picture lands here.
    pub hole: bool,
}

/// The first far texel after a near surface.
#[derive(Clone, Copy)]
struct Beyond {
    texel: i32,
    shift: f32,
    /// How far before x the near surface ends.
    past: f32,
}

fn centre(i: i32) -> f32 {
    i as f32 + 0.5
}

impl Shifts<'_> {
    fn own(&self, i: i32, r: i32) -> f32 {
        (self.at)(i.clamp(0, self.size[0] - 1), r.clamp(0, self.size[1] - 1))
    }

    /// The shift with near surfaces a texel wider at a step, all round. An upscaled picture's edge is mixed over about
    /// a pixel and the depth has a lower resolution, so the pixels beside a near edge hold its colour but often the
    /// far depth: they would stay behind as an outline. Above a flat outline (the brim of a hat) no neighbour in the
    /// same row tells, only the row below.
    fn widened(&self, i: i32, r: i32) -> f32 {
        let own = self.own(i, r);
        let around = (-1..=1).flat_map(|v| (-1..=1).map(move |u| self.own(i + u, r + v)));
        let near = around.fold(own, f32::max);
        if near - own > STEP { near } else { own }
    }

    /// The four texels around a place, and how far it is between them.
    fn four(&self, x: f32, y: f32) -> ([f32; 4], [f32; 2]) {
        let (i, r) = ((x - 0.5).floor(), (y - 0.5).floor());
        let at = |u, v| self.own(i as i32 + u, r as i32 + v);
        ([at(0, 0), at(1, 0), at(0, 1), at(1, 1)], [x - 0.5 - i, y - 0.5 - r])
    }

    /// How much of a place a surface of this shift covers: all of it up to half way to the next texel, nothing from
    /// that texel on. The widened rim is so left out of the picture again, and the outline runs smoothly from row to
    /// row, not in steps of a texel.
    fn cover(&self, x: f32, y: f32, shift: f32) -> f32 {
        let (four, [u, v]) = self.four(x, y);
        let [a, b, c, d] = four.map(|s| if s > shift - STEP { 1.0 } else { 0.0 });
        let on = (a * (1.0 - u) + b * u) * (1.0 - v) + (c * (1.0 - u) + d * u) * v;
        (2.0 * on).min(1.0)
    }

    /// Where a part's colour is read: column, row and weight. A spread part takes seven rows, going further into the
    /// background with each, and only where the depth is that background's.
    pub fn taps(&self, part: &Part, y: f32) -> Vec<[f32; 3]> {
        if part.spread <= 0.0 {
            return vec![[part.place, y, 1.0]];
        }
        let shift = self.widened(part.place.floor() as i32, y.floor() as i32);
        let taps = (-3..=3).filter_map(|n: i32| {
            let off = n as f32 / 3.0 * (part.spread * SPREAD).min(SPREAD_MOST);
            let (x, y) = (part.place + part.away * 0.5 * off.abs(), y + off);
            let clean = n == 0 || self.four(x, y).0.iter().all(|s| (s - shift).abs() <= STEP);
            clean.then_some([x, y, 1.0 - n.abs() as f32 / 4.0])
        });
        let taps: Vec<_> = taps.collect();
        let sum: f32 = taps.iter().map(|t| t[2]).sum();
        taps.iter().map(|&[x, y, w]| [x, y, w / sum]).collect()
    }

    /// Whether all of a place is a surface of this shift, a sloping one too, inside the picture.
    fn lies(&self, x: f32, y: f32, shift: f32) -> bool {
        let apart = (0.25 * shift).max(STEP);
        (0.5..=self.size[0] as f32 - 0.5).contains(&x) && self.four(x, y).0.iter().all(|s| (s - shift).abs() <= apart)
    }

    /// The column a spread part takes its colour from when holes show the background beside them mirrored: as far from
    /// the edge as the pixel is into the hole, back and forth over what there is of that background. And how far to
    /// trust it: 0 where there is too little, which [`Shifts::taps`] fills.
    ///
    /// The background's own detail in the hole is wrong in its place and right in its kind. A smear is nearer to the
    /// truth on average, but it is seen: nothing else in the picture is drawn along the rows.
    pub fn mirror(&self, part: &Part, y: f32) -> (f32, f32) {
        let from = part.place + part.away * (2.0 * RIM - 4.0);
        // The background's own: further out may be another near thing.
        let shift = self.own(part.place.floor() as i32, y.floor() as i32);
        let looks = (0..=LOOKS).map(|n| part.spread * n as f32 / LOOKS as f32);
        let clear = looks.take_while(|d| self.lies(from + part.away * d, y, shift)).last();
        let clear = clear.unwrap_or(0.0);
        if clear >= part.spread && self.lies(from, y, shift) {
            return (from + part.away * part.spread, 1.0);
        }
        let t = if clear > 0.0 { part.spread % (2.0 * clear) } else { 0.0 };
        let place = from + part.away * t.min(2.0 * clear - t).max(0.0);
        let trust = ((clear - 1.0) / 3.0).clamp(0.0, 1.0);
        (place, if self.lies(place, y, shift) { trust } else { 0.0 })
    }

    /// Where a seen place just past a near surface's edge takes its colour from, when holes are mirrored.
    pub fn rim(&self, x: f32, y: f32, dir: i32) -> f32 {
        let (i, r, ahead) = (x.floor() as i32, y.floor() as i32, dir as f32);
        let own = self.own(i, r);
        let Some(n) = (1..=4).find(|n| self.own(i - dir * n, r) - own > RIM_STEP) else { return x };
        let past = ahead * (x - centre(i)) + n as f32 - 0.5;
        let to = x + ahead * 2.0 * (RIM - past).max(0.0);
        if self.lies(to, y, own) { to } else { x }
    }

    /// Where the eye pixel at (`x`, `y`) looks when all the shifts it can reach differ by no more than [`STEP`]: there
    /// is no step then, so nothing to walk along, only the one surface to follow to where it lands on x.
    pub fn smooth(&self, x: f32, y: f32, dir: i32) -> f32 {
        let ahead = dir as f32;
        let r = y.floor() as i32;
        let pair = |c: f32| {
            let i = (c - 0.5).floor();
            (i + 0.5, self.own(i as i32, r), self.own(i as i32 + 1, r))
        };
        let near = (0..2).fold(x, |c, _| {
            let (left, a, b) = pair(c);
            x + ahead * (a + (b - a) * (c - left))
        });
        // Between those two texels the shift is a straight line, and where it lands on x is known.
        let (left, a, b) = pair(near);
        let slope = 1.0 - ahead * (b - a);
        let place = left + ((x + ahead * a - left) / slope.max(1e-3)).clamp(0.0, 1.0);
        place.clamp(0.5, self.size[0] as f32 - 0.5)
    }

    /// What the eye pixel at (`x`, `y`) sees, looking at most `reach` texels away, the greatest shift there is.
    pub fn gather(&self, x: f32, y: f32, dir: i32, reach: f32) -> Seen {
        let width = self.size[0];
        let ahead = dir as f32;
        let r = y.floor() as i32;
        // The last texel centre not beyond x.
        let first = if dir > 0 { (x - 0.5).floor() } else { (x - 0.5).ceil() } as i32;
        let mut i = first;
        let mut s = self.widened(i, r);
        let mut f = s - ahead * (centre(i) - x);
        let (mut hit, mut back, mut fill) = (None, None, None::<Beyond>);
        for _ in 0..reach.ceil() as i32 + 2 + SLIVER {
            let j = i + dir;
            let inside = (0..width).contains(&j);
            let sj = if inside { self.widened(j, r) } else { s };
            let fj = sj - ahead * (centre(j) - x);
            let step = (sj - s).abs() > STEP;
            let new = if !step {
                (f >= 0.0 && fj < 0.0).then(|| centre(i) + ahead * f / (f - fj))
            } else if (-0.5..0.0).contains(&fj) {
                Some(centre(j) + ahead * fj)
            } else {
                (0.0..=0.5).contains(&f).then(|| centre(i) + ahead * f)
            };
            if let Some(at) = new {
                // An earlier hit on another surface is behind this one.
                back = hit.filter(|old: &f32| (at - old).abs() > STEP).or(back);
                (hit, fill) = (Some(at), None);
            }
            if step && fj < -0.5 && s > sj {
                match &mut fill {
                    // The end of the surface that was hit, or of the one before the hole.
                    None => {
                        let ends = hit.is_none_or(|at: f32| {
                            (ahead * (at - x) - s).abs() <= STEP && ahead * (centre(j) - at) <= 3.0
                        });
                        if ends {
                            fill = Some(Beyond { texel: j, shift: sj, past: f });
                        }
                    }
                    Some(b) if (j - b.texel).abs() <= SLIVER => (b.texel, b.shift) = (j, sj),
                    Some(_) => {}
                }
            }
            if !inside {
                break;
            }
            (i, s, f) = (j, sj, fj);
        }

        let edge = |at: f32| at.clamp(0.5, width as f32 - 0.5);
        let mut seen = Seen { parts: [Part::default(); 3], hole: hit.is_none() };
        let place = hit.unwrap_or(x + ahead * f.max(0.0));
        let cover = hit.map_or(0.0, |at| self.cover(at, y, ahead * (at - x)));
        let rest = 1.0 - cover;
        seen.parts[0] = Part { place: edge(place), weight: cover, ..Part::default() };
        if rest <= 0.0 {
            return seen;
        }
        if let Some(at) = back {
            seen.parts[1] = Part { place: edge(at), weight: rest, ..Part::default() };
            return seen;
        }
        let Some(b) = fill else {
            seen.parts[0].weight = 1.0;
            return seen;
        };
        // How far x is from where the far side is seen again.
        let after = (ahead * (centre(b.texel) - x) - b.shift).max(0.0);
        seen.parts[1] =
            Part { place: edge(centre(b.texel) + ahead), weight: rest, spread: after, away: ahead };
        // Beside a thin object the background is seen on this side of the hole too, nearer than the object.
        let mut n = 0;
        while hit.is_none() && (n as f32) < b.past {
            let i = first - dir * n;
            if !(0..width).contains(&i) {
                break;
            }
            let s = self.widened(i, r);
            let before = s - ahead * (centre(i) - x);
            if (s - b.shift).abs() <= STEP && before < b.past {
                let share = after / (after + before).max(1e-3);
                seen.parts[1].weight = 1.0 - share;
                seen.parts[2] =
                    Part { place: edge(centre(i)), weight: share, spread: before, away: -ahead };
                break;
            }
            n += 1;
        }
        seen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: i32 = 400;
    const REACH: f32 = 64.0;

    /// A near object over a far surface, texels `from..to`, alike in all rows.
    fn over(near: f32, far: f32, from: i32, to: i32) -> impl Fn(i32) -> f32 {
        move |i| if (from..to).contains(&i) { near } else { far }
    }

    fn at(row: &dyn Fn(i32) -> f32, x: f32, dir: i32) -> Seen {
        Shifts { at: &|i, _| row(i), size: [WIDTH, 9] }.gather(x, 4.3, dir, REACH)
    }

    fn close(seen: Seen, want: f32) {
        let [surface, ..] = seen.parts;
        assert!(!seen.hole && surface.weight == 1.0 && (surface.place - want).abs() < 1e-3, "{seen:?} is not {want}");
    }

    fn whole(seen: &Seen) {
        let sum: f32 = seen.parts.iter().map(|p| p.weight).sum();
        assert!((sum - 1.0).abs() < 1e-4 && seen.parts.iter().all(|p| p.weight >= 0.0), "{seen:?}");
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
        // Texels 150..210 shifted by 31.3, over a far surface shifted by 1.2.
        let row = over(31.3, 1.2, 150, 210);
        for dir in [1, -1] {
            let lands = |c: f32, s: f32| c - dir as f32 * s;
            let mut holes = 0;
            for n in 60..300 {
                let x = n as f32 + 0.25;
                let seen = at(&row, x, dir);
                whole(&seen);
                let inside = |by: f32| x > lands(150.0 - by, 31.3) && x < lands(210.0 + by, 31.3);
                if inside(0.0) {
                    close(seen, x + dir as f32 * 31.3);
                } else if inside(1.0) {
                    // The widened rim: the object's outline over what is behind.
                    assert!((seen.parts[0].place - (x + dir as f32 * 31.3)).abs() < 1e-3, "{x}: {seen:?}");
                    assert!(!(150.0..210.0).contains(&seen.parts[1].place), "{x}: {seen:?}");
                } else if seen.hole {
                    holes += 1;
                    let place = seen.parts[1].place;
                    assert!(!(149.0..211.0).contains(&place), "{x}: filled with the object, {place}");
                    let edge = if dir > 0 { 211.0 } else { 149.0 };
                    assert!((place - edge).abs() < 2.0, "{x}: {place} is not beside the object");
                } else {
                    close(seen, x + dir as f32 * 1.2);
                }
            }
            // The gap is the difference of the shifts.
            assert!((29..=31).contains(&holes), "{holes}");
        }
    }

    #[test]
    fn far_picture_is_seen_past_a_thin_pole_and_its_hole_blends_both_sides() {
        // The pole lands to the left of x and the far texel at x itself is visible, although the pole stands between
        // x and the end of the walk.
        let row = over(20.0, 0.0, 105, 110);
        close(at(&row, 100.5, 1), 100.5);
        // Where the pole lands, it hides what is behind.
        close(at(&row, 87.5, 1), 107.5);
        // Where it stood is a hole with the background on both sides: the nearer side counts more.
        let mut last = 0.0;
        for x in [104.6, 106.0, 107.5, 109.0, 110.4] {
            let seen = at(&row, x, 1);
            whole(&seen);
            let [_, right, left] = seen.parts;
            assert!(seen.hole && right.weight > last, "{x}: {seen:?}");
            assert!(right.place > 110.0 && left.place < 105.0, "{x}: {seen:?}");
            last = right.weight;
        }
        assert!(last > 0.8, "{last}");
    }

    #[test]
    fn where_nothing_steps_the_short_way_ends_where_the_walk_does() {
        // Far, a floor's slope, a wall seen from the side, and a wave: all within a step over what a pixel reaches.
        let rows: [&dyn Fn(i32) -> f32; 4] =
            [&|_| 0.3, &|i| 9.0 + 0.01 * i as f32, &|i| 4.0 - (0.05 * i as f32) % 1.0, &|i| 6.0 + 0.4 * (i as f32 * 0.2).sin()];
        for (n, row) in rows.iter().enumerate() {
            let at = |i, _| row(i);
            let shifts = Shifts { at: &at, size: [WIDTH, 9] };
            for dir in [1, -1] {
                for step in 0..400 {
                    let x = 100.0 + 0.37 * step as f32;
                    let reached = || (0..16).map(|k| row((x as i32 + dir * k).clamp(0, WIDTH - 1)));
                    let spread = reached().fold(f32::MIN, f32::max) - reached().fold(f32::MAX, f32::min);
                    if spread > STEP {
                        continue;
                    }
                    let seen = shifts.gather(x, 4.5, dir, REACH);
                    assert!(!seen.hole && seen.parts[0].weight == 1.0);
                    let short = shifts.smooth(x, 4.5, dir);
                    // A texel is 1.7 output pixels. The third row falls by almost a whole step in one, the most there can be here.
                    let most = if n == 2 { 0.25 } else { 0.05 };
                    assert!((short - seen.parts[0].place).abs() < most, "{n} {x} {dir}: {short} {}", seen.parts[0].place);
                }
            }
        }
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
    fn a_sliver_beside_the_near_surface_is_not_the_background() {
        let row = |i: i32| match i {
            150..210 => 30.0,
            210..212 => 12.0,
            _ => 1.0,
        };
        let seen = at(&row, 190.5, 1);
        assert!(seen.hole && seen.parts[1].place > 212.0, "{seen:?}");
    }

    #[test]
    fn a_slanted_surface_has_no_holes_and_no_stairs() {
        let row = |i: i32| 5.0 + 0.2 * (i as f32 - 100.0).clamp(0.0, 150.0);
        let mut last = None;
        for n in 0..400 {
            let x = 100.0 + n as f32 * 0.25;
            let seen = at(&row, x, 1);
            assert!(!seen.hole && seen.parts[0].weight == 1.0, "a hole at {x}");
            let place = seen.parts[0].place;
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
        for (x, dir, want) in [(395.0, 1, 399.5), (5.0, -1, 0.5)] {
            let seen = at(&|_| 20.0, x, dir);
            assert!(seen.hole && seen.parts[0].weight == 1.0, "{seen:?}");
            assert_eq!(seen.parts[0].place, want);
        }
    }

    /// Eye pixels of a row at `y` = 4.3 over a near thing and the hole beside it, with what they show when mirrored.
    fn mirrored(row: &dyn Fn(i32) -> f32, x: f32, dir: i32) -> Vec<(bool, f32, f32)> {
        let at = |i, _| row(i);
        let shifts = Shifts { at: &at, size: [WIDTH, 9] };
        let seen = shifts.gather(x, 4.3, dir, REACH);
        if !seen.hole {
            return vec![(false, shifts.rim(seen.parts[0].place, 4.3, dir), 1.0)];
        }
        let spread = seen.parts.iter().filter(|p| p.weight > 0.0 && p.spread > 0.0);
        spread.map(|p| shifts.mirror(p, 4.3)).map(|(place, trust)| (true, place, trust)).collect()
    }

    #[test]
    fn a_mirrored_hole_runs_on_from_the_background_and_never_shows_the_near_thing_or_its_rim() {
        let row = over(31.3, 1.2, 150, 210);
        for dir in [1, -1] {
            let ahead = dir as f32;
            let edge = if dir > 0 { 210.0 } else { 150.0 };
            // From well past the edge back over it and through the hole.
            let mut last: Option<f32> = None;
            let mut holes = 0;
            for n in 0..140 {
                let x = edge + ahead * (8.0 - 0.25 * n as f32);
                let seen = mirrored(&row, x, dir);
                let &[(hole, place, trust)] = &seen[..] else { continue };
                if (place - edge) * ahead < 0.0 {
                    break; // the near thing itself
                }
                assert!((place - edge) * ahead >= RIM - 0.01, "{x}: {place} is the rim's");
                assert_eq!(trust, 1.0);
                holes += i32::from(hole);
                if let Some(last) = last {
                    assert!((place - last).abs() < 0.3, "{x}: from {last} to {place}");
                }
                last = Some(place);
            }
            assert!(holes > 100, "{holes}");
        }
    }

    #[test]
    fn a_mirror_goes_back_and_forth_over_a_narrow_background_and_leaves_a_sliver_to_the_smear() {
        // Another near thing twelve texels on, then four.
        for (gap, least) in [(16, 0.5), (6, 0.0)] {
            let row = |i: i32| if (150..210).contains(&i) || i >= 210 + gap { 31.3 } else { 1.2 };
            let mut trusted = 0;
            for n in 0..100 {
                for (hole, place, trust) in mirrored(&row, 181.0 + 0.25 * n as f32, 1) {
                    if hole && trust > 0.0 {
                        assert!(place > 210.0 && place < (210 + gap) as f32, "{gap}: {place}");
                        trusted += 1;
                    }
                }
            }
            assert!(if least > 0.0 { trusted > 40 } else { trusted == 0 }, "{gap}: {trusted}");
        }
    }

    #[test]
    fn small_steps_keep_their_rim() {
        let row = over(4.0, 1.0, 150, 210);
        let at = |i, _| row(i);
        let shifts = Shifts { at: &at, size: [WIDTH, 9] };
        assert_eq!((shifts.rim(211.0, 4.3, 1), shifts.rim(148.0, 4.3, -1)), (211.0, 148.0));
    }

    /// What was merged before (`1537b5e`) dropped any match with the shift found at the pixel itself. Beside its edge
    /// that is the object's own, right match.
    #[test]
    fn the_object_beside_its_edge_is_no_self_reference() {
        let row = over(31.0, 0.0, 150, 210);
        close(at(&row, 170.5, 1), 201.5);
    }

    /// A tilted body under a hat with a flat brim, with a noisy outline. Source pixels, 1.7 to a depth texel.
    fn body(x: f32, y: f32) -> bool {
        let noise = 1.5 * (y * 0.9).sin() * (y * 0.37).cos();
        let ellipse = |cx: f32, cy: f32, a: f32, b: f32| {
            let (u, v) = (x - cx, y - cy);
            let (u, v) = (u + 0.1 * v, v - 0.1 * u);
            (u / a).powi(2) + (v / b).powi(2) < 1.0
        };
        ellipse(120.0 + noise, 130.0, 34.0, 80.0) || ellipse(120.0, 40.0, 52.0, 6.0)
    }

    const SCALE: f32 = 1.7;
    const NEAR: f32 = 8.0;
    const FAR: f32 = 1.0;

    fn depth(i: i32, r: i32) -> f32 {
        if body(centre(i) * SCALE, centre(r) * SCALE) { NEAR } else { FAR }
    }

    /// The eye's picture of a function of the source pixel, which is anti-aliased as an upscaled picture is, every
    /// source pixel; and which pixels see a hole well clear of the body.
    fn warped(colour: &dyn Fn(f32, f32) -> f32, dir: i32) -> (Vec<Vec<f32>>, Vec<Vec<bool>>) {
        let shifts = Shifts { at: &depth, size: [150, 130] };
        let pixel = |x: i32, y: i32| {
            let part = |n: i32| (n as f32 + 0.5) / 3.0 - 0.5;
            let samples = (0..9).map(|n| colour(centre(x) + 1.3 * part(n % 3), centre(y) + 1.3 * part(n / 3)));
            samples.sum::<f32>() / 9.0
        };
        let read = |x: f32, y: f32| {
            let (i, r) = ((x - 0.5).floor(), (y - 0.5).floor());
            let (u, v) = (x - 0.5 - i, y - 0.5 - r);
            let (i, r) = (i as i32, r as i32);
            (pixel(i, r) * (1.0 - u) + pixel(i + 1, r) * u) * (1.0 - v)
                + (pixel(i, r + 1) * (1.0 - u) + pixel(i + 1, r + 1) * u) * v
        };
        let (mut picture, mut clear) = (Vec::new(), Vec::new());
        for y in 20..200 {
            let (mut row, mut holes) = (Vec::new(), Vec::new());
            for x in 30..215 {
                let at = [centre(x) / SCALE, centre(y) / SCALE];
                let seen = shifts.gather(at[0], at[1], dir, 20.0);
                let part = |p: &Part| {
                    let taps = shifts.taps(p, at[1]);
                    taps.iter().map(|&[x, y, w]| w * read(x * SCALE, y * SCALE)).sum::<f32>()
                };
                row.push(seen.parts.iter().filter(|p| p.weight > 0.0).map(|p| p.weight * part(p)).sum());
                let lands = centre(x) + dir as f32 * NEAR * SCALE;
                let beside = (-3..=3).any(|v| (-3..=3).any(|u| body(lands + u as f32, centre(y + v))));
                holes.push(!beside);
            }
            picture.push(row);
            clear.push(holes);
        }
        (picture, clear)
    }

    /// Fails with an outline widened along the row only (12 pixels to the right, dots a disparity away from the brim).
    #[test]
    fn a_flat_or_noisy_outline_leaves_nothing_of_the_near_object_on_the_far_side() {
        for dir in [1, -1] {
            let (picture, clear) = warped(&|x, y| f32::from(u8::from(body(x, y))), dir);
            let pixels = picture.iter().flatten().zip(clear.iter().flatten()).filter(|(_, clear)| **clear);
            let left = pixels.filter(|(near, _)| **near > 0.05).count();
            assert_eq!(left, 0, "{dir}: {left} pixels of the background hold the near object's colour");
        }
    }

    /// Fails with one texel smeared over each row's hole: the rows then keep the background's whole contrast (0.45).
    #[test]
    fn rows_of_a_hole_differ_less_than_the_background_beside_it() {
        // Fine rows, one in three bright.
        let rows = |_: f32, y: f32| f32::from(u8::from((y / 1.5).floor() as i32 % 3 == 0));
        let shifts = Shifts { at: &depth, size: [150, 130] };
        for dir in [1, -1] {
            let (picture, _) = warped(&rows, dir);
            let (mut hole, mut beside) = ((0.0, 0), (0.0, 0));
            for y in 21..200usize {
                for x in 30..215usize {
                    let at = |y: usize| {
                        shifts.gather(centre(x as i32) / SCALE, centre(y as i32) / SCALE, dir, 20.0)
                    };
                    let (a, b) = (at(y), at(y - 1));
                    let step = (picture[y - 20][x - 30] - picture[y - 21][x - 30]).abs();
                    let deep = |s: &Seen| s.hole && s.parts[1].spread > 3.0;
                    let far = |s: &Seen| s.parts[0].weight == 1.0 && (s.parts[0].place * SCALE - centre(x as i32)).abs() < 3.0;
                    let into = if deep(&a) && deep(&b) {
                        &mut hole
                    } else if far(&a) && far(&b) {
                        &mut beside
                    } else {
                        continue;
                    };
                    *into = (into.0 + step, into.1 + 1);
                }
            }
            let mean = |(sum, n): (f32, i32)| sum / n as f32;
            assert!(hole.1 > 300, "{hole:?}");
            assert!(mean(hole) < 0.5 * mean(beside), "{dir}: {} beside {}", mean(hole), mean(beside));
        }
    }
}
