//! `dev.draw_probe`, file `twice`: draws of the drawn size go out twice, as a wide and a narrow view side by side. A test.
//!
//! A narrower view from the same place in the same direction is a crop of a larger picture, so for a draw it is only another
//! viewport and scissor: the shaders keep the title's matrices. The left `split` of the target gets the whole view
//! squeezed into it, the right rest the view's middle, `zoom` times as large as the title drew it.
//! Compute passes are left as they are, so what is lit from these targets is wrong: this measures what the draws cost.
//!
//! The file: `split zoom phase phase ...` (`0.33 1.6 65 66 67`); without phases every phase; empty or gone: off.
//! `geometry` among the phases: only draws with a depth target and no colour target or three and more (depth prepass, G-buffer).
//! `wide` instead of the zoom draws the left part only, for what the second set of draws adds.

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use super::{CommandList, DYN_SCISSOR, DYN_VIEWPORT, DrawCall, VkCommandBuffer, VkRect2D, VkViewport, backend};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plan {
    split: f32,
    zoom: Option<f32>,
    phases: Vec<u32>,
    geometry: bool,
}

static ON: AtomicBool = AtomicBool::new(false);
static PLAN: RwLock<Option<Plan>> = RwLock::new(None);
static DOUBLED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn parse(text: &str) -> Option<Plan> {
    let mut words = text.split_whitespace();
    let split = words.next()?.parse().ok().filter(|s| (0.05..=0.95).contains(s))?;
    let zoom = match words.next()? {
        "wide" => None,
        z => Some(z.parse().ok().filter(|z| (0.25..=8.0).contains(z))?),
    };
    let words: Vec<&str> = words.collect();
    Some(Plan { split, zoom, geometry: words.contains(&"geometry"), phases: words.iter().filter_map(|w| w.parse().ok()).collect() })
}

/// The file as it reads now; a change is logged with what the last plan doubled.
pub(crate) fn read(path: &std::path::Path) {
    let plan = std::fs::read_to_string(path).ok().and_then(|text| parse(&text));
    let mut held = PLAN.write().unwrap_or_else(|e| e.into_inner());
    if *held != plan {
        tracing::info!(?plan, doubled_before = DOUBLED.swap(0, Relaxed), "dev.draw_probe: draws twice");
        ON.store(plan.is_some(), Relaxed);
        *held = plan;
    }
}

/// The viewports and scissors of the two views in a target `[width, height]`, for a draw that had `v` and `s`.
fn views(plan: &Plan, [width, height]: [f32; 2], v: VkViewport, s: VkRect2D) -> ([(VkViewport, VkRect2D); 2], usize) {
    let left = (width * plan.split).round();
    let place = |scale: [f32; 2], origin: [f32; 2], room: [f32; 4]| {
        let x = |x: f32| x * scale[0] + origin[0];
        let y = |y: f32| y * scale[1] + origin[1];
        let port = VkViewport { x: x(v.x), y: y(v.y), width: v.width * scale[0], height: v.height * scale[1], ..v };
        let (x0, y0) = (x(s.offset.x as f32).clamp(room[0], room[2]), y(s.offset.y as f32).clamp(room[1], room[3]));
        let (x1, y1) = (
            x((s.offset.x as f32 + s.extent.width as f32).min(width)).clamp(room[0], room[2]),
            y((s.offset.y as f32 + s.extent.height as f32).min(height)).clamp(room[1], room[3]),
        );
        let mut rect = s;
        (rect.offset.x, rect.offset.y) = (x0.floor() as i32, y0.floor() as i32);
        (rect.extent.width, rect.extent.height) = ((x1.floor() - x0.floor()) as u32, (y1.floor() - y0.floor()) as u32);
        (port, rect)
    };
    let wide = place([plan.split; 2], [0.0; 2], [0.0, 0.0, left, height]);
    let zoom = plan.zoom.unwrap_or(1.0);
    let middle = [left + (width - left) / 2.0 - zoom * width / 2.0, height / 2.0 * (1.0 - zoom)];
    let narrow = place([zoom; 2], middle, [left, 0.0, width, height]);
    ([wide, narrow], if plan.zoom.is_some() { 2 } else { 1 })
}

impl CommandList {
    /// Records the call for both views; `false` when it is not one of the plan's and nothing was recorded.
    pub(super) fn emit_twice(&mut self, vk: &backend::VkBackend, cmd: VkCommandBuffer, mesh: bool, call: DrawCall, programs: Option<[u32; 4]>) -> bool {
        if !ON.load(Relaxed) || self.viewport_count != 1 || self.scissor_count != 1 || !self.rendering {
            return false;
        }
        let Some(target) = self.dsv.or(self.rtvs[0]) else { return false };
        let size = [target.width as f32, target.height as f32];
        let (v, s) = (self.viewports[0], self.scissors[0]);
        // The main view only: shadow maps and small targets are square, tall or not filled by one viewport.
        if target.width < 1200 || target.width <= target.height || v.width != size[0] || v.height.abs() != size[1] {
            return false;
        }
        let made = {
            let plan = PLAN.read().unwrap_or_else(|e| e.into_inner());
            let Some(plan) = plan.as_ref() else { return false };
            let phase = pengvin_core::gpu::phase::current().unwrap_or(0);
            if !plan.phases.is_empty() && !plan.phases.contains(&phase) {
                return false;
            }
            let colors = self.rtvs[..self.rtv_count].iter().flatten().count();
            if plan.geometry && (self.dsv.is_none() || matches!(colors, 1 | 2)) {
                return false;
            }
            views(plan, size, v, s)
        };
        for &(port, rect) in &made.0[..made.1] {
            if rect.extent.width == 0 || rect.extent.height == 0 {
                continue;
            }
            (self.viewports[0], self.scissors[0]) = (port, rect);
            self.dynamic_dirty |= DYN_VIEWPORT | DYN_SCISSOR;
            self.sync_dynamic_state(vk, mesh);
            self.emit_call(vk, cmd, call, programs, None);
        }
        (self.viewports[0], self.scissors[0]) = (v, s);
        self.dynamic_dirty |= DYN_VIEWPORT | DYN_SCISSOR;
        DOUBLED.fetch_add(1, Relaxed);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_reads_its_split_zoom_and_phases() {
        assert_eq!(parse("0.33 1.6 65 66"), Some(Plan { split: 0.33, zoom: Some(1.6), phases: vec![65, 66], geometry: false }));
        assert_eq!(parse("0.5 wide"), Some(Plan { split: 0.5, zoom: None, phases: vec![], geometry: false }));
        assert!(parse("0.5 2 geometry").unwrap().geometry);
        assert_eq!(parse(""), None);
        assert_eq!(parse("2 1"), None);
    }

    #[test]
    fn the_narrow_view_keeps_the_middle_and_both_stay_in_their_part() {
        let v = VkViewport { x: 0.0, y: 0.0, width: 2000.0, height: 1000.0, minDepth: 0.0, maxDepth: 1.0 };
        let mut s = super::super::whole_rect(2000, 1000);
        let ([wide, narrow], n) = views(&parse("0.4 1.5").unwrap(), [2000.0, 1000.0], v, s);
        assert_eq!(n, 2);
        assert_eq!((wide.0.x, wide.0.width, wide.1.extent.width, wide.1.extent.height), (0.0, 800.0, 800, 400));
        // The view's middle, 0 in clip space, lands in the middle of the right part.
        assert_eq!((narrow.0.x + narrow.0.width / 2.0, narrow.0.y + narrow.0.height / 2.0), (1400.0, 500.0));
        assert_eq!((narrow.1.offset.x, narrow.1.extent.width, narrow.1.extent.height), (800, 1200, 1000));
        // A scissor at the view's left edge is not in the narrow view.
        s.extent.width = 100;
        assert_eq!(views(&parse("0.4 1.5").unwrap(), [2000.0, 1000.0], v, s).0[1].1.extent.width, 0);
    }
}
