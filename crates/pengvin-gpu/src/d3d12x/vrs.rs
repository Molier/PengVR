//! D3D12 variable-rate shading to Vulkan `VK_KHR_fragment_shading_rate` state.
//!
//! The D3D12 shading-rate values and combiner ops map to `VkExtent2D` and
//! `VkFragmentShadingRateCombinerOpKHR` the way vkd3d-proton does in
//! `libs/vkd3d/command.c` (`vk_fragment_size_from_d3d12`,
//! `vk_shading_rate_combiner_from_d3d12`, `d3d12_command_list_RSSetShadingRate`).
//! vkd3d-proton is LGPL-2.1-or-later; this file restates its mapping in this
//! project's style and is credited in `THIRD-PARTY.md`.

use std::sync::Mutex;
use std::time::Instant;

use crate::d3d12x::backend::VkExtent2D;

pub(crate) const VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR: i32 = 0;
pub(crate) const VK_FRAGMENT_SHADING_RATE_COMBINER_OP_REPLACE_KHR: i32 = 1;
pub(crate) const VK_FRAGMENT_SHADING_RATE_COMBINER_OP_MIN_KHR: i32 = 2;
pub(crate) const VK_FRAGMENT_SHADING_RATE_COMBINER_OP_MAX_KHR: i32 = 3;
pub(crate) const VK_FRAGMENT_SHADING_RATE_COMBINER_OP_MUL_KHR: i32 = 4;

/// One D3D12 `RSSetShadingRate` state: base rate as a Vulkan fragment size plus the
/// primitive and attachment combiner ops.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VrsState {
    pub extent: VkExtent2D,
    pub combiners: [i32; 2],
}

impl PartialEq for VrsState {
    fn eq(&self, other: &Self) -> bool {
        self.extent.width == other.extent.width
            && self.extent.height == other.extent.height
            && self.combiners == other.combiners
    }
}

impl Eq for VrsState {}

impl VrsState {
    /// D3D12's initial state: 1x1, both combiners passthrough.
    pub(crate) const ONE: Self = Self {
        extent: VkExtent2D { width: 1, height: 1 },
        combiners: [
            VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR,
            VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR,
        ],
    };
}

impl Default for VrsState {
    fn default() -> Self {
        Self::ONE
    }
}

/// A `D3D12_AXIS_SHADING_RATE` (`1X`, `2X`, `4X` = 0, 1, 2) as a pixel size.
fn axis_size(axis: u32) -> u32 {
    match axis {
        0 => 1,
        1 => 2,
        2 => 4,
        _ => 1,
    }
}

/// `D3D12_SHADING_RATE` to Vulkan's fragment size: the next two bits (2-3) are the X axis
/// and the low two bits (0-1) the Y axis (`D3D12_SHADING_RATE_X_AXIS_SHIFT = 2`,
/// `D3D12_GET_COARSE_SHADING_RATE_Y_AXIS`).
pub(crate) fn shading_rate_extent(rate: u32) -> VkExtent2D {
    VkExtent2D { width: axis_size((rate >> 2) & 3), height: axis_size(rate & 3) }
}

/// `D3D12_SHADING_RATE_COMBINER` to `VkFragmentShadingRateCombinerOpKHR`.
/// D3D12's SUM becomes MUL (vkd3d-proton's "undocumented log space"); unknown values
/// fall back to passthrough.
pub(crate) fn combiner_from_d3d12(combiner: u32) -> i32 {
    match combiner {
        0 => VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR,
        1 => VK_FRAGMENT_SHADING_RATE_COMBINER_OP_REPLACE_KHR,
        2 => VK_FRAGMENT_SHADING_RATE_COMBINER_OP_MIN_KHR,
        3 => VK_FRAGMENT_SHADING_RATE_COMBINER_OP_MAX_KHR,
        4 => VK_FRAGMENT_SHADING_RATE_COMBINER_OP_MUL_KHR,
        _ => VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR,
    }
}

/// Full `RSSetShadingRate(base, combiners)` state. A null combiner array is passthrough.
pub(crate) fn state(rate: u32, combiners: Option<[u32; 2]>) -> VrsState {
    let ops = combiners
        .map(|c| [combiner_from_d3d12(c[0]), combiner_from_d3d12(c[1])])
        .unwrap_or([VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR; 2]);
    VrsState { extent: shading_rate_extent(rate), combiners: ops }
}

/// The blunt `fovea_test` fallback: 2x2 for every draw in a pass whose colour target is
/// the title's main render resolution, 1x1 elsewhere. The attachment-driven pattern
/// (1x1 inside the centred 40% box, 2x2 outside) still needs an R8_UINT shading-rate
/// image uploaded per frame and chained into `VkRenderingInfo` at `begin_rendering`.
pub(crate) fn fovea_test_state(color: (u32, u32), render: (u32, u32)) -> VrsState {
    let main = render.0 != 0 && render.1 != 0 && color == render;
    if main {
        VrsState {
            extent: VkExtent2D { width: 2, height: 2 },
            combiners: VrsState::ONE.combiners,
        }
    } else {
        VrsState::ONE
    }
}

struct Tally {
    started: Instant,
    passes: u32,
    main: u32,
}

static FOVEA_TEST_TALLY: Mutex<Option<Tally>> = Mutex::new(None);

/// Count one render pass in `fovea_test` mode and log once per second.
pub(crate) fn note_fovea_test_pass(color: (u32, u32), render: (u32, u32)) {
    let main = render.0 != 0 && render.1 != 0 && color == render;
    let mut held = FOVEA_TEST_TALLY.lock().unwrap_or_else(|e| e.into_inner());
    let tally = held.get_or_insert_with(|| Tally { started: Instant::now(), passes: 0, main: 0 });
    tally.passes += 1;
    if main {
        tally.main += 1;
    }
    if tally.started.elapsed().as_secs() >= 1 {
        tracing::info!(
            passes = tally.passes,
            main_resolution = tally.main,
            render = ?render,
            "fovea_test: {}/{} passes in the last second at the main render resolution, shaded 2x2 per draw (attachment path not built; title rate ignored)",
            tally.main,
            tally.passes,
        );
        *tally = Tally { started: Instant::now(), passes: 0, main: 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_d3d12_shading_rate_maps_to_vulkan_extent() {
        for (rate, want) in [
            (0x0, (1, 1)), // 1X1
            (0x1, (1, 2)), // 1X2
            (0x4, (2, 1)), // 2X1
            (0x5, (2, 2)), // 2X2
            (0x6, (2, 4)), // 2X4
            (0x9, (4, 2)), // 4X2
            (0xa, (4, 4)), // 4X4
        ] {
            let e = shading_rate_extent(rate);
            assert_eq!((e.width, e.height), want, "D3D12_SHADING_RATE {rate:#x}");
        }
        // Reserved axis values fall back to 1x, as vkd3d-proton does.
        assert_eq!((shading_rate_extent(3).width, shading_rate_extent(3).height), (1, 1));
        assert_eq!((shading_rate_extent(0xf).width, shading_rate_extent(0xf).height), (1, 1));
    }

    #[test]
    fn every_d3d12_combiner_maps_to_vulkan_op() {
        for (c, want) in [
            (0, 0), // PASSTHROUGH -> KEEP
            (1, 1), // OVERRIDE -> REPLACE
            (2, 2), // MIN -> MIN
            (3, 3), // MAX -> MAX
            (4, 4), // SUM -> MUL (log space)
            (5, 0), // unknown -> KEEP
        ] {
            assert_eq!(combiner_from_d3d12(c), want, "D3D12_SHADING_RATE_COMBINER {c}");
        }
    }

    #[test]
    fn state_defaults_to_one_and_null_combiners_are_passthrough() {
        assert_eq!(VrsState::default(), VrsState::ONE);
        assert_eq!(state(0, None), VrsState::ONE);
        let s = state(0xa, Some([4, 1]));
        assert_eq!((s.extent.width, s.extent.height), (4, 4));
        assert_eq!(s.combiners, [4, 1]);
    }

    #[test]
    fn fovea_test_uses_2x2_only_at_main_render_resolution() {
        let main = fovea_test_state((1920, 1080), (1920, 1080));
        assert_eq!((main.extent.width, main.extent.height), (2, 2));
        assert_eq!(fovea_test_state((1280, 720), (1920, 1080)), VrsState::ONE);
        assert_eq!(fovea_test_state((0, 0), (0, 0)), VrsState::ONE);
    }
}
