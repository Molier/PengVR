// The Steam Frame controllers' profile, its extension's way through `ExtensionSet::other` and the gamepad layout follow
// bvrmods' larp-vr, crates/larp-gpu/src/vr/pad.rs (GPL-3.0); component names were checked against Valve's
// openxr utils (SteamFrameControllerProfile.cs, BSD-3-Clause). Code is ours. See THIRD-PARTY.md.
//! The controllers: buttons, sticks, triggers, both hands' poses and haptics, as one OpenXR action set.
//!
//! ```text
//! present worker   start(): actions, bindings, the session's one xrAttachSessionActionSets
//! input poll       sync(): xrSyncActions and every state, about 125 times a second -> Raw
//! title's thread   hands_at(): grip and aim poses at the time the frame should be shown, from the recentred origin
//! input poll       vibrate(): a hand's motor, strength and pitch, or a pulse of our own
//! ```
//!
//! Every click and every touch is an action of its own, named by what it is on: `a` and `a_touch`. A profile is offered
//! whole first, and without the touches and end stops when the runtime knows no such components.
//!
//! A session attaches action sets once, so a second set (eye gaze) has to join the call in [`start`].
//! The runtime gives a hand's state only while the session has the focus; without it everything reads as let go.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use openxr as xr;

use crate::head::{self, Pose};
use crate::{G, XrError, session};

pub const FRAME_EXTENSION: &str = "XR_VALVE_frame_controller_interaction";
/// The pitches we ask of a motor. The controllers' real range is not published.
const HZ: [f32; 2] = [30.0, 400.0];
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
    // Not of a gamepad. As a click: the end of the pull. The same bits are the touches in `Raw::touches`.
    pub const LEFT_TRIGGER: u32 = 0x4000;
    pub const RIGHT_TRIGGER: u32 = 0x8000;
    pub const LEFT_GRIP: u32 = 0x1_0000;
    pub const RIGHT_GRIP: u32 = 0x2_0000;
    /// Touch only: SteamVR keeps the press.
    pub const LEFT_SYSTEM: u32 = 0x4_0000;
    pub const RIGHT_SYSTEM: u32 = 0x8_0000;
}

/// The actions of a press: name, shown name, bit in [`Raw::buttons`].
const BUTTONS: [(&str, &str, u32); 18] = [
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
    (
        "right_stick_click",
        "Right stick click",
        button::RIGHT_STICK,
    ),
    (
        "left_trigger_click",
        "Left trigger, full",
        button::LEFT_TRIGGER,
    ),
    (
        "right_trigger_click",
        "Right trigger, full",
        button::RIGHT_TRIGGER,
    ),
    ("left_grip_click", "Left grip, full", button::LEFT_GRIP),
    ("right_grip_click", "Right grip, full", button::RIGHT_GRIP),
];

/// The actions of a finger resting on something: name, shown name, bit in [`Raw::touches`].
const TOUCHES: [(&str, &str, u32); 20] = [
    ("a_touch", "A touched", button::A),
    ("b_touch", "B touched", button::B),
    ("x_touch", "X touched", button::X),
    ("y_touch", "Y touched", button::Y),
    ("menu_touch", "Menu touched", button::MENU),
    ("view_touch", "View touched", button::VIEW),
    ("up_touch", "D-pad up touched", button::UP),
    ("down_touch", "D-pad down touched", button::DOWN),
    ("left_touch", "D-pad left touched", button::LEFT),
    ("right_touch", "D-pad right touched", button::RIGHT),
    (
        "left_shoulder_touch",
        "Left shoulder touched",
        button::LEFT_SHOULDER,
    ),
    (
        "right_shoulder_touch",
        "Right shoulder touched",
        button::RIGHT_SHOULDER,
    ),
    ("left_stick_touch", "Left stick touched", button::LEFT_STICK),
    (
        "right_stick_touch",
        "Right stick touched",
        button::RIGHT_STICK,
    ),
    (
        "left_trigger_touch",
        "Left trigger touched",
        button::LEFT_TRIGGER,
    ),
    (
        "right_trigger_touch",
        "Right trigger touched",
        button::RIGHT_TRIGGER,
    ),
    ("left_grip_touch", "Left grip touched", button::LEFT_GRIP),
    ("right_grip_touch", "Right grip touched", button::RIGHT_GRIP),
    (
        "left_system_touch",
        "Left system button touched",
        button::LEFT_SYSTEM,
    ),
    (
        "right_system_touch",
        "Right system button touched",
        button::RIGHT_SYSTEM,
    ),
];

/// Where a kind of controller has its controls. A runtime refuses a whole profile for one path it does not know.
struct Profile {
    path: &'static str,
    /// Offered only with [`FRAME_EXTENSION`].
    frame: bool,
    /// Per action name, the component below `/user/hand/`.
    buttons: &'static [(&'static str, &'static str)],
    /// The same for what the title can do without: left out when the runtime refuses the profile with them.
    extras: &'static [(&'static str, &'static str)],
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

/// Everything else of the Frame's controllers that SteamVR binds. It also has a thumb rest in its driver's profile, but
/// refuses `thumbrest/touch`, and it takes `system/click` without ever binding it.
const FRAME_EXTRAS: &[(&str, &str)] = &[
    ("left_trigger_click", "left/input/trigger/click"),
    ("right_trigger_click", "right/input/trigger/click"),
    ("left_grip_click", "left/input/squeeze/click"),
    ("right_grip_click", "right/input/squeeze/click"),
    ("a_touch", "right/input/a/touch"),
    ("b_touch", "right/input/b/touch"),
    ("x_touch", "right/input/x/touch"),
    ("y_touch", "right/input/y/touch"),
    ("menu_touch", "right/input/menu/touch"),
    ("view_touch", "left/input/view/touch"),
    ("up_touch", "left/input/dpad_up/touch"),
    ("down_touch", "left/input/dpad_down/touch"),
    ("left_touch", "left/input/dpad_left/touch"),
    ("right_touch", "left/input/dpad_right/touch"),
    ("left_shoulder_touch", "left/input/bumper/touch"),
    ("right_shoulder_touch", "right/input/bumper/touch"),
    ("left_stick_touch", "left/input/thumbstick/touch"),
    ("right_stick_touch", "right/input/thumbstick/touch"),
    ("left_trigger_touch", "left/input/trigger/touch"),
    ("right_trigger_touch", "right/input/trigger/touch"),
    ("left_grip_touch", "left/input/squeeze/touch"),
    ("right_grip_touch", "right/input/squeeze/touch"),
    ("left_system_touch", "left/input/system/touch"),
    ("right_system_touch", "right/input/system/touch"),
];

/// The Frame's shoulder button: runtimes and Valve's own documents do not agree on its name.
const FRAME_SHOULDERS: [&str; 2] = ["bumper", "shoulder"];

const PROFILES: [Profile; 4] = [
    Profile {
        path: "/interaction_profiles/valve/frame_controller_valve",
        frame: true,
        buttons: FRAME_BUTTONS,
        extras: FRAME_EXTRAS,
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
        extras: &[
            ("a_touch", "right/input/a/touch"),
            ("b_touch", "right/input/b/touch"),
            ("x_touch", "left/input/x/touch"),
            ("y_touch", "left/input/y/touch"),
            ("left_stick_touch", "left/input/thumbstick/touch"),
            ("right_stick_touch", "right/input/thumbstick/touch"),
            ("left_trigger_touch", "left/input/trigger/touch"),
            ("right_trigger_touch", "right/input/trigger/touch"),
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
        extras: &[
            ("left_trigger_click", "left/input/trigger/click"),
            ("right_trigger_click", "right/input/trigger/click"),
            ("a_touch", "right/input/a/touch"),
            ("b_touch", "right/input/b/touch"),
            ("x_touch", "left/input/a/touch"),
            ("y_touch", "left/input/b/touch"),
            ("left_stick_touch", "left/input/thumbstick/touch"),
            ("right_stick_touch", "right/input/thumbstick/touch"),
            ("left_trigger_touch", "left/input/trigger/touch"),
            ("right_trigger_touch", "right/input/trigger/touch"),
        ],
        trigger: "trigger/value",
        squeeze: Some("squeeze/value"),
        stick: Some("thumbstick"),
        dpad: false,
    },
    Profile {
        path: "/interaction_profiles/khr/simple_controller",
        frame: false,
        buttons: &[
            ("menu", "left/input/menu/click"),
            ("a", "right/input/menu/click"),
        ],
        extras: &[],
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
    /// What a finger rests on, of [`button`].
    pub touches: u32,
    /// The controllers feel fingers: without it `touches` says nothing.
    pub feels: bool,
}

/// A controller's battery as the runtime tells it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Battery {
    /// `0..=1`
    pub level: f32,
    pub charging: bool,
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
    /// Motor strength and pitch given last, and when.
    level: (f32, f32, Instant),
    pulse_until: Option<Instant>,
    battery: Option<Battery>,
}

struct Input {
    set: xr::ActionSet,
    buttons: Vec<(xr::Action<bool>, u32)>,
    touches: Vec<(xr::Action<bool>, u32)>,
    trigger: xr::Action<f32>,
    squeeze: xr::Action<f32>,
    stick: xr::Action<xr::Vector2f>,
    haptic: xr::Action<xr::Haptic>,
    sides: [Side; 2],
    local: xr::Space,
    /// Where the eyes look, against the head's own space (`[vr] gaze_log`).
    gaze: Option<(xr::Action<xr::Posef>, xr::Space, xr::Space)>,
    dpad: bool,
    tell_profile: bool,
    /// The batteries were read then.
    batteries: Option<Instant>,
    stats: Stats,
    // Last: everything above belongs to it.
    session: xr::Session<G>,
}

struct Stats {
    since: Instant,
    syncs: u32,
    active: u32,
    failed: u32,
    /// Syncs at which the runtime knew where a hand was, asked for or not.
    tracked: [u32; 2],
    /// Poses the title's side asked for: got, and not to be had. Nobody asks in menus and most of the time in vehicles.
    located: [u32; 2],
    lost: [u32; 2],
    last: Raw,
    /// Vibrations sent, and the last one's strength and pitch, by hand.
    buzzes: [(u32, f32, f32); 2],
    looks: Looks,
}

/// Where the eyes looked, for the log: how often it was told, and the farthest each way.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Looks {
    /// Asked, with a tracker at work, and with a direction.
    asked: u32,
    active: u32,
    seen: u32,
    /// Tangents: right and up are positive.
    least: [f32; 2],
    most: [f32; 2],
}

impl Looks {
    const NONE: Self = Self { asked: 0, active: 0, seen: 0, least: [f32::MAX; 2], most: [f32::MIN; 2] };

    fn add(&mut self, tangent: [f32; 2]) {
        self.seen += 1;
        for i in 0..2 {
            self.least[i] = self.least[i].min(tangent[i]);
            self.most[i] = self.most[i].max(tangent[i]);
        }
    }
}

/// The gaze's -Z as tangents of the head's space; none for eyes turned beyond what a lens shows.
fn gaze_tangent(orientation: [f32; 4]) -> Option<[f32; 2]> {
    let [x, y, z] = vixr_core::fovea::gaze::rotate_quat(orientation, [0.0, 0.0, -1.0]);
    (z < -0.15 && x.is_finite() && y.is_finite()).then(|| [x / -z, y / -z])
}

impl Stats {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            syncs: 0,
            active: 0,
            failed: 0,
            tracked: [0; 2],
            located: [0; 2],
            lost: [0; 2],
            last: Raw::default(),
            buzzes: [(0, 0.0, 0.0); 2],
            looks: Looks::NONE,
        }
    }
}

static WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// `[vr] gaze_log`; it comes with the controllers, whose action set it is part of.
static GAZE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static INPUT: Mutex<Option<Input>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Input>> {
    INPUT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks for the controllers; before the session is made.
pub fn want() {
    WANTED.store(true, std::sync::atomic::Ordering::Release);
}

/// Asks for the eyes' direction too, for the log.
pub fn want_gaze() {
    GAZE.store(true, std::sync::atomic::Ordering::Release);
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
    head::target_ns().map_or([None; 2], hands_at_ns)
}

/// Both hands for the very time `seen`'s head is for: the two fit each other however late this is asked.
pub fn hands_at(seen: &head::Sample) -> [Option<Hand>; 2] {
    hands_at_ns(seen.rendered.target_ns)
}

/// Both hands as they are now, and not as the runtime guesses them for `seen`'s time.
pub fn hands_now(seen: &head::Sample) -> [Option<Hand>; 2] {
    hands_at_ns(seen.rendered.target_ns - (head::lead_ms() * 1e6) as i64)
}

fn hands_at_ns(target_ns: i64) -> [Option<Hand>; 2] {
    let Some(center) = head::center() else {
        return [None; 2];
    };
    let mut input = lock();
    let Some(input) = input.as_mut() else {
        return [None; 2];
    };
    [LEFT, RIGHT].map(|side| input.hand(side, xr::Time::from_nanos(target_ns), &center))
}

/// Sets a hand's motor: strength `0..=1` and pitch in Hz, 0 for the controller's own. To be called again while it should
/// go on.
pub fn vibrate(side: usize, level: f32, hz: f32) {
    if let Some(input) = lock().as_mut() {
        input.vibrate(side, level, hz);
    }
}

/// One short pulse of our own; the title's levels wait for its end.
pub fn pulse(side: usize, level: f32, hz: f32, length: Duration) {
    if let Some(input) = lock().as_mut() {
        input.pulse(side, level, hz, length);
    }
}

/// Both controllers' batteries (left, right), where the runtime tells them.
pub fn batteries() -> [Option<Battery>; 2] {
    lock().as_mut().map_or([None; 2], Input::batteries)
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
        let digital = |all: &[(&str, &str, u32)]| {
            all.iter()
                .map(|&(name, shown, bit)| Ok((action::<bool>(&set, name, shown, &[])?, bit)))
                .collect::<Result<Vec<_>, XrError>>()
        };
        let (buttons, touches) = (digital(&BUTTONS)?, digital(&TOUCHES)?);
        let named = |name: &str| {
            let at = |all: &[(&str, &str, u32)]| all.iter().position(|b| b.0 == name);
            at(&BUTTONS)
                .map(|i| &buttons[i].0)
                .or_else(|| at(&TOUCHES).map(|i| &touches[i].0))
                .expect("a named action")
        };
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
            for (extras, shoulder) in [profile.extras, &[]]
                .into_iter()
                .flat_map(|e| shoulders.iter().map(move |s| (e, s)))
            {
                let mut bindings = Vec::new();
                for (name, component) in profile.buttons.iter().chain(extras) {
                    bindings.push(xr::Binding::new(
                        named(name),
                        path(&format!("/user/hand/{component}"))?,
                    ));
                }
                for hand in HANDS {
                    if profile.frame {
                        let name = if hand == HANDS[LEFT] {
                            "left_shoulder"
                        } else {
                            "right_shoulder"
                        };
                        bindings.push(xr::Binding::new(
                            named(name),
                            path(&format!("{hand}/input/{shoulder}/click"))?,
                        ));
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
                        taken.push(format!("{} {shoulder} +{}", profile.path, extras.len()));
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
        // As larp-vr binds it (egali-larp-vr, crates/larp-gpu/src/vr/openxr.rs, GPL-3.0).
        let gaze = if GAZE.load(std::sync::atomic::Ordering::Acquire) {
            let bound = instance.exts().ext_eye_gaze_interaction.ok_or("the runtime has no eye tracking").and_then(|_| {
                let look = set.create_action::<xr::Posef>("gaze", "Gaze", &[]).map_err(|_| "no action")?;
                let at = |p| instance.string_to_path(p).map_err(|_| "no path");
                let binding = [xr::Binding::new(&look, at("/user/eyes_ext/input/gaze_ext/pose")?)];
                instance
                    .suggest_interaction_profile_bindings(at("/interaction_profiles/ext/eye_gaze_interaction")?, &binding)
                    .map_err(|_| "the runtime does not take the binding")?;
                Ok(look)
            });
            match bound {
                Ok(look) => Some(look),
                Err(why) => {
                    tracing::warn!(why, "vr.gaze: none");
                    None
                }
            }
        } else {
            None
        };
        // Once a session: a second action set must be named here too.
        session.attach_action_sets(&[&set]).map_err(call("xrAttachSessionActionSets"))?;
        let side = |i: usize| -> Result<Side, XrError> {
            let space = |a: &xr::Action<xr::Posef>| {
                a.create_space(session, hands[i], xr::Posef::IDENTITY).map_err(call("xrCreateActionSpace"))
            };
            Ok(Side {
                path: hands[i],
                aim: space(&aim)?,
                grip: space(&grip)?,
                level: (0.0, 0.0, Instant::now()),
                pulse_until: None,
                battery: None,
            })
        };
        let gaze = match gaze {
            Some(look) => {
                let at = look
                    .create_space(session, xr::Path::NULL, xr::Posef::IDENTITY)
                    .map_err(call("xrCreateActionSpace"))?;
                let view = session::create_reference_space(session, xr::ReferenceSpaceType::VIEW)?;
                Some((look, at, view))
            }
            None => None,
        };
        tracing::info!(profiles = ?taken, gaze = gaze.is_some(), "vr.input: controllers bound");
        Ok(Self {
            sides: [side(LEFT)?, side(RIGHT)?],
            local: session::create_reference_space(session, xr::ReferenceSpaceType::LOCAL)?,
            set,
            buttons,
            touches,
            trigger,
            squeeze,
            stick,
            haptic,
            gaze,
            dpad: false,
            tell_profile: true,
            batteries: None,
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
        let mut raw = Raw {
            dpad: self.dpad,
            ..Raw::default()
        };
        for (all, bits, seen) in [
            (&self.buttons, &mut raw.buttons, &mut active),
            (&self.touches, &mut raw.touches, &mut raw.feels),
        ] {
            for (action, bit) in all {
                if let Ok(state) = action.state(session, xr::Path::NULL)
                    && state.is_active
                {
                    *seen = true;
                    *bits |= if state.current_state { *bit } else { 0 };
                }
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
        if let Some(time) = head::target_ns() {
            for (side, tracked) in self.sides.iter().zip(&mut self.stats.tracked) {
                let at = side.grip.locate(&self.local, xr::Time::from_nanos(time));
                *tracked += u32::from(at.is_ok_and(|at| at.location_flags.contains(xr::SpaceLocationFlags::POSITION_TRACKED)));
            }
        }
        self.look();
        if active && std::mem::take(&mut self.tell_profile) {
            self.profile();
            raw.dpad = self.dpad;
        }
        self.report();
        active.then_some(raw)
    }

    /// Notes where the eyes look at the time of the next frame.
    fn look(&mut self) {
        if self.gaze.is_some() {
            let direction = self.looking();
            crate::gaze::put(direction, Instant::now());
        }
    }

    fn looking(&mut self) -> Option<[f32; 3]> {
        let ((action, space, view), time) = self.gaze.as_ref().zip(head::target_ns())?;
        let looks = &mut self.stats.looks;
        looks.asked += 1;
        // Without it a runtime may give a pose that is only the head's.
        if !action.is_active(&self.session, xr::Path::NULL).unwrap_or(false) {
            return None;
        }
        looks.active += 1;
        let at = space.locate(view, xr::Time::from_nanos(time)).ok()?;
        if !at.location_flags.contains(xr::SpaceLocationFlags::ORIENTATION_VALID) {
            return None;
        }
        let [right, up] = gaze_tangent(Pose::from(at.pose).orientation)?;
        looks.add([right, up]);
        vixr_core::fovea::gaze::normalize3([right, up, -1.0])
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

    /// Read every ten seconds: they change by the minute.
    fn batteries(&mut self) -> [Option<Battery>; 2] {
        if self
            .batteries
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(10))
        {
            self.batteries = Some(Instant::now());
            for i in [LEFT, RIGHT] {
                let battery = self.battery(i);
                if battery != self.sides[i].battery {
                    tracing::info!(hand = ["left", "right"][i], ?battery, "vr.input: battery");
                    self.sides[i].battery = battery;
                }
            }
        }
        [self.sides[LEFT].battery, self.sides[RIGHT].battery]
    }

    fn battery(&self, i: usize) -> Option<Battery> {
        use xr::sys::{
            BatteryStateDisplayEXT, BatteryStateDisplayStateFlagsEXT as Flags,
            InteractionProfileState,
        };
        self.session
            .instance()
            .exts()
            .ext_interaction_profile_battery_state_display
            .as_ref()?;
        let mut battery = BatteryStateDisplayEXT {
            ty: BatteryStateDisplayEXT::TYPE,
            next: std::ptr::null_mut(),
            state_flags: Flags::EMPTY,
            battery_level: 0.0,
        };
        let mut state = InteractionProfileState {
            ty: InteractionProfileState::TYPE,
            next: (&raw mut battery).cast(),
            interaction_profile: xr::Path::NULL,
        };
        // SAFETY: the extension is on; both structures live through the call, and nothing else points at them.
        let told = unsafe {
            (self.session.instance().fp().get_current_interaction_profile)(
                self.session.as_raw(),
                self.sides[i].path,
                &mut state,
            )
        };
        (told.into_raw() >= 0
            && battery.state_flags.contains(Flags::VALID)
            && battery.battery_level.is_finite())
        .then(|| Battery {
            level: battery.battery_level.clamp(0.0, 1.0),
            charging: battery.state_flags.contains(Flags::CHARGING),
        })
    }

    fn apply(&mut self, i: usize, level: f32, hz: f32, length: Duration) {
        let hz = if hz > 0.0 {
            hz.clamp(HZ[0], HZ[1])
        } else {
            0.0
        };
        let side = &mut self.sides[i];
        let _ = if level > 0.01 {
            let event = xr::HapticVibration::new()
                .amplitude(level.min(1.0))
                .duration(xr::Duration::from_nanos(length.as_nanos() as i64))
                .frequency(hz);
            let (sent, strength, pitch) = &mut self.stats.buzzes[i];
            (*sent, *strength, *pitch) = (*sent + 1, level, hz);
            self.haptic.apply_feedback(&self.session, side.path, &event)
        } else {
            self.haptic.stop_feedback(&self.session, side.path)
        };
        side.level = (level, hz, Instant::now());
    }

    fn vibrate(&mut self, i: usize, level: f32, hz: f32) {
        let side = &mut self.sides[i];
        if side.pulse_until.is_some_and(|until| Instant::now() < until) {
            return;
        }
        side.pulse_until = None;
        let (was, pitch, at) = side.level;
        // A pulse outlasts two of its renewals, and ends by itself when the title stops asking. What gets much stronger
        // or stops is sent at once, the rest at most 60 times a second: each one goes over the air.
        let waited = at.elapsed();
        let jumped = level > was + 0.1 || (level <= 0.01 && was > 0.01);
        let changed = (level - was).abs() > 0.02
            || (level > 0.01 && (hz - pitch).abs() > 0.15 * pitch.max(HZ[0]));
        if jumped
            || changed && waited >= Duration::from_millis(16)
            || level > 0.01 && waited >= Duration::from_millis(60)
        {
            self.apply(i, level, hz, Duration::from_millis(130));
        }
    }

    fn pulse(&mut self, i: usize, level: f32, hz: f32, length: Duration) {
        self.apply(i, level, hz, length);
        self.sides[i].pulse_until = Some(Instant::now() + length);
    }

    fn report(&mut self) {
        let s = &self.stats;
        if s.since.elapsed() < Duration::from_secs(1) {
            return;
        }
        let r = s.last;
        tracing::info!(syncs = s.syncs, active = s.active, failed = s.failed, tracked = ?s.tracked, located = ?s.located, lost = ?s.lost,
            buttons = format_args!("{:#x}", r.buttons), triggers = ?r.triggers, squeezes = ?r.squeezes, sticks = ?r.sticks,
            touches = format_args!("{:#x}", r.touches), feels = r.feels, buzzes = ?s.buzzes,
            "vr.input: per second");
        if s.looks.asked > 0 {
            let l = s.looks;
            let seen = (l.seen > 0).then_some([l.least, l.most]);
            tracing::info!(asked = l.asked, active = l.active, seen = l.seen, from_to = ?seen, "vr.gaze: per second, tangents right and up");
        }
        self.stats = Stats { last: r, ..Stats::new() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gaze_is_told_in_tangents_of_the_head() {
        let turned = |deg: f32, axis: usize| {
            let (s, c) = (deg.to_radians() * 0.5).sin_cos();
            let mut q = [0.0, 0.0, 0.0, c];
            q[axis] = s;
            gaze_tangent(q)
        };
        // A turn to the left about +Y, and one up about +X.
        let [x, y] = turned(20.0, 1).unwrap();
        assert!((x + 20f32.to_radians().tan()).abs() < 1e-5 && y.abs() < 1e-6, "{x} {y}");
        let [x, y] = turned(10.0, 0).unwrap();
        assert!(x.abs() < 1e-6 && (y - 10f32.to_radians().tan()).abs() < 1e-5, "{x} {y}");
        assert_eq!(turned(100.0, 1), None);
        let mut looks = Looks::NONE;
        looks.add([0.1, -0.2]);
        looks.add([-0.3, 0.0]);
        assert_eq!((looks.seen, looks.least, looks.most), (2, [-0.3, -0.2], [0.1, 0.0]));
    }

    #[test]
    fn the_frames_controllers_have_every_gamepad_button() {
        let frame = PROFILES.iter().find(|p| p.frame).unwrap();
        let bound =
            |name: &str| frame.buttons.iter().any(|b| b.0 == name) || name.ends_with("_shoulder");
        assert!(BUTTONS[..14].iter().all(|b| bound(b.0)));
        assert_eq!(BUTTONS[..14].iter().fold(0, |all, b| all | b.2), 0x3FFF);
        // And everything over: each end stop and each touch, once.
        let mut extras: Vec<_> = frame.extras.iter().map(|e| e.0).collect();
        let mut all: Vec<_> = BUTTONS[14..].iter().chain(&TOUCHES).map(|b| b.0).collect();
        extras.sort_unstable();
        all.sort_unstable();
        assert_eq!(extras, all);
        assert_eq!(TOUCHES.iter().fold(0, |all, b| all | b.2), 0xF_FFFF);
    }

    #[test]
    fn a_controls_bit_is_its_number_in_the_bindings() {
        use vixr_core::interact::bindings::CONTROLS;
        for (name, _, bit) in BUTTONS {
            let name = name.replace("_click", "").replace("shoulder", "bumper");
            assert_eq!(
                CONTROLS.iter().position(|c| *c == name),
                Some(bit.trailing_zeros() as usize),
                "{name}"
            );
        }
    }

    #[test]
    fn every_binding_names_an_action_and_a_component() {
        for profile in &PROFILES {
            for (name, component) in profile.buttons.iter().chain(profile.extras) {
                assert!(
                    BUTTONS.iter().chain(&TOUCHES).any(|b| b.0 == *name),
                    "{name}"
                );
                assert!(
                    component.starts_with("left/input/") || component.starts_with("right/input/"),
                    "{component}"
                );
            }
        }
    }

    #[test]
    fn without_a_session_there_are_no_controllers() {
        assert_eq!(sync(), None);
        assert_eq!(hands(), [None; 2]);
        assert_eq!(batteries(), [None; 2]);
        vibrate(LEFT, 1.0, 0.0);
        pulse(RIGHT, 1.0, 170.0, Duration::from_millis(10));
    }
}
