//! From one frame's camera to the frame before's: what `pengvin-gpu/src/external/plate.comp` needs to find again, in
//! the last frame's memory of the background, what a near thing hides now.
//!
//! That a hole is best filled from the program's own earlier frame, reprojected and checked by depth, is from
//! egaliTechnology/larp-vr (`crates/larp-gpu/src/vr/hybrid.hlsl`, GPL-3.0). The code here is ours.

/// A frame's camera in the title's world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Right, forward, up: unit vectors.
    pub rows: [[f32; 3]; 3],
    /// Metres.
    pub position: [f32; 3],
}

/// Takes a point of the camera `now` (right, up, forward; metres) to the camera `before`: three rows of turn and, in
/// the fourth lane, move. `None` for cameras that are none.
pub fn step(now: &View, before: &View) -> Option<[[f32; 4]; 3]> {
    let axes = |v: &View| [v.rows[0], v.rows[2], v.rows[1]].map(|row| row.map(f64::from));
    let dot = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let (now_axes, before_axes) = (axes(now), axes(before));
    // The world's coordinates are thousands of metres: the difference first.
    let moved = std::array::from_fn(|i| f64::from(now.position[i]) - f64::from(before.position[i]));
    let rows = before_axes.map(|axis| {
        [dot(axis, now_axes[0]), dot(axis, now_axes[1]), dot(axis, now_axes[2]), dot(axis, moved)].map(|v| v as f32)
    });
    let unit = |axes: &[[f64; 3]; 3]| axes.iter().all(|a| (dot(*a, *a) - 1.0).abs() < 0.01);
    (unit(&now_axes) && unit(&before_axes) && rows.as_flattened().iter().all(|v| v.is_finite())).then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EAST: View = View { rows: [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], position: [3000.0, -200.0, 30.0] };

    fn go(m: &[[f32; 4]; 3], p: [f32; 3]) -> [f32; 3] {
        m.map(|r| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3])
    }

    #[test]
    fn a_point_is_found_where_the_camera_before_saw_it() {
        // Two metres on and turned a quarter left, to the north.
        let north = View { rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], position: [3002.0, -200.0, 30.5] };
        let m = step(&north, &EAST).unwrap();
        // Five metres ahead in the north is five to the left of the way east, two ahead and half a metre up.
        let seen = go(&m, [0.0, 0.0, 5.0]);
        assert!(seen.iter().zip([-5.0, 0.5, 2.0]).all(|(a, b)| (a - b).abs() < 1e-4), "{seen:?}");
        let still = step(&EAST, &EAST).unwrap();
        assert_eq!(go(&still, [1.0, 2.0, 3.0]), [1.0, 2.0, 3.0]);
        assert_eq!(step(&EAST, &View { rows: [[0.0; 3]; 3], ..EAST }), None);
    }
}
