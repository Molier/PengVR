//! Optional graphics binding for a host with its own Vulkan loader and creation policy.

use std::ffi::c_char;

use ash::vk::{self, Handle};

use crate::{XrError, instance, vulkan};

/// The host uses pointer-sized integers for dispatchable Vulkan handles.
pub type ProcAddr =
    unsafe extern "system" fn(usize, *const c_char) -> Option<unsafe extern "system" fn()>;

pub struct Binding {
    pub(crate) instance: openxr::Instance,
    pub(crate) system: openxr::SystemId,
    gipa: vk::PFN_vkGetInstanceProcAddr,
}

pub fn fallback(error: impl std::fmt::Display) {
    tracing::warn!(%error, "vr.openxr: continuing flat");
}

impl Binding {
    /// # Safety
    /// The Vulkan loader behind `get_proc` must stay loaded through session teardown.
    ///
    /// Returns the `Binding` together with the Vulkan `apiVersion` the caller must put in
    /// `VkApplicationInfo` for the instance/device it asks this binding to create. That is
    /// `api` clamped down to the runtime's own tested ceiling
    /// (`xrGetVulkanGraphicsRequirements2KHR`'s `maxApiVersionSupported`), never the raw `api`
    /// the host would otherwise pick. SteamVR's Linux OpenXR runtime (`vrclient.so`) only
    /// exercises its Vulkan interop up to that reported ceiling; asking it to create (or bind)
    /// Vulkan objects under a newer `apiVersion` than it was tested against makes it take an
    /// internal allocation path that can fail without checking the `VkResult`, later handing a
    /// `VK_NULL_HANDLE` `VkDeviceMemory` into `vkBindBufferMemory2` on our device inside
    /// `xrBeginFrame` (SIGSEGV in `radv_BindBufferMemory2`, si_addr 0x90 == `mem->alloc_size` on
    /// a null `mem`; see CRASH-X1.md). Respect the runtime's advertised range instead of only
    /// enforcing the floor.
    pub unsafe fn discover(get_proc: ProcAddr, api: u32) -> Result<(Self, u32), XrError> {
        let entry = instance::load_entry()?;
        let offered = instance::available_extensions(&entry)?;
        let (instance, _) = instance::create_instance(&entry, &offered, "PengVIn")?;
        let system = instance::head_mounted_display(&instance)?;
        let req = vulkan::requirements(&instance, system)?;
        let version = openxr::Version::new(
            vk::api_version_major(api) as u16,
            vk::api_version_minor(api) as u16,
            0,
        );
        tracing::info!(host = %version, min = %req.min_api_version_supported,
            tested_max = %req.max_api_version_supported, "vr.openxr: Vulkan versions");
        if version < req.min_api_version_supported {
            return Err(XrError::Unsupported("Vulkan version below runtime minimum"));
        }
        let clamped = if version > req.max_api_version_supported {
            let max = req.max_api_version_supported;
            tracing::warn!(host = %version, tested_max = %max,
                "vr.openxr: clamping Vulkan apiVersion to the runtime's tested maximum");
            vk::make_api_version(0, max.major() as u32, max.minor() as u32, 0)
        } else {
            api
        };
        // SAFETY: identical Vulkan system ABI, including dispatchable handle width.
        let gipa =
            unsafe { std::mem::transmute::<ProcAddr, vk::PFN_vkGetInstanceProcAddr>(get_proc) };
        Ok((
            Self {
                instance,
                system,
                gipa,
            },
            clamped,
        ))
    }

    /// # Safety
    /// `info` is a live VkInstanceCreateInfo, including its transitive pointers.
    pub unsafe fn create_instance<T>(&self, info: &T) -> Result<usize, XrError> {
        let raw = unsafe {
            vulkan::create_instance(
                &self.instance,
                self.system,
                self.gipa,
                std::ptr::from_ref(info).cast(),
            )?
        };
        Ok(raw.as_raw() as usize)
    }

    /// Respect an explicit host GPU selection. Never bind a headset on a different device.
    ///
    /// # Safety
    /// `instance` was made above, `physical` belongs to it and `info` is a live VkDeviceCreateInfo.
    pub unsafe fn create_device<T>(
        &self,
        instance: usize,
        physical: usize,
        info: &T,
    ) -> Result<usize, XrError> {
        let gpu = unsafe {
            vulkan::graphics_device(
                &self.instance,
                self.system,
                vk::Instance::from_raw(instance as u64),
            )?
        };
        if gpu.as_raw() != physical as u64 {
            return Err(XrError::Unsupported(
                "runtime and host selected different GPUs",
            ));
        }
        let raw = unsafe {
            vulkan::create_device(
                &self.instance,
                self.system,
                self.gipa,
                gpu,
                std::ptr::from_ref(info).cast(),
            )?
        };
        Ok(raw.as_raw() as usize)
    }
}

/// Disable a failed binding before retrying the host path.
pub fn attempt<T>(
    binding: &mut Option<Binding>,
    run: impl FnOnce(&Binding) -> Result<T, XrError>,
) -> Option<T> {
    match run(binding.as_ref()?) {
        Ok(value) => Some(value),
        Err(error) => {
            fallback(error);
            *binding = None;
            None
        }
    }
}
