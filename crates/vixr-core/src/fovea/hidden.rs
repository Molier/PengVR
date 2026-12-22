//! Hidden-area geometry: which parts of the title's picture no eye ever shows (the 16:9 picture's
//! sides beyond the headset's FOV, the corners outside the lens ellipse), as rectangles of hidden
//! 8-pixel cells a depth clear can cover, and the share they hold.
//!
//! Ported from dariulone/cyberpunk-vr-port `rust/crates/cvr-render/src/hidden_area.rs`
//! (commit d0b863bac1396244467a9dfdf0a5f15b80a8b8e4, MIT licence, Copyright (c) 2026 dariulone,
//! https://github.com/dariulone/cyberpunk-vr-port): `Fov`, `Rect`,
//! `hidden`, `inside_polygon`, `Visible`, `hidden_in`, `build_rects`, `build_rects_in` and
//! `coverage` are copied unchanged except for dropping `#[repr(C)]` (its settings, `cpp_clamp` and C-ABI parts left out). VI-XR's own additions
//! are below the copied part: `union_with_margin` and `plan` (one mono picture warped to two eyes).
// `!(a > b)` is the upstream's form on purpose: a NaN tangent counts as hidden.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

/// The eye's FOV as tangents: left/down negative, right/up positive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fov {
    pub left: f32,
    pub right: f32,
    pub up: f32,
    pub down: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Whether the direction with tangents (x right, y up) is outside the visible area.
pub fn hidden(f: &Fov, radius_percent: f32, x: f32, y: f32) -> bool {
    if !(x >= f.left && x <= f.right && y >= f.down && y <= f.up) {
        return true;
    }
    // Normalised per quadrant: an asymmetric panel gets an ellipse touching each of its own edges at 100%.
    let extent_x = if x < 0.0 { -f.left } else { f.right };
    let extent_y = if y < 0.0 { -f.down } else { f.up };
    if !(extent_x > 0.0) || !(extent_y > 0.0) {
        return true;
    }
    let (nx, ny, r) = (x / extent_x, y / extent_y, radius_percent * 0.01);
    nx * nx + ny * ny > r * r
}

/// Whether (x, y) lies inside the polygon `p` (even-odd rule).
pub fn inside_polygon(p: &[[f32; 2]], x: f32, y: f32) -> bool {
    if p.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = p.len() - 1;
    for i in 0..p.len() {
        let ([xi, yi], [xj, yj]) = (p[i], p[j]);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// What an eye sees: the ellipse of a radius in percent of each half-FOV (`hidden`), or the lens outline the runtime
/// gives (XR_KHR_visibility_mask's line loop: tangents, x right, y up).
#[derive(Clone, Copy, Debug)]
pub enum Visible<'a> {
    Ellipse(f32),
    Outline(&'a [[f32; 2]]),
}
/// Whether the direction with tangents (x right, y up) is hidden; everything outside the FOV's rectangle is.
pub fn hidden_in(f: &Fov, v: Visible, x: f32, y: f32) -> bool {
    match v {
        Visible::Ellipse(radius) => hidden(f, radius, x, y),
        Visible::Outline(p) => {
            !(x >= f.left && x <= f.right && y >= f.down && y <= f.up) || !inside_polygon(p, x, y)
        }
    }
}
/// The part of a `size` picture an outline shows, as rectangles of `cell`-pixel cells (first column, first row,
/// columns, rows), one for every `rows` rows that has any; `margin` pixels more on every side. `fov` is what the picture
/// spans. An outline that is no polygon shows it all.
pub fn shown_bands(outline: &[[f32; 2]], fov: &Fov, size: [u32; 2], cell: u32, rows: u32, margin: f32) -> Vec<[u32; 4]> {
    let cells = size.map(|n| n.div_ceil(cell));
    let (wide, high) = (fov.right - fov.left, fov.up - fov.down);
    if outline.len() < 3 || !(wide > 0.0) || !(high > 0.0) || outline.iter().flatten().any(|t| !t.is_finite()) {
        return vec![[0, 0, cells[0], cells[1]]];
    }
    let points: Vec<[f32; 2]> = outline
        .iter()
        .map(|&[x, y]| [(x - fov.left) / wide * size[0] as f32, (fov.up - y) / high * size[1] as f32])
        .collect();
    let mut bands = Vec::new();
    for first in (0..cells[1]).step_by(rows.max(1) as usize) {
        let count = rows.max(1).min(cells[1] - first);
        let (top, bottom) = ((first * cell) as f32 - margin, ((first + count) * cell) as f32 + margin);
        // Where each edge runs within the band: its ends, moved along it onto the band's.
        let (mut low, mut high) = (f32::MAX, f32::MIN);
        for (n, &a) in points.iter().enumerate() {
            let b = points[(n + 1) % points.len()];
            if a[1].max(b[1]) < top || a[1].min(b[1]) > bottom {
                continue;
            }
            for (from, to) in [(a, b), (b, a)] {
                let y = from[1].clamp(top, bottom);
                let along = if to[1] == from[1] { 0.0 } else { (y - from[1]) / (to[1] - from[1]) };
                let x = from[0] + (to[0] - from[0]) * along;
                (low, high) = (low.min(x), high.max(x));
            }
        }
        if low > high {
            continue;
        }
        let from = ((low - margin).max(0.0) as u32 / cell).min(cells[0] - 1);
        let to = ((high + margin).max(0.0) as u32).div_ceil(cell).clamp(from + 1, cells[0]);
        bands.push([from, first, to - from, count]);
    }
    bands
}

/// The rectangles of `cell`-pixel cells hidden in full whose neighbours within `margin` cells are hidden too, for a
/// width x height target rendering the window `rendered`; rows with identical runs merged.
pub fn build_rects(
    f: &Fov,
    radius_percent: f32,
    w: u32,
    h: u32,
    rendered: &Fov,
    cell: u32,
    margin: u32,
) -> Vec<Rect> {
    build_rects_in(
        f,
        Visible::Ellipse(radius_percent),
        w,
        h,
        rendered,
        cell,
        margin,
    )
}
/// build_rects for any visible area.
pub fn build_rects_in(
    f: &Fov,
    visible: Visible,
    w: u32,
    h: u32,
    rendered: &Fov,
    cell: u32,
    margin: u32,
) -> Vec<Rect> {
    let span_x = rendered.right - rendered.left;
    let span_y = rendered.up - rendered.down;
    if w == 0
        || h == 0
        || w > 16384
        || h > 16384
        || !(span_x > 0.0)
        || !(span_y > 0.0)
        || cell == 0
        || cell > 64
        || margin > 8
    {
        return Vec::new();
    }
    let columns = w.div_ceil(cell);
    let rows = h.div_ceil(cell);
    let (wf, hf) = (w as f32, h as f32);
    // Pixel position -> tangent of the rendered window (y up).
    let hid = |px: f32, py: f32| {
        hidden_in(
            f,
            visible,
            rendered.left + px / wf * span_x,
            rendered.up - py / hf * span_y,
        )
    };
    let mut full = vec![false; (columns * rows) as usize];
    for r in 0..rows {
        for c in 0..columns {
            let x0 = (c * cell) as f32;
            let y0 = (r * cell) as f32;
            let x1 = w.min((c + 1) * cell) as f32;
            let y1 = h.min((r + 1) * cell) as f32;
            let (xm, ym) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
            full[(r * columns + c) as usize] = hid(x0, y0)
                && hid(x1, y0)
                && hid(x0, y1)
                && hid(x1, y1)
                && hid(xm, y0)
                && hid(xm, y1)
                && hid(x0, ym)
                && hid(x1, ym)
                && hid(xm, ym);
        }
    }
    // A band of shaded cells around the visible area: filters reading neighbours never reach a masked pixel from a
    // visible one. Off-target counts as hidden.
    let m = margin as i32;
    let mut masked = vec![false; full.len()];
    for r in 0..rows as i32 {
        for c in 0..columns as i32 {
            let mut keep = full[(r as u32 * columns + c as u32) as usize];
            let mut dy = -m;
            while keep && dy <= m {
                let mut dx = -m;
                while keep && dx <= m {
                    let (rr, cc) = (r + dy, c + dx);
                    if !(rr < 0 || cc < 0 || rr >= rows as i32 || cc >= columns as i32) {
                        keep = full[(rr as u32 * columns + cc as u32) as usize];
                    }
                    dx += 1;
                }
                dy += 1;
            }
            masked[(r as u32 * columns + c as u32) as usize] = keep;
        }
    }
    let mut out: Vec<Rect> = Vec::new();
    // A row's runs of masked cells, [first, end).
    let mut previous: Vec<(u32, u32)> = Vec::new();
    let mut current: Vec<(u32, u32)> = Vec::new();
    let (mut previous_index, mut current_index): (Vec<usize>, Vec<usize>) =
        (Vec::new(), Vec::new());
    for r in 0..rows {
        current.clear();
        current_index.clear();
        let mut c = 0;
        while c < columns {
            if !masked[(r * columns + c) as usize] {
                c += 1;
                continue;
            }
            let mut end = c;
            while end < columns && masked[(r * columns + end) as usize] {
                end += 1;
            }
            current.push((c, end));
            c = end;
        }
        for run in &current {
            if let Some(i) = previous.iter().position(|p| p == run) {
                let index = previous_index[i];
                out[index].bottom = h.min((r + 1) * cell) as i32;
                current_index.push(index);
            } else {
                out.push(Rect {
                    left: (run.0 * cell) as i32,
                    top: (r * cell) as i32,
                    right: w.min(run.1 * cell) as i32,
                    bottom: h.min((r + 1) * cell) as i32,
                });
                current_index.push(out.len() - 1);
            }
        }
        core::mem::swap(&mut previous, &mut current);
        core::mem::swap(&mut previous_index, &mut current_index);
    }
    out
}

/// The share of a width x height target the rectangles cover.
pub fn coverage(rects: &[Rect], w: u32, h: u32) -> f64 {
    if w == 0 || h == 0 {
        return 0.0;
    }
    // Summed from +0.0 as the C++ loop did (Iterator::sum starts at -0.0: an empty set would read -0.0).
    let area = rects.iter().fold(0.0f64, |a, r| {
        a + (r.right - r.left) as f64 * (r.bottom - r.top) as f64
    });
    area / (w as f64 * h as f64)
}

// ---- VI-XR additions (not from the upstream).

/// The union of both eyes' FOVs (tangents), each edge widened by `margin_deg` degrees: one mono
/// picture is warped to both eyes (depth stereo) and re-projected for head motion between the title
/// frame and the displayed ones (frame generation), so a cell is hidden only if no eye can reach it
/// within that margin.
pub fn union_with_margin(eyes: &[Fov], margin_deg: f32) -> Option<Fov> {
    let first = eyes.first()?;
    let mut u = *first;
    for e in &eyes[1..] {
        u.left = u.left.min(e.left);
        u.right = u.right.max(e.right);
        u.up = u.up.max(e.up);
        u.down = u.down.min(e.down);
    }
    let m = margin_deg.max(0.0).to_radians();
    // Widen in angle, not in tangent; clamp short of 90 degrees.
    let widen = |t: f32| {
        let a = t.atan();
        let a = if a >= 0.0 { a + m } else { a - m };
        a.clamp(-1.55, 1.55).tan()
    };
    Some(Fov {
        left: widen(u.left),
        right: widen(u.right),
        up: widen(u.up),
        down: widen(u.down),
    })
}

/// The title camera's window as tangents for a symmetric vertical FOV and an aspect (width / height).
pub fn symmetric_window(vfov_deg: f32, aspect: f32) -> Fov {
    let ty = (vfov_deg.to_radians() * 0.5).tan();
    let tx = ty * aspect;
    Fov {
        left: -tx,
        right: tx,
        up: ty,
        down: -ty,
    }
}

/// A hidden-area plan for one render target: the rectangles and the share of the target they hold.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub rects: Vec<Rect>,
    pub share: f64,
}

/// Plans the hidden area of a `w` x `h` target that renders `rendered`, seen through `eyes` (each
/// eye's FOV as tangents in the picture's frame), the visible ellipse at `radius_percent` of each
/// half-FOV, `margin_deg` of re-projection margin, 8-pixel cells and one cell of shaded band.
pub fn plan(
    eyes: &[Fov],
    rendered: &Fov,
    radius_percent: f32,
    margin_deg: f32,
    w: u32,
    h: u32,
) -> Plan {
    let Some(u) = union_with_margin(eyes, margin_deg) else {
        return Plan {
            rects: Vec::new(),
            share: 0.0,
        };
    };
    let rects = build_rects(&u, radius_percent, w, h, rendered, 8, 1);
    let share = coverage(&rects, w, h);
    Plan { rects, share }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_eye() -> Fov {
        // 109.4 x 109.4 degrees, symmetric (the Frame's per-eye FOV as logged).
        let t = (109.4f32.to_radians() * 0.5).tan();
        Fov {
            left: -t,
            right: t,
            up: t,
            down: -t,
        }
    }

    #[test]
    fn the_bands_hold_everything_inside_the_outline_and_little_else() {
        let fov = Fov { left: -1.6755, right: 1.2054, up: 1.1723, down: -1.7265 };
        let outline: Vec<[f32; 2]> = (0..64)
            .map(|n| (n as f32 / 64.0 * std::f32::consts::TAU).sin_cos())
            .map(|(y, x)| [if x < 0.0 { -x * fov.left } else { x * fov.right }, if y < 0.0 { -y * fov.down } else { y * fov.up }])
            .collect();
        let size = [3036u32, 3036];
        let bands = shown_bands(&outline, &fov, size, 8, 8, 0.0);
        let held = |x: u32, y: u32| {
            bands.iter().any(|b| (b[0]..b[0] + b[2]).contains(&(x / 8)) && (b[1]..b[1] + b[3]).contains(&(y / 8)))
        };
        for y in (0..size[1]).step_by(37) {
            for x in (0..size[0]).step_by(37) {
                let tan = [
                    fov.left + (x as f32 + 0.5) / 3036.0 * (fov.right - fov.left),
                    fov.up - (y as f32 + 0.5) / 3036.0 * (fov.up - fov.down),
                ];
                assert!(held(x, y) || !inside_polygon(&outline, tan[0], tan[1]), "{x} {y}");
            }
        }
        let share = |bands: &[[u32; 4]]| bands.iter().map(|b| b[2] * b[3]).sum::<u32>() as f32 / (380.0 * 380.0);
        assert!((0.78..0.82).contains(&share(&bands)), "{}", share(&bands));
        assert!(share(&shown_bands(&outline, &fov, size, 8, 8, 64.0)) < 0.88);
        assert_eq!(shown_bands(&[], &fov, size, 8, 8, 0.0), [[0, 0, 380, 380]]);
    }

    #[test]
    fn sixteen_nine_picture_hides_its_sides() {
        // The title's 16:9 picture at the headset's vertical FOV: ~137 degrees wide, ~109 shown.
        let rendered = symmetric_window(109.4, 16.0 / 9.0);
        let e = frame_eye();
        let p = plan(&[e, e], &rendered, 145.0, 0.0, 2560, 1440);
        // Width shown = tan(54.7)/tan(68.3) = 0.563 of the picture: ~43 % hidden (less the cell band).
        assert!(p.share > 0.38 && p.share < 0.45, "share {}", p.share);
        let p5 = plan(&[e, e], &rendered, 145.0, 5.0, 2560, 1440);
        assert!(p5.share < p.share && p5.share > 0.25, "share {}", p5.share);
        let p_ell = plan(&[e, e], &rendered, 100.0, 5.0, 2560, 1440);
        assert!(p_ell.share > p5.share);
    }

    #[test]
    fn nothing_hidden_when_eyes_cover_the_window() {
        let rendered = symmetric_window(60.0, 1.0);
        let e = frame_eye();
        let p = plan(&[e, e], &rendered, 145.0, 0.0, 1024, 1024);
        assert!(p.rects.is_empty());
        assert_eq!(p.share, 0.0);
    }

    #[test]
    fn rects_are_inside_the_target() {
        let rendered = symmetric_window(109.4, 16.0 / 9.0);
        let e = frame_eye();
        let p = plan(&[e, e], &rendered, 100.0, 3.0, 2560, 1440);
        assert!(!p.rects.is_empty());
        for r in &p.rects {
            assert!(r.left >= 0 && r.top >= 0 && r.right <= 2560 && r.bottom <= 1440);
            assert!(r.left < r.right && r.top < r.bottom);
        }
    }

    #[test]
    fn margin_widens_in_angle() {
        let e = Fov {
            left: -1.0,
            right: 1.0,
            up: 1.0,
            down: -1.0,
        };
        let u = union_with_margin(&[e], 5.0).unwrap();
        assert!((u.right - 50f32.to_radians().tan()).abs() < 1e-4);
        assert!((u.left + 50f32.to_radians().tan()).abs() < 1e-4);
    }
}

#[cfg(test)]
mod table {
    use super::*;

    /// `cargo test -p vixr-core hidden_share_table -- --ignored --nocapture`: prints the share table.
    #[test]
    #[ignore]
    fn hidden_share_table() {
        let t = (109.4f32.to_radians() * 0.5).tan();
        let e = Fov {
            left: -t,
            right: t,
            up: t,
            down: -t,
        };
        let rendered = symmetric_window(109.4, 16.0 / 9.0);
        for radius in [100.0, 110.0, 120.0, 145.0] {
            for margin in [0.0, 3.0, 5.0, 8.0, 10.0, 15.0] {
                let p = plan(&[e, e], &rendered, radius, margin, 2560, 1440);
                println!(
                    "radius {radius:5.1} margin {margin:4.1}  hidden {:5.1} %  rects {}",
                    p.share * 100.0,
                    p.rects.len()
                );
            }
        }
    }
}
