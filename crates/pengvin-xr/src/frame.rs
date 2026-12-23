//! The wait/begin/end frame loop (`xrWaitFrame`, `xrBeginFrame`, `xrEndFrame`)
//! submitting an empty layer (`should_render == false`, or before any swapchain
//! exists) or a solid-colour projection layer (one swapchain image per eye).

use crate::error::XrError;

/// `xrWaitFrame`.
pub fn wait(frame_wait: &mut openxr::FrameWaiter) -> Result<openxr::FrameState, XrError> {
    frame_wait.wait().map_err(|r| XrError::from_call("xrWaitFrame", r))
}

/// `xrBeginFrame`.
pub fn begin<G: openxr::Graphics>(frame_stream: &mut openxr::FrameStream<G>) -> Result<(), XrError> {
    frame_stream.begin().map_err(|r| XrError::from_call("xrBeginFrame", r))
}

/// `xrEndFrame` with no layers: used when `!frame_state.should_render`, as every
/// OpenXR sample does (submitting a layer the compositor did not ask to see is
/// wasted work and some runtimes reject it).
pub fn end_empty<G: openxr::Graphics>(
    frame_stream: &mut openxr::FrameStream<G>,
    frame_state: &openxr::FrameState,
    blend_mode: openxr::EnvironmentBlendMode,
) -> Result<(), XrError> {
    frame_stream
        .end(frame_state.predicted_display_time, blend_mode, &[])
        .map_err(|r| XrError::from_call("xrEndFrame", r))
}

/// `xrEndFrame` with one projection layer covering both eyes, each view's
/// `sub_image` pointing at its own single-image swapchain (`image_array_index`
/// always 0, since [`crate::swapchain::create_single_eye`] makes one swapchain
/// per eye rather than one array-swapchain for both). `over` goes on top, in its order.
pub fn end_projection<G: openxr::Graphics>(
    frame_stream: &mut openxr::FrameStream<G>,
    frame_state: &openxr::FrameState,
    blend_mode: openxr::EnvironmentBlendMode,
    space: &openxr::Space,
    views: &[openxr::View],
    swapchains: &[&openxr::Swapchain<G>],
    extents: &[openxr::Extent2Di],
    over: &[openxr::CompositionLayerQuad<'_, G>],
) -> Result<(), XrError> {
    debug_assert_eq!(views.len(), swapchains.len());
    debug_assert_eq!(views.len(), extents.len());
    let per_eye: Vec<openxr::CompositionLayerProjectionView<'_, G>> = views
        .iter()
        .zip(swapchains.iter())
        .zip(extents.iter())
        .map(|((view, swapchain), extent)| {
            openxr::CompositionLayerProjectionView::new()
                .pose(view.pose)
                .fov(view.fov)
                .sub_image(
                    openxr::SwapchainSubImage::new()
                        .swapchain(swapchain)
                        .image_array_index(0)
                        .image_rect(openxr::Rect2Di {
                            offset: openxr::Offset2Di { x: 0, y: 0 },
                            extent: *extent,
                        }),
                )
        })
        .collect();
    let layer = openxr::CompositionLayerProjection::new().space(space).views(&per_eye);
    let mut layers: Vec<&openxr::CompositionLayerBase<'_, G>> = vec![&layer];
    layers.extend(over.iter().map(|quad| -> &openxr::CompositionLayerBase<'_, G> { quad }));
    frame_stream
        .end(frame_state.predicted_display_time, blend_mode, &layers)
        .map_err(|r| XrError::from_call("xrEndFrame", r))
}

/// `xrEndFrame` with an opaque rectangle, optionally different in each eye: `size` metres at `pose` in `space`; `over` goes on top.
pub fn end_quad<G: openxr::Graphics>(
    frame_stream: &mut openxr::FrameStream<G>,
    frame_state: &openxr::FrameState,
    blend_mode: openxr::EnvironmentBlendMode,
    space: &openxr::Space,
    swapchain: &openxr::Swapchain<G>,
    right: Option<&openxr::Swapchain<G>>,
    extent: openxr::Extent2Di,
    pose: openxr::Posef,
    size: openxr::Extent2Df,
    over: &[openxr::CompositionLayerQuad<'_, G>],
) -> Result<(), XrError> {
    let rect = openxr::Rect2Di { offset: openxr::Offset2Di { x: 0, y: 0 }, extent };
    let layer = openxr::CompositionLayerQuad::new()
        .space(space)
        .eye_visibility(if right.is_some() { openxr::EyeVisibility::LEFT } else { openxr::EyeVisibility::BOTH })
        .sub_image(openxr::SwapchainSubImage::new().swapchain(swapchain).image_rect(rect))
        .pose(pose)
        .size(size);
    let other = right.map(|chain| openxr::CompositionLayerQuad::new()
        .space(space)
        .eye_visibility(openxr::EyeVisibility::RIGHT)
        .sub_image(openxr::SwapchainSubImage::new().swapchain(chain).image_rect(rect))
        .pose(pose)
        .size(size));
    let mut layers: Vec<&openxr::CompositionLayerBase<'_, G>> = vec![&layer];
    if let Some(other) = &other {
        layers.push(other);
    }
    layers.extend(over.iter().map(|quad| -> &openxr::CompositionLayerBase<'_, G> { quad }));
    frame_stream
        .end(frame_state.predicted_display_time, blend_mode, &layers)
        .map_err(|r| XrError::from_call("xrEndFrame", r))
}
