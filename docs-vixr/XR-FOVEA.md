# Sharpness in the headset (`[vr] view_deg`, `[vr] eye_density`, `[vr] inset`)

## A lower view (`view_deg`)

The title draws one flat picture of the whole view, and a flat picture spends most of its pixels at its edges: the wider the view, the
fewer are left for the middle. `view_deg` shows less of the headset's height (90 of about 110 degrees by default). The title draws as
many pixels as before, so all of them lie closer; the eyes' pictures keep their number of pixels too and get finer with them.

Pixels a degree in the middle, output 3840x2560 with FSR 4 "performance":

| `view_deg` | drawn | upscaled | finer part, at most | the eye's picture holds |
|---|---|---|---|---|
| 0 (111.6 degrees drawn) | 7.6 | 15.2 | 22.8 | 18.3 |
| 90 | 11.2 | 22.3 | 33.5 | 22.5 |

The lower view alone costs no frame rate and no memory (44.5 and 45.9 pairs/s, one run each).
The price is the view: about 10 degrees above and 10
below are dark, with a soft edge, and 3 at the outer sides. 

**With the finer part on, draw more and upscale less.** The rest of the picture need not be fine where nobody looks. The finer part at three times the
drawn density; one run each, head still:

| view, output, FSR 4 mode | drawn, px/degree | rest, upscaled | finer part | pairs/s | memory, GiB |
|---|---|---|---|---|---|
| whole, 3840x2560 performance | 7.6 | 15.2 | 22.8 | 44.5 | 13.74 |
| 90, 3840x2560 performance | 11.2 | 22.3 | 33.5 | 42.7 | 13.38 |
| **90, 3072x2048 quality** | 11.9 | 17.9 | 35.6 | 44.8 | 13.51 |
| 90, 3360x2240 quality | 13.0 | 19.5 | 39.1 | 42.0 | 13.72 |
| 90, 3840x2560 quality | 14.9 | 22.3 | 44.7 | 37.6 | 14.27 |

The first and the bold row back to back, twice: detail in an eye's picture x1.3 to 1.4 at 5 to 7.5 cycles a degree, x1.4 to 1.6 at 7.5 to 10, x1.8 to 2.0 at
10 to 13, at 42.4 against 44.1 and 40.5 against 41.9 pairs/s. Flat play at 4K draws 24.7 and upscales to 37 pixels a degree: it is still finer.

`test_lens` gives a simulated headset a Steam Frame's angles and picture sizes, for
such measurements.

## The eyes' pictures (`eye_density`)

The last picture made here is each eye's own, warped from the finished one and handed to SteamVR. SteamVR asks a size of it (3036 x 3036 for a Steam
Frame), which with `view_deg` 90 is 22.5 pixels a degree straight ahead. A Steam Frame's panel holds about 27.5, so a size asked for by the
runtime is a loss that nothing after it makes good. `eye_density` sets the pixels a degree instead: 27.5 by default, which is 4268 x 3180.

- **What a streamed headset gets of it.** SteamVR 2.19 sends four tiles of 1088 x 1088: per eye a wide one, and a sharp one where the eyes look. Read from
  its compositor's code and shaders: the sharp one is cut from the eye's picture pixel for pixel. So a denser picture arrives as dense, over a
  smaller part of the view: about 46 degrees at 22.5, 38 at 27.5. Not measured in a headset.
- **A second layer for the finer part** would gain nothing there: the tile is cut at the main picture's density.
- It follows the menu at once: the images have room for 27.5, or for what was asked at the start if that is more, and a corner of them is used for less.
- `eye_compare_s` shows SteamVR's size and this one in turn.
- **Measured** on a simulated headset, both sizes in turn in one run (two places, two pairs of captures): the detail of 10 to 13 cycles a degree is x1.24 to
  1.34 as strong in the eye's picture, 7.5 to 10 x1.04 to 1.09. A model of the headset's own last resampling keeps x1.16 to 1.33 and x1.16 to 1.25.
  It costs 51.8 to 49.9 pairs/s.

- **Half as dense outside the box (`eye_outer`).** The wide tile of the video holds about 10 pixels a degree and the title's picture there about 18, so
  outside the sharp box and a little round it one ray of the warp makes four pixels. In the headset's sharp tile nothing changes as long as the box follows the eyes.
- **The picture's edge (`edge_fill`).** The title's camera is pitched to the middle of the eyes' height and the head turns while a frame is made, so one side of the
  eye's picture can end short of the view. There the picture is shown mirrored, up to a quarter of its size; the soft dark edge stays with the eye.

## Before the upscaler (`clean_colour`)

A small pass gives every upscaler a copy of the title's colour without values that are no number, infinite or negative, and logs once a second how many a
frame there were. With `spark_limit` a single pixel far brighter than all eight round it is held to so many times the brightest of them.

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
| `eye_density` | pixels a degree in the eyes' pictures straight ahead; 0 is the size the runtime asks for |
| `eye_compare_s` | that size and `eye_density` in turn, seconds each |
| `eye_outer` | half that density outside the box; `eye_outer_compare_s` shows both in turn |
| `edge_fill` | the picture's edge mirrored where nothing was drawn, in place of black |
| `clean_colour`, `spark_limit` | broken values and lone sparks taken out before the upscaler |
| `picture_compare_s` | with and without the last two rows in turn |
| `inset` | on or off; on by default |
| `inset_deg` | width of the box, degrees at the middle of the view |
| `inset_density` | pixels a degree at the middle; at most 3 times what the title draws, whatever is asked |
| `inset_blend_deg` | the soft edge |
| `inset_gaze` | follow the eyes; on by default |
| `inset_compare_s` | with and without it in turn, for a look at the difference |

Log lines: `vr.inset: an upscaler for the box` (the densities), `vr.inset: per second` (moves, resets, the gaze's age),
`vr.inset: the first shown`.
