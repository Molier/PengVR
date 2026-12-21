//! Frame pacing: eye-spacing / display-period filters and bounded camera extrapolation.
//!
//! Pure, deterministic, host-testable policy (no clock, no I/O, no unsafe). Adapted from
//! egaliTechnology/larp-vr `crates/larp-gpu/src/vr/` at 9ead949 (GPL-3.0); see each submodule.

pub mod cadence;
pub mod prediction;
