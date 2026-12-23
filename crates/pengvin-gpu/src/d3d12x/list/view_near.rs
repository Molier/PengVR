//! `dev.draw_probe`, file `near`: finds the draws of the player's gun and body while recording them. A test.
//!
//! A draw is near when a buffer it is given holds, in its first bytes, a matrix whose three directions are those the
//! title gave the held thing or the player's body in one of the last few calls (`apps/pengvin/src/vr_arms.rs`).
//! `hide`: those draws are left out, so the picture shows what the rule takes. `again`: they are drawn a second time in
//! place, for what the other eye's own near layer would cost. A second word, `gun` or `body`, follows that one only.
//! Empty or gone: off.

use std::sync::RwLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

use super::{CommandList, RootLocation, crumbs, param_set, pipeline, root_word};
use crate::d3d12x::descriptors::{Held, held};

const OFF: u8 = 0;
const HIDE: u8 = 1;
const AGAIN: u8 = 2;
const SCANNED: usize = 512;
const KEPT: usize = 8;

type Rows = [[f32; 3]; 3];

static MODE: AtomicU8 = AtomicU8::new(OFF);
static ONLY: RwLock<String> = RwLock::new(String::new());
static THINGS: RwLock<Vec<Rows>> = RwLock::new(Vec::new());
static NEAR: AtomicU64 = AtomicU64::new(0);
static SEEN: AtomicU64 = AtomicU64::new(0);

fn parse(text: &str) -> (u8, &str) {
    let mut words = text.split_whitespace();
    let mode = match words.next() {
        Some("hide") => HIDE,
        Some("again") => AGAIN,
        _ => OFF,
    };
    (mode, words.next().unwrap_or(""))
}

/// The file as it reads now; a change is logged with what the last mode found.
pub(crate) fn read(path: &std::path::Path) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let (mode, only) = parse(&text);
    let mut held = ONLY.write().unwrap_or_else(|e| e.into_inner());
    if MODE.load(Relaxed) != mode || *held != only {
        tracing::info!(mode, only, near_before = NEAR.swap(0, Relaxed), draws_before = SEEN.swap(0, Relaxed), "dev.draw_probe: near draws");
        THINGS.write().unwrap_or_else(|e| e.into_inner()).clear();
        only.clone_into(&mut held);
        MODE.store(mode, Relaxed);
    }
}

#[inline]
pub(super) fn active() -> bool {
    MODE.load(Relaxed) != OFF
}

pub(super) fn wants(name: &str) -> bool {
    active() && {
        let only = ONLY.read().unwrap_or_else(|e| e.into_inner());
        if only.is_empty() { matches!(name, "gun" | "body") } else { *only == name }
    }
}

/// The three unit directions of the 3x4 or 4x4 matrix whose rows start here, `None` when one has no length.
fn rows(bytes: &[u8]) -> Option<Rows> {
    let mut out = [[0.0f32; 3]; 3];
    for (k, row) in out.iter_mut().enumerate() {
        for (i, v) in row.iter_mut().enumerate() {
            *v = f32::from_le_bytes(bytes.get(16 * k + 4 * i..16 * k + 4 * i + 4)?.try_into().ok()?);
        }
        let size = row.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !(1e-3..1e3).contains(&size) {
            return None;
        }
        row.iter_mut().for_each(|v| *v /= size);
    }
    Some(out)
}

pub(super) fn follow(bytes: &[u8]) {
    let Some(thing) = rows(bytes) else { return };
    let mut things = THINGS.write().unwrap_or_else(|e| e.into_inner());
    if !things.contains(&thing) {
        if things.len() == KEPT {
            things.remove(0);
        }
        things.push(thing);
    }
}

fn holds(bytes: &[u8], things: &[Rows]) -> bool {
    let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
    bytes.len() >= 48 && (0..=bytes.len() - 48).step_by(16).filter_map(|at| rows(&bytes[at..])).any(|m| {
        things.iter().any(|t| {
            let same = (0..3).all(|r| (0..3).all(|c| close(m[r][c], t[r][c])));
            same || (0..3).all(|r| (0..3).all(|c| close(m[r][c], t[c][r])))
        })
    })
}

impl CommandList {
    /// How often to draw this call: 1 as the title asked, 0 or 2 when it is near.
    #[cold]
    pub(super) fn near_times(&self, pso: &pipeline::PipelineState) -> usize {
        let Some(layout) = &self.graphics_layout else { return 1 };
        let things = THINGS.read().unwrap_or_else(|e| e.into_inner()).clone();
        SEEN.fetch_add(1, Relaxed);
        let holds_one = |at: u64, len: usize| {
            let mut raw = [0; SCANNED];
            let len = len.min(SCANNED) & !15;
            len >= 48 && crumbs::peek(at, &mut raw[..len]) && holds(&raw[..len], &things)
        };
        let near = !things.is_empty() && layout.params.iter().enumerate().filter(|&(param, _)| param_set(self.graphics.given, param)).any(|(_, slot)| {
            let at = root_word(slot.location, true);
            let words = self.graphics_user.get(at..(at + slot.dwords.max(1) as usize).min(self.graphics_user.len())).unwrap_or_default();
            match (slot.kind, words) {
                (0, &[table, ..]) if table != 0 => {
                    let RootLocation::UserSgpr(sgpr) = slot.location else { return false };
                    let Some(known) = pso.table_offsets(sgpr as u8) else { return false };
                    known.words.iter().any(|&offset| {
                        let mut row = [0; 32];
                        if !crumbs::peek(u64::from(table) + u64::from(offset), &mut row) {
                            return false;
                        }
                        let w: [u32; 8] = std::array::from_fn(|k| u32::from_le_bytes(row[4 * k..4 * k + 4].try_into().unwrap()));
                        let base = u64::from(w[0]) | u64::from(w[1] & 0xffff) << 32;
                        let stride = u64::from(w[1] >> 16 & 0x3fff);
                        w != [0; 8] && matches!(held(&w), Held::Buffer) && holds_one(base, (u64::from(w[2]) * stride.max(1)).min(SCANNED as u64) as usize)
                    })
                }
                (2..=4, &[lo, hi, ..]) => holds_one(u64::from(hi) << 32 | u64::from(lo), SCANNED),
                _ => false,
            }
        });
        if !near {
            return 1;
        }
        NEAR.fetch_add(1, Relaxed);
        if MODE.load(Relaxed) == HIDE { 0 } else { 2 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(m: [[f32; 4]; 4]) -> Vec<u8> {
        m.iter().flatten().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn a_matrix_is_known_by_its_directions_in_rows_or_columns_at_any_size() {
        let (s, c) = 0.7f32.sin_cos();
        let thing = bytes([[c, s, 0.0, 0.0], [-s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [5.0, 6.0, 7.0, 1.0]]);
        let things = [rows(&thing).unwrap()];
        let twice = bytes([[2.0 * c, 2.0 * s, 0.0, 1.0], [-2.0 * s, 2.0 * c, 0.0, 2.0], [0.0, 0.0, 2.0, 3.0], [0.0; 4]]);
        let turned = bytes([[c, -s, 0.0, 1.0], [s, c, 0.0, 2.0], [0.0, 0.0, 1.0, 3.0], [0.0; 4]]);
        let other = bytes([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0; 4]]);
        assert!(holds(&[vec![0; 32], twice].concat(), &things) && holds(&turned, &things));
        assert!(!holds(&other, &things) && !holds(&[0; 40], &things));
    }

    #[test]
    fn the_file_names_a_mode_and_what_to_follow() {
        assert_eq!((parse("hide"), parse("again gun\n"), parse("")), ((HIDE, ""), (AGAIN, "gun"), (OFF, "")));
    }
}
