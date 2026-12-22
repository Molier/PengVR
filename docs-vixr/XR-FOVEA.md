# The finer middle (`[vr] inset`)

The headset's view is one wide picture. Spread over about 110 degrees of height, the upscaled picture has fewer pixels a
degree than the eyes' pictures hold, and the title draws half of those. `inset` upscales one part of it a second time,
finer: the middle of the view, or where the wearer looks.

```text
title's list   title's upscaling, whole picture
               crop of the same inputs round the look  ->  a second FSR 4 context, up to 3 times as fine
               the title's own upscaled pixels round the box are kept
               all of it goes with the frame's depth copy, which names the frame
title          its post: tone curve, grading, bloom. The box is not in it
present        inset_post.comp: the finished picture plus the box's extra detail, times the local slope from the picture
               before the post to the one after it
               late_split.comp: an eye pixel in the box reads it, over a soft edge; the rest reads the picture as before
```

- **It draws nothing more.** The title still shades as many pixels as before; the second upscaling collects earlier frames'
  samples on a finer grid. A still or slowly moving view gains most. For more shaded pixels raise `display.upscaler_quality`.
- **The box moves** in steps that are whole pixels of what is made, and rests while the look stays near its middle. Its move is
  added to the motion vectors, so history is kept; only a jump over 60 % of the box starts it anew.
- **Where the post is no function of a place's own colour** (depth of field, motion blur) the slope goes to nothing and the
  finished picture stays as it was.
- **The eyes.** `inset_gaze` moves the box with `XR_EXT_eye_gaze_interaction`, through the filter of `vixr_core::fovea::gaze`: held
  through a blink, back to the middle when it is lost. No gaze from a worn headset has been seen by this code yet: the default is
  off. `gaze_log` writes what the runtime tells.
- **Measured in the title** (RX 9070 XT, 3840x2560 performance, head still, one run each): 49.2 pairs/s without it and 49.1 with it, 0.36 GiB
  more memory. The finest detail in the middle of an eye's picture is 1.5 to 2 times as strong, and no edge of the box is seen. It is still
  softer than flat play at 4K, which draws about 25 pixels a degree where this view draws 7.6.
- **A narrow lens** (a scene, a zoom) gets no box where the title's own upscaling is as fine already; the context is kept for after it.
- Only with AMD's upscaler. With DLSS or XeSS, or where the finished picture has another size than the upscaled one, there is no
  box and one warning in the log.

| Setting | What |
|---|---|
| `inset` | on or off; on by default |
| `inset_deg` | width of the box, degrees at the middle of the view |
| `inset_density` | pixels a degree at the middle; at most 3 times what the title draws |
| `inset_blend_deg` | the soft edge |
| `inset_gaze` | follow the eyes |
| `inset_compare_s` | with and without it in turn, for a look at the difference |

Log lines: `vr.inset: an upscaler for the box` (the densities), `vr.inset: per second` (moves, resets, the gaze's age),
`vr.inset: the first shown`.
