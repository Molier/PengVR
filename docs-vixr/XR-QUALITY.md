# Picture quality of the headset path

Status: sections 1 to 6 were written before the first run with these settings; its eye images are measured in
section 7. The rim fix described there has run on a desktop GPU with a synthetic scene, not yet with the title or a
headset. "Measured" means an earlier run; everything else is arithmetic or a reading of the code.

## 1. Settings to use

```bash
quality=(--set display.output=3840x2560 --set display.upscaler=fsr4 --set display.upscaler_quality=balanced
         --set display.hdr=false --set display.frame_generation=off --set display.vsync=false
         --set display.frame_interval=0 --set title.first_person=true
         --set vr.openxr=on --set vr.late_split=sbs --set vr.late_split_ipd_mm=0 --set vr.late_split_max_px=96
         --set vr.late_split_holes=fill --set vr.camera_fov=whole --set vr.camera_margin_deg=1
         --set vr.head_pose=rotation --set vr.camera_base=level --set vr.flat_quad=true)
```

- No `--bench`: the tour uses its own cameras. **`title.first_person` does not start in first person.**
  It adds first person as the fourth step of the View button (`apps/pengvin/src/settings.rs`). The
  wearer presses View until there. No setting does it for them.
- `head_pose` must be on for `camera_fov=whole` to pitch the camera (section 3). `full` adds leaning.
- Smooth and memory below 14.5 GiB: try `upscaler_quality=quality`. Short of either: `display.output=3360x2240`.

## 2. Resolution budget

A flat picture has its fewest pixels per degree in the centre, where the wearer looks:
`ppd = (height / 2) / tan(vertical fov / 2) * pi / 180`. Total pixels over total degrees (about 10
rendered in the last run) flatters it: the centre had 7.7. The eye's tangents are 1.6755 out, 1.2054
in, 1.1723 up, 1.7265 down, so 3036 pixels across 2.881 make 18.4 ppd.

| | Last run | Proposed | Step up | Step down |
|---|---|---|---|---|
| Output | 2560x1440 | 3840x2560 | 3840x2560 | 3360x2240 |
| FSR4 | quality | **balanced** | quality | balanced |
| Vertical field of view | 94.8 | 111.5 | 111.5 | 111.5 |
| Rendered, MP / ppd | 1.63 / 7.7 | 3.39 / 8.9 | 4.34 / 10.1 | 2.58 / 7.8 |
| Upscaled, MP / ppd | 3.69 / 11.6 | 9.83 / 15.2 | 9.83 / 15.2 | 7.53 / 13.3 |
| Eye image, side / ppd | 2048 / 12.4 | 3036 / 18.4 | 3036 / 18.4 | 3036 / 18.4 |
| Upscaled per eye pixel, centre | 0.93 | 0.83 | 0.83 | 0.72 |
| Eye image left black, below / above | 22 % / 3 % | 0 / 0 | 0 / 0 | 0 / 0 |
| GPU, ms a frame | 14.6 | 17.7 to 19.4 | 18.5 to 20.6 | below the proposed |
| VRAM, GiB of 15.9 | 12.9 | 14.2 | 14.6 | below the proposed |

**GPU.** The last run was 67 % busy at 46 pairs a second: 14.6 of 21.7 ms. Added: render, at two measured
slopes (0.86 ms/MP from pass timings, 1.29 from frame times); 1.0 ms for upscaling 6.1 MP more (1.4 ms
at 8.3 MP measured); 0.5 to 1.5 ms for the warp (a guess, see section 4). That is 82 to 89 % of the
same frame, so the title's simulation should stay the limit. The step up reaches 95 %.

**VRAM.** At 3840x2160 output 13 045 MiB at 2.85 MP and 13 541 at 3.69 were measured, so about
13 365 at 3.39. Added: about 95 MiB for the larger output (assumed 64 bytes a pixel), 380 for our
images (six eye images 211, scratch 72, depth copies about 100), and 700 the last run used beyond this
sum. Total about 14 540 MiB of 16 303. Three images an eye is assumed; the log gives the number.

**Why not 1:1.** It takes 4641x3094 (14.4 MP). The validator stops at 3840 wide, and the title renders
half of it at best. The eye image still gets its full size: the compositor resamples it once more for the
lens, and a 2048 image would lose a fifth of the upscaled detail (12.4 of 15.2 ppd).

**What `resolution::supported` accepts.** 1280x720, 1664x936, 1920x1080, 2560x1440, 3840x2160; any even
16:10 from 768 to 3840 wide; any even 3:2 from 1280 to 3840 wide; wider than 16:9 by over 1 %, 720 to
2160 high and up to 7680 wide; and a list of common sizes, 4:3 only up to 1600x1200. Nothing square.
It is unchanged. A 3:2 output is upstream's feature, but no run of ours has used one.

## 3. The black strip

The eye sees 49.5 degrees up and 59.9 down, and the title draws symmetric views. Holding the bottom
symmetrically wastes ten degrees at the top. `camera_fov=whole` pitches the drawn camera 5.2 degrees down
from the head, to the middle of the eye's height. The warp already turns each eye's rays from the drawn
camera to the newest head, and takes the pitch out in the same matrix, exactly. The pitch axis is the
line between the eyes, so the depth shift stays along the rows. Without the pitch the same cover needs
122 degrees and loses 18 % of the centre's pixels. Test: every corner of both eyes reads inside the picture.

## 4. Defects found in the warp

| Defect | Cause | Fix |
|---|---|---|
| Near objects eaten beside their edges | `1537b5e` rejects a match with the shift found at the pixel itself. On a flat near surface that is the right match. In a simulation against a forward warp it lost 30 visible pixels a row beside a 31-pixel edge and found no hole more | Replaced |
| Doubled near edges | `fill` read `x + smallest shift`, which in a hole is the near object: 31 of 31 pixels | The far side just beyond the step |
| Depth from the wrong column | `fab5f97` divided by `out_size`, the eye's width, where the row has `source_size`; equal in the flat modes only | Search walks depth texels |
| Stairs on slopes, crawling when turning | Whole-pixel rays (`ivec2(ray)`) and whole-pixel shifts, nearest colour | Fractions throughout, Catmull-Rom |
| Outline of a near object left on the background | Depth at 1696x960, colour at 2560x1440: edge pixels hold near colour and far depth | Near side one depth texel wider at a step |
| Soft | Eye image capped at 2048 | `MAX_SIDE` 3072 |
| World scale off | A fixed 63 mm, whatever the headset is set to | `late_split_ipd_mm=0` reads the eye poses |

- **Search** (`vixr-core/src/stereo/gather.rs`, mirrored in `late_split.comp`). Walk from the pixel and
  watch how far past it each texel lands. A smooth change of sign is a surface, and the last one is the
  nearest. A step down without one is a hole.
- **Holes** are filled from the far side beyond the step. No sample of the hidden surface exists in
  one centre view, so this is an invention, as wide as the difference of the shifts (27 pixels for a hand at one
  metre before the sky). The near side is never right there. Section 7 has how, and what real samples would take.
- **Depth sampling.** Nearest, and the greatest of three by three at steps over one texel. Averaging
  depth over an edge would invent surfaces between the two. The first version widened along the row only, which was
  wrong (section 7).
- **Filter.** Bilinear removes the finest detail at half-pixel shifts. Catmull-Rom keeps more, limited to
  the four texels around so that it cannot ring. When shrinking, four samples over the pixel.
- **Cost.** See section 7. Time it on the machine.
- **Sign and scale** are right: the left eye's near texels move right by `ipd/2 * focal / z`. Nearer than
  0.29 m (96 pixels) the depth stops growing; raise `late_split_max_px` if a held weapon looks flat.
- **Swapped planes** are ordered in `projection_from`, which the eye path uses too. The `near=10000` in the
  log line is the raw value. The pose lookup takes either order.

**Colour.** `transfer=1` in the log means the title gave sRGB, HDR off. That path is right: decode to
linear, sixteen-bit scratch, encoded once by the blit into the sRGB image (format 43). With HDR on
(`transfer=2`) the PQ decode is right too, but everything above `hdr_ui_white` is cut off: the eye image
has no HDR, while the title graded for a bright display. So **HDR off** for the headset: the title's own
SDR grading fits it.

**Left as they are.** Glass, smoke and reflections take the depth behind them. Dithered hair may sparkle.

## 5. Foveation

Where it does **not** pay: the frame rate, while the title's simulation (10.9 ms) is the limit. It only
buys pixels. A second, sharper view would draw everything twice on that same thread.

| Step | Works on | Saves (estimate) | Risk |
|---|---|---|---|
| A. Warp in full within 35 degrees, a quarter of the pixels outside, hidden corners skipped | Our own pass | About 65 % of its time | Low, no eye tracking |
| B. Fixed shading rate, 1x1 to 30 degrees, 1x2 to 45, 2x2 beyond | Pixel shaders | 65 % of the invocations, **0.3 to 1.3 ms** | Tiles in the lighting |
| C. FSR4 in a gaze box, cheap upscale outside (`fovea/upscale_box.rs`) | 1.7 ms at 9.83 MP | At most 1.2 ms with a box half as wide and high | Seam, history when the box moves |
| D. Gaze for A and B: 1x1 to 20 degrees, 1x2 to 30 (`fovea/tilemap.rs`) | As A and B | 71 % of B's invocations, not 65 | Latency of the eyes |

The shares are computed for the proposed camera (35 % shaded in B, 29 % in D). Counting B with the whole
1.29 ms/MP gives 0.65 * 3.39 * 1.29 = 2.8 ms, which is wrong. A shading-rate attachment reaches pixel
shaders only, and about 65 % of the GPU's time is compute (5.97 of 9.12 ms, measured). The pixel passes
grow by 0.12 ms/MP, which gives 0.3 ms; all of their 2 ms gives 1.3.

Order: A, then B only if a capture shows pixel shading worth it, then C, then D. Nothing of it is built:
there is no timing of our own pass yet, and the proposal fits without it. The attachment was not started.
Measure first: GPU ms of the pass labelled "VI-XR late split"; GPU busy and VRAM at the proposed settings;
G-buffer ms with `shading_rate=fovea_test` on `vixr/vrs`; the headset's hidden-area mesh; gaze latency.

## 6. What the wearer should see

- The picture reaches the bottom. Edges of near things are clean, with a short soft smear on one side.
- Sharper by the upscaler's 11.6 to 15.2 ppd, on 7.7 to 8.9 rendered. Better, not a different class.
- Against flat play at 4K (FSR4 quality, 49.6 degrees): 27 rendered and 41 upscaled ppd of the scene. The
  headset has about a third of that detail on the same object. Small signs and far faces stay soft.

Check in the log: `eye swapchain` 3036, `first eye warp` with `transfer=1` and `ipd_mm`, and `vr.camera`
with `vfov_deg` about 111.5, `camera_pitch_deg` about -5.2 and `held_up_down` [1.0, 1.0].

Risks: 111 degrees draws more objects, and their CPU cost is unmeasured. The crosshair sits 5 degrees
lower with the pitch. If the world tilts when turning, the pitch is not being taken out: use
`camera_fov=eyes`. `late_split_holes=mark` shows holes in magenta.

## 7. The comb beside near objects

### What the eye images show (3036x3036, 1054 pixels to a tangent of 1)

A strip beside a near object, in the eye that sees past it there and in the other one. "Run" is the longest stretch of
equal pixels in a row; "streaks" is from `tools/late-split-rims.py`.

| Strip | Hole expected | Run, median | Rows with a run | Streaks | Streaks, other eye |
|---|---|---|---|---|---|
| Left of a person at 2.0 m, sand behind | 11 px | 11 px | 100 % | 29 % | 3 % |
| Right of them, sand and things behind | 10 px | 9 px | 94 % | 22 % | 13 % |
| Left of a hat at 1.9 m, stacked beds at 3.9 m and plants behind | 9 to 17 px | 15 px | 92 % | 50 % | 1 % |
| Right of a shirt at 1.9 m, sand behind | 10 px | 11 px | 86 % | 26 % | 10 % |

The holes have the right width: half the eye distance times 1054, times the difference of the inverse distances. They are
on the left in the left eye and on the right in the right eye. So the search is right. The fill and the outline are not:

| What is seen | Which pixels | Cause (as of `8e21116`) |
|---|---|---|
| Level streaks, each row its own colour | Hole | `late_split.comp:82` takes one texel, `cj + FILL_PAST`, for the whole hole of a row, and nothing ties the rows together |
| Dots and thin lines a disparity away from the outline, most at flat outlines (a brim, a shoulder), and streaks of the near colour | Seen background, and holes filled from it | `late_split.comp:43` widens the near side along the row only. Just above a flat outline the row's own depth is far throughout while the colour is mixed with the near object |
| Teeth of about 2 pixels on the outline, on both sides, with a fringe of the wrong background | Widened near side | A depth texel is 2.05 eye pixels, `depth_row` is the nearest row (`late_split.comp:173`), the widened texel is drawn in full, and the depth is off by the frame's jitter |

Not the cause: the search cap (these shifts are 17 pixels of 96) and the filter (a hole's place was clear of its taps).
The start and end of the runs move by more than a pixel from one row to the next in 20 to 35 % of the rows.

### The fix (`gather.rs` and `late_split.comp`, still one pass)

- The near side is widened over three rows by three columns.
- The outline is drawn soft: what covers a pixel is interpolated between four texels, and what is behind shows through.
  The widened rim is so used to reject mixed colour, not drawn.
- A hole's colour is spread over rows, up to 0.75 rows each way for each texel into the hole and ten at most, further
  into the background with each row, and only where the depth is that background's. A far side less than three texels
  wide before another step down is passed over.
- Beside a thin object (a pole, a branch) the background on both sides is blended by distance.
- The depth's jitter is taken out. It has the sign the upscaler uses: a texel's centre samples at centre - jitter.

Tried and dropped then, on mean error alone (section 8 takes mirroring up again): mirroring the background into the hole, and copying the stretch beside it. Both have texture but the
wrong one, repeated shapes and a seam; mean error in the hole 23 to 29 and 21 to 23 of 255 against 18 to 21.

In a scene with known eye images (a body with a noisy outline, a brim, a pole, leaves, over a real background):

| | Before | After |
|---|---|---|
| Streak pixels beyond what the true picture has | 3.1 % of the picture | 0.6 to 0.7 % |
| Row to row step in holes (true picture 5.8 to 6.0) | 6.5 to 7.2 | 3.3 to 3.5 |
| Mean error within 3 pixels of an outline | 5.7 to 8.3 | 4.6 to 5.2 |
| Mean error in holes | 16.4 to 19.0 | 18.8 to 20.3 |

The last line is the price: a soft smear is not nearer to the truth than a sharp one, it only has no lines in it.

Two unit tests hold the fix; with the row-only widening and the one-texel fill put back, both fail:
`a_flat_or_noisy_outline_leaves_nothing_of_the_near_object_on_the_far_side` (12 pixels keep the near colour) and
`rows_of_a_hole_differ_less_than_the_background_beside_it` (0.45 beside 0.45).

The shader itself was run on llvmpipe and on an RTX 4070 SUPER: no pixel is more than 1 of 255 from the reference.

### Cost

| Fetches a pixel | Before | After |
|---|---|---|
| Depth, search | up to 62 fetches, always all | 2 to 3 gathers for the group, then one gather a texel of the walk |
| Colour | 16 | 16 |
| On an outline | - | 1 gather, 16 colour more |
| In a hole | - | about 10 gathers and 28 colour instead of the 16 (twice that beside a thin object), one gather a texel for the other side |

The group of 8x8 pixels first finds how far any of them has to walk: 7 texels more than the greatest shift that reaches
them, not 62. Measured on the RTX 4070 SUPER for one eye of 3036x3036, a dense scene: 2.6 to 2.9 ms before, 1.9 after;
2.5 with everything three times nearer, 3.1 with five times. Another GPU will differ; the order should not.

### What remains

- **True background in holes.** It was visible a moment ago only if the object or the camera moved. The upscaler gets
  motion vectors and depth (`external::upscale`, `input_addresses`), but the present's path keeps a copy of the depth
  alone (`dlssg/xr_depth.rs`). It would take the last frame's picture, depth and motion vectors (about 38, 13 and 13 MiB,
  and two such sets in flight), then in a hole only: the far side's motion vector, one gather to check the depth there and 16
  colour fetches. The pixels cost little; the copies are 10 MP a frame. Not built: a wrong scale or a stale frame shows
  as ghosts beside everything near, which only a run can tell.
- The outline still follows depth texels; a pixel or so of the wrong background can show on it.
- Hair and leaves thinner than a depth texel come and go with the jitter. `late_split_holes = "depth"` shows it: the depth
  each pixel was moved by, over the picture, near red and far blue.

### Two checks on the rest of the pipeline

**Sharpness.** Straight edges on a tower over 200 m away rise from 10 to 90 % in 1.9 to 2.4 eye pixels. An edge as sharp as
one upscaled pixel would take 1.4 after the warp's filter, one as sharp as a rendered pixel 1.8. So distant
detail is 1.3 to 1.7 times softer than 0.83 upscaled pixels an eye pixel explain, and is about as sharp as what is
rendered. The warp's own part is in the 1.4. More comes from rendering more (`upscaler_quality=quality`) or from
the upscaler's sharpening, not from the warp.

**Disparity.** Right in sign, scale and zero:

| | Disparity, left against right | Distance |
|---|---|---|
| Person, shirt | 33.4 to 33.7 px | 2.0 m |
| Same person's height with the hat, from that distance and the angle | | 1.6 m |
| Sand, 0.45 to 1.4 below the horizon (tangent) | 42.6 to 44.6 px for each 1 of tangent | eyes 1.5 m above it |
| Tower | 0.2 to 0.3 px (0.3 expected at 230 m) | over 200 m |
| Clouds | 0.0 px | |

### What the next capture should show

`tools/late-split-rims.py` on the eye with the hole: from 29 and 50 % to about 10 % or less, near the other eye's figure;
no dots above a hat's brim. If outlines get worse than in the earlier images, on one side only and by about a pixel, the
jitter has the other sign: the log's `first eye warp` line has it.

## 8. Holes without streaks: `late_split_fill = "mirror"` and `look_beside_mm`

Both are off by default. Neither has run with the title or a headset. Measured offline with the shaders of the tree.

**The yardstick was wrong.** A smear is nearer to the truth on average than detail in the wrong place, and it is what a
wearer sees and complains about. The measure here is an earlier alternate-eye capture of the title: its own renders from
both eyes' places, 62 mm and one frame apart, and the depth of one. The right picture is warped to the left eye and compared
with the title's own left picture, in holes at least 8 pixels wide (hands and knees at 0.3 to 0.5 m):

| | Streak pixels (the title's own picture: 3.4 %) | Its fine detail kept | Mean error of 255 |
|---|---|---|---|
| `smear` | 30.6 % | 22 % | 8.6 |
| `mirror` | 9.9 % | 61 % | 12.3 |
| FSR 3's inpainting pyramid, not built | 3.3 % | 5 % | 10.9 |

**`mirror`** reads the background as far from the hole's edge as the pixel is into the hole, back and forth where the
background is narrow, and leaves slivers to the smear. The mirror stands four depth texels past the edge: up to there the
picture has the near thing's colour mixed in, which showed as a thin outline where the hand had been. Lines that run
at an angle into a hole get a bend, and the detail is made up: with a head that sways it moves the wrong way.

**`look_beside_mm`** completes `late_split_holes = "remember"`, which knows nothing while the wearer stands still. The title's
camera steps this far to the right and to the left of the head in turn, and the warp takes the step out again by the frame's
own tag, so the eyes' pictures stay. What a near thing hides from one frame the next one sees. In scenes with known
pictures, error in hidden pixels (mean over both eyes and the last four frames):

| | strafe | turn | sway | walk | still |
|---|---|---|---|---|---|
| `smear` | 32.2 | 31.6 | 29.3 | 24.3 | 36.3 |
| `remember` | 6.0 | 5.3 | 16.7 | 24.0 | 36.3 |
| `remember`, 31 mm | 2.5 | 2.8 | 3.0 | 2.9 | 8.6 |
| `remember`, 42 mm | | | | 2.3 | 3.5 |

- With a step one eye is nearly the picture as drawn, the other is warped 2.3 times as far as from the middle (at 42 mm). The search limit follows.
- It needs `head_pose` and every frame's tag: after one lost tag it waits for 45 good ones. `vr.camera: per second` must
  show about as many `frames` as pairs a second. With an even number of cameras a picture all of them would go to one side.
- The mirror window on the desktop shakes by twice the step. That is the camera.
- Not known until it runs: what the title's temporal passes and the upscaler make of a camera that jumps 84 mm
  every frame, and whether its motion blur sees it. Beside near things their history is thrown away every time.

**Cost** on an RTX 4070 SUPER, 3036x3036 an eye: `mirror` 1.90 ms against 1.89. With a step of 42 mm the two eyes take
3.1 and 1.4 ms together, against 3.8. Not timed on the card of the test machine.

**Not taken: AMDNR's Native Frame Warp** (0.3.5.8.32, GPL-3.0), which keeps a cube of the world from frame to frame. Its cache in place of our
plate, same warp and scenes, error in hidden pixels: strafe 32.2 (as the smear; `remember` 6.0), turn 4.8 (5.3), still 36.3 (36.3), a door post
at 1 m 27.7 (11.8), still with a 42 mm step 5.3 (3.5). It looks up a hidden direction in the same direction of the last cube first and gives up
when that is empty, which behind an arm that moves with the camera it always is; and only things nearer than 0.75 m stay out of it.

**A defect found on the way:** in the flat modes (`eye2`, `sbs`, `wiggle` without `openxr`) no hole was filled or marked since the
faster warp: a group of unknown reach counted as even. Fixed. The headset path was not affected.
