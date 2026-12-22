//! Stand-alone OpenXR smoke test: no PengVIn dependency beyond `pengvin-xr`
//! itself (K3, see `work/pengvin-base/DESIGN.md` section 4 and the K3/X1 rows of
//! the milestone table). Runs the whole instance/system/session/frame sequence
//! for `--seconds` (default 10), prints one plain-text line per step, draws a
//! different solid colour per eye, and exits non-zero naming the failing OpenXR
//! call and its `XrResult` on any error.
//!
//! `--list-only`: stops after enumerating the runtime, extensions, system and
//! views (no session, no Vulkan). Used on hosts with no OpenXR runtime at all
//! (e.g. `serv`, this crate's build/test host) to confirm the loader-not-found
//! path fails cleanly instead of panicking.

use std::time::{Duration, Instant};

use ash::vk;
use ash::vk::Handle as _;
use clap::Parser;
use pengvin_xr::session::{Action, SessionStateMachine};

#[derive(Parser)]
struct Args {
    /// How long to keep the frame loop running once the session reaches FOCUSED.
    #[arg(long, default_value_t = 10)]
    seconds: u64,
    /// Stop after enumerating the runtime/extensions/system/views; no session,
    /// no Vulkan device, no frame loop.
    #[arg(long)]
    list_only: bool,
    /// Vulkan apiVersion to declare in VkApplicationInfo, e.g. "1.1" or "1.4".
    /// Lets CRASH-X1-B's T1 discriminate the apiVersion hypothesis without
    /// touching pengvin-vk.
    #[arg(long, default_value = "1.1")]
    vk_api: String,
}

/// Parses "major.minor" into a Vulkan `apiVersion` u32 via `vk::make_api_version`.
fn parse_vk_api(s: &str) -> u32 {
    let (maj, min) = s
        .split_once('.')
        .unwrap_or_else(|| {
            eprintln!("hello_xr: FAILED: --vk-api must be MAJOR.MINOR, got {s:?}");
            std::process::exit(1)
        });
    let maj: u32 = maj.parse().expect("--vk-api major");
    let min: u32 = min.parse().expect("--vk-api minor");
    vk::make_api_version(0, maj, min, 0)
}

/// Prints the failing call and `XrResult`/message, then exits non-zero, exactly
/// as required.
fn fail(err: pengvin_xr::XrError) -> ! {
    eprintln!("hello_xr: FAILED: {err}");
    std::process::exit(1)
}

fn main() {
    tracing_subscriber::fmt::init();
    let args = Args::parse();

    let entry = pengvin_xr::instance::load_entry().unwrap_or_else(|e| fail(e));

    let offered = pengvin_xr::instance::available_extensions(&entry).unwrap_or_else(|e| fail(e));
    println!("extensions: {} offered by the runtime:", offered.len());
    for ext in &offered {
        println!("  {ext}");
    }

    let (xr_instance, enabled) =
        pengvin_xr::instance::create_instance(&entry, &offered, "pengvin-xr hello_xr")
            .unwrap_or_else(|e| fail(e));
    let props = xr_instance.properties().unwrap_or_else(|r| {
        fail(pengvin_xr::XrError::from_call("xrGetInstanceProperties", r))
    });
    println!("runtime: {} {}", props.runtime_name, props.runtime_version);
    println!(
        "extensions: {} enabled out of {} wanted: {}",
        enabled.len(),
        pengvin_xr::WANTED_EXTENSIONS.len(),
        enabled.join(", ")
    );

    let system = pengvin_xr::instance::head_mounted_display(&xr_instance).unwrap_or_else(|e| fail(e));

    let views = pengvin_xr::views::configuration_views(&xr_instance, system).unwrap_or_else(|e| fail(e));
    for (i, v) in views.iter().enumerate() {
        println!(
            "views: eye {i}: {}x{} recommended, max {}x{}, {} recommended samples (max {})",
            v.recommended_image_rect_width,
            v.recommended_image_rect_height,
            v.max_image_rect_width,
            v.max_image_rect_height,
            v.recommended_swapchain_sample_count,
            v.max_swapchain_sample_count,
        );
    }

    if args.list_only {
        println!("session state: skipped (--list-only)");
        println!("frames submitted: 0, predicted period: n/a ms (--list-only)");
        return;
    }

    // --- Vulkan instance/device through the runtime (XR_KHR_vulkan_enable2) ---
    let vk_entry = unsafe { ash::Entry::load() }.unwrap_or_else(|e| {
        eprintln!("hello_xr: FAILED: loading libvulkan.so.1: {e}");
        std::process::exit(1)
    });
    let reqs = pengvin_xr::vulkan::requirements(&xr_instance, system).unwrap_or_else(|e| fail(e));
    println!(
        "vulkan requirements: runtime wants {}..={}",
        reqs.min_api_version_supported, reqs.max_api_version_supported
    );

    let declared_api = parse_vk_api(&args.vk_api);
    println!(
        "vulkan: declaring apiVersion {}.{}.{} (--vk-api {})",
        vk::api_version_major(declared_api),
        vk::api_version_minor(declared_api),
        vk::api_version_patch(declared_api),
        args.vk_api
    );
    let app_info = vk::ApplicationInfo::default()
        .application_name(c"pengvin-xr hello_xr")
        .api_version(declared_api);
    let vk_instance_ci = vk::InstanceCreateInfo::default().application_info(&app_info);
    let get_instance_proc_addr = vk_entry.static_fn().get_instance_proc_addr;
    let vk_instance_handle = unsafe {
        pengvin_xr::vulkan::create_instance(&xr_instance, system, get_instance_proc_addr, &vk_instance_ci)
    }
    .unwrap_or_else(|e| fail(e));
    // SAFETY: `vk_instance_handle` was just created by the runtime above, through
    // the same loader `vk_entry` dlopened.
    let vk_instance = unsafe {
        ash::Instance::load(vk_entry.static_fn(), vk_instance_handle)
    };
    println!("vulkan: instance created through xrCreateVulkanInstanceKHR");

    let physical_device = unsafe {
        pengvin_xr::vulkan::graphics_device(&xr_instance, system, vk_instance_handle)
    }
    .unwrap_or_else(|e| fail(e));
    let props = unsafe { vk_instance.get_physical_device_properties(physical_device) };
    let gpu_name = unsafe { std::ffi::CStr::from_ptr(props.device_name.as_ptr()) }.to_string_lossy();
    println!("vulkan: physical device from xrGetVulkanGraphicsDevice2KHR: {gpu_name}");

    let queue_family_index = unsafe { vk_instance.get_physical_device_queue_family_properties(physical_device) }
        .iter()
        .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
        .unwrap_or_else(|| {
            eprintln!("hello_xr: FAILED: no graphics queue family on the OpenXR-chosen physical device");
            std::process::exit(1)
        }) as u32;
    let queue_priorities = [1.0f32];
    let queue_ci = [vk::DeviceQueueCreateInfo::default()
        .queue_family_index(queue_family_index)
        .queue_priorities(&queue_priorities)];
    let vk_device_ci = vk::DeviceCreateInfo::default().queue_create_infos(&queue_ci);
    let vk_device_handle = unsafe {
        pengvin_xr::vulkan::create_device(
            &xr_instance,
            system,
            get_instance_proc_addr,
            physical_device,
            &vk_device_ci,
        )
    }
    .unwrap_or_else(|e| fail(e));
    // SAFETY: `vk_device_handle` was just created by the runtime above.
    let vk_device = unsafe { ash::Device::load(vk_instance.fp_v1_0(), vk_device_handle) };
    println!("vulkan: device created through xrCreateVulkanDeviceKHR");
    let queue = unsafe { vk_device.get_device_queue(queue_family_index, 0) };

    // --- Session, reference space, state machine ---
    let (session, mut frame_wait, mut frame_stream) = pengvin_xr::session::create::<openxr::Vulkan>(
        &xr_instance,
        system,
        &openxr::vulkan::SessionCreateInfo {
            instance: vk_instance_handle.as_raw() as openxr::sys::platform::VkInstance,
            physical_device: physical_device.as_raw() as openxr::sys::platform::VkPhysicalDevice,
            device: vk_device_handle.as_raw() as openxr::sys::platform::VkDevice,
            queue_family_index,
            queue_index: 0,
        },
    )
    .unwrap_or_else(|e| fail(e));
    println!("session state: created (IDLE)");

    let space = pengvin_xr::session::create_reference_space(&session, openxr::ReferenceSpaceType::LOCAL)
        .unwrap_or_else(|e| fail(e));

    let formats =
        pengvin_xr::swapchain::formats::<openxr::Vulkan>(&session).unwrap_or_else(|e| fail(e));
    println!(
        "swapchain formats: {} offered: {:?}",
        formats.len(),
        formats.iter().take(8).collect::<Vec<_>>()
    );

    let mut refresh_rates: Vec<f32>;
    if xr_instance.exts().fb_display_refresh_rate.is_some() {
        refresh_rates = pengvin_xr::refresh::supported_rates(&session).unwrap_or_else(|e| fail(e));
        println!("refresh rates: {refresh_rates:?} Hz offered");
        let requested_rate =
            pengvin_xr::refresh::request_highest_up_to_120(&session, &refresh_rates).unwrap_or_else(|e| fail(e));
        println!("refresh rates: requested {requested_rate} Hz");
    } else {
        refresh_rates = Vec::new();
        println!("refresh rates: XR_FB_display_refresh_rate not enabled, skipping");
    }
    let _ = &mut refresh_rates;

    let mut state_machine = SessionStateMachine::new();
    let blend_modes = xr_instance
        .enumerate_environment_blend_modes(system, pengvin_xr::views::VIEW_TYPE)
        .unwrap_or_else(|r| fail(pengvin_xr::XrError::from_call("xrEnumerateEnvironmentBlendModes", r)));
    let blend_mode = blend_modes[0];

    let format = vk::Format::R8G8B8A8_SRGB.as_raw() as u32;
    let colour_format = *formats.iter().find(|&&f| f == format).unwrap_or(&formats[0]);
    let eye_colours = [[0.8, 0.2, 0.2, 1.0_f32], [0.2, 0.2, 0.8, 1.0]]; // left red, right blue
    let mut swapchains: Vec<openxr::Swapchain<openxr::Vulkan>> = Vec::new();
    let mut extents: Vec<openxr::Extent2Di> = Vec::new();

    let deadline = Instant::now() + Duration::from_secs(args.seconds);
    let mut frames_submitted: u64 = 0;
    let mut event_storage = openxr::EventDataBuffer::new();
    let mut last_period = openxr::Duration::from_nanos(0);

    'main_loop: loop {
        while let Some(event) = xr_instance.poll_event(&mut event_storage).unwrap_or_else(|r| {
            fail(pengvin_xr::XrError::from_call("xrPollEvent", r))
        }) {
            use openxr::Event::*;
            match event {
                SessionStateChanged(e) => {
                    let state = pengvin_xr::SessionState::from(e.state());
                    println!("session state: {state:?}");
                    match state_machine.on_state_changed(state) {
                        Action::BeginSession => {
                            session
                                .begin(pengvin_xr::views::VIEW_TYPE)
                                .unwrap_or_else(|r| fail(pengvin_xr::XrError::from_call("xrBeginSession", r)));
                        }
                        Action::EndSession => {
                            session.end().unwrap_or_else(|r| {
                                fail(pengvin_xr::XrError::from_call("xrEndSession", r))
                            });
                        }
                        Action::Exit => break 'main_loop,
                        Action::None => {}
                    }
                }
                InstanceLossPending(_) => break 'main_loop,
                _ => {}
            }
        }

        if !state_machine.should_render() {
            if Instant::now() > deadline && state_machine.state() == pengvin_xr::SessionState::Unknown {
                // The runtime never moved us to READY within the time budget
                // (e.g. a headless/CI-only runtime): stop waiting.
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if Instant::now() > deadline {
            match session.request_exit() {
                Ok(()) => {}
                Err(openxr::sys::Result::ERROR_SESSION_NOT_RUNNING) => break,
                Err(r) => fail(pengvin_xr::XrError::from_call("xrRequestExitSession", r)),
            }
        }

        let frame_state = pengvin_xr::frame::wait(&mut frame_wait).unwrap_or_else(|e| fail(e));
        last_period = frame_state.predicted_display_period;
        pengvin_xr::frame::begin(&mut frame_stream).unwrap_or_else(|e| fail(e));

        if !frame_state.should_render {
            pengvin_xr::frame::end_empty(&mut frame_stream, &frame_state, blend_mode)
                .unwrap_or_else(|e| fail(e));
            continue;
        }

        if swapchains.is_empty() {
            for (i, v) in views.iter().enumerate() {
                let sc = pengvin_xr::swapchain::create_single_eye::<openxr::Vulkan>(
                    &session,
                    colour_format,
                    v.recommended_image_rect_width,
                    v.recommended_image_rect_height,
                    openxr::SwapchainUsageFlags::COLOR_ATTACHMENT | openxr::SwapchainUsageFlags::TRANSFER_DST,
                )
                .unwrap_or_else(|e| fail(e));
                println!(
                    "swapchain: eye {i} {}x{} format {}",
                    v.recommended_image_rect_width, v.recommended_image_rect_height, colour_format
                );
                swapchains.push(sc);
                extents.push(openxr::Extent2Di {
                    width: v.recommended_image_rect_width as i32,
                    height: v.recommended_image_rect_height as i32,
                });
            }
        }

        let (_flags, located_views) =
            pengvin_xr::views::locate(&session, frame_state.predicted_display_time, &space)
                .unwrap_or_else(|e| fail(e));

        let cmd_pool = unsafe {
            vk_device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(queue_family_index)
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            )
        }
        .expect("vkCreateCommandPool");
        let cmd = unsafe {
            vk_device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(cmd_pool)
                    .command_buffer_count(1),
            )
        }
        .expect("vkAllocateCommandBuffers")[0];

        unsafe {
            vk_device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default()).expect("vkBeginCommandBuffer");
        }
        for (eye, sc) in swapchains.iter_mut().enumerate() {
            let image_index = sc.acquire_image().unwrap_or_else(|r| {
                fail(pengvin_xr::XrError::from_call("xrAcquireSwapchainImage", r))
            });
            sc.wait_image(openxr::Duration::INFINITE).unwrap_or_else(|r| {
                fail(pengvin_xr::XrError::from_call("xrWaitSwapchainImage", r))
            });
            let images = sc.enumerate_images().unwrap_or_else(|r| {
                fail(pengvin_xr::XrError::from_call("xrEnumerateSwapchainImages", r))
            });
            let image = vk::Image::from_raw(images[image_index as usize]);

            unsafe {
                let barrier_to_clear = vk::ImageMemoryBarrier::default()
                    .image(image)
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    });
                vk_device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier_to_clear],
                );
                let c = eye_colours[eye % eye_colours.len()];
                vk_device.cmd_clear_color_image(
                    cmd,
                    image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &vk::ClearColorValue { float32: c },
                    &[vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    }],
                );
                let barrier_to_present = vk::ImageMemoryBarrier::default()
                    .image(image)
                    .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    });
                vk_device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier_to_present],
                );
            }
        }
        unsafe {
            vk_device.end_command_buffer(cmd).expect("vkEndCommandBuffer");
            vk_device
                .queue_submit(queue, &[vk::SubmitInfo::default().command_buffers(&[cmd])], vk::Fence::null())
                .expect("vkQueueSubmit");
            vk_device.queue_wait_idle(queue).expect("vkQueueWaitIdle");
        }
        for sc in &mut swapchains {
            sc.release_image().unwrap_or_else(|r| {
                fail(pengvin_xr::XrError::from_call("xrReleaseSwapchainImage", r))
            });
        }
        unsafe {
            vk_device.free_command_buffers(cmd_pool, &[cmd]);
            vk_device.destroy_command_pool(cmd_pool, None);
        }

        let swapchain_refs: Vec<&openxr::Swapchain<openxr::Vulkan>> = swapchains.iter().collect();
        pengvin_xr::frame::end_projection(
            &mut frame_stream,
            &frame_state,
            blend_mode,
            &space,
            &located_views,
            &swapchain_refs,
            &extents,
            &[],
        )
        .unwrap_or_else(|e| fail(e));
        frames_submitted += 1;
    }

    println!(
        "frames submitted: {frames_submitted}, predicted period: {:.3} ms",
        last_period.as_nanos() as f64 / 1_000_000.0
    );

    // OpenXR must be allowed to clean up before Vulkan resources it could touch
    // are destroyed, so drop its handles first (same ordering as the openxr
    // crate's own Vulkan example).
    drop(swapchains);
    drop(space);
    drop((frame_wait, frame_stream, session));
    drop(xr_instance);
    unsafe {
        vk_device.destroy_device(None);
        vk_instance.destroy_instance(None);
    }
}
