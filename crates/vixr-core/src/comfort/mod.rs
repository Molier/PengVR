//! Pure comfort/quality-of-life policy for VI-XR (lead `quick`, cards 310/311, reviewed).
//!
//! Each submodule is self-contained, pure state (no clock, no I/O, no unsafe) so it can be driven
//! from `larp-gpu/src/vr/comfort.rs` with real frame timing and from host tests with synthetic
//! timing. See `docs/tasks/31*.md` for the task cards and `/opt/vi-vr/docs/agents/quick.md` for the
//! gap-list items each module answers.

/// Item 1 (#12): HUD head-lock while aiming, with a release tail.
pub mod hud;
/// Item 2 (#13): seated mode origin, calibration-ignore, stick-crouch policy.
pub mod seated;
/// Item 3 (#14): height / crouch offset, smoothed.
pub mod height;
/// Item 4 (#15): IPD-correct world scale (translation only).
pub mod scale;
/// Item 5 (#19): scene-cut view reset detector with hysteresis.
pub mod scenecut;
/// Item 6 (#23): per-eye supersampling sizing + CAS sharpen reference math.
pub mod supersample;
/// Item 7: snap/smooth turn speed + comfort vignette parity.
pub mod turn;
pub mod body_yaw;
/// Physical crouch from real headset height and forward bend.
pub mod physical_crouch;
pub mod idle_keepalive;
/// Level recentre (gravity kept, yaw-only) and kept-frame LOCAL-space bookkeeping.
pub mod recenter;
