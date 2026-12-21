//! Pure comfort/quality-of-life policy for VI-XR.
//!
//! Each submodule is self-contained, pure state (no clock, no I/O, no unsafe) so it can be driven
//! from `larp-gpu/src/vr/comfort.rs` with real frame timing and from host tests with synthetic
//! timing.

/// HUD head-lock while aiming, with a release tail.
pub mod hud;
/// Seated mode origin, calibration-ignore, stick-crouch policy.
pub mod seated;
/// Height / crouch offset, smoothed.
pub mod height;
/// IPD-correct world scale (translation only).
pub mod scale;
/// Scene-cut view reset detector with hysteresis.
pub mod scenecut;
/// Per-eye supersampling sizing + CAS sharpen reference math.
pub mod supersample;
/// Snap/smooth turn speed + comfort vignette parity.
pub mod turn;
pub mod body_yaw;
/// Physical crouch from real headset height and forward bend.
pub mod physical_crouch;
pub mod idle_keepalive;
/// Level recentre (gravity kept, yaw-only) and kept-frame LOCAL-space bookkeeping.
pub mod recenter;
