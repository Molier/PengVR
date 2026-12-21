//! `XR_KHR_vulkan_enable2`: Vulkan instance/device/physical-device creation
//! *through* the OpenXR runtime, so the runtime's compositor and PengVIn's own
//! Vulkan context agree on the same `VkInstance`/`VkDevice` (DESIGN.md section 4,
//! work item X2). These functions take the caller's own
//! `VkInstanceCreateInfo`/`VkDeviceCreateInfo` (built however PengVIn's
//! `vk/context.rs` builds them today) and only add the `xrCreateVulkanInstanceKHR`
//! / `xrCreateVulkanDeviceKHR` indirection the extension requires.
//!
//! The `openxr` crate exposes these three calls directly on [`openxr::Instance`]
//! (no raw `sys` bindings needed here), but their platform-type signature
//! (`openxr::sys::platform::VkInstance` is `*const c_void`, not `ash::vk::Instance`'s
//! `u64` handle) means every handle crosses a pointer<->u64 cast at this seam.

use std::ffi::c_void;

use ash::vk;
use ash::vk::Handle;
use openxr::sys::platform as xrvk;

use crate::error::XrError;

/// `xrGetVulkanGraphicsRequirements2KHR`: the Vulkan API version range the
/// runtime supports. Call before creating the Vulkan instance.
pub fn requirements(
    instance: &openxr::Instance,
    system: openxr::SystemId,
) -> Result<openxr::vulkan::Requirements, XrError> {
    instance
        .graphics_requirements::<openxr::Vulkan>(system)
        .map_err(|r| XrError::from_call("xrGetVulkanGraphicsRequirements2KHR", r))
}

/// `xrCreateVulkanInstanceKHR`: creates the `VkInstance` the runtime wants, from
/// the caller's own `create_info`. `get_instance_proc_addr` must come from the
/// same `libvulkan.so.1` the caller otherwise dlopens (PengVIn: `vk/ffi.rs`).
///
/// # Safety
/// `create_info` and everything it (transitively) points to must be valid for
/// the duration of this call, as for a direct `vkCreateInstance`.
pub unsafe fn create_instance(
    xr_instance: &openxr::Instance,
    system: openxr::SystemId,
    get_instance_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    create_info: *const vk::InstanceCreateInfo<'_>,
) -> Result<vk::Instance, XrError> {
    let gipa: xrvk::VkGetInstanceProcAddr =
        // SAFETY: both signatures are `extern "system" fn(_, *const c_char) -> Option<fn()>`
        // over opaque Vulkan handle types; this is the cast the `openxr` crate's own
        // Vulkan example performs to cross into `openxr::sys::platform`'s stand-in types.
        unsafe { std::mem::transmute(get_instance_proc_addr) };
    // SAFETY: forwarded from the caller's contract above; `gipa` is a valid Vulkan
    // loader entry point by precondition.
    let result = unsafe { xr_instance.create_vulkan_instance(system, gipa, create_info.cast()) };
    match result {
        Ok(Ok(vk_instance)) => Ok(vk::Instance::from_raw(vk_instance as usize as u64)),
        Ok(Err(vk_result)) => Err(XrError::VulkanSide {
            call: "xrCreateVulkanInstanceKHR",
            vk_result,
        }),
        Err(r) => Err(XrError::from_call("xrCreateVulkanInstanceKHR", r)),
    }
}

/// `xrGetVulkanGraphicsDevice2KHR`: the `VkPhysicalDevice` the runtime wants for
/// `system` given the instance from [`create_instance`]. DESIGN.md section 4 step
/// 3: the caller should stop with a clear message if this is not the expected GPU.
///
/// # Safety
/// `vk_instance` must be the instance returned by [`create_instance`] on the same
/// `xr_instance`/`system` (the extension requires this pairing).
pub unsafe fn graphics_device(
    xr_instance: &openxr::Instance,
    system: openxr::SystemId,
    vk_instance: vk::Instance,
) -> Result<vk::PhysicalDevice, XrError> {
    let handle = vk_instance.as_raw() as usize as *const c_void;
    // SAFETY: forwarded from the caller's contract above.
    let raw = unsafe { xr_instance.vulkan_graphics_device(system, handle) }
        .map_err(|r| XrError::from_call("xrGetVulkanGraphicsDevice2KHR", r))?;
    Ok(vk::PhysicalDevice::from_raw(raw as usize as u64))
}

/// `xrCreateVulkanDeviceKHR`: creates the `VkDevice` from the caller's own
/// `create_info`, on the physical device [`graphics_device`] returned. The
/// runtime may add its own required device extensions; PengVIn's feature chain
/// in `create_info` otherwise stays as the caller built it (DESIGN.md step 4).
///
/// # Safety
/// Same contract as [`create_instance`], plus `physical_device` must be the value
/// [`graphics_device`] returned for this `xr_instance`/`system`.
pub unsafe fn create_device(
    xr_instance: &openxr::Instance,
    system: openxr::SystemId,
    get_instance_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    physical_device: vk::PhysicalDevice,
    create_info: *const vk::DeviceCreateInfo<'_>,
) -> Result<vk::Device, XrError> {
    let gipa: xrvk::VkGetInstanceProcAddr =
        // SAFETY: see `create_instance` above.
        unsafe { std::mem::transmute(get_instance_proc_addr) };
    let phys = physical_device.as_raw() as usize as *const c_void;
    // SAFETY: forwarded from the caller's contract above.
    let result = unsafe { xr_instance.create_vulkan_device(system, gipa, phys, create_info.cast()) };
    match result {
        Ok(Ok(vk_device)) => Ok(vk::Device::from_raw(vk_device as usize as u64)),
        Ok(Err(vk_result)) => Err(XrError::VulkanSide {
            call: "xrCreateVulkanDeviceKHR",
            vk_result,
        }),
        Err(r) => Err(XrError::from_call("xrCreateVulkanDeviceKHR", r)),
    }
}
