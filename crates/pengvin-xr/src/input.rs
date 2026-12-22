// The Steam Frame controllers' profile, its extension's way through `ExtensionSet::other` and the gamepad layout follow
// bvrmods' larp-vr, crates/larp-gpu/src/vr/pad.rs (GPL-3.0); component names were checked against Valve's
// openxr utils (SteamFrameControllerProfile.cs, BSD-3-Clause). Code is ours. See THIRD-PARTY.md.
//! The controllers: buttons, sticks, triggers, both hands' poses and haptics, as one OpenXR action set.
//!
//! ```text
//! present worker   start(): actions, bindings, the session's one xrAttachSessionActionSets
//! input poll       sync(): xrSyncActions and every state, about 125 times a second -> Raw
//! title's thread   hands(): grip and aim poses at the time the frame should be shown, from the recentred origin
//! input poll       vibrate(): the title's motor levels, or a pulse of our own
//! ```
//!
//! A session attaches action sets once, so a second set (eye gaze) has to join the call in [`start`].
//! The runtime gives a hand's state only while the session has the focus; without it everything reads as let go.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use openxr as xr;

use crate::head::{self, Pose};
use crate::{G, XrError, session};

pub const FRAME_EXTENSION: &str = "XR_VALVE_frame_controller_interaction";
const HANDS: [&str; 2] = ["/user/hand/left", "/user/hand/right"];
pub const LEFT: usize = 0;
pub const RIGHT: usize = 1;

/// A gamepad's buttons, with the values the host's pads use.
pub mod button {
    pub const MENU: u32 = 0x1;
    pub const VIEW: u32 = 0x2;
    pub const A: u32 = 0x4;
    pub const B: u32 = 0x8;
    pub const X: u32 = 0x10;
    pub const Y: u32 = 0x20;
    pub const UP: u32 = 0x40;
    pub const DOWN: u32 = 0x80;
    pub const LEFT: u32 = 0x100;
    pub const RIGHT: u32 = 0x200;
    pub const LEFT_SHOULDER: u32 = 0x400;
    pub const RIGHT_SHOULDER: u32 = 0x800;
    pub const LEFT_STICK: u32 = 0x1000;
    pub const RIGHT_STICK: u32 = 0x2000;
}

/// The button actions: name, shown name, gamepad button.
const BUTTONS: [(&str, &str, u32); 14] = [
    ("a", "A", button::A),
    ("b", "B", button::B),
    ("x", "X", button::X),
    ("y", "Y", button::Y),
    ("menu", "Menu", button::MENU),
    ("view", "View", button::VIEW),
    ("up", "D-pad up", button::UP),
    ("down", "D-pad down", button::DOWN),
    ("left", "D-pad left", button::LEFT),
    ("right", "D-pad right", button::RIGHT),
    ("left_shoulder", "Left shoulder", button::LEFT_SHOULDER),
    ("right_shoulder", "Right shoulder", button::RIGHT_SHOULDER),
    ("left_stick_click", "Left stick click", button::LEFT_STICK),
    ("right_stick_click", "Right stick click", button::RIGHT_STICK),
];

/// Where a kind of controller has its controls. A runtime refuses a whole profile for one path it does not know.
struct Profile {
    path: &'static str,
    /// Offered only with [`FRAME_EXTENSION`].
    frame: bool,
    /// Per action name, the component below `/user/hand/`.
    buttons: &'static [(&'static str, &'static str)],
    trigger: &'static str,
    squeeze: Option<&'static str>,
    stick: Option<&'static str>,
    dpad: bool,
}

const FRAME_BUTTONS: &[(&str, &str)] = &[
    ("a", "right/input/a/click"),
    ("b", "right/input/b/click"),
    ("x", "right/input/x/click"),
    ("y", "right/input/y/click"),
    ("menu", "right/input/menu/click"),
    ("view", "left/input/view/click"),
    ("up", "left/input/dpad_up/click"),
    ("down", "left/input/dpad_down/click"),
    ("left", "left/input/dpad_left/click"),
    ("right", "left/input/dpad_right/click"),
    ("left_stick_click", "left/input/thumbstick/click"),
    ("right_stick_click", "right/input/thumbstick/click"),
];

/// The Frame's shoulder button: runtimes and Valve's own documents do not agree on its name.
const FRAME_SHOULDERS: [&str; 2] = ["bumper", "shoulder"];

const PROFILES: [Profile; 4] = [
    Profile {
        path: "/interaction_profiles/valve/frame_controller_valve",
        frame: true,
        buttons: FRAME_BUTTONS,
        trigger: "trigger/value",
        squeeze: Some("squeeze/value"),
        stick: Some("thumbstick"),
        dpad: true,
    },
    Profile {
        path: "/interaction_profiles/oculus/touch_controller",
        frame: false,
        buttons: &[
            ("a", "right/input/a/click"),
            ("b", "right/input/b/click"),
            ("x", "left/input/x/click"),
            ("y", "left/input/y/click"),
            ("menu", "left/input/menu/click"),
            ("left_shoulder", "left/input/squeeze/value"),
            ("right_shoulder", "right/input/squeeze/value"),
            ("left_stick_click", "left/input/thumbstick/click"),
            ("right_stick_click", "right/input/thumbstick/click"),
        ],
        trigger: "trigger/value",
        squeeze: Some("squeeze/value"),
        stick: Some("thumbstick"),
        dpad: false,
    },
    Profile {
        path: "/interaction_profiles/valve/index_controller",
        frame: false,
        buttons: &[
            ("a", "right/input/a/click"),
            ("b", "right/input/b/click"),
            ("x", "left/input/a/click"),
            ("y", "left/input/b/click"),
            ("menu", "left/input/trackpad/force"),
            ("view", "right/input/trackpad/force"),
            ("left_shoulder", "left/input/squeeze/force"),
            ("right_shoulder", "right/input/squeeze/force"),
            ("left_stick_click", "left/input/thumbstick/click"),
            ("right_stick_click", "right/input/thumbstick/click"),
        ],
        trigger: "trigger/value",
        squeeze: Some("squeeze/value"),
        stick: Some("thumbstick"),
        dpad: false,
    },
    Profile {
        path: "/interaction_profiles/khr/simple_controller",
        frame: false,
        buttons: &[("menu", "left/input/menu/click"), ("a", "right/input/menu/click")],
        trigger: "select/click",
        squeeze: None,
        stick: None,
        dpad: false,
    },
];

/// The controllers as they are, by hand (left, right).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Raw {
    /// Of [`button`].
    pub buttons: u32,
    pub triggers: [f32; 2],
    pub squeezes: [f32; 2],
    /// Right and up are positive.
    pub sticks: [[f32; 2]; 2],
    /// The controllers have a D-pad.
    pub dpad: bool,
}

/// One hand from the recentred origin ([`head::Sample::recentred`]'s space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hand {
    /// Points along -Z.
    pub aim: Pose,
    pub grip: Pose,
}

struct Side {
    path: xr::Path,
    aim: xr::Space,
    grip: xr::Space,
    /// Motor level given last, and when.
    level: (f32, Instant),
    pulse_until: Option<Instant>,
}

struct Input {
    set: xr::ActionSet,
    buttons: [(xr::Action<bool>, u32); BUTTONS.len()],
    trigger: xr::Action<f32>,
    squeeze: xr::Action<f32>,
    stick: xr::Action<xr::Vector2f>,
    haptic: xr::Action<xr::Haptic>,
    sides: [Side; 2],
    local: xr::Space,
    dpad: bool,
    tell_profile: bool,
    stats: Stats,
    // Last: everything above belongs to it.
    session: xr::Session<G>,
}

struct Stats {
    since: Instant,
    syncs: u32,
    active: u32,
    failed: u32,
    located: [u32; 2],
    lost: [u32; 2],
    last: Raw,
}

impl Stats {
    fn new() -> Self {
        Self { since: Instant::now(), syncs: 0, active: 0, failed: 0, located: [0; 2], lost: [0; 2], last: Raw::default() }
    }
}

static WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static INPUT: Mutex<Option<Input>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Input>> {
    INPUT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks for the controllers; before the session is made.
pub fn want() {
    WANTED.store(true, std::sync::atomic::Ordering::Release);
}

/// Whether controllers are asked for. Without them the picture goes on: a failure is told and that is all.
pub(crate) fn start(session: &xr::Session<G>) -> bool {
    if !WANTED.load(std::sync::atomic::Ordering::Acquire) {
        return false;
    }
    match Input::new(session) {
        Ok(input) => *lock() = Some(input),
        Err(error) => tracing::warn!(%error, "vr.input: no controllers"),
    }
    true
}

/// The actions hold the session: this runs before the host destroys its Vulkan device.
pub(crate) fn stop() {
    drop(lock().take());
}

pub(crate) fn profile_changed() {
    if let Some(input) = lock().as_mut() {
        input.tell_profile = true;
    }
}

/// The controllers now; `None` while no session has any or the headset's focus is elsewhere.
pub fn sync() -> Option<Raw> {
    lock().as_mut()?.sync()
}

/// Both hands (left, right) at the time a frame drawn now should be shown.
pub fn hands() -> [Option<Hand>; 2] {
    let (Some(target_ns), Some(center)) = (head::target_ns(), head::center()) else {
        return [None; 2];
    };
    let mut input = lock();
    let Some(input) = input.as_mut() else {
        return [None; 2];
    };
    [LEFT, RIGHT].map(|side| input.hand(side, xr::Time::from_nanos(target_ns), &center))
}

/// Sets a hand's motor, `0..=1`; to be called again while it should go on.
pub fn vibrate(side: usize, level: f32) {
    if let Some(input) = lock().as_mut() {
        input.vibrate(side, level);
    }
}

/// One short pulse of our own; the title's levels wait for its end.
pub fn pulse(side: usize, level: f32, length: Duration) {
    if let Some(input) = lock().as_mut() {
        input.pulse(side, level, length);
    }
}

impl Input {
    fn new(session: &xr::Session<G>) -> Result<Self, XrError> {
        let instance = session.instance();
        let call = |name| move |r| XrError::from_call(name, r);
        let path = |p: &str| instance.string_to_path(p).map_err(call("xrStringToPath"));
        let hands = [path(HANDS[LEFT])?, path(HANDS[RIGHT])?];
        let set = instance.create_action_set("play", "Play", 0).map_err(call("xrCreateActionSet"))?;
        fn action<T: xr::ActionTy>(
            set: &xr::ActionSet,
            name: &str,
            shown: &str,
            hands: &[xr::Path],
        ) -> Result<xr::Action<T>, XrError> {
            set.create_action::<T>(name, shown, hands).map_err(|r| XrError::from_call("xrCreateAction", r))
        }
        let mut buttons = Vec::with_capacity(BUTTONS.len());
        for (name, shown, bit) in BUTTONS {
            buttons.push((action::<bool>(&set, name, shown, &[])?, bit));
        }
        let Ok(buttons) = <[_; BUTTONS.len()]>::try_from(buttons) else { unreachable!("one action for each") };
        let trigger = action::<f32>(&set, "trigger", "Trigger", &hands)?;
        let squeeze = action::<f32>(&set, "squeeze", "Grip", &hands)?;
        let stick = action::<xr::Vector2f>(&set, "stick", "Stick", &hands)?;
        let aim = action::<xr::Posef>(&set, "aim", "Aim", &hands)?;
        let grip = action::<xr::Posef>(&set, "hand", "Hand", &hands)?;
        let haptic = action::<xr::Haptic>(&set, "vibrate", "Vibration", &hands)?;

        let mut taken = Vec::new();
        for profile in &PROFILES {
            let shoulders: &[&str] = if profile.frame { &FRAME_SHOULDERS } else { &[""] };
            let mut refused = None;
            for shoulder in shoulders {
                let mut bindings = Vec::new();
                for (name, component) in profile.buttons {
                    let at = BUTTONS.iter().position(|b| b.0 == *name).expect("a named button");
                    bindings.push(xr::Binding::new(&buttons[at].0, path(&format!("/user/hand/{component}"))?));
                }
                for hand in HANDS {
                    if profile.frame {
                        let name = if hand == HANDS[LEFT] { "left_shoulder" } else { "right_shoulder" };
                        let at = BUTTONS.iter().position(|b| b.0 == name).expect("a named button");
                        bindings.push(xr::Binding::new(&buttons[at].0, path(&format!("{hand}/input/{shoulder}/click"))?));
                    }
                    bindings.push(xr::Binding::new(&trigger, path(&format!("{hand}/input/{}", profile.trigger))?));
                    if let Some(at) = profile.squeeze {
                        bindings.push(xr::Binding::new(&squeeze, path(&format!("{hand}/input/{at}"))?));
                    }
                    if let Some(at) = profile.stick {
                        bindings.push(xr::Binding::new(&stick, path(&format!("{hand}/input/{at}"))?));
                    }
                    bindings.push(xr::Binding::new(&aim, path(&format!("{hand}/input/aim/pose"))?));
                    bindings.push(xr::Binding::new(&grip, path(&format!("{hand}/input/grip/pose"))?));
                    bindings.push(xr::Binding::new(&haptic, path(&format!("{hand}/output/haptic"))?));
                }
                match instance.suggest_interaction_profile_bindings(path(profile.path)?, &bindings) {
                    Ok(()) => {
                        taken.push(format!("{} {shoulder}", profile.path).trim_end().to_owned());
                        refused = None;
                        break;
                    }
                    Err(error) => refused = Some(error),
                }
            }
            if let Some(error) = refused {
                tracing::info!(profile = profile.path, %error, "vr.input: the runtime does not take this profile");
            }
        }
        if taken.is_empty() {
            return Err(XrError::Unsupported("no controller profile was taken"));
        }
        // Once a session: a second action set must be named here too.
        session.attach_action_sets(&[&set]).map_err(call("xrAttachSessionActionSets"))?;
        let side = |i: usize| -> Result<Side, XrError> {
            let space = |a: &xr::Action<xr::Posef>| {
                a.create_space(session, hands[i], xr::Posef::IDENTITY).map_err(call("xrCreateActionSpace"))
            };
            Ok(Side { path: hands[i], aim: space(&aim)?, grip: space(&grip)?, level: (0.0, Instant::now()), pulse_until: None })
        };
        tracing::info!(profiles = ?taken, "vr.input: controllers bound");
        Ok(Self {
            sides: [side(LEFT)?, side(RIGHT)?],
            local: session::create_reference_space(session, xr::ReferenceSpaceType::LOCAL)?,
            set,
            buttons,
            trigger,
            squeeze,
            stick,
            haptic,
            dpad: false,
            tell_profile: true,
            stats: Stats::new(),
            session: session.clone(),
        })
    }

    fn sync(&mut self) -> Option<Raw> {
        let session = &self.session;
        self.stats.syncs += 1;
        if session.sync_actions(&[xr::ActiveActionSet::new(&self.set)]).is_err() {
            self.stats.failed += 1;
            self.report();
            return None;
        }
        let mut active = false;
        let mut raw = Raw { dpad: self.dpad, ..Raw::default() };
        for (action, bit) in &self.buttons {
            if let Ok(state) = action.state(session, xr::Path::NULL)
                && state.is_active
            {
                active = true;
                raw.buttons |= if state.current_state { *bit } else { 0 };
            }
        }
        let unit = |v: f32| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
        for (i, side) in self.sides.iter().enumerate() {
            for (action, value) in [(&self.trigger, &mut raw.triggers[i]), (&self.squeeze, &mut raw.squeezes[i])] {
                if let Ok(state) = action.state(session, side.path)
                    && state.is_active
                {
                    active = true;
                    *value = unit(state.current_state).max(0.0);
                }
            }
            if let Ok(state) = self.stick.state(session, side.path)
                && state.is_active
            {
                active = true;
                raw.sticks[i] = [unit(state.current_state.x), unit(state.current_state.y)];
            }
        }
        self.stats.active += u32::from(active);
        self.stats.last = raw;
        if active && std::mem::take(&mut self.tell_profile) {
            self.profile();
            raw.dpad = self.dpad;
        }
        self.report();
        active.then_some(raw)
    }

    fn profile(&mut self) {
        let names = [LEFT, RIGHT].map(|i| {
            let profile = self.session.current_interaction_profile(self.sides[i].path).ok()?;
            if profile == xr::Path::NULL {
                return None;
            }
            self.session.instance().path_to_string(profile).ok()
        });
        self.dpad = PROFILES.iter().any(|p| p.dpad && names[LEFT].as_deref() == Some(p.path));
        tracing::info!(left = ?names[LEFT], right = ?names[RIGHT], dpad = self.dpad, "vr.input: controllers in use");
    }

    fn hand(&mut self, i: usize, time: xr::Time, center: &Pose) -> Option<Hand> {
        let locate = |space: &xr::Space| {
            let at = space.locate(&self.local, time).ok()?;
            let whole = xr::SpaceLocationFlags::ORIENTATION_VALID | xr::SpaceLocationFlags::POSITION_VALID;
            at.location_flags.contains(whole).then(|| {
                let pose = Pose::from(at.pose);
                let (orientation, position) = vixr_core::stereo::camera::recentred(
                    center.orientation,
                    center.position,
                    pose.orientation,
                    pose.position,
                );
                Pose { orientation, position }
            })
        };
        let hand = locate(&self.sides[i].aim)
            .zip(locate(&self.sides[i].grip))
            .map(|(aim, grip)| Hand { aim, grip });
        (if hand.is_some() { &mut self.stats.located } else { &mut self.stats.lost })[i] += 1;
        hand
    }

    fn apply(&mut self, i: usize, level: f32, length: Duration) {
        let side = &mut self.sides[i];
        let _ = if level > 0.01 {
            let event = xr::HapticVibration::new()
                .amplitude(level.min(1.0))
                .duration(xr::Duration::from_nanos(length.as_nanos() as i64))
                .frequency(0.0);
            self.haptic.apply_feedback(&self.session, side.path, &event)
        } else {
            self.haptic.stop_feedback(&self.session, side.path)
        };
        side.level = (level, Instant::now());
    }

    fn vibrate(&mut self, i: usize, level: f32) {
        let side = &mut self.sides[i];
        if side.pulse_until.is_some_and(|until| Instant::now() < until) {
            return;
        }
        side.pulse_until = None;
        let (was, at) = side.level;
        // A pulse outlasts two of its renewals, and ends by itself when the title stops asking.
        if (level - was).abs() > 0.01 || (level > 0.01 && at.elapsed() >= Duration::from_millis(60)) {
            self.apply(i, level, Duration::from_millis(130));
        }
    }

    fn pulse(&mut self, i: usize, level: f32, length: Duration) {
        self.apply(i, level, length);
        self.sides[i].pulse_until = Some(Instant::now() + length);
    }

    fn report(&mut self) {
        let s = &self.stats;
        if s.since.elapsed() < Duration::from_secs(1) {
            return;
        }
        let r = s.last;
        tracing::info!(syncs = s.syncs, active = s.active, failed = s.failed, located = ?s.located, lost = ?s.lost,
            buttons = format_args!("{:#x}", r.buttons), triggers = ?r.triggers, squeezes = ?r.squeezes, sticks = ?r.sticks,
            "vr.input: per second");
        self.stats = Stats { last: r, ..Stats::new() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frames_controllers_have_every_gamepad_button() {
        let frame = PROFILES.iter().find(|p| p.frame).unwrap();
        let bound = |name: &str| frame.buttons.iter().any(|b| b.0 == name) || name.ends_with("_shoulder");
        assert!(BUTTONS.iter().all(|b| bound(b.0)));
        assert_eq!(BUTTONS.iter().fold(0, |all, b| all | b.2), 0x3FFF);
    }

    #[test]
    fn every_binding_names_an_action_and_a_component() {
        for profile in &PROFILES {
            for (name, component) in profile.buttons {
                assert!(BUTTONS.iter().any(|b| b.0 == *name), "{name}");
                assert!(component.starts_with("left/input/") || component.starts_with("right/input/"), "{component}");
            }
        }
    }

    #[test]
    fn without_a_session_there_are_no_controllers() {
        assert_eq!(sync(), None);
        assert_eq!(hands(), [None; 2]);
        vibrate(LEFT, 1.0);
        pulse(RIGHT, 1.0, Duration::from_millis(10));
    }
}
