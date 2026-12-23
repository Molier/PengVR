# PengVR

First-person VR for [PengVIn](README.pengvin.md) on Linux, built for the Steam Frame.

PengVR is a fork of PengVIn that adds an OpenXR layer: head tracking, motion controllers, your own arms and
gun at your hands, and a sharper picture where you look. It runs through SteamVR on Linux. Everything PengVIn
does without a headset is unchanged; PengVIn's own README is kept as [README.pengvin.md](README.pengvin.md).

**State: work in progress.** It is playable in the headset and still rough. Read "What works" and "Known
problems" before you spend an evening on it.

## Requirements

- Everything PengVIn needs: Linux, an AVX2 CPU, an AMD RDNA 2, 3 or 4 card, your own copy of the title.
- SteamVR for Linux as the OpenXR runtime.
- A headset with motion controllers. Developed and tested on a Steam Frame with its controllers, streamed
  from a Ryzen 7 5800X3D with an RX 9070 XT (16 GB) on RADV. Other OpenXR headsets have bindings
  (Touch, Index) but have not been tested by us.

Windows is not supported, as in PengVIn.

### Patched Mesa

Some cards need PengVIn's patched RADV. PengVIn's messages point to a "Patched Mesa" section in README.md:
it is in [README.pengvin.md](README.pengvin.md#patched-mesa).

## What works

Tested in the headset by one person, on the machine above:

- Head tracking with position, in first person, at 40 to 49 picture pairs per second in the open world;
  SteamVR reprojects to the headset's refresh rate.
- Both eyes from one render of the title: the picture is upscaled once (FSR 4) and then split into two eyes
  by depth, with the uncovered edges filled from earlier frames.
- A finer middle of the view (a second upscale of the central 50 degrees). Eye tracking is read from the
  headset; following the eyes with it is being worked on.
- Motion controllers: walking, turning, aiming by hand, shooting, the weapon wheel, menus, recentre and
  height calibration on the Menu button.
- Your arms follow your hands, the gun sits in your hand, long guns take the second hand, magazines are
  taken from the belt.
- A "PengVIn VR" page in the pause menu with the switches.

## Known problems

- **The picture is soft.** The title draws about a third of the pixels per degree that flat 4K play has.
  This is the main thing being worked on.
- Aim is jittery, and gun handling still glitches.
- Things close to you (arms, gun) are flat, because both eyes come from one render; a pale band can follow
  the edge of the gun arm.
- Vehicles: aiming from a seat and hands on the wheel are untested.
- Left-handed play has no arms or gun hold yet.
- Frame generation is off in VR.

## Building

Build it as PengVIn is built (see [README.pengvin.md](README.pengvin.md); `rust-toolchain.toml` pins the
compiler). The VR layer's own tests:

```sh
cargo test -p vixr-core --offline
```

## Running in VR

Start SteamVR first, then run PengVIn with the VR settings. They live in the `[vr]` table of the config and
can be given on the command line with `--set`. The set used for the tests above:

```sh
pengvin run \
  --set display.output=3840x2560 --set display.upscaler=fsr4 --set display.upscaler_quality=performance \
  --set display.frame_generation=off --set display.vsync=false --set display.hdr=false \
  --set title.first_person=true --set graphics.motion_blur=false --set display.depth_of_field=false \
  --set vr.openxr=on --set vr.late_split=sbs --set vr.late_split_holes=remember --set vr.late_split_fill=mirror \
  --set vr.head_pose=full --set vr.camera_fov=whole --set vr.controllers=true --set vr.aim=hand \
  --set vr.arms=true --set vr.two_handed=true --set vr.sight=true --set vr.reload_hand=true \
  --set vr.steady=true --set vr.steady_view=true --set vr.arms_calm=true \
  --set vr.inset=true --set vr.inset_deg=50
```

Controls on the Steam Frame controllers: A to confirm, left stick to walk, left trigger to aim, right
trigger to fire, left bumper held for the weapon wheel, Menu held for 0.7 s to recentre and calibrate,
View and Menu held for 2 s to quit.

## How it is laid out

| Path | What |
|---|---|
| `crates/vixr-core` | Host-independent maths: stereo split, fovea, comfort, arms and hands, interaction. No dependencies. |
| `crates/pengvin-xr` | The OpenXR session, swapchains, input, overlays. |
| `crates/vixr-play` | Motion-controller play: what the hands mean to the title. |
| `apps/pengvin/src/vr_*.rs` | Where the layer meets the title: camera, arms, comfort. |
| `docs-vixr/` | Design notes per part. |
| `VIXR.md` | Branches and rules of this fork. |

Branches: `main` is the last build tested in the headset, `upstream` is PengVIn as released, `vixr/*` are
work branches and may be broken.

## Credits

PengVR stands on PengVIn and on the VR mods that solved these problems first. Code and methods are taken
from them with the source named in each file and in [THIRD-PARTY.md](THIRD-PARTY.md):

- [PengVIn](README.pengvin.md) and everyone credited there.
- [egaliTechnology/larp-vr](https://github.com/egaliTechnology/larp-vr) and bvrmods' larp-vr (GPL-3.0):
  camera, arms, gun hold, controller profile.
- jokinclown1's gta6-vr-mod (MIT): gunplay, body, scope, steady view.
- [dariulone/cyberpunk-vr-port](https://github.com/dariulone/cyberpunk-vr-port) (MIT): lost-tracking
  handling, the finer middle.
- [vilaherba-design/gta6-vr](https://github.com/vilaherba-design/gta6-vr) (GPL-3.0): calibration.
- [praydog/REFramework](https://github.com/praydog/REFramework): where the second hand takes the gun.

## Licence

GPL-3.0-or-later, as PengVIn. See [LICENSE](LICENSE).
