# VI-XR fork of PengVIn

This tree is PengVIn plus the VI-XR virtual-reality layer: OpenXR on Vulkan, two eyes made from the title's render (a
real render per eye is in progress), a sharp box that follows the eyes, motion controls. Linux, AMD first (developed on
an RX 9070 XT with a Steam Frame headset through SteamVR). Licence: GPL-3.0-or-later, as PengVIn. Status:
[docs/VR-STATUS.md](docs/VR-STATUS.md).

## Branches

| Branch | What |
|---|---|
| `upstream` | PengVIn 0.3.0 as released (signed Radicle ref `rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`). Never committed to; only moved forward to a newer verified release. |
| `main` | The last build tested in the headset, with its documentation. |
| `vixr/xr-test<n>` | What was put on for headset test n. `vixr/xr-test8` is the latest ordinary one. |
| `vixr/<topic>` | One work package each. State of the current ones: [docs/VR-STATUS.md](docs/VR-STATUS.md). |
| `vixr/main` | The early patch queue on the release. Historical: the VR line has since moved onto upstream's unstable channel. |

## Where the layer sits

The VR layer lives in its own crates; PengVIn's own files are touched at call sites, so that a newer upstream can be
merged under it.

| Path | What |
|---|---|
| `crates/vixr-core` | host-independent maths (fovea, stereo, comfort, motion, pacing) |
| `crates/pengvin-xr` | OpenXR session, swapchains, input, overlays |
| `crates/vixr-play` | motion-controller play |
| `apps/pengvin/src/vr_*.rs` | hooks on the title: camera ([design](docs-vixr/XR-CAMERA.md)), arms, comfort |
| `crates/pengvin-loader`, `pengvin-gpu`, `pengvin-hle`, `pengvin-vk` | seams: settings, haptics and triggers, eye passes, upscaler, presentation |

## Build and test

Same as PengVIn (`rust-toolchain.toml` pins the compiler). VR-only checks:

```sh
cargo test -p vixr-core --locked
```

## Rules for work in this tree

- Never commit to `upstream`. Never force-push `main`.
- No title data, title identifiers, or private notes in commits. Offsets into the title follow PengVIn's
  own per-build hook-table style.
- Code taken from other projects keeps its origin in the file header and in `THIRD-PARTY.md`.
- Logs, captures and the research behind decisions are kept outside this tree by the maintainers.
