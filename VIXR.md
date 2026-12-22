# VI-XR fork of PengVIn

This tree is PengVIn plus the VI-XR virtual-reality layer: a real two-eye render through OpenXR on
Vulkan, eye-tracked foveated rendering, motion controls. Linux, AMD first (developed on an RX 9070 XT
with a Steam Frame headset through SteamVR). Licence: GPL-3.0-or-later, as PengVIn.

## Branches

| Branch | What |
|---|---|
| `upstream` | PengVIn exactly as released (signed Radicle ref `rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`). Never committed to; only moved forward to a newer verified release. |
| `vixr/main` | `upstream` plus the patch queue below. Rebased onto `upstream` when it moves. |
| `vixr/<topic>` | One work package each, branched from `vixr/main`, merged back after review. |

## Patch queue (kept short on purpose)

The VR layer lives in its own crates; PengVIn's own files are touched at as few call sites as possible,
one commit per call site, so a rebase shows conflicts per seam.

| Commit subject prefix | Touches | State |
|---|---|---|
| `vixr-core:` | `crates/vixr-core/` (host-independent maths: fovea, stereo, comfort, motion, pacing) | in |
| `pengvin-xr:` | `crates/pengvin-xr/` (OpenXR session, swapchains, input) | not started |
| `seam(context):` | `crates/pengvin-vk/src/vk/context.rs` instance and device creation | not started |
| `seam(present):` | `crates/pengvin-vk/src/vk/swapchain.rs` eye copy at present | not started |
| `seam(pacing):` | `crates/pengvin-vk/src/pacing.rs` frame wait | not started |
| `seam(upscaler):` | `crates/pengvin-hle/src/modules/fidelityfx.rs` session per eye | not started |
| `seam(vrs):` | `crates/pengvin-gpu/src/d3d12x/list.rs` shading rate | not started |
| `seam(stereo):` | loader: second pass per simulation tick | not started |
| `seam(camera):` | `apps/pengvin/src/vr_camera.rs` (title hook), one line each in `title.rs` and `pengvin_menu/gameplay_fov.rs`: field of view and head pose on the title camera ([design](docs-vixr/XR-CAMERA.md)) | in, not run against the title |
| `seam(haptics):` | `crates/pengvin-loader/src/{haptics,pad_effects}.rs`: the title's haptic track and trigger effects read for the headset's controllers ([design](docs-vixr/XR-CONTROLLERS.md)) | in |
| `seam(settings):` | `[vr]` settings table, sandbox binds for the OpenXR runtime | not started |

## Build and test

Same as PengVIn (`rust-toolchain.toml` pins the compiler). VR-only checks:

```sh
cargo test -p vixr-core --offline
```

## Rules for work in this tree

- Never commit to `upstream`. Never force-push `vixr/main` except for the rebase onto a new `upstream`.
- No title data, title identifiers, or private notes in commits. Offsets into the title follow PengVIn's
  own per-build hook-table style.
- Code taken from other projects keeps its origin in the file header and in `THIRD-PARTY.md`.
- Design, measurements and the research behind decisions are kept outside this tree by the maintainers.
