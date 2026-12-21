//! View configuration: per-eye recommended/max sizes and FOV enumeration.

use crate::error::XrError;

/// Primary stereo, the only view configuration this crate (and a two-eye HMD)
/// uses.
pub const VIEW_TYPE: openxr::ViewConfigurationType = openxr::ViewConfigurationType::PRIMARY_STEREO;

/// `xrEnumerateViewConfigurationViews`: recommended and max per-eye image size and
/// sample count for [`VIEW_TYPE`].
pub fn configuration_views(
    instance: &openxr::Instance,
    system: openxr::SystemId,
) -> Result<Vec<openxr::ViewConfigurationView>, XrError> {
    instance
        .enumerate_view_configuration_views(system, VIEW_TYPE)
        .map_err(|r| XrError::from_call("xrEnumerateViewConfigurationViews", r))
}

/// `xrLocateViews`: the pose and FOV openxr computed for each eye at
/// `predicted_display_time`, relative to `space`.
pub fn locate<G>(
    session: &openxr::Session<G>,
    predicted_display_time: openxr::Time,
    space: &openxr::Space,
) -> Result<(openxr::ViewStateFlags, Vec<openxr::View>), XrError> {
    session
        .locate_views(VIEW_TYPE, predicted_display_time, space)
        .map_err(|r| XrError::from_call("xrLocateViews", r))
}
