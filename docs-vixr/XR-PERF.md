# Frame rate of the headset path

Status: measured on one desktop card with a streaming headset at 90 Hz, unless marked otherwise. The card's video
encoder was faulty during all of it (section 1) but the runs marked "healthy stream", so no other number here is the
headset's best case. The spread between
two equal runs is about 3 pairs/s; smaller differences say nothing.

## 1. First check the video stream

Every `xrWaitFrame` stall of 25 to 60 ms (about 7 a second) came from the streaming driver, not from the title: it
waited for the video encoder. The signs, all outside this repository:

- the streaming driver logs `Couldn't find a backbuffer to use! Waiting...`, and `EncodeSlow` as the cause;
- its count of frames per 15 s is near 800, where 90 Hz gives 1350, also with no application running;
- a bare OpenXR loop does not reach 90 frames/s either, and other users of the encoder stall at the same beat.

In that state no setting here gives more than about 50 frames/s in the headset. A restart of the VR runtime did not
clear it. After a restart of the machine the count was 1350 again.

## 2. What the settings bring

| Settings (3840x2560 unless named) | Pairs/s, by stop | Memory, GiB |
|---|---|---|
| `balanced`, latency 1, new warp | 43 / 41 / 42 / 43 | 14.7 |
| `performance`, latency 2, new warp | 40 / 43 / 43 / 43 | 14.1 |
| 2880x1920 `quality`, latency 2, new warp | 46 / 44 / 44 / 45 | 13.5 |
| `balanced`, latency 2, `pacing=refresh`, drawn / shown | 46 / 35, 47 / 28, 55 / 32 | 14.8 |
| `performance`, latency 2, `pacing=refresh`, drawn / shown | 51 / 38, 51 / 30, 58 / 34 | 14.6 |

With the healthy stream, one run each, 3840x2560 `performance`, latency 2:

| Pacing | Stop 1 | 2 | 3 | 4 |
|---|---|---|---|---|
| `title`, pairs/s | 40 | 46 | not reached | not reached |
| `refresh`, different pairs shown/s | 36 | 39 | 43 | 49 |
| `refresh`, headset frames/s | 89 | 88 | 86 | 79 |

The card is now the limit: 94 to 98 % busy with `title`, and `xrWaitFrame` no longer waits. Memory stood at 14.9 GiB
with `title` and up to 15.1 with `refresh`, of 16.

- **`performance` looks like `balanced` at this output size**: the same energy in every band of fine detail (within
  the change from moment to moment), with 27 % fewer pixels rendered. Its gain only shows when the headset does not
  hold the title back: 51 instead of 46 pairs drawn.
- **The output size carries the sharpness.** From the same 1920x1280 rendered pixels, 3840x2560 has about twice the
  energy of 2880x1920 in the fine bands, and façades and edges are visibly crisper. It costs about 3 pairs/s.
- The wide field of view costs nothing measurable. Half the rendered pixels brings 13 %.

## 3. `vr.pacing = "refresh"` (experimental)

By default each present of the title is one frame of the headset and waits for it. With `refresh`, a thread runs the
runtime's frames at the headset's rate and shows the newest finished pair again until there is another, with the poses
it was drawn for. The title only draws.

- A pair is handed over when the card has reached its timeline point. Every pair in flight has swapchains of its own,
  because a runtime lets only one image of a swapchain be waited for and not yet released.
- The session stays on the graphics queue. **A compute queue hung the card**: a runtime recorded graphics commands
  for it. The runs above still used that queue; the version on the graphics queue has only been compiled.
- `vr.pacer: per second` logs what the headset gets: `shown_per_s` and `shown_gaps`. `pairs_per_s` counts drawn pairs.
- With the slow encoder, fewer different pairs reach the headset than with `title` (30 to 38 against 40 to 43): those
  made during a stall are passed over. With the healthy stream nearly all are shown (at most 1.4 a second passed over).
- **Where a runtime waits matters.** With the healthy stream the tested one returns from `xrWaitFrame` at once and
  waits inside `xrBeginFrame`/`xrEndFrame`, which need the title's own queue: the thread held it for 11.0 of every
  11.1 ms, and the title drew 1.2 pairs/s. The thread now sleeps through most of that wait first (`slept_ms` in the log).
  It still holds the queue for 4 to 9 ms a frame, which is the likely reason that `title` draws a few pairs more.

## 4. The warp

The search for depth steps now runs only where the depth steps; elsewhere the shift is solved directly. The picture is
identical to the old one's on the reference scene. Offline on another card: 1.91 to 1.60 ms with near things, 1.59 to
0.85 ms with far ones.

`vr.lens_mask` and `vr.camera_fov = "lens"` need the lens outline of `XR_KHR_visibility_mask`. The runtime tested
offers the extension but returns an empty mesh of every kind, so there they change nothing. `vr.eye_scale` makes the
eyes' images smaller.

## 5. Why there is no gaze inset

An inset would put a dense upscaled region over a coarse wide view. The table bounds its gain: dense everywhere costs
only about 3 pairs/s more than coarse everywhere, and the inset's own upscaling pass comes off that. It also cannot add
detail beyond the rendered pixels without a second render. So it is not built, with or without eye tracking. If a
healthy stream leaves the title limited by the card, an output of 4608x3072 at `performance` is the simpler next test:
its density matches the eye image.

Depth submission (`XR_KHR_composition_layer_depth`) is not built either: the tested runtime takes the depth, but its
compositor reprojects with it only under a setting (`depthReprojection`) that it does not ship.

## 6. Tracing

`vr.frame_trace = true` logs every frame as `others+wait+images+record+end/period/moved`, in tenths of a millisecond.

## 7. Ending

A title that dies while a thread of its own is inside the runtime can take the compositor with it: twice the compositor
aborted two seconds after a run ended ("pthreads futex robust_list is corrupt"). Two things were wrong here. The title
got the end signal twice, from outside and passed on by its launcher, and took the second as "die at once"; signals
within half a second now count as one. And the session was never ended; now whoever runs the frame loop ends it before
the process goes. One run with both ended with the session left in order and the compositor alive. That is one run: that it
cures the abort is likely, not proven.
