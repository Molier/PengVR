//! The crate's error type: every public function returns `Result<T, XrError>`.

/// Error from any step in this crate. The `hello_xr` example prints the failing
/// call name plus, where available, the raw `XrResult` the runtime returned.
#[derive(Debug, thiserror::Error)]
pub enum XrError {
    /// The host and runtime cannot share this graphics configuration.
    #[error("{0}")]
    Unsupported(&'static str),

    /// No OpenXR loader/runtime could be found or loaded (`openxr::EntryError`:
    /// either the loader `.so` itself, or the platform-info bootstrap call).
    #[error("no OpenXR loader/runtime found: {0}")]
    LoaderNotFound(#[source] openxr::EntryError),

    /// A call into the OpenXR runtime returned a non-success `XrResult`.
    #[error("{call}: {result:?}")]
    Call {
        /// The OpenXR function name (e.g. `"xrCreateInstance"`), for logs and the
        /// example's required "failing call" output.
        call: &'static str,
        /// The raw result code the runtime returned.
        result: openxr::sys::Result,
    },

    /// Wraps any other `openxr` crate error (session/space/swapchain helpers that
    /// already carry their own `sys::Result`).
    #[error(transparent)]
    Openxr(#[from] openxr::sys::Result),

    /// The system has no extension/feature this crate strictly requires (currently
    /// only `XR_KHR_vulkan_enable2`; everything else in [`crate::WANTED_EXTENSIONS`]
    /// is optional and just skipped when absent).
    #[error("runtime is missing a required extension: {0}")]
    MissingExtension(&'static str),

    /// A Vulkan call made on the runtime's behalf (`xrCreateVulkanInstanceKHR` and
    /// friends) reported a Vulkan-side failure in its `*_vk_result` out-parameter.
    #[error("{call}: Vulkan side reported VkResult {vk_result}")]
    VulkanSide {
        /// The OpenXR entry point that wraps the Vulkan call (e.g.
        /// `"xrCreateVulkanInstanceKHR"`).
        call: &'static str,
        /// The raw `VkResult` value reported back.
        vk_result: i32,
    },
}

impl XrError {
    /// Wraps an `openxr::sys::Result` that is not [`openxr::sys::Result::SUCCESS`]
    /// with the name of the call that produced it.
    pub fn from_call(call: &'static str, result: openxr::sys::Result) -> Self {
        Self::Call { call, result }
    }
}
