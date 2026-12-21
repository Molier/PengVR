# vixr-core

Host-independent core of VI-XR, a virtual-reality layer for a windowed PC game on Linux
(Wine + OpenXR). The crate holds pure maths, state machines and policy with no platform
types, no I/O, no clock and no `unsafe` (`#![forbid(unsafe_code)]`), so everything in it is
tested on a plain host without a headset, GPU or the title. The engine-bound side that feeds
it poses and applies its results lives outside this crate.

## Modules

- `comfort` - Pure comfort/quality-of-life policy for VI-XR.
- `fovea` - Eye-tracked and fixed foveated Variable Rate Shading (VRS Tier 2) core logic.
- `frame` - Steam Frame controller metadata and policies.
- `haptics` - Per-hand haptic pulse queue, pattern mixer and heavy/light blend.
- `interact` - Pure world-interaction math and ABI marshalling shared by the VR runtime's
  native bridge (safety gates, call budgeting, slot codecs).
- `locomotion` - Pure locomotion helpers (teleport arc, gestures).
- `motion` - Motion controls: the engine-independent half of hand presence, aiming,
  pointers, melee, holsters and driving.
- `pacing` - Frame pacing: eye-spacing / display-period filters and bounded camera
  extrapolation.
- `stereo` - Pure, host-testable stereo mode configuration, GPU pass classification,
  stereo cost model and alternate-eye rendering logic.
- `ui` - Pure UI layout math for VI-XR panels.

## Tests

```sh
cargo test -p vixr-core --offline
```

The crate has no dependencies, so no network access is needed. Several modules carry
unit tests beside the code; `tests/fovea_tests.rs` holds the fovea tile-map integration
tests.

## Licence

GPL-3.0-or-later (the workspace licence). Files adapted or ported from other projects keep
their origin and licence in a header comment; see `THIRD-PARTY.md` at the repository root.
