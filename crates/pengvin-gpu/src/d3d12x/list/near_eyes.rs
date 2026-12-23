//! `vr.near_stereo`: the title's first-person draws (gun, arms) once more for each eye, for their depth alone.
//!
//! The title gives them a depth range of their own, a viewport from 0.9 to 1 (its frame block has the numbers to undo it at
//! +0x520), so one comparison finds them. They are noted while its G-buffer is recorded and drawn when that pass ends, into
//! one wide depth image: as the title sees them, from the left eye, from the right eye, beside each other. An eye is the
//! title's camera moved sideways: only the translation of the view-projection changes, in a copy of the small view block
//! the draw reads (480 bytes, the matrix at +0x160), behind a copy of the descriptor table that names it. No shader is
//! touched, nothing of the title's is written.
//!
//! What it is lit with is not drawn again: `external::near_stereo` takes the light from the title's own picture.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

use pengvin_loader::stereo::LateSplit;
use pengvin_probe::Mutex;

use super::{
    BindPoint, CommandList, DYN_CULL, DYN_DEPTH_BIAS, DYN_DEPTH_BOUNDS, DYN_DRAW, DYN_SCISSOR, DYN_STENCIL, DYN_VIEWPORT, DrawCall,
    PipelineRef, RootLayout, RootLocation, UNRESOLVED, USER_DATA, VkClearValue, VkRect2D, VkViewport, backend, begin_rendering,
    crumbs, param_set, pipeline, rendering_targets, root_word,
};
use crate::d3d12x::descriptors::{Held, held};
use crate::vk::dlssg::{OwnImage, barrier};
use crate::vk::ffi::{VK_FORMAT_D32_SFLOAT, VK_IMAGE_ASPECT_DEPTH_BIT, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, VkClearDepthStencilValue};

/// Where the title's first-person depth begins; everything else ends there.
const NEAR_FROM: f32 = 0.9;
const VIEW_BLOCK: usize = 480;
const VIEW_PROJECTION: usize = 0x160;
/// Descriptors behind the last one the shaders name are copied too, as far as this, where they can be read.
const TABLE: usize = 1024;
const MOST: usize = 512;
pub(crate) const VIEWS: u32 = 3;

/// Half the distance between the eyes as the last pair was made, the title's units; 0 before the first.
static HALF: AtomicU32 = AtomicU32::new(0);
static LAYER: Mutex<Option<Layer>> = Mutex::new(None);
static DRAWS: AtomicU64 = AtomicU64::new(0);
static LOST: AtomicU64 = AtomicU64::new(0);
/// The frame being recorded goes without its first-person things ([`leave_out`]), and how many draws that were.
static AWAY: AtomicBool = AtomicBool::new(false);
static LEFT_OUT: AtomicU32 = AtomicU32::new(0);

/// The depth of a frame's near things, seen from the middle, the left eye and the right.
#[derive(Clone)]
pub(crate) struct Layer {
    pub image: Arc<OwnImage>,
    /// One view's size.
    pub size: [u32; 2],
    /// Stored depth is this over the distance along the view.
    pub near: f32,
    /// How far each eye was from the middle.
    pub half: f32,
    /// The list recording it was last drawn by: another one starts it anew.
    recording: u64,
    /// Drawn and not yet taken by an upscaling.
    new: bool,
}

pub(crate) fn eyes_are(half: f32) {
    HALF.store(half.to_bits(), Relaxed);
}

/// The layer, where one was drawn since the last upscaling: the title's lists go to the card in the order it records them in.
pub(crate) fn drawn() -> Option<Layer> {
    let mut layer = LAYER.lock().unwrap_or_else(|e| e.into_inner());
    let layer = layer.as_mut()?;
    std::mem::take(&mut layer.new).then(|| layer.clone())
}

pub(crate) fn wanted() -> bool {
    let settings = pengvin_loader::settings::settings();
    settings.near_stereo && settings.openxr && settings.late_split == LateSplit::Sbs
}

/// Whether the title's next frame is to be drawn without gun and arms, so that what is behind them is seen; returns how
/// many draws the frame that ends here went without. Said where a frame is upscaled: its geometry is recorded by then, and
/// the next one's is not.
pub(crate) fn leave_out(next: bool) -> u32 {
    AWAY.store(next, Relaxed);
    LEFT_OUT.swap(0, Relaxed)
}

/// Layers drawn, draws in them, and draws whose view was not found, since the start.
pub(crate) fn counts() -> [u64; 2] {
    [DRAWS.load(Relaxed), LOST.load(Relaxed)]
}

/// What a draw needs of the list's state.
struct State {
    serial: usize,
    mesh_user: Option<pipeline::StageUser>,
    has_vertex: bool,
    cull: (u32, u32),
    depth_bounds: bool,
    depth_bias: (f32, f32, f32),
    dynamic_bias: Option<(f32, f32, f32)>,
    root_obj: usize,
    root: super::RootPlan,
    param_bases: [u8; 64],
    given: u64,
    user: [u32; USER_DATA],
    layout: Option<Arc<RootLayout>>,
    heaps: [u64; 2],
    viewport: VkViewport,
    scissor: VkRect2D,
}

pub(super) struct NearDraw {
    pso: PipelineRef,
    groups: [u32; 3],
    state: State,
}

/// The view-projection at the start of these 64 bytes moved `right` along the view's own right; and its near plane. `None`
/// when it is not a camera-relative one with depth 1 at the near plane.
fn moved(raw: &[u8], right: f32) -> Option<([u8; 4], f32)> {
    let f = |i: usize| f32::from_le_bytes(raw[4 * i..4 * i + 4].try_into().unwrap());
    let length = |c: usize| [0, 4, 8].map(|r| f(r + c)).iter().map(|v| v * v).sum::<f32>().sqrt();
    let near = f(14);
    let whole = (length(3) - 1.0).abs() < 1e-3 && length(2) < 1e-4 && f(15) == 0.0 && near > 0.0 && near < 1.0;
    let wide = length(0);
    (whole && (0.05..20.0).contains(&wide)).then(|| ((f(12) - wide * right).to_le_bytes(), near))
}

impl CommandList {
    fn near_state(&self) -> State {
        let g = &self.graphics;
        State {
            serial: g.serial, mesh_user: g.mesh_user, has_vertex: g.has_vertex, cull: g.cull, depth_bounds: g.depth_bounds,
            depth_bias: g.depth_bias, dynamic_bias: self.depth_bias, root_obj: g.root_obj, root: g.root, param_bases: g.param_bases,
            given: g.given, user: self.graphics_user, layout: self.graphics_layout.clone(), heaps: self.descriptor_heaps,
            viewport: self.viewports[0], scissor: self.scissors[0],
        }
    }

    fn near_load(&mut self, s: &State) {
        let (pso, bound) = (self.graphics.pso.take(), self.graphics.bound.take());
        self.graphics = BindPoint {
            pso, bound, serial: s.serial, resolved: UNRESOLVED, has_vertex: s.has_vertex, mesh_user: s.mesh_user, cull: s.cull,
            depth_bounds: s.depth_bounds, depth_bias: s.depth_bias, root_obj: s.root_obj, root: s.root, param_bases: s.param_bases,
            spill_va: 0, spill_dirty: true, given: s.given,
        };
        self.graphics_user = s.user;
        self.graphics_layout.clone_from(&s.layout);
        self.descriptor_heaps = s.heaps;
        self.depth_bias = s.dynamic_bias;
        (self.viewports[0], self.scissors[0]) = (s.viewport, s.scissor);
        self.mesh_batch.invalid = true;
        self.cmd_pushed_pso = 0;
        self.dynamic_dirty |= DYN_VIEWPORT | DYN_SCISSOR | DYN_CULL | DYN_DEPTH_BIAS | DYN_DEPTH_BOUNDS | DYN_STENCIL | DYN_DRAW;
    }

    /// Whether the draw about to be recorded is a first-person one, in any pass, of a frame that goes without them.
    #[inline]
    pub(super) fn near_left_out(&self) -> bool {
        let out = self.viewports[0].minDepth == NEAR_FROM && self.viewports[0].maxDepth == 1.0 && AWAY.load(Relaxed);
        if out {
            LEFT_OUT.fetch_add(1, Relaxed);
        }
        out
    }

    /// Notes a first-person draw of the G-buffer. One comparison for every other draw.
    #[inline]
    pub(super) fn note_near(&mut self, pso: &pipeline::PipelineState, mesh: bool, call: DrawCall) {
        if self.viewports[0].minDepth == NEAR_FROM && mesh && self.near_replay == 0 {
            self.note_near_draw(pso, call);
        }
    }

    #[cold]
    fn note_near_draw(&mut self, pso: &pipeline::PipelineState, call: DrawCall) {
        let DrawCall::Mesh(groups) = call else { return };
        let port = self.viewports[0];
        if !wanted() || HALF.load(Relaxed) == 0 || self.viewport_count != 1 || self.scissor_count != 1 || self.dsv.is_none()
            || self.rtv_count < 3 || !pso.writes_depth() || port.width < 640.0 || (port.x, port.maxDepth) != (0.0, 1.0)
            || self.near.len() >= MOST
        {
            return;
        }
        let pso = PipelineRef::new(std::ptr::from_ref(pso).cast());
        let state = self.near_state();
        self.near.push(NearDraw { pso, groups, state });
    }

    /// A copy of the table whose view block is seen from `right` of the title's camera, and that view's near plane.
    fn near_table(&mut self, pso: &pipeline::PipelineState, state: &State, right: f32) -> Option<(usize, u32, f32)> {
        let layout = state.layout.clone()?;
        for (_, slot) in layout.params.iter().enumerate().filter(|&(param, slot)| slot.kind == 0 && param_set(state.given, param)) {
            let RootLocation::UserSgpr(sgpr) = slot.location else { continue };
            let at = root_word(slot.location, true);
            let (Some(&table), Some(known)) = (state.user.get(at), pso.table_offsets(sgpr as u8)) else { continue };
            for &offset in &known.words {
                let mut row = [0; 32];
                if table == 0 || !crumbs::peek(u64::from(table) + u64::from(offset), &mut row) {
                    continue;
                }
                let w: [u32; 8] = std::array::from_fn(|k| u32::from_le_bytes(row[4 * k..4 * k + 4].try_into().unwrap()));
                let bytes = u64::from(w[2]) * u64::from(w[1] >> 16 & 0x3fff).max(1);
                if bytes != VIEW_BLOCK as u64 || !matches!(held(&w), Held::Buffer) {
                    continue;
                }
                let base = u64::from(w[0]) | u64::from(w[1] & 0xffff) << 32;
                let mut block = [0; VIEW_BLOCK];
                if !crumbs::peek(base, &mut block) {
                    continue;
                }
                let Some((x, near)) = moved(&block[VIEW_PROJECTION..VIEW_PROJECTION + 64], right) else { continue };
                if right == 0.0 {
                    return Some((at, table, near));
                }
                block[VIEW_PROJECTION + 48..VIEW_PROJECTION + 52].copy_from_slice(&x);
                let least = known.words.iter().max().map_or(0, |last| *last as usize + 32);
                let mut rows = vec![0; least.max(TABLE)];
                if !crumbs::peek(u64::from(table), &mut rows) {
                    rows.truncate(least);
                    if !crumbs::peek(u64::from(table), &mut rows) {
                        return None;
                    }
                }
                let (new_block, new_table) = (self.transient(VIEW_BLOCK), self.transient(rows.len()));
                if new_block == 0 || new_table == 0 || new_table > u64::from(u32::MAX) {
                    return None;
                }
                rows[offset as usize..offset as usize + 4].copy_from_slice(&(new_block as u32).to_le_bytes());
                let high = w[1] & 0xffff_0000 | (new_block >> 32) as u32 & 0xffff;
                rows[offset as usize + 4..offset as usize + 8].copy_from_slice(&high.to_le_bytes());
                // SAFETY: fresh upload memory of these sizes, written before the list is submitted.
                unsafe {
                    std::ptr::copy_nonoverlapping(block.as_ptr(), new_block as *mut u8, VIEW_BLOCK);
                    std::ptr::copy_nonoverlapping(rows.as_ptr(), new_table as *mut u8, rows.len());
                }
                return Some((at, new_table as u32, near));
            }
        }
        None
    }

    /// Draws what was noted, when the title's pass has ended.
    #[cold]
    pub(super) fn draw_near(&mut self) {
        let draws = std::mem::take(&mut self.near);
        let Some(vk) = backend::get().filter(|_| self.cmd != 0 && !self.rendering) else { return };
        let port = draws[0].state.viewport;
        let size = [port.width as u32, port.height.abs() as u32];
        let half = f32::from_bits(HALF.load(Relaxed));
        let mut plans = Vec::with_capacity(draws.len());
        let mut plane = 0.0;
        for draw in &draws {
            let views = [0.0, -half, half].map(|right| self.near_table(&draw.pso, &draw.state, right));
            match views {
                [Some(a), Some(b), Some(c)] => {
                    plane = a.2;
                    plans.push((draw, [a, b, c]));
                }
                _ => _ = LOST.fetch_add(1, Relaxed),
            }
        }
        // Half a gun is worse than none: the rest would stay in the background. A shader's table is known a few frames after
        // its first draw.
        if plans.len() < draws.len() {
            return;
        }
        static RECORDINGS: AtomicU64 = AtomicU64::new(0);
        if self.near_recording == 0 {
            self.near_recording = RECORDINGS.fetch_add(1, Relaxed) + 1;
        }
        let made = {
            let mut layer = LAYER.lock().unwrap_or_else(|e| e.into_inner());
            if !layer.as_ref().is_some_and(|l| l.size == size) {
                let made = OwnImage::new(vk.ctx, [VIEWS * size[0], size[1]], VK_FORMAT_D32_SFLOAT, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, VK_IMAGE_ASPECT_DEPTH_BIT, "XR near things' depth");
                match made {
                    Ok(image) => *layer = Some(Layer { image: Arc::new(image), size, near: plane, half, recording: 0, new: false }),
                    Err(error) => {
                        warn_once!(format!("vr.near_stereo: no depth image: {error}"));
                        return;
                    }
                }
            }
            let layer = layer.as_mut().unwrap();
            let first = std::mem::replace(&mut layer.recording, self.near_recording) != self.near_recording;
            (layer.near, layer.half, layer.new) = (plane, half, true);
            (layer.clone(), first)
        };
        let (layer, first) = made;
        crate::d3d12x::sync::hold(self.cmd, Arc::clone(&layer.image));
        barrier(vk.ctx, self.cmd, layer.image.to_general().as_slice());

        let was = self.near_state();
        let (rtvs, count, dsv, has_rtv, targets) = (self.rtvs, self.rtv_count, self.dsv, self.has_rtv, self.targets);
        let target = super::BoundAttachment {
            va: 0, native: None, view: layer.image.view, width: VIEWS * size[0], height: size[1], dxgi_format: 40, format: VK_FORMAT_D32_SFLOAT,
            mip: 0, first_layer: 0, layer_count: 1, twin: None, stencil_twin: None, shared_shadow: false, packed4: None,
        };
        (self.rtvs, self.rtv_count, self.dsv, self.has_rtv) = ([None; 8], 0, None, false);
        self.targets = rendering_targets(&[], Some(target));
        self.near_replay = 1;
        let far = VkClearValue { depthStencil: VkClearDepthStencilValue { depth: 0.0, stencil: 0 } };
        begin_rendering(vk.ctx, self.cmd, &[], Some(target), &[None; 8], first.then_some((VK_IMAGE_ASPECT_DEPTH_BIT, far)));
        self.rendering = true;
        for view in 0..VIEWS as usize {
            for (draw, tables) in &plans {
                self.near_load(&draw.state);
                let (at, table, _) = tables[view];
                self.graphics_user[at] = table;
                let left = view as u32 * size[0];
                self.viewports[0].x += left as f32;
                (self.viewports[0].minDepth, self.viewports[0].maxDepth) = (0.0, 1.0);
                let rect = &mut self.scissors[0];
                let end = (rect.offset.x.max(0) as u32).saturating_add(rect.extent.width).min(size[0]);
                rect.extent.width = end.saturating_sub(rect.offset.x.max(0) as u32);
                rect.offset.x = rect.offset.x.max(0) + left as i32;
                self.draw_bound(&draw.pso, true, DrawCall::Mesh(draw.groups));
            }
        }
        self.leave_rendering();
        // SAFETY: begun above, on this command buffer.
        unsafe { (vk.ctx.dev.cmd_end_rendering)(self.cmd) };
        self.rendering = false;
        self.near_replay = 0;
        (self.rtvs, self.rtv_count, self.dsv, self.has_rtv, self.targets) = (rtvs, count, dsv, has_rtv, targets);
        self.near_load(&was);
        let all = DRAWS.fetch_add(plans.len() as u64, Relaxed);
        if all == 0 {
            tracing::info!(draws = plans.len(), lost = LOST.load(Relaxed), ?size, near = plane, half, "vr.near_stereo: the first near layer");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(m: [[f32; 4]; 4]) -> Vec<u8> {
        m.iter().flatten().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// The title's own, from a census run (c1): right, up and forward by columns, depth 1 at 0.05 m.
    const SEEN: [[f32; 4]; 4] = [[-0.447, 0.1546, 0.0, 0.72598], [-0.4946, -0.1396, 0.0, -0.65554], [6e-5, 0.97807, 0.0, -0.20791], [0.0, 0.0, 0.05, 0.0]];

    #[test]
    fn an_eye_to_the_right_sees_everything_the_same_step_to_the_left() {
        let (x, near) = moved(&block(SEEN), 0.032).unwrap();
        assert_eq!(near, 0.05);
        let x = f32::from_le_bytes(x);
        // A point: where the moved matrix puts it is where the title's puts the point 32 mm to the left.
        let wide = (0..3).map(|r| SEEN[r][0] * SEEN[r][0]).sum::<f32>().sqrt();
        let right: [f32; 3] = std::array::from_fn(|r| SEEN[r][0] / wide);
        let p = [0.3, -0.5, -0.2];
        let clip = |p: [f32; 3], t: f32| (0..3).map(|r| p[r] * SEEN[r][0]).sum::<f32>() + t;
        assert!((clip(p, x) - clip(std::array::from_fn(|r| p[r] - 0.032 * right[r]), 0.0)).abs() < 1e-6);
        assert!(x < 0.0);
    }

    #[test]
    fn only_a_camera_relative_view_with_depth_one_at_the_near_plane_is_moved() {
        assert!(moved(&block([[0.0; 4]; 4]), 0.03).is_none());
        // The frame block's own copy at +0x530, whose depth grows with distance.
        let mut other = SEEN;
        for r in 0..3 {
            other[r][2] = other[r][3];
        }
        other[3][2] = -0.05;
        assert!(moved(&block(other), 0.03).is_none());
        let mut shadow = SEEN;
        shadow[3][3] = 1.0;
        assert!(moved(&block(shadow), 0.03).is_none());
    }
}
