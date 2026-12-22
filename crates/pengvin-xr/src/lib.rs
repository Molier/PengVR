//! `pengvin-xr`: OpenXR on native Vulkan for VI-XR (K3/X1, see
//! `work/pengvin-base/DESIGN.md` section 4).
//!
//! This crate only talks to the OpenXR runtime loader (feature `loaded` on the
//! `openxr` crate: no static link to a particular runtime). It depends on no
//! PengVIn crate but the pure maths of `vixr-core`, so it can be driven stand-alone from
//! `examples/hello_xr.rs` and from PengVIn's own Vulkan context code
//! (`vk/context.rs`, work item X2) which supplies its own `VkInstanceCreateInfo` /
//! `VkDeviceCreateInfo` to [`vulkan::create_instance`] / [`vulkan::create_device`].
//!
//! Module map:
//! - [`host`]: optional Vulkan binding and flat fallback.
//! - [`gaze`]: where the wearer looks.
//! - [`head`]: the head pose a title frame is drawn with, up to its submission.
//! - [`input`]: the controllers: buttons, sticks, both hands' poses, haptics.
//! - [`overlay`]: the aim dot and the dark edge, as layers of their own.
//! - [`leave`]: the session's end when the process ends.
//! - [`present`]: host frame lifecycle and eye targets.
//! - [`error`]: the crate's error type.
//! - [`instance`]: runtime discovery, extension enumeration, `xrCreateInstance`, system.
//! - [`views`]: view configuration (recommended/max per-eye sizes, FOVs).
//! - [`vulkan`]: the `XR_KHR_vulkan_enable2` graphics binding (instance/device/physical
//!   device creation *through* the runtime).
//! - [`session`]: session creation, the session-state machine, reference spaces.
//! - [`swapchain`]: swapchain format enumeration and per-eye swapchains.
//! - [`refresh`]: `XR_FB_display_refresh_rate` enumeration/request.
//! - [`frame`]: the wait/begin/end frame loop and projection layer submission.

pub mod error;
pub mod frame;
pub mod gaze;
pub mod head;
pub mod host;
pub mod input;
pub mod interface;
pub mod leave;
pub mod overlay;
pub mod pacer;
pub mod present;
pub mod instance;
pub mod refresh;
pub mod session;
pub mod swapchain;
pub mod views;
pub mod vulkan;

pub use error::XrError;
pub use session::{SessionState, SessionStateMachine};

/// The OpenXR crate's graphics backend marker we use everywhere: Vulkan through
/// `XR_KHR_vulkan_enable2` (the "2" / "Vulkan2" API, not the older `XR_KHR_vulkan_enable`).
pub type G = openxr::Vulkan;

/// Extensions this crate requests if the runtime offers them (see DESIGN.md section 4
/// and the K3/X1 work-plan rows). `XR_KHR_vulkan_enable2` is mandatory; the rest are
/// requested only when present in the runtime's own enumeration
/// ([`instance::available_extensions`]).
pub const WANTED_EXTENSIONS: &[&str] = &[
    "XR_KHR_vulkan_enable2",
    "XR_KHR_composition_layer_depth",
    "XR_EXT_eye_gaze_interaction",
    "XR_FB_display_refresh_rate",
    "XR_KHR_visibility_mask",
    "XR_VARJO_quad_views",
    "XR_VARJO_foveated_rendering",
    "XR_FB_foveation",
    "XR_FB_foveation_configuration",
    "XR_FB_swapchain_update_state",
    "XR_META_recommended_layer_resolution",
    input::FRAME_EXTENSION,
    "XR_EXT_interaction_profile_battery_state_display",
];
