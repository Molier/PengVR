# Picture quality of the headset path

Status: compiled and unit tested only. Nothing here has run against the title or a headset. "Measured"
means an earlier run; everything else is arithmetic or a reading of the code.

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
- **Holes** get the first clean far-side texel beyond the step. No sample of the hidden surface exists in
  one centre view, so this is an invention: a short horizontal smear, as wide as the difference of the
  shifts (27 pixels for a hand at one metre before the sky). The near side is never right there. Real
  samples need a history or a second draw (XR-PRESENT, second opinion).
- **Depth sampling.** Nearest, and the greatest of three along the row at steps over one texel. Averaging
  depth over an edge would invent surfaces between the two. Rows are not widened: the shift is along them.
- **Filter.** Bilinear removes the finest detail at half-pixel shifts. Catmull-Rom keeps more, limited to
  the four texels around so that it cannot ring. When shrinking, four samples over the pixel.
- **Cost.** One depth fetch a step: 59 steps a pixel at most against 97 before, on 18.4 instead of
  8.4 MP, so 1.3 times the steps, plus 16 colour fetches a pixel. Time it on the machine.
- **Sign and scale** are right: the left eye's near texels move right by `ipd/2 * focal / z`. Nearer than
  0.29 m (96 pixels) the depth stops growing; raise `late_split_max_px` if a held weapon looks flat.
- **Swapped planes** are ordered in `projection_from`, which the eye path uses too. The `near=10000` in the
  log line is the raw value. The pose lookup takes either order.

**Colour.** `transfer=1` in the log means the title gave sRGB, HDR off. That path is right: decode to
linear, sixteen-bit scratch, encoded once by the blit into the sRGB image (format 43). With HDR on
(`transfer=2`) the PQ decode is right too, but everything above `hdr_ui_white` is cut off: the eye image
has no HDR, while the title graded for a bright display. So **HDR off** for the headset: the title's own
SDR grading fits it.

**Left as they are.** Depth is sampled with the frame's jitter, up to half a texel, which the widening
covers at edges. Glass, smoke and reflections take the depth behind them. Dithered hair may sparkle.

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

- The picture reaches the bottom. Edges of near things are clean, with a short smear on one side.
- Sharper by the upscaler's 11.6 to 15.2 ppd, on 7.7 to 8.9 rendered. Better, not a different class.
- Against flat play at 4K (FSR4 quality, 49.6 degrees): 27 rendered and 41 upscaled ppd of the scene. The
  headset has about a third of that detail on the same object. Small signs and far faces stay soft.

Check in the log: `eye swapchain` 3036, `first eye warp` with `transfer=1` and `ipd_mm`, and `vr.camera`
with `vfov_deg` about 111.5, `camera_pitch_deg` about -5.2 and `held_up_down` [1.0, 1.0].

Risks: 111 degrees draws more objects, and their CPU cost is unmeasured. The crosshair sits 5 degrees
lower with the pitch. If the world tilts when turning, the pitch is not being taken out: use
`camera_fov=eyes`. `late_split_holes=mark` shows holes in magenta.
