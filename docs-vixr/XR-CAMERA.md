# Field of view and head pose on the title's camera

Status: compiled and unit tested only. Nothing here has run against the title or a headset.
Run it with [the staged plan](RUN-PLAN-CAMERA.md). The present path is in [XR-PRESENT.md](XR-PRESENT.md).

## Settings (`[vr]`, all need `openxr = "on"`)

| Setting | Default | What |
|---|---|---|
| `camera_fov` | `title` | `eyes`: every title camera draws as wide as both eyes see. `whole`: all they see, see [XR-QUALITY.md](XR-QUALITY.md) |
| `camera_margin_deg` | 0 | degrees drawn beyond that, and beyond `view_deg`, on each side |
| `head_pose` | `off` | `rotation`, or `full` with position. Needs `late_split = "sbs"` |
| `camera_base` | `level` | what the head is added to: heading, `pitch` (heading and pitch), `full` (roll too) |
| `flat_quad` | false | frames without a 3D picture, and those through a scope (`sight`), show as a flat screen. Needs `late_split = "sbs"` |

## Where the camera is changed

`CViewportGame::PropagateFromCamFrame` (title+0x4a247e0, build 1.0.2.1) turns the published camera
frame into the viewport. Its one caller passes a copy on the stack. We change the copy. Source for
the address, prologue and layout: larp-vr `crates/larp-hle/src/vrcam.rs` at `9ead949`.

The finalize hooks used by Villain-FPS and fp-seat-height were the alternative. They run on
PengVIn today, but they write the camera **object**: aiming would follow the head, the third-person
camera could read its own changed basis back the next frame, and they cover first person only.
The larp-vr hook has none of that. Its cost: it has not been run on PengVIn before. The detour
checks all nine prologue bytes and leaves the title alone when they differ.

The field of view is written twice, to the same value: in PengVIn's own hook
(`gameplay_fov.rs`, camera +0x70), so it holds without the new one, and in the camera frame (+0x50),
which also covers scripted shots. The 27.99 degrees in the first log came from one warp, the first.
That is well below the 49.55 of the third-person camera, so it may have been a scripted shot.

## Conventions

```text
OpenXR (right-handed, metres)      title (right-handed, metres)
     +Y up                              +Z up
      |                                  |  +Y forward at heading 0
      o---- +X right                     | /
     /                                   o---- +X right at heading 0
   +Z back                         rows: right, forward, up. right x forward = up

(x, y, z) in OpenXR  =  x right, -z forward, y up          vixr-core stereo/camera.rs
drawn camera         =  base(title camera) * recentred head
drawn position       =  title position + base * head offset (at most 1 m)
```

- `base` never depends on the head, so the world is rigid under any head turn. This differs from
  larp-vr, which adds pitch angles and drops roll.
- Recentred: heading and position of the first tracked pose. Pitch and roll stay real.
  SteamVR's own recentre moves LOCAL and takes a new centre here too.
- Positive yaw is left, positive pitch is up, positive roll tilts the head to the left.

## One pose from wait to submit

1. Present worker: `xrWaitFrame` returns the display time. `head::waited` keeps it as the clock.
2. Title thread, in the hook: predict when this frame will be shown (clock plus a learned lead),
   `xrLocateSpace(VIEW in LOCAL)` for that time, compose, write the camera.
3. The pose goes into a ring of 128. Its slot number goes into the low 7 bits of the near plane
   (a change of at most 0.0016 percent), as larp-vr does.
4. The title hands its near plane to the upscaler. The depth copy looks the pose up there.
   If the tag is not in the planes, the newest pose is used and counted as `guessed`.
5. Present worker: `xrLocateViews` in LOCAL for this frame's display time. The warp turns each eye
   ray by `inverse(drawn head) * newest eye` before it reads the picture: a 3x3 matrix in the push
   constants, a few operations a pixel. An eye that is canted is handled by the same matrix.
6. `xrEndFrame` in LOCAL with the newest orientation, which is what the pixels now show, and the
   position the frame was drawn from, whose parallax they still have.

So the submitted pose is the drawn pose after an exact rotation. Position is not corrected late.
The difference in display time feeds back into the lead (an eighth a frame, 0 to 150 ms).
A frame without a pose is submitted head-locked, as before. A LOCAL change drops older poses.

## Coverage and cost

The eyes of the test headset reach 59 degrees out, 50 up and 60 down. The title can only draw a
symmetric view. Choice: hold the full **width**, and let the output's shape decide the height.

| `display.output` | Megapixels | Vertical FOV | Height held up / down |
|---|---|---|---|
| 2560x1440 | 3.69 | 95 | 96 % / 79 % |
| 2400x1600 | 3.84 (+4 %) | 104 | 100 % / 87 % |
| 2640x1760 | 4.65 (+26 %) | 104 | 100 % / 87 % |
| 1600x1200 | 1.92 (-48 %) | 111 | 100 % / 92 % |

For `eyes`. The settings to use now are in [XR-QUALITY.md](XR-QUALITY.md). PengVIn's validator (`resolution::supported`) takes any even 3:2
size from 1280 to 3840 wide and 4:3 only up to 1600x1200. It takes nothing square, which would hold
everything. That needs work on the title's UI layout and was not attempted.
Below the picture the wearer sees black. A wider view also draws more objects. That is unmeasured.

Zoom does nothing in the headset: angles are true, so a narrow view would only be a smaller window.

## Log lines, once a second

- `vr.camera: per second`: `title_vfov_deg` and `vfov_deg` (asked), `posed` of `frames`, `head_yaw`,
  `head_pitch`, `head_roll`, `head_at`, `title_forward`, `forward`. `no_head`: no pose from the
  runtime. `no_camera`: rows were no rotation.
- `vr.head: per second`: `tagged`, `guessed`, `without`. `drawn_vfov_deg` is what the title told its
  upscaler, so it proves the field of view. `pose_age_ms` is camera write to eye warp.
  `late_ms` near 0 means the prediction is right. `late_turn_deg` is what the warp corrected.
- `vr.openxr: per second`: as before, with `quads` and `held` (last picture shown again).

## Known gaps

- Aiming, the crosshair and walking follow the title's camera, not the head.
- With `level` the stick's up and down moves the aim but not the view.
- Position: no collision, so leaning can enter walls. No body or head hiding.
- Hair is drawn from the camera frame the title publishes, not from the copy the hook changes. So with `full` it sat
  off heads by the lean. The hook now writes the head's place there too, as larp-vr does. The title's aim may read that
  place, so a shot may start up to the lean away from the title's own camera.
- Only the scene plane goes to the quad. With frame generation on, the title's UI is separate and
  missing. Keep frame generation off.
- The hook calls the OpenXR runtime (`xrLocateSpace`) on one of the title's own threads. Whether that
  thread's stack is large enough for the runtime is unknown. A crash there shows from stage c3 on.

## Risks for comfort

- Latency: turning is corrected late, position and the title's own camera motion are not.
- Below 90 pairs a second moving objects double, whatever the head does.
- Roll: `camera_base = "full"` brings in the title's roll and shake. Leave it for last.
- Scale: one title unit is taken as one metre. Wrong scale makes the world swim when leaning.
- Third person, cuts and scripted shots move the viewpoint without the wearer.
