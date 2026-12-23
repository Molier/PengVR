//! How each kind of gun sits in the hand once it is aimed, kept from one run to the next: the title carries a gun 2 to 4 cm
//! elsewhere in the hand than it aims it, and the drawn one would jump there at its first aim every time.
//!
//! A kind is told by the bones it hangs on, the hand's and its own. Two guns that share both get each other's hold until
//! they are aimed, which is no worse than none.

use std::path::PathBuf;
use std::sync::Mutex;

use vixr_core::motion::arm_rig::Binding;

type Kind = (i16, i16);
type Row = (usize, Kind, [f32; 7]);

static KEPT: Mutex<Option<Vec<Row>>> = Mutex::new(None);
/// A hold this near the kept one is the same, metres and quaternion parts.
const SAME: f32 = 0.002;
const MOST: usize = 64;

fn file() -> PathBuf {
    pengvin_core::paths::state_home().join("vr-grips.txt")
}

fn read(text: &str) -> Vec<Row> {
    let row = |line: &str| {
        let mut parts = line.split_whitespace();
        let (side, hand, own) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
        let numbers: Vec<f32> = parts.map_while(|part| part.parse().ok()).collect();
        Some((side, (hand, own), numbers.try_into().ok()?))
    };
    text.lines().filter_map(row).take(MOST).collect()
}

fn text(rows: &[Row]) -> String {
    let line = |(side, (hand, own), row): &Row| {
        let numbers: Vec<String> = row.iter().map(|v| format!("{v:.5}")).collect();
        format!("{side} {hand} {own} {}\n", numbers.join(" "))
    };
    rows.iter().map(line).collect()
}

fn kept<R>(with: impl FnOnce(&mut Vec<Row>) -> R) -> R {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    with(kept.get_or_insert_with(|| if cfg!(test) { Vec::new() } else { read(&std::fs::read_to_string(file()).unwrap_or_default()) }))
}

/// How the title aims the kinds of gun measured so far (no turn: their grips are the hand's own), so that a gun never
/// aimed before is not first seen 4 cm over the palm. Each the mean of several runs, within 6 mm of all of them.
const MEASURED: [(Kind, [f32; 3]); 5] = [
    ((382, 19), [-0.0074, -0.0167, -0.0139]),
    ((382, 21), [0.0366, -0.0194, -0.0137]),
    ((382, 42), [0.0402, 0.0009, -0.0150]),
    ((382, 46), [0.2625, 0.0173, -0.0003]),
    ((382, 57), [0.1053, 0.0061, -0.0155]),
];

fn measured(side: usize, kind: Kind) -> Option<[f32; 7]> {
    let (_, [x, y, z]) = MEASURED.iter().find(|(is, _)| side == 1 && *is == kind)?;
    Some([0.0, 0.0, 0.0, 1.0, *x, *y, *z])
}

/// The hold of a kind of gun in a hand (0 the left) from before.
pub fn known(side: usize, kind: Kind) -> Option<Binding> {
    let row = kept(|rows| rows.iter().find(|(s, k, _)| (*s, *k) == (side, kind)).map(|(.., row)| *row));
    let before = row.is_some();
    let row = row.or_else(|| measured(side, kind))?;
    tracing::info!(side, ?kind, before, "vr.arms: a gun's hold is known");
    Binding::known(usize::try_from(kind.0).ok()?, row)
}

/// Keeps a hold, when it is new.
pub fn keep(side: usize, kind: Kind, row: [f32; 7]) {
    let all = kept(|rows| {
        let at = rows.iter().position(|(s, k, _)| (*s, *k) == (side, kind));
        if at.is_some_and(|i| rows[i].2.iter().zip(&row).all(|(a, b)| (a - b).abs() < SAME)) {
            return None;
        }
        if let Some(i) = at {
            rows.remove(i);
        }
        rows.insert(0, (side, kind, row));
        rows.truncate(MOST);
        Some(text(rows))
    });
    let Some(all) = all.filter(|_| !cfg!(test)) else { return };
    tracing::info!(side, ?kind, "vr.arms: a gun's hold is kept");
    // Not on the thread the title draws from.
    std::thread::spawn(move || {
        let (file, new) = (file(), file().with_extension("new"));
        let wrote = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&new, all)).and_then(|()| std::fs::rename(&new, &file));
        if let Err(why) = wrote {
            tracing::warn!(%why, "vr.arms: a gun's hold is not kept");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_are_read_as_they_were_written_and_a_broken_line_is_left_out() {
        let rows = vec![(1, (12, 7), [0.0, 0.0, 0.0, 1.0, 0.01, -0.02, 0.03]), (0, (3, -1), [0.5, 0.5, 0.5, 0.5, 0.0, 0.0, 0.0])];
        assert_eq!(read(&(text(&rows) + "1 2\n1 2 3 x\n")), rows);
    }

    #[test]
    fn a_gun_never_aimed_starts_in_the_palm_and_what_was_kept_wins() {
        assert_eq!(known(1, (382, 21)).unwrap().kept(), ([0.0366, -0.0194, -0.0137], true));
        assert!(known(0, (382, 21)).is_none() && known(1, (382, 2)).is_none());
        keep(1, (382, 57), [0.0, 0.0, 0.0, 1.0, 0.11, 0.0, 0.0]);
        assert_eq!(known(1, (382, 57)).unwrap().kept().0, [0.11, 0.0, 0.0]);
    }

    #[test]
    fn a_hold_kept_is_known_for_its_own_hand_and_kind_only() {
        let row = [0.0, 0.0, 0.0, 1.0, 0.01, 0.0, 0.0];
        keep(1, (900, 1), row);
        assert!(known(1, (900, 1)).is_some_and(|b| b.kept() == ([0.01, 0.0, 0.0], true)));
        assert!(known(0, (900, 1)).is_none() && known(1, (900, 2)).is_none());
    }
}
