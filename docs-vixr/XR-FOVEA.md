# Sharpness in the headset (`[vr] view_deg`, `[vr] inset`)

## A lower view (`view_deg`)

The title draws one flat picture of the whole view, and a flat picture spends most of its pixels at its edges: the wider the view, the
fewer are left for the middle. `view_deg` shows less of the headset's height (90 of about 110 degrees by default). The title draws as
many pixels as before, so all of them lie closer; the eyes' pictures keep their number of pixels too and get finer with them.

Pixels a degree in the middle, output 3840x2560 with FSR 4 "performance":

| `view_deg` | drawn | upscaled | finer part, at most | the eye's picture holds |
|---|---|---|---|---|
| 0 (111.6 degrees drawn) | 7.6 | 15.2 | 22.8 | 18.3 |
| 90 | 11.2 | 22.3 | 33.5 | 22.5 |

The lower view alone costs no frame rate and no memory; with the finer part at three times the drawn density over it, 42.7 pairs/s against
44.5 before (one run each). The detail of an eye's picture against flat play at 4K, at the same angles, goes from 0.63 to 0.89 at 5 to 7.5
cycles a degree and from 0.34 to 0.62 at 7.5 to 10. The price is the view: about 10 degrees above and 10
below are dark, with a soft edge, and 3 at the outer sides. `test_lens` gives a simulated headset a Steam Frame's angles and picture sizes, for
such measurements.

## The finer part (`inset`)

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
  through a blink, back to the middle when it is lost. Seen working in a worn Steam Frame: a look every frame, 3 to 8 ms old when it is
  used, the box moved 2 to 4 times a second. On by default. `gaze_log` writes what the runtime tells.
- **Measured in the title** (RX 9070 XT, 3840x2560 performance, head still, one run each): 49.2 pairs/s without it and 49.1 with it, 0.36 GiB
  more memory. The finest detail in the middle of an eye's picture is 1.5 to 2 times as strong, and no edge of the box is seen. It is still
  softer than flat play at 4K, which draws about 25 pixels a degree where this view draws 7.6.
- **A narrow lens** (a scene, a zoom) gets no box where the title's own upscaling is as fine already; the context is kept for after it.
- Only with AMD's upscaler. With DLSS or XeSS, or where the finished picture has another size than the upscaled one, there is no
  box and one warning in the log.

| Setting | What |
|---|---|
| `view_deg` | how much of the headset's height is drawn and shown; 0 is all |
| `inset` | on or off; on by default |
| `inset_deg` | width of the box, degrees at the middle of the view |
| `inset_density` | pixels a degree at the middle; at most 3 times what the title draws, whatever is asked |
| `inset_blend_deg` | the soft edge |
| `inset_gaze` | follow the eyes; on by default |
| `inset_compare_s` | with and without it in turn, for a look at the difference |

Log lines: `vr.inset: an upscaler for the box` (the densities), `vr.inset: per second` (moves, resets, the gaze's age),
`vr.inset: the first shown`.
