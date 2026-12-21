//! Steam Frame controller metadata and policies.
//!
//! The interaction-profile path and input-path table were checked against BVRMods/larp-vr's
//! `crates/larp-gpu/src/vr/pad.rs` (commit 69cf12b, GPL-3.0; see `vr-mod/NOTICE.md`): the input
//! paths below already matched; only the profile path itself (`PROFILE`, below) was wrong,
//! missing the `_valve` suffix the runtime actually registers (`xrSuggestInteractionProfileBindings`
//! returned `XR_ERROR_PATH_UNSUPPORTED`, so every run silently fell back to Touch and the face
//! buttons read wrong, e.g. a press of A reading as `X 0x10`).

use std::collections::{BTreeMap, BTreeSet};

pub const PROFILE: &str = "/interaction_profiles/valve/frame_controller_valve";
pub const INTERACTION_EXTENSION: &str = "XR_VALVE_frame_controller_interaction";
pub const ANALOG_THRESHOLD_EXTENSION: &str = "XR_VALVE_analog_threshold";
pub const BINDING_MODIFICATION_EXTENSION: &str = "XR_KHR_binding_modification";

/// The pre-existing fallback interaction profiles `xr.rs` suggests bindings for. Kept here as the single source of
/// truth so adding the Frame can never silently drop or duplicate one of them; `xr.rs` and `controller_kind` both
/// consume this list instead of each hand-rolling their own profile strings.
pub const FALLBACK_TOUCH: &str = "/interaction_profiles/oculus/touch_controller";
pub const FALLBACK_INDEX: &str = "/interaction_profiles/valve/index_controller";
pub const FALLBACK_WMR: &str = "/interaction_profiles/microsoft/motion_controller";
pub const FALLBACK_SIMPLE: &str = "/interaction_profiles/khr/simple_controller";
pub const FALLBACK_PROFILES: &[&str] = &[
    FALLBACK_TOUCH,
    FALLBACK_INDEX,
    FALLBACK_WMR,
    FALLBACK_SIMPLE,
];

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Hand {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActionKind {
    Boolean,
    Float,
    Vector2,
    Pose,
    Haptic,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Gameplay,
    Finger,
    Pose,
    Haptic,
    RuntimeReserved,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalogThreshold {
    pub on: f32,
    pub off: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Binding {
    pub hand: Hand,
    pub path: &'static str,
    /// `None` means the component is deliberately runtime-reserved.
    pub action: Option<&'static str>,
    pub kind: ActionKind,
    pub role: Role,
    /// A pair name for components which must exist on both hands.
    pub symmetric: Option<&'static str>,
    /// Valve's hysteretic conversion of an analog source to a boolean action.
    pub threshold: Option<AnalogThreshold>,
}

const fn b(
    hand: Hand,
    path: &'static str,
    action: &'static str,
    kind: ActionKind,
    role: Role,
    symmetric: Option<&'static str>,
) -> Binding {
    Binding {
        hand,
        path,
        action: Some(action),
        kind,
        role,
        symmetric,
        threshold: None,
    }
}

const fn threshold(
    hand: Hand,
    path: &'static str,
    action: &'static str,
    symmetric: &'static str,
) -> Binding {
    Binding {
        hand,
        path,
        action: Some(action),
        kind: ActionKind::Boolean,
        role: Role::Gameplay,
        symmetric: Some(symmetric),
        threshold: Some(AnalogThreshold {
            on: 0.75,
            off: 0.40,
        }),
    }
}

const fn reserved(hand: Hand, path: &'static str, kind: ActionKind) -> Binding {
    Binding {
        hand,
        path,
        action: None,
        kind,
        role: Role::RuntimeReserved,
        symmetric: Some("system"),
        threshold: None,
    }
}

/// Every Frame OpenXR component used by VI-XR, plus the system components which are deliberately left to SteamVR.
///
/// Multiple physical components may feed one action (for example all thumb capacitive surfaces). The only physical
/// path intentionally bound to two actions is `/input/squeeze/value`: its float drives grab/curl continuously, while a
/// Valve analog-threshold modifier produces a hysteretic grip-intent boolean.
pub const BINDINGS: &[Binding] = &[
    reserved(
        Hand::Left,
        "/user/hand/left/input/system/click",
        ActionKind::Boolean,
    ),
    reserved(
        Hand::Left,
        "/user/hand/left/input/system/touch",
        ActionKind::Boolean,
    ),
    reserved(
        Hand::Right,
        "/user/hand/right/input/system/click",
        ActionKind::Boolean,
    ),
    reserved(
        Hand::Right,
        "/user/hand/right/input/system/touch",
        ActionKind::Boolean,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/thumbstick",
        "move",
        ActionKind::Vector2,
        Role::Gameplay,
        Some("thumbstick-axis"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/thumbstick",
        "look",
        ActionKind::Vector2,
        Role::Gameplay,
        Some("thumbstick-axis"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/thumbstick/click",
        "l3",
        ActionKind::Boolean,
        Role::Gameplay,
        Some("thumbstick-click"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/thumbstick/click",
        "r3",
        ActionKind::Boolean,
        Role::Gameplay,
        Some("thumbstick-click"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/thumbstick/touch",
        "thumb_left",
        ActionKind::Boolean,
        Role::Finger,
        Some("thumbstick-touch"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/thumbstick/touch",
        "thumb_right",
        ActionKind::Boolean,
        Role::Finger,
        Some("thumbstick-touch"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/trigger/value",
        "aim_brake",
        ActionKind::Float,
        Role::Gameplay,
        Some("trigger-value"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/trigger/value",
        "shoot_drive",
        ActionKind::Float,
        Role::Gameplay,
        Some("trigger-value"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/trigger/click",
        "aim_brake",
        ActionKind::Float,
        Role::Gameplay,
        Some("trigger-click"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/trigger/click",
        "shoot_drive",
        ActionKind::Float,
        Role::Gameplay,
        Some("trigger-click"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/trigger/touch",
        "point_left",
        ActionKind::Boolean,
        Role::Finger,
        Some("trigger-touch"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/trigger/touch",
        "point_right",
        ActionKind::Boolean,
        Role::Finger,
        Some("trigger-touch"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/squeeze/value",
        "grab_left",
        ActionKind::Float,
        Role::Gameplay,
        Some("grip-value"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/squeeze/value",
        "grab_right",
        ActionKind::Float,
        Role::Gameplay,
        Some("grip-value"),
    ),
    threshold(
        Hand::Left,
        "/user/hand/left/input/squeeze/value",
        "grip_press_left",
        "grip-threshold",
    ),
    threshold(
        Hand::Right,
        "/user/hand/right/input/squeeze/value",
        "grip_press_right",
        "grip-threshold",
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/squeeze/click",
        "grip_press_left",
        ActionKind::Boolean,
        Role::Gameplay,
        Some("grip-click"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/squeeze/click",
        "grip_press_right",
        ActionKind::Boolean,
        Role::Gameplay,
        Some("grip-click"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/squeeze/touch",
        "grip_touch_left",
        ActionKind::Boolean,
        Role::Finger,
        Some("grip-touch"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/squeeze/touch",
        "grip_touch_right",
        ActionKind::Boolean,
        Role::Finger,
        Some("grip-touch"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/bumper/click",
        "bumper_left",
        ActionKind::Boolean,
        Role::Gameplay,
        Some("bumper-click"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/bumper/click",
        "bumper_right",
        ActionKind::Boolean,
        Role::Gameplay,
        Some("bumper-click"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/bumper/touch",
        "point_left",
        ActionKind::Boolean,
        Role::Finger,
        Some("bumper-touch"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/bumper/touch",
        "point_right",
        ActionKind::Boolean,
        Role::Finger,
        Some("bumper-touch"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/view/click",
        "view",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/view/touch",
        "thumb_left",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/menu/click",
        "menu",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/menu/touch",
        "thumb_right",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/a/click",
        "a",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/b/click",
        "b",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/x/click",
        "x",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/y/click",
        "y",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/a/touch",
        "thumb_right",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/b/touch",
        "thumb_right",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/x/touch",
        "thumb_right",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/y/touch",
        "thumb_right",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/dpad_up/click",
        "dpad_up",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/dpad_right/click",
        "dpad_right",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/dpad_down/click",
        "dpad_down",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/dpad_left/click",
        "dpad_left",
        ActionKind::Boolean,
        Role::Gameplay,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/dpad_up/touch",
        "thumb_left",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/dpad_right/touch",
        "thumb_left",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/dpad_down/touch",
        "thumb_left",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/dpad_left/touch",
        "thumb_left",
        ActionKind::Boolean,
        Role::Finger,
        None,
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/grip/pose",
        "grip_pose_left",
        ActionKind::Pose,
        Role::Pose,
        Some("grip-pose"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/grip/pose",
        "grip_pose_right",
        ActionKind::Pose,
        Role::Pose,
        Some("grip-pose"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/input/aim/pose",
        "aim_pose_left",
        ActionKind::Pose,
        Role::Pose,
        Some("aim-pose"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/input/aim/pose",
        "aim_pose_right",
        ActionKind::Pose,
        Role::Pose,
        Some("aim-pose"),
    ),
    b(
        Hand::Left,
        "/user/hand/left/output/haptic",
        "haptic_left",
        ActionKind::Haptic,
        Role::Haptic,
        Some("haptic"),
    ),
    b(
        Hand::Right,
        "/user/hand/right/output/haptic",
        "haptic_right",
        ActionKind::Haptic,
        Role::Haptic,
        Some("haptic"),
    ),
];

/// Actions which make the Frame self-sufficient for title-pad gameplay, poses, fingers, and haptics.
pub const REQUIRED_ACTIONS: &[&str] = &[
    "move",
    "look",
    "aim_brake",
    "shoot_drive",
    "grab_left",
    "grab_right",
    "grip_press_left",
    "grip_press_right",
    "grip_touch_left",
    "grip_touch_right",
    "thumb_left",
    "thumb_right",
    "point_left",
    "point_right",
    "a",
    "b",
    "x",
    "y",
    "menu",
    "view",
    "l3",
    "r3",
    "bumper_left",
    "bumper_right",
    "dpad_up",
    "dpad_right",
    "dpad_down",
    "dpad_left",
    "grip_pose_left",
    "grip_pose_right",
    "aim_pose_left",
    "aim_pose_right",
    "haptic_left",
    "haptic_right",
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ControllerKind {
    Frame = 1,
    Index = 2,
    Touch = 3,
    Wmr = 4,
    Simple = 5,
    #[default]
    Unknown = 0,
}

pub fn controller_kind(profile: &str) -> ControllerKind {
    match profile {
        PROFILE => ControllerKind::Frame,
        FALLBACK_INDEX => ControllerKind::Index,
        FALLBACK_TOUCH => ControllerKind::Touch,
        FALLBACK_WMR => ControllerKind::Wmr,
        FALLBACK_SIMPLE => ControllerKind::Simple,
        _ => ControllerKind::Unknown,
    }
}

/// Mix Xbox-style pad rumble into the Frame's one haptic actuator per hand.
///
/// The legacy low motor remains on the left and high motor on the right. Trigger-rumble is added to the matching
/// hand by taking the stronger signal, which preserves the old mapping and never clips a weaker channel into noise.
pub fn haptic_amplitudes(low: u16, high: u16, left_trigger: u16, right_trigger: u16) -> [f32; 2] {
    let amplitude = |a: u16, b: u16| f32::from(a.max(b)) / f32::from(u16::MAX);
    [amplitude(low, left_trigger), amplitude(high, right_trigger)]
}

/// Validation used by tests and available to build-time tooling.
pub fn validate_bindings() -> Result<(), String> {
    let actions: BTreeSet<_> = BINDINGS.iter().filter_map(|b| b.action).collect();
    for required in REQUIRED_ACTIONS {
        if !actions.contains(required) {
            return Err(format!("Frame action has no binding: {required}"));
        }
    }

    let mut by_path: BTreeMap<&str, Vec<&Binding>> = BTreeMap::new();
    for binding in BINDINGS {
        if !binding.path.starts_with("/user/hand/") {
            return Err(format!("not an OpenXR user path: {}", binding.path));
        }
        by_path.entry(binding.path).or_default().push(binding);
    }
    for (path, bindings) in by_path {
        if bindings.len() > 1 {
            let actions: BTreeSet<_> = bindings.iter().filter_map(|b| b.action).collect();
            let allowed = path.ends_with("/input/squeeze/value")
                && actions.len() == 2
                && actions.iter().any(|a| a.starts_with("grab_"))
                && actions.iter().any(|a| a.starts_with("grip_press_"));
            if !allowed {
                return Err(format!("conflicting Frame path {path}: {actions:?}"));
            }
        }
    }

    let mut symmetric: BTreeMap<&str, BTreeSet<Hand>> = BTreeMap::new();
    for binding in BINDINGS.iter().filter(|b| b.role != Role::RuntimeReserved) {
        if let Some(pair) = binding.symmetric {
            symmetric.entry(pair).or_default().insert(binding.hand);
        }
    }
    for (pair, hands) in symmetric {
        if hands != BTreeSet::from([Hand::Left, Hand::Right]) {
            return Err(format!(
                "Frame symmetry group {pair} is not left/right: {hands:?}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_table_has_no_unintended_conflicts_and_symmetric_pairs_are_complete() {
        validate_bindings().unwrap();
    }

    #[test]
    fn every_non_system_component_is_application_bound() {
        assert!(
            BINDINGS
                .iter()
                .filter(|b| b.role != Role::RuntimeReserved)
                .all(|b| b.action.is_some())
        );
        assert_eq!(
            BINDINGS
                .iter()
                .filter(|b| b.role == Role::RuntimeReserved)
                .count(),
            4
        );
    }

    #[test]
    fn analog_grip_threshold_has_hysteresis_on_both_hands() {
        let thresholds: Vec<_> = BINDINGS
            .iter()
            .filter_map(|b| b.threshold.map(|t| (b.hand, t)))
            .collect();
        assert_eq!(thresholds.len(), 2);
        assert_eq!(
            thresholds.iter().map(|(h, _)| *h).collect::<BTreeSet<_>>(),
            BTreeSet::from([Hand::Left, Hand::Right])
        );
        assert!(
            thresholds
                .iter()
                .all(|(_, t)| t.on > t.off && t.off > 0.0 && t.on <= 1.0)
        );
    }

    #[test]
    fn live_profile_classifier_keeps_fallbacks_distinct() {
        assert_eq!(controller_kind(PROFILE), ControllerKind::Frame);
        assert_eq!(
            controller_kind("/interaction_profiles/valve/index_controller"),
            ControllerKind::Index
        );
        assert_eq!(
            controller_kind("/interaction_profiles/oculus/touch_controller"),
            ControllerKind::Touch
        );
        assert_eq!(
            controller_kind("/interaction_profiles/microsoft/motion_controller"),
            ControllerKind::Wmr
        );
        assert_eq!(
            controller_kind("/interaction_profiles/khr/simple_controller"),
            ControllerKind::Simple
        );
        assert_eq!(
            controller_kind("/interaction_profiles/vendor/unknown"),
            ControllerKind::Unknown
        );
    }

    #[test]
    fn trigger_rumble_is_mixed_into_the_corresponding_hand() {
        assert_eq!(haptic_amplitudes(0, 0, 0, 0), [0.0, 0.0]);
        assert_eq!(haptic_amplitudes(u16::MAX, 0, 1, 0), [1.0, 0.0]);
        assert_eq!(haptic_amplitudes(0, 0, u16::MAX, u16::MAX), [1.0, 1.0]);
        let [left, right] = haptic_amplitudes(100, 400, 300, 200);
        assert_eq!(left, 300.0 / 65535.0);
        assert_eq!(right, 400.0 / 65535.0);
    }

    #[test]
    fn fallback_profiles_are_intact_and_distinct_from_frame() {
        assert_eq!(FALLBACK_PROFILES.len(), 4);
        let mut all: BTreeSet<&str> = FALLBACK_PROFILES.iter().copied().collect();
        assert_eq!(all.len(), 4, "fallback profile list has a duplicate");
        assert!(
            all.insert(PROFILE),
            "Frame profile must not equal a fallback"
        );
        for profile in all {
            assert!(profile.starts_with("/interaction_profiles/"));
            assert_ne!(controller_kind(profile), ControllerKind::Unknown);
        }
        assert_eq!(
            controller_kind("/interaction_profiles/vendor/unknown"),
            ControllerKind::Unknown
        );
    }
}
