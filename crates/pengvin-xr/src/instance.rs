//! Runtime discovery (the OpenXR loader, feature `loaded`: no static link to any
//! particular runtime), the FULL extension list the runtime offers, and
//! `xrCreateInstance` / system selection.

use crate::error::XrError;

/// Loads the OpenXR loader (`libopenxr_loader.so.1` on Linux) at run time.
///
/// # Errors
/// [`XrError::LoaderNotFound`] if no loader/runtime is reachable (e.g. no
/// `active_runtime.json`, or the loader `.so` is not on the library search path).
pub fn load_entry() -> Result<openxr::Entry, XrError> {
    // SAFETY: `load` only dlopens the loader and resolves its three bootstrap
    // entry points; it does not touch application memory beyond that. `&()` is
    // the non-Android `PlatformInfo` the `openxr` crate's own examples pass.
    unsafe { openxr::Entry::load(&()) }.map_err(XrError::LoaderNotFound)
}

/// The FULL list of extension names the runtime reports, in the order it reports
/// them (openxr's `Entry::enumerate_extensions` only decodes extensions the crate
/// itself knows about into [`openxr::ExtensionSet`]; this instead reads every
/// `XrExtensionProperties` entry with the raw sys-level loader function, so an
/// extension that is new to the `openxr` crate still shows up in the logged list).
pub fn available_extensions(entry: &openxr::Entry) -> Result<Vec<String>, XrError> {
    // SAFETY: a two-call enumeration (count, then fill) exactly as the OpenXR spec
    // and the `openxr` crate's own internal helper require; `properties` lives for
    // the whole call and is sized from the first call's `count`.
    unsafe {
        let enumerate = entry.fp().enumerate_instance_extension_properties;
        let mut count = 0u32;
        let r = enumerate(std::ptr::null(), 0, &mut count, std::ptr::null_mut());
        if r.into_raw() < 0 {
            return Err(XrError::from_call("xrEnumerateInstanceExtensionProperties", r));
        }
        let mut properties = vec![
            openxr::sys::ExtensionProperties {
                ty: openxr::sys::StructureType::EXTENSION_PROPERTIES,
                next: std::ptr::null_mut(),
                extension_name: [0; openxr::sys::MAX_EXTENSION_NAME_SIZE],
                extension_version: 0,
            };
            count as usize
        ];
        let mut written = count;
        let r = enumerate(
            std::ptr::null(),
            count,
            &mut written,
            properties.as_mut_ptr(),
        );
        if r.into_raw() < 0 {
            return Err(XrError::from_call("xrEnumerateInstanceExtensionProperties", r));
        }
        properties.truncate(written as usize);
        Ok(properties
            .iter()
            .map(|p| {
                let bytes = p
                    .extension_name
                    .iter()
                    .take_while(|&&b| b != 0)
                    .map(|&b| b as u8)
                    .collect::<Vec<u8>>();
                String::from_utf8_lossy(&bytes).into_owned()
            })
            .collect())
    }
}

/// `xrCreateInstance` plus `xrGetSystem(HEAD_MOUNTED_DISPLAY)`.
///
/// Requests every name in [`crate::WANTED_EXTENSIONS`] that `offered` (the result
/// of [`available_extensions`]) actually contains; `XR_KHR_vulkan_enable2` is
/// mandatory and this returns [`XrError::MissingExtension`] if it is absent.
pub fn create_instance(
    entry: &openxr::Entry,
    offered: &[String],
    app_name: &str,
) -> Result<(openxr::Instance, Vec<&'static str>), XrError> {
    if !offered.iter().any(|e| e == "XR_KHR_vulkan_enable2") {
        return Err(XrError::MissingExtension("XR_KHR_vulkan_enable2"));
    }
    let requested: Vec<&'static str> = crate::WANTED_EXTENSIONS
        .iter()
        .copied()
        .filter(|want| offered.iter().any(|have| have == want))
        .collect();

    // `Entry::enumerate_extensions` decodes the known subset into booleans; we flip
    // on exactly the ones in `requested` (a subset of what the runtime offered).
    let known = entry.enumerate_extensions().map_err(|r| XrError::from_call("xrEnumerateInstanceExtensionProperties", r))?;
    let mut enabled = openxr::ExtensionSet::default();
    for ext in &requested {
        match *ext {
            "XR_KHR_vulkan_enable2" => enabled.khr_vulkan_enable2 = known.khr_vulkan_enable2,
            "XR_KHR_composition_layer_depth" => {
                enabled.khr_composition_layer_depth = known.khr_composition_layer_depth
            }
            "XR_EXT_eye_gaze_interaction" => {
                enabled.ext_eye_gaze_interaction = known.ext_eye_gaze_interaction
            }
            "XR_FB_display_refresh_rate" => {
                enabled.fb_display_refresh_rate = known.fb_display_refresh_rate
            }
            "XR_KHR_visibility_mask" => enabled.khr_visibility_mask = known.khr_visibility_mask,
            "XR_VARJO_quad_views" => enabled.varjo_quad_views = known.varjo_quad_views,
            "XR_VARJO_foveated_rendering" => {
                enabled.varjo_foveated_rendering = known.varjo_foveated_rendering
            }
            "XR_FB_foveation" => enabled.fb_foveation = known.fb_foveation,
            "XR_FB_foveation_configuration" => {
                enabled.fb_foveation_configuration = known.fb_foveation_configuration
            }
            "XR_FB_swapchain_update_state" => {
                enabled.fb_swapchain_update_state = known.fb_swapchain_update_state
            }
            "XR_META_recommended_layer_resolution" => {
                enabled.meta_recommended_layer_resolution = known.meta_recommended_layer_resolution
            }
            "XR_EXT_interaction_profile_battery_state_display" => {
                enabled.ext_interaction_profile_battery_state_display =
                    known.ext_interaction_profile_battery_state_display
            }
            // The `openxr` crate has no field for it: it goes in by the name the runtime listed.
            crate::input::FRAME_EXTENSION => enabled.other.extend(known.other.iter().find(|name| {
                name.strip_suffix(&[0]).unwrap_or(name) == crate::input::FRAME_EXTENSION.as_bytes()
            }).cloned()),
            _ => {}
        }
    }

    let instance = entry
        .create_instance(
            &openxr::ApplicationInfo {
                application_name: app_name,
                application_version: 0,
                engine_name: "pengvin-xr",
                engine_version: 0,
                api_version: openxr::Version::new(1, 0, 0),
            },
            &enabled,
            &[],
            &(),
        )
        .map_err(|r| XrError::from_call("xrCreateInstance", r))?;
    tracing::info!(
        requested = requested.len(),
        offered = offered.len(),
        "xrCreateInstance: enabled {:?}",
        requested
    );
    Ok((instance, requested))
}

/// `xrGetSystem` for the headset form factor (the only one this crate uses).
pub fn head_mounted_display(instance: &openxr::Instance) -> Result<openxr::SystemId, XrError> {
    instance
        .system(openxr::FormFactor::HEAD_MOUNTED_DISPLAY)
        .map_err(|r| XrError::from_call("xrGetSystem", r))
}
