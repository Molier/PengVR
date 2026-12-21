//! Swapchain format enumeration and per-eye swapchain creation.

use crate::error::XrError;

/// `xrEnumerateSwapchainFormats`: every `VkFormat` (as raw `i64`s; `G::Format` for
/// `openxr::Vulkan` is `VkFormat`, itself a `u32`-sized enum, widened by the
/// OpenXR spec's generic swapchain-format list) the session's compositor
/// accepts, in the runtime's own preference order.
pub fn formats<G: openxr::Graphics>(session: &openxr::Session<G>) -> Result<Vec<G::Format>, XrError> {
    session
        .enumerate_swapchain_formats()
        .map_err(|r| XrError::from_call("xrEnumerateSwapchainFormats", r))
}

/// `xrCreateSwapchain` for one eye: `array_size` is always 1 here (one swapchain
/// per eye, DESIGN.md section 4 step 6; a single `array_size = 2` texture-array
/// swapchain is the multiview alternative and is not what PengVIn's per-pass
/// freeze method needs).
pub fn create_single_eye<G: openxr::Graphics>(
    session: &openxr::Session<G>,
    format: G::Format,
    width: u32,
    height: u32,
    usage: openxr::SwapchainUsageFlags,
) -> Result<openxr::Swapchain<G>, XrError> {
    session
        .create_swapchain(&openxr::SwapchainCreateInfo {
            create_flags: openxr::SwapchainCreateFlags::EMPTY,
            usage_flags: usage,
            format,
            sample_count: 1,
            width,
            height,
            face_count: 1,
            array_size: 1,
            mip_count: 1,
        })
        .map_err(|r| XrError::from_call("xrCreateSwapchain", r))
}
