//! Motion controls: the engine-independent half of hand presence, aiming, pointers, melee, holsters and driving.
//!
//! Most of this module is reused from cyberpunk-vr-port (MIT, commit d0b863ba; each file names its source file in its
//! header), taken as it is apart from import paths and the removal of its C ABI exports: no engine types, no
//! platform calls, no `unsafe`. The title side (which hook feeds which pose, what is written back) lives in the
//! engine-bound layer built on this crate.
//!
//! Reused as is (cyberpunk-vr-port):
//! * [`cmath`], [`xr`], [`qmath`]: the C-exact scalar helpers, OpenXR vector/quaternion math, the solver's arrays.
//! * [`filter`]: velocity-adaptive One-Euro hand pose filter and the two-hand "focus" rotation filter.
//! * [`reacquire`]: a hand that lost tracking glides back to where it is (lifted from its C layout).
//! * [`recoil`]: the rendered hand's damped recoil spring, frame-rate independent.
//! * [`fingers`]: finger curl targets from grip, trigger and thumb (and from tracked hands).
//! * [`swipe`]: the grip-held downward swipe that summons a menu.
//! * [`trigger`]: stick dead zones and the weapon trigger's break/reset hysteresis per weapon class.
//! * [`throw_velocity`] (+ [`vec64`]): a throw's release velocity and spin from the hand's recent samples (the peak, not
//!   the slowing tail), and the held body's lag for heavy weapons.
//! * [`blade`]: swept blade capsule/box contact against a target (melee hit geometry, no tunnelling).
//! * [`aim_help`]: the gun sticks a little to people; how the controller is held to have the gun point where meant.
//! * [`aim_dwell`]: which target counts as aimed at, debounced over time.
//! * [`wheel`]: steering with the hands (cabin-wheel curve, two-hand angle, prediction, holding through gaps).
//! * [`ladder`] (+ [`ladder_hands`]): hand-over-hand ladder climbing (rails, rungs, closest grip, the climber that turns
//!   gripping hands' pull into ladder input, the pull-to-exit near the top). Tests are VI-XR's (`ladder_tests.rs`).
//!
//! Adapted (the pure core lifted out of an engine-bound function, credited in the file):
//! * [`pointer`]: ray against a panel in canvas pixels, the both-sticks hold chord, plus a radial wheel pick.
//! * [`ik`]: two-bone arm solve with the VRArmIK elbow swivel model.
//! * [`holster`]: body-relative holster zones with reach radii.
//! * [`aim`]: aim sources (hand, two-hand, head), muzzle origin and two-hand support filter.
//!
//! From egaliTechnology/larp-vr `9ead949` (GPL-3.0, arm IK itself from kestrel-next GPL-3.0-or-later):
//! * [`grip_target`]: controller grip sample to the arm IK's wrist target and aim rotation, wrist pitch trim.
//! * [`two_hand_grip`]: two-handed gun stabilisation along the barrel with hysteresis and a foregrip blend.
//! * [`model_ik`]: model-space two-bone solve (shoulder excursion/retreat) and wrist twist sharing.
//! * [`arm_rig`]: the arms among the title's bones, the whole change for a pair of wrists, and held things with them.
//! * [`gun_aim`]: decoupled gun aim loop, head-view anchor, red-dot projection, aiming-eye shift.

// The ported modules keep upstream's spelling of their arithmetic; lints on style alone are allowed there.
pub mod aim;
pub mod aim_check;
pub mod arm_calm;
pub mod sleeves;
pub mod arm_rig;
#[allow(
    clippy::excessive_precision,
    clippy::approx_constant,
    clippy::manual_range_contains,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if,
    clippy::module_inception,
    clippy::legacy_numeric_constants
)]
pub mod aim_dwell;
pub mod aim_help;
#[allow(
    clippy::excessive_precision,
    clippy::approx_constant,
    clippy::manual_range_contains,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if,
    clippy::module_inception,
    clippy::legacy_numeric_constants
)]
pub mod blade;
pub mod cmath;
#[allow(
    clippy::excessive_precision,
    clippy::approx_constant,
    clippy::manual_range_contains,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if,
    clippy::module_inception,
    clippy::legacy_numeric_constants
)]
pub mod filter;
pub mod fingers;
pub mod grip_target;
pub mod gun_aim;
pub mod gun_hold;
pub mod holster;
#[allow(
    clippy::excessive_precision,
    clippy::approx_constant,
    clippy::manual_range_contains,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if,
    clippy::module_inception,
    clippy::legacy_numeric_constants
)]
pub mod ik;
#[allow(
    clippy::excessive_precision,
    clippy::approx_constant,
    clippy::manual_range_contains,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if,
    clippy::module_inception,
    clippy::legacy_numeric_constants
)]
pub mod ladder;
#[allow(
    clippy::excessive_precision,
    clippy::approx_constant,
    clippy::manual_range_contains,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if,
    clippy::module_inception,
    clippy::legacy_numeric_constants
)]
pub mod ladder_hands;
#[cfg(test)]
mod ladder_tests;
pub mod model_ik;
pub mod pointer;
pub mod qmath;
pub mod reacquire;
pub mod recoil;
pub mod steer;
pub mod trigger_finger;
pub mod swipe;
pub mod throw_velocity;
#[allow(
    clippy::excessive_precision,
    clippy::approx_constant,
    clippy::manual_range_contains,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if,
    clippy::module_inception,
    clippy::legacy_numeric_constants
)]
pub mod trigger;
pub mod two_hand_grip;
pub mod vec64;
#[allow(
    clippy::excessive_precision,
    clippy::approx_constant,
    clippy::manual_range_contains,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::collapsible_if,
    clippy::module_inception,
    clippy::legacy_numeric_constants
)]
pub mod wheel;
pub mod wheel_range;
pub mod xr;
/// Swimming by the arms.
pub mod swim;
/// Healing by hand, from behind the shoulder.
pub mod heal;
