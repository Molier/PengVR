# Staged camera run

Build and launchers as in [RUN-PLAN-XR.md](RUN-PLAN-XR.md), from branch `vixr/xr-camera`. Run one
stage at a time, seated, and stop at discomfort. Look straight ahead while the title loads: the
first tracked pose is the centre. SteamVR's recentre sets it again. The build needs a
`glslangValidator` that knows `GL_EXT_mesh_shader`: 15.1 does, 11 fails on `cascade.mesh`.

```bash
common=(--set display.output=2560x1440 --set display.upscaler=fsr4
        --set display.upscaler_quality=quality --set display.frame_generation=off
        --set display.frame_interval=0 --set display.vsync=false
        --set vr.openxr=on --set vr.late_split=sbs --set vr.late_split_ipd_mm=63)
bash run-xr.sh c0-same  -- "${common[@]}"
bash run-xr.sh c1-fov   -- "${common[@]}" --set vr.camera_fov=eyes
bash run-xr.sh c2-menu  -- "${common[@]}" --set vr.camera_fov=eyes --set vr.flat_quad=true
bash run-xr.sh c3-turn  -- "${common[@]}" --set vr.camera_fov=eyes --set vr.flat_quad=true --set vr.head_pose=rotation
bash run-xr.sh c4-lean  -- "${common[@]}" --set vr.camera_fov=eyes --set vr.flat_quad=true --set vr.head_pose=full
# A later --set wins: the taller picture.
bash run-xr.sh c5-tall  -- "${common[@]}" --set vr.camera_fov=eyes --set vr.flat_quad=true --set vr.head_pose=full --set display.output=2400x1600
grep -hE 'vr\.(camera|head|openxr)|gameplay fov' logs/*.console.log "$root"/state/log/PengVIn/runs/*.log | tail -100
```

| Stage | The wearer sees | Pass in the log | Fail and next check |
|---|---|---|---|
| c0 | As before: a window fixed to the head | no `vr.camera: hooked`, pairs as before | The warp's new matrix is wrong: compare `to_source` with XR-PRESENT's rectangle |
| c1 | The picture fills the width, a black strip below, still fixed to the head | `vr.camera: hooked`, `drawn_vfov_deg` equals `vfov_deg`, about 95 | See below |
| c2 | Menus and loading on a flat screen ahead | `first flat picture`, `quads` above 0 in menus and 0 in play | `quads` but black: check `transfer` and `source`. Quads flashing in play: `missing` frames |
| c3 | The world stands still when the head turns | `posed` equals `frames`, `tagged` equals pairs, `guessed` 0 | See below |
| c4 | Leaning moves the viewpoint, near things shift more | `head_at` in metres, 0.1 for a 10 cm lean | World swims: scale. Hair off heads: known gap |
| c5 | Less black below | `drawn_vfov_deg` about 104 | Broken UI or no start: go back to 2560x1440 |

## c1 fails

- `not hooked`: the reason is in the line. Then only gameplay cameras are widened.
- No `gameplay fov: hooked` either: another title build. Stop.
- `vfov_deg` right but `drawn_vfov_deg` still the title's: the title takes its projection from
  elsewhere. Send both lines and the `FidelityFX: an upscaling's values` line.
- `vfov_deg` equals `title_vfov_deg`: the headset gave no eyes. Check Focused and `invalid`.

## c3 checks, in this order

1. Head still: the picture is steady and level.
2. Turn slowly left. `head_yaw` rises, and the world goes right in the view. If the world turns with
   or twice against the head, a sign is wrong: stop and send ten `vr.camera` lines.
3. Look up (`head_pitch` rises), then tilt to the left (`head_roll` rises).
4. Shake the head quickly. Judge edges and lag: `late_turn_deg` should stay under
   `camera_margin_deg`. If black shows at the sides, use `--set vr.camera_margin_deg=6`.
5. Stick turns still turn the world. The horizon stays level.

- A crash that c2 does not have: the runtime was called on a title thread. Suspect its stack size.
- `guessed` above 0: the tag does not reach the upscaler. Compare `near` in `vr.camera` with `near`
  and `far` in `first eye warp`. Head turns then wobble by up to a frame. Playable, not final.
- `without` above 0 with `posed` equal to `frames`: poses go stale, or LOCAL changed (`old_space`).
- `late_ms` far from 0 after ten seconds, or `lead_ms` at 0 or 150: prediction does not settle.
- `no_camera` above 0: the frame layout is not what larp-vr describes. Stop.
- Sky, shadows or objects missing at the sides when turned: the title culls from another camera.
  Repeat with `camera_fov=eyes` alone to tell width from head pose.
