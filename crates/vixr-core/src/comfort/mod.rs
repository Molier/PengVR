//! Pure comfort/quality-of-life policy for VI-XR.
//!
//! Each submodule is self-contained, pure state (no clock, no I/O, no unsafe) so it can be driven
//! from `larp-gpu/src/vr/comfort.rs` with real frame timing and from host tests with synthetic
//! timing.

/// The player's body against the character's: world scale and reach.
pub mod body;
/// The view closed while the title's camera moves by itself.
pub mod blink;
/// The own body leans and crouches with the wearer.
pub mod body_follow;
pub mod body_yaw;
/// The eyes against the shoulders while the character crouches.
pub mod crouch_eyes;
/// A scripted camera shown on a screen in the room.
pub mod cutscene;
/// A panel that glides after the head.
pub mod follow;
/// Height / crouch offset, smoothed.
pub mod height;
/// HUD head-lock while aiming, with a release tail.
pub mod hud;
pub mod idle_keepalive;
/// Physical crouch from real headset height and forward bend.
pub mod physical_crouch;
/// Level recentre (gravity kept, yaw-only) and kept-frame LOCAL-space bookkeeping.
pub mod recenter;
/// The body walks after the head in the room.
pub mod roomscale;
/// IPD-correct world scale (translation only).
pub mod scale;
/// Scene-cut view reset detector with hysteresis.
pub mod scenecut;
/// Seated mode origin, calibration-ignore, stick-crouch policy.
pub mod seated;
/// The view's place held while the character moves its head.
pub mod own_body;
pub mod steady_view;
/// Stairs and kerbs lift the camera's base at a limited rate.
pub mod step_smooth;
/// Per-eye supersampling sizing + CAS sharpen reference math.
pub mod supersample;
/// Snap/smooth turn speed + comfort vignette parity.
pub mod turn;
/// A share of a vehicle's pitch and roll taken out of the eyes, by kind.
pub mod vehicle_horizon;
