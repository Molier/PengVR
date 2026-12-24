# PengVR

First-person VR for [PengVIn](README.pengvin.md) on Linux, built for the Steam Frame.

PengVR is a fork of PengVIn that adds an OpenXR layer: head tracking, motion controllers, your own arms and
gun at your hands, and a sharper picture where you look. It runs through SteamVR on Linux. Everything PengVIn
does without a headset is unchanged; PengVIn's own README is kept as [README.pengvin.md](README.pengvin.md).

**State on 2026-12-24: work in progress.** Playable in the headset, and still clearly less sharp than the flat game.
Numbers and known defects: [docs/VR-STATUS.md](docs/VR-STATUS.md).

## Requirements

- Everything PengVIn needs: Linux, an AVX2 CPU, a supported card, your own copy of the title.
- SteamVR for Linux as the OpenXR runtime.
- A headset with motion controllers. Developed and tested on a Steam Frame with its controllers, streamed
  from a Ryzen 7 5800X3D with an RX 9070 XT (16 GB) on RADV. Nothing else has been tested by us; bindings for Touch
  and Index controllers exist.

Windows is not supported, as in PengVIn.

## How it works

The title draws one picture per tick. It is upscaled (FSR 4), a box where you look is upscaled a second time, finer,
and both eyes are then made from it by depth. So both eyes cost one render, but neither sees behind near things, and
the title shades about half as many pixels per degree as flat 4K play.

## What works

Worn in the headset (build `vixr/xr-test8`), mostly with a pistol:

- Head tracking with position, first person, an even 45 picture pairs a second on foot (41.5 in cars); SteamVR
  reprojects to 90 Hz.
- Eye pictures at about the headset panel's density, and the sharp box following the eyes.
- Menus, loading screens and scripted shots as one flat layer, 72 degrees wide.
- Walking, turning, aiming by hand, shooting and menus with the controllers. The gun sits in the palm, placed from the
  controller's real grip offset.

In the build but only seen on a simulated headset, or not confirmed by the tester: **Fit the gun to my hand**, two-handed
long guns, reloading by hand, holsters and punching, scopes as a lens, aim help, left-handed arms. The comfort blink on
sudden motion is off by default.

## Experimental

- **Reference mode** (`vixr/xr-ref`): both eyes really rendered by the title. It reaches flat 4K's density (25.6 drawn
  pixels per degree in a 60-degree view) at about 4 pairs a second, with guns invisible in the headset. It shows what
  the picture should look like; it is not playable.
- Driving by hand and aim changes (`vixr/xr-ports`), edge fill on head turns (`vixr/xr-fovea`), a per-eye near layer and
  debug view (`vixr/xr-census`), a gaze camera (`vixr/xr-gazecam`, parked).

## Known problems

- Less sharp than flat play; fog in the distance looks bad.
- Outlines shimmer on people close by, and there are artifacts around the arms and gun, a result of making two eyes
  from one render.
- Black edges on fast head turns.
- The title's red-dot pistol sight shows a large red ring.
- Driving by hand is unfinished and off by default.
- Birds and other small fast things look bad.
- Frame generation is off in VR.

## Building

From a clone of this repository, with PengVIn's build requirements (see [README.pengvin.md](README.pengvin.md);
`rust-toolchain.toml` pins the compiler):

```sh
cargo build --release --locked -p pengvin
target/release/pengvin setup      # graphics driver and upscalers
```

Do not use `install.sh` for this: it fetches and builds upstream PengVIn, without the VR layer.

The tests of the host-independent VR maths:

```sh
cargo test -p vixr-core --locked
```

## Running in VR

Set `game` in your `config.toml` (see [config.example.toml](config.example.toml)), start SteamVR, then run. VR settings
live in the `[vr]` table and can also be given with `--set`. This is the set the worn build was tested with:

```sh
target/release/pengvin run \
  --set display.output=3072x2048 --set display.upscaler=fsr4 --set display.upscaler_quality=quality \
  --set display.frame_latency=2 --set display.frame_generation=off --set display.vsync=false \
  --set display.frame_interval=0 --set display.hdr=false \
  --set title.first_person=true --set title.fast_simulation=false \
  --set graphics.motion_blur=false --set graphics.manual_mip_bias=-1 --set display.depth_of_field=false \
  --set display.vignette=false --set display.heat_haze=false --set display.fsr_sharpness=0.5 \
  --set vr.openxr=on --set vr.pacing=title --set vr.steady=true \
  --set vr.late_split=sbs --set vr.late_split_ipd_mm=0 --set vr.late_split_holes=remember --set vr.late_split_fill=mirror \
  --set vr.head_pose=full --set vr.camera_fov=whole --set vr.camera_margin_deg=1 --set vr.view_deg=90 \
  --set vr.inset=true --set vr.flat_quad=true --set vr.interface_deg=64 \
  --set vr.controllers=true --set vr.aim=hand --set vr.aim_dot=true --set vr.first_person_start=true \
  --set vr.arms=true --set vr.arms_calm=true --set vr.steady_view=true --set vr.sight=true \
  --set vr.two_handed=true --set vr.reload_hand=true --set vr.holsters=true --set vr.wheel_by_hand=true \
  --set vr.punch=true --set vr.vehicle_aim=true \
  --set vr.trigger_break=true --set vr.fine_haptics=true --set vr.battery=true
```

## Controls (Steam Frame controllers)

The two controllers together are a whole gamepad, so the title's own controls apply.

| Control | Does |
|---|---|
| Left stick, right stick | move (where the head looks), turn |
| Left trigger, right trigger | aim, shoot; accelerate and brake in a car |
| Gun held before an eye | aims down the sights, no button needed |
| Other hand's grip on a long gun | two-handed aim |
| Grip at the belt, then to the gun | reload by hand |
| Grip at hip or shoulder | holster; held: weapon wheel |
| Left bumper | holster; held: weapon wheel |
| A, B | select, back (on foot: jump, crouch) |
| Menu, let go / held 0.7 s | pause / recentre |
| View and Menu held 2 s | quit |

Left-handed swaps sides. Every button and how to rebind it:
[docs-vixr/XR-CONTROLLERS.md](docs-vixr/XR-CONTROLLERS.md).

## Settings

The title's settings menu has a **PengVIn VR** page with a **VR** tab (Your body, Picture, Hands, Comfort). The ones
you are most likely to want:

| Setting | Default | What |
|---|---|---|
| `vr.view_deg` | 90 | height of the view; lower is sharper, 0 is all the headset asks for |
| `vr.eye_density` | 27.5 | pixels per degree of the eye pictures |
| `vr.inset`, `vr.inset_gaze` | true, true | the sharp box, following your eyes |
| `vr.flat_deg` | 72 | width of menus and cutscenes (needs `vr.flat_quad`) |
| `vr.blink` | false | close the view on sudden camera motion |
| `vr.aim_help` | 0.5 | the gun lingers near someone fighting you |
| `vr.steer_deg` | 0 | hand steering: degrees for full lock, 0 is off |

All settings with their defaults: [docs/VR-SETTINGS.md](docs/VR-SETTINGS.md).

## Layout and branches

| Path | What |
|---|---|
| `crates/vixr-core` | host-independent maths: stereo split, fovea, comfort, arms and hands, interaction |
| `crates/pengvin-xr` | the OpenXR session, swapchains, input, overlays |
| `crates/vixr-play` | what the hands mean to the title |
| `apps/pengvin/src/vr_*.rs` | where the layer meets the title: camera, arms, comfort |
| `docs/VR-*.md`, `docs-vixr/` | status, settings, design notes per part |

| Branch | What |
|---|---|
| `main` | the last build tested in the headset, with its documentation |
| `upstream` | PengVIn 0.3.0 as released |
| `vixr/xr-test8` | the worn build |
| `vixr/xr-ref`, `xr-stereo3` | reference mode; the playable per-eye rendering built on it |
| `vixr/xr-ports`, `xr-fovea`, `xr-census`, `xr-tween` | work in progress, may be broken |
| `vixr/xr-gazecam` | parked |
| `vixr/xr-twod` | flat screens; already in the worn build |

Other `vixr/*` branches are history. Rules: [VIXR.md](VIXR.md).

## Roadmap

1. Real per-eye rendering made playable (`vixr/xr-stereo3`): about 45 pairs a second at 90 Hz at close to reference
   detail. Not yet shown to be possible on this card.
2. Cleaner outlines, edges on head turns, distant fog.
3. Driving, sights and aim.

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
