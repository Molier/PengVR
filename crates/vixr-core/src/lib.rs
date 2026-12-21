//! Pure, host-testable core logic and policy for VI-XR (no Windows/D3D12 types, no unsafe).
#![forbid(unsafe_code)]

pub mod comfort;
pub mod fovea;
pub mod frame;
pub mod haptics;
pub mod interact;
pub mod locomotion;
pub mod motion;
pub mod pacing;
pub mod stereo;
pub mod ui;
