//! Pure UI layout math for VI-XR panels.
//!
//! Self-contained helpers (no clock, no I/O, no unsafe) so panel placement and
//! item layout can be driven from host tests with synthetic poses.

/// The world-locked flat-screen (menu) quad: front-facing placement and re-anchor rule.
pub mod quad;
/// vr-next6: the HUD and laser quad layers' placement (live16 item 4).
pub mod overlay;
/// The weapon / radio wheel's stick routing while LB holds it open.
pub mod wheel;
/// Wrist/watch panel placement plus grid/radial item layout and hit testing.
pub mod wrist;
