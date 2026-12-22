# First picture through OpenXR

X1 and X2 are wired for a head-locked test. No title or headset run was possible here.
Start with [the staged run plan](RUN-PLAN-XR.md). A successful frame submission alone
cannot establish that the compositor displayed good stereo.

## Settings and logs

| `[vr]` | Window | Headset |
|---|---|---|
| `openxr = "off"` (default) | Unchanged, including existing flat late-split modes | No loader call |
| `openxr = "on"`, `late_split = "off"` (default split) | Centre | X1, empty layers |
| `openxr = "on"`, `late_split = "sbs"` | Centre | X2, one stereo projection per eligible present |

With XR on, `eye2` and `wiggle` also give X1 only. Use those diagnostics with XR off.
Set `late_split_ipd_mm` to 0 for the headset's own eye distance (default 63). The shift clamp
`late_split_max_px` is in centre pixels (96, hard limit 256). Use `late_split_holes = "mark"`
for magenta misses or `"fill"` for the far-side estimate. Keep frame generation off.

- `vr.openxr: Vulkan versions` shows the host API and runtime range. The earlier smoke log
  reported a tested maximum of 1.2. The host needs at least 1.3. We enforce the minimum,
  retain PengVIn's version and let the runtime accept or reject the creation calls.
- `session created on host Vulkan device` includes queue family and index. Watch
  `vr.openxr: state` through Ready, Synchronized, Visible and Focused.
- `vr.openxr: per second` counts window presents reaching the hook, successful waits,
  empty ends, presents without a 3D picture (`flat`, `lost`), invalid views and accepted pairs over the reporting interval.
  `wait_ms` is mean CPU time in xrWaitFrame. `period_ms` is the runtime's predicted period
  (about 11.11 at 90 Hz). Compare `pairs_per_s` with the 60-pair goal, independently of refresh.
  Reporting requires ongoing presents. X1 should have empty ends and zero pairs.
- X2 logs two `eye swapchain` lines and two `first eye warp` lines (sigma -1 then +1,
  source, active depth, eye size, source rectangle, transfer, vertical FOV and shift factor).
  `flat` counts presents for which the title drew no 3D: menus, loading, the moment a place is loaded (about 1000 at the
  start of a run and 100 at the first loading screen, then none). `lost` counts 3D frames whose depth copy did not reach
  their present, which is a defect. Both were one number, `missing`, before. `refreshes` counts the pairs shown 1, 2, 3 and
  4 or more refreshes after the one before by the runtime's predicted display times, `gaps` the same by the time that
  really passed, `gap_most_ms` the longest. `invalid` means the runtime didn't supply two valid poses.
- `vr.openxr: continuing flat` gives the first binding/session failure, exit or timeout
  (15 s of presents without Ready). No retry loop. A failed depth allocation logs
  `depth copy unavailable` and leaves empty submissions. The mirror stays centred.

## Device and frame order

The fork already wraps XR_KHR_vulkan_enable2. It passes PengVIn's own loader entry and
creation structures, including its feature chains, through those calls. This avoids
managing extension name storage, duplicate removal and retries around the optional
Vulkan layer. The host GPU must match the runtime selection. On failure the host can
still create its own instance or device. Shader workers and identity probes stay flat.
The example releases both swapchains and the space before the last session owners,
then destroys Vulkan. It also clears both images in one command buffer with transfer usage.

SteamVR uses abstract Unix sockets. The stock private network namespace hides them.
With XR enabled, the launcher variant must already filter network sockets and io_uring.
The two workers check seccomp and EACCES for IPv4, IPv6, netlink and ring creation,
then stack a Unix-only socket filter before starting threads. Otherwise normal namespace
isolation applies. Winsock still refuses outside loopback isolation. This launcher
exposes other abstract Unix services including X11. Use a trusted desktop session.
The run plan keeps the stock launcher and its default isolation intact.

1. At the upscaler, reuse PengVIn's frame-generation ring logic for depth alone.
   Copy in the title command list, carry the projection alongside it and pair by enqueue
   order, command generation and title frame. Wait for the producer timeline on the GPU.
   The list and present slot hold the copy through retirement. Never sample a global
   last depth or save a pointer to a title render target for later.
2. PresentX hands work to a queue worker. After the window fence and acquire, that
   worker polls events, waits outside the graphics queue lock, begins a frame and locates
   both views at predicted display time in VIEW space. No new simulation-thread wait
   or pacing policy. The existing flip wait can still propagate compositor backpressure.
   Suspended window presentation also suspends XR. No independent 90 Hz render thread.
3. Both passes read the same first scene plane and copied depth. The title still shades
   once. Map each eye's signed tangent bounds onto the symmetric centre projection,
   with source focal length from the upscaler. Search the centre row at signed half-IPD.
   Uncovered rays stay black. A narrow title FOV may look like a small floating picture.
   No FOV override, edge stretch or invented peripheral detail. Assumes parallel eye axes.
4. Decode PQ/BT.2020 or sRGB to linear SDR, then blit each result to an sRGB swapchain.
   One RGBA16F scratch is reused serially. The cap is 3072 now, see [XR-QUALITY.md](XR-QUALITY.md). At the earlier 2048 it cost at most
   32 MiB for square eyes, plus 16 MiB per square runtime image and, for six R32 depth
   slots at 2.06 MP, about 47 MiB. Runtime image count and transient replacement vary.
   Separate UI and host overlays remain on the mirror. Baked UI can warp.
5. The same graphics submission carries eyes and window. Return images in
   COLOR_ATTACHMENT_OPTIMAL after submission, then end with the same two poses and FOVs
   under the queue lock. No per-frame queue idle. Suppressed frames, missing inputs
   and invalid poses end empty. Failed recording/submission cannot submit a partial pair.

## X3 needs a verified gameplay camera hook

The first-person hooks change selection, fades and offsets. The script hook reads the
last rendered camera for frame generation. The flight setters require a scripted camera
handle. The route's relative heading/pitch call gives no verified absolute basis, roll
or finalize ordering. Using any of these as a gameplay pose risks drift or camera takeover.

Find the per-build pre-finalize call after gameplay look/bob and before culling and
view-projection construction. Verify bytes, ABI, active first-person guard, basis and
position fields, FOV units and restoration or overwrite on the next tick. Sample LOCAL
relative to a recentered neutral pose for that frame, map XR axes (right, up, back) to
title (right, forward, up) as (x, -z, y), compose with the unmodified gameplay basis,
and scale translation by metres per unit. Widen the centre frustum to cover both eyes.
Carry the actual render pose, projection and frame identity to present. Submit in LOCAL
using that pose, never a fresh head pose paired with older pixels. Verify yaw, pitch,
roll, recenter, cutscenes and tracking loss before enabling translation.

## Second opinion on the stereo method

Keep the split for the first picture. At 60 pairs the budget is 16.67 ms. The estimated
17.9 ms for two full views already exceeds it. Multiview can share traversal and some
vertex cost, but screen lighting, ray queries and temporal histories still need eye-specific
data. Replay adds work to 8.6 ms of summed recording and 3.3 ms of submission. Those
times overlap the 10.9 ms simulation and 9.1 ms GPU work. Don't add them as elapsed time.
At 4K the measured 0.7 GiB spare also argues against duplicating full render targets.

First try a small previous **centre** colour/depth history for holes, reprojected with motion
and camera transforms, with depth rejection and reset on cuts. It supplies real samples only
where motion previously exposed background. Synthetic other-eye history cannot reveal new
surfaces. For guaranteed new samples, replay opaque geometry behind near silhouettes into
masked eye tiles and shade just the uncovered pixels. Near objects alone miss the background.
Depth-only identifies visibility but supplies no colour. Measure tile coverage before replay.

Start with a visibility mask early-out and coarser peripheral warp/upscale sampling. That saves
the long depth search in the new pass. Next test a gaze-centred full-rate box with conservative
edges. The stubbed shading-rate calls in d3d12x/list.rs need Vulkan rate attachment support
and pipeline integration. That targets pixel shading, leaving compute lighting, RT and the
CPU floor intact. No runtime quad-view or foveation path is assumed.
