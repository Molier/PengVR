// The title's look as the lever for the hand's aim is from egaliTechnology/larp-vr (crates/larp-hle/src/mouselook.rs)
// and jokinclown1's vrprobe.c; the hook itself is PengVIn's own mouse turn (rico::turn). See THIRD-PARTY.md.
//! Playing with the headset's controllers: `[vr] controllers`, `aim` and what goes with them.
//!
//! ```text
//! input poll, 125 Hz   pad(): xrSyncActions -> vr_pad::Shaper -> the title's pad; the right stick becomes a turn
//! title's thread       lead(): once a look update: the hand's direction -> the turn that brings the look there
//! title's thread       body(): each camera frame: is the title's camera the look's? then draw from the body's heading
//! ```
//!
//! What a control sends is a table by mode ([`Bindings`], `[vr.bindings]`); what the hands feel is in [`feel`].
//!
//! The title's look is led only in first person on foot. Everywhere else the right stick and the title's own camera
//! work as with any pad, and the head looks round on top of it.

pub mod calibrate;
mod feel;
mod hand_feel;
pub mod place;
mod wrist;

use hand_feel::{Cue, HandFeel};

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use pengvin_linux::input::ControllerState;
use pengvin_linux::input::report::Trigger;
use pengvin_loader::settings::{VrPlay, settings};
use pengvin_loader::stereo::{Aim, HeadPose, LateSplit};
use pengvin_game::{first_person, haptics, pad_effects};
use rico::{keyboard_events, turn};
use pengvin_xr::input::{self, Hand, LEFT, RIGHT, Raw, button};
use pengvin_xr::{head, overlay};
use vixr_core::comfort::idle_keepalive::{IdleKeepalive, KeepaliveConfig, Sample as Moved};
use vixr_core::comfort::scale::Fit;
use vixr_core::comfort::turn::vignette_amount;
pub use vixr_core::interact::bindings::{self, Bindings};
use vixr_core::interact::ads::{self, EyeGate};
use vixr_core::interact::bindings::{Binder, CONTROLS, LEFT_GRIP, LEFT_TRIGGER, Latch, Mode};
use vixr_core::interact::gesture::{Crouch, Magazine, Swing, over_the_shoulder};
use vixr_core::interact::vr_pad::{Context, Controls, LEFT_SHOULDER, Shaper, TAP_S};
use vixr_core::motion::gun_aim::{AIM_DIST_M, LT_AIM_THRESHOLD};
use vixr_core::motion::aim_help::{self, Help, Target};
use vixr_core::motion::gun_hold::{self, GunHold, Shake};
use vixr_core::motion::holster::{BodyFrame, DEFAULT_ZONES, Event, Holsters};
use vixr_core::motion::wheel::{WheelPoint, WheelSteering, title_stick};
use vixr_core::motion::steer::{self, Flick, Lead, Ray, Ride, Steer, wrap};
use vixr_core::stereo::orient::{qconj, qmul, qrot};

/// The controllers among the host's pads.
pub const PAD_ID: u64 = u64::from_be_bytes(*b"VIXRpad1");

/// A camera this far from the look, in either angle, is another one: a cut scene's, a menu's.
const SAME_CAMERA: f32 = 0.5;
/// The look is live while its updates are this recent.
const LIVE: Duration = Duration::from_millis(250);
/// Head to belt and to breastbone, metres, for the holsters.
const HIPS_BELOW: f32 = 0.64;
const CHEST_BELOW: f32 = 0.28;
/// The gun stays with the hand this long after the finger left the trigger.
const READY: Duration = Duration::from_millis(700);
/// The kick of a shot the title gives none for.
const KICK: f32 = 0.5;
const KICK_LENGTH: Duration = Duration::from_millis(40);
/// A battery below this is always shown.
const LOW: f32 = 0.2;
/// The right stick's value and time that keep the title's idle camera away: 0.4 ended one, 0.2 did not. While the look
/// is led the title's own turn is taken back out, so nobody sees it.
const NUDGE: f32 = 0.5;
const NUDGE_S: f32 = 0.1;

#[derive(Default)]
struct State {
    steer: Steer,
    /// In a vehicle's seat: how its look counts.
    ride: Option<Ride>,
    /// The stick's turn not yet given to the title, radians, left positive.
    turn: f32,
    /// The title's look as led last (yaw, pitch), and when.
    look: [f32; 2],
    looked: Option<Instant>,
    head_yaw: f32,
    /// Head and gun hand, for telling a player from an empty headset.
    moved: Option<Moved>,
    eye: [f32; 3],
    /// The title's camera was the look's at its last frame.
    ours: bool,
    triggers: [f32; 2],
    /// The grips that are held.
    grips: [bool; 2],
    /// A finger was on the gun hand's trigger; `None` while the controllers do not feel fingers.
    ready: Option<Instant>,
    feels: bool,
    armed: bool,
    /// The gun hand as it is aimed and drawn, and when.
    gun: Option<(Instant, Hand)>,
    hold: GunHold,
    /// `[vr] aim_help`: who is there, from the head of `bore` and in the title's metres, when, and the help itself.
    people: Option<(Instant, Vec<Target>)>,
    help: Help,
    /// The title aims what is in the hand with the other hand well ahead on it.
    long: bool,
    /// How many times larger than play the title draws what is aimed at.
    zoom: f32,
    /// And the way up from it.
    bore_up: [f32; 3],
    /// A finger rests on the gun hand's trigger.
    touched: bool,
    /// The drawn gun's barrel: when, the head it is told from, the muzzle from that, the way.
    bore: Option<(Instant, [f32; 3], [f32; 3], [f32; 3])>,
    /// Whether the gun hand is seen to hold something; `armed` also says yes to empty hands.
    holds: Option<bool>,
    motors: [f32; 2],
    pad: Pad,
    stats: Stats,
}

/// What the input poll keeps for itself.
#[derive(Default)]
struct Pad {
    shaper: Shaper,
    binder: Binder,
    grips: [Latch; 2],
    mode: Mode,
    sent: u32,
    track: feel::Track,
    pulls: [feel::Pull; 2],
    effects: Option<[Trigger; 2]>,
    flick: Flick,
    holsters: Holsters,
    polled: Option<Instant>,
    weapon_until: f32,
    weapon_held: bool,
    fired: bool,
    view_steps: u32,
    view_asked: Option<Instant>,
    playing_since: Option<Instant>,
    /// First person was shown when play was last settled: a save loaded since then comes up in its own view.
    was_first: bool,
    idle: Option<IdleKeepalive>,
    nudge: f32,
    nudge_until: f32,
    /// The wheel in the hands: held, and what it sent last with its time.
    wheel: WheelSteering,
    wheel_held: bool,
    wheel_sent: (f32, f32),
    /// Which mark hangs on the aim and how large, 1 at the hip; for the log.
    mark: (Option<overlay::Mark>, f32),
    /// When the log last told what a vehicle is sent.
    drive_said: f32,
    crouch: Crouch,
    swings: [Swing; 2],
    magazine: Magazine,
    /// The gun is at an eye.
    sights: EyeGate,
    sights_at: f32,
    /// How far the eye is beside the sights' line and behind the hand (cm), and off the barrel's way (degrees); for the log.
    to_sights: [f32; 3],
    /// Which eyes are behind the glass a pistol's red-dot sight has.
    glass: [bool; 2],
    /// When the title's right shoulder button was sent last: in a vehicle it shoots.
    shot_at: Option<Instant>,
    /// When the title's reload button was sent last.
    reload_at: Option<Instant>,
    aims_since: Option<Instant>,
    /// The eye before them, in eye distances from the middle, how far the view has gone there, and when.
    eye_side: f32,
    eye_share: f32,
    eye_at: f32,
    /// The title's crouch and melee are pressed until then.
    gesture_until: [f32; 2],
    hand_feel: HandFeel,
    /// Snapshot for `[vr] blink`: recent snap/seat-button windows and latest sticks.
    snap_until: Option<Instant>,
    seat_until: Option<Instant>,
    last_move_stick: [f32; 2],
    last_turn_x: f32,
}

#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    looks: u32,
    nudges: u32,
    led: u32,
    locked: u32,
    cameras: u32,
    other_cameras: u32,
    /// How far the look was from what was asked one update earlier, degrees.
    miss: f32,
    miss_max: f32,
    /// How far the title's camera was from its look, degrees.
    lag: f32,
    lag_max: f32,
    asked: Option<[f32; 2]>,
    hand: Option<[f32; 2]>,
    camera: [f32; 2],
    shake: Shake,
    /// With `[vr] frame_trace`, for each look: hundredths of a second, 0, and yaw and pitch in hundredths of a degree of the
    /// gun hand as it is, as the runtime guesses it ahead, and as it is aimed.
    aims: Vec<Vec<i32>>,
    /// Too, ten times a second and as the runtime gives them: hundredths of a second, then for the head, the left aim and
    /// grip and the right aim and grip the place in millimetres and the quaternion (xyzw) in ten thousandths; empty when lost.
    poses: Vec<(i32, [Vec<i32>; 5])>,
    posed: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static BINDINGS: OnceLock<Bindings> = OnceLock::new();

fn state<R>(run: impl FnOnce(&mut State) -> R) -> R {
    let mut state: MutexGuard<'_, Option<State>> = STATE.lock().unwrap_or_else(|e| e.into_inner());
    run(state.get_or_insert_with(State::default))
}

fn asked() -> Option<VrPlay> {
    let s = settings();
    (s.openxr && s.vr_play.controllers).then_some(s.vr_play)
}

pub fn in_menu() -> bool {
    let shown = keyboard_events::capture();
    shown.menu || shown.map || keyboard_events::SETTINGS_MENU_OPEN.load(Relaxed)
}

/// Control state snapshot for `[vr] blink`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlinkInputs {
    pub move_stick: [f32; 2],
    pub turn_stick_x: f32,
    pub snapping: bool,
    pub seat_button: bool,
    pub in_play: bool,
    pub held: bool,
}

/// Latest player-asked motion and button inputs for `[vr] blink`.
pub fn blink_inputs() -> BlinkInputs {
    let menu = in_menu();
    let now = Instant::now();
    state(|s| BlinkInputs {
        move_stick: s.pad.last_move_stick,
        turn_stick_x: s.pad.last_turn_x,
        snapping: s.pad.snap_until.is_some_and(|until| now < until),
        seat_button: s.pad.seat_until.is_some_and(|until| now < until),
        in_play: !menu,
        held: s.pad.sights.active || s.triggers.iter().any(|&t| t > LT_AIM_THRESHOLD),
    })
}

/// Whether the wearer is looking at the wrist card (`[vr] wrist_card`).
pub fn wrist_shown() -> bool {
    wrist::shown()
}

fn clock() -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}

/// Asks for the controllers and takes the title's look, when `[vr]` wants them. Before the headset's session is made
/// and before PengVIn hooks the look.
pub fn install(bound: Bindings) {
    let Some(play) = asked() else { return };
    let _ = BINDINGS.set(bound);
    input::want();
    if play.gaze_log || settings().inset_gaze {
        input::want_gaze();
    }
    if play.fine_haptics {
        haptics::tap();
    }
    let s = settings();
    if play.aim != Aim::Title {
        if s.head_pose.any() && s.late_split == LateSplit::Sbs {
            turn::set_lead(lead);
        } else {
            tracing::warn!("vr.play: aim needs head_pose and late_split=sbs; the right stick aims");
        }
    }
    tracing::info!(?play, "vr.play: controllers asked for");
}

fn sides(play: &VrPlay) -> (usize, usize) {
    if play.left_handed { (LEFT, RIGHT) } else { (RIGHT, LEFT) }
}

/// The turn for this update of the title's look, which is `have`; `None` leaves it to the title.
fn lead(have: [f32; 2], locked: bool) -> Option<[f32; 2]> {
    let play = asked()?;
    let first_person = first_person::shown() == Some(true);
    let seated = turn::in_vehicle();
    let ridden = state(|s| {
        if s.ride.is_some() != seated {
            s.ride = seated.then(Ride::default);
            s.steer.stop();
        }
        s.ride.filter(|ride| play.vehicle_aim && ride.faces(clock()).is_some())
    });
    let free = first_person && (!seated || ridden.is_some());
    let sample = free.then(|| head::sample(true)).flatten();
    let hands = sample.as_ref().filter(|_| play.aim == Aim::Hand).map_or([None; 2], input::hands_at);
    let hands_now = sample.as_ref().filter(|_| play.aim == Aim::Hand && play.aim_steady >= 0.5).map(input::hands_now);
    let fitted = |mut hands: [Option<Hand>; 2]| {
        let gun = sides(&play).0;
        hands[gun] = hands[gun].map(fitted);
        hands
    };
    let raw = hands;
    let (hands, hands_now) = (fitted(hands), hands_now.map(fitted));
    let armed = !turn::unarmed();
    let turned = state(|s| {
        let now = Instant::now();
        let dt = s.looked.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32());
        s.stats.looks += 1;
        s.armed = armed;
        let turn = std::mem::take(&mut s.turn);
        s.look = have;
        let Some(sample) = sample else {
            s.steer.stop();
            return None;
        };
        if locked {
            s.stats.locked += 1;
            return None;
        }
        if let Some(asked) = s.stats.asked {
            let miss = wrap(have[0] - asked[0]).abs().max((have[1] - asked[1]).abs()).to_degrees();
            s.stats.miss += miss;
            s.stats.miss_max = s.stats.miss_max.max(miss);
        }
        let head = sample.recentred;
        if settings().vr_trace && s.stats.posed.is_none_or(|at| at.elapsed() >= Duration::from_millis(100)) {
            s.stats.posed = Some(now);
            let row = |p: head::Pose| p.position.iter().map(|v| v * 1e3).chain(p.orientation.iter().map(|v| v * 1e4)).map(|v| v.round() as i32).collect::<Vec<_>>();
            let of = |side: usize, grip: bool| raw[side].map_or_else(Vec::new, |hand| row(if grip { hand.grip } else { hand.aim }));
            s.stats.poses.push(((clock() % 1000.0 * 100.0) as i32, [row(head), of(LEFT, false), of(LEFT, true), of(RIGHT, false), of(RIGHT, true)]));
        }
        let seen = steer::angles(qrot(head.orientation, [0.0, 0.0, -1.0]))?;
        s.head_yaw = seen[0];
        let fit = fit();
        s.eye = if settings().head_pose == HeadPose::Full { [0.0; 3] } else { fit.into_title(head.position) };
        let (gun, other) = sides(&play);
        s.moved = Some(Moved {
            head_q: head.orientation,
            head_p: head.position,
            hand_p: hands[gun].map(|hand| hand.grip.position),
        });
        let ready = if seated {
            // The trigger is the car's; the hand aims while the title's button to shoot from a car is used, and a hand
            // on the wheel or in the lap does not turn the title's look, which is the head's then.
            armed && !s.pad.wheel_held && s.pad.shot_at.is_some_and(|at| at.elapsed() < SHOOTS)
        } else if play.trigger_ready && s.feels {
            s.ready.is_some_and(|at| at.elapsed() < READY)
        } else {
            armed
        };
        let aims = ready || s.pad.sights.active || !seated && s.triggers.iter().any(|&t| t > LT_AIM_THRESHOLD);
        let supported = play.two_handed && s.grips[other] && !s.pad.magazine.in_hand();
        s.gun = hands[gun].filter(|_| aims).map(|hand| {
            let both = |hands: &[Option<Hand>; 2]| {
                let at = |p: head::Pose| gun_hold::Pose { position: p.position, orientation: p.orientation };
                Some(gun_hold::Hands { gun: at(hands[gun]?.aim), other: hands[other].filter(|_| supported).map(|hand| hand.grip.position) })
            };
            let ahead = both(&hands);
            let now = hands_now.as_ref().and_then(both).or(ahead).expect("the gun hand is there");
            let asked = gun_hold::Asked {
                level: play.aim_steady.clamp(0.0, 3.0).round() as usize,
                zoom: if play.aim_lock { s.zoom } else { 1.0 },
                long: s.long,
                focus: play.aim_lock && s.pad.sights.active && s.triggers[other] > 0.5,
            };
            let mut aim = s.hold.step(clock(), now, ahead, asked);
            aim.orientation = s.helped(&play, aim.orientation, hand.grip.position, dt);
            let grip = held_with(&hand, &aim);
            (Instant::now(), Hand { aim: head::Pose { orientation: aim.orientation, position: aim.position }, grip })
        });
        let by_hand = s.gun.and_then(|(_, held)| {
            let ray = Ray { from: fit.into_title(held.aim.position), orientation: held.aim.orientation, support: None };
            let (look, lead) = steer::hand_look(&ray, s.eye, AIM_DIST_M, play.aim_pitch_deg.to_radians())?;
            Some((look, if s.hold.both() { Lead::BothHands } else { lead }))
        });
        if let (Some(hand), Some((_, held))) = (hands[gun], s.gun) {
            let now = hands_now.and_then(|hands| hands[gun]).unwrap_or(hand);
            let seen = [now, hand, held].map(|hand| hand.aim.orientation);
            s.stats.shake.add(seen);
            if settings().vr_trace {
                s.stats.aims.push([clock() % 1000.0, 0.0].into_iter().chain(seen.iter().flat_map(|&q| Shake::angles(q))).map(|v| (v * 100.0).round() as i32).collect());
            }
        }
        s.stats.hand = by_hand.map(|(look, _)| look);
        let (mut look, by) = by_hand.unwrap_or((seen, Lead::Head));
        let mut turn = turn;
        if let Some(ride) = ridden {
            // From the vehicle: ahead is its front, and only the head looks around.
            (look, turn) = (ride.look(look), 0.0);
            if s.steer.base().is_none() {
                s.steer = Steer::facing(0.0, have);
            }
        }
        let was = s.steer.lead();
        let turn = s.steer.step(have, look, by, turn, dt)?;
        if was != Some(by) {
            tracing::info!(from = ?was, to = ?by, armed, "vr.play: what leads the title's look");
        }
        s.look = [wrap(have[0] + turn[0]), have[1] + turn[1]];
        s.stats.asked = Some(s.look);
        s.stats.led += 1;
        Some(turn)
    });
    if turned.is_none() {
        state(|s| s.stats.asked = None);
        overlay::no_aim();
    }
    report();
    turned
}

/// How the player's own metres fit the title's.
fn fit() -> Fit {
    let s = settings();
    Fit::new(s.world_scale, s.height_m)
}

/// Whether the title's look is turned by us now, not by the title.
pub fn leads() -> bool {
    asked().is_some() && state(|s| s.steer.base().is_some())
}

/// The title's camera, which the look leads, is `height` metres over the body's place: how much to raise it while the
/// player's own knees have already lowered the view.
pub fn crouched(height: f32) -> f32 {
    if !asked().is_some_and(|play| play.kneel) || settings().head_pose != HeadPose::Full {
        return 0.0;
    }
    state(|s| s.pad.crouch.camera(height, clock()))
}

/// Whether the title is made to aim: a trigger half pulled, or the gun at an eye.
pub fn aiming() -> bool {
    state(|s| s.pad.sights.active || s.triggers.iter().any(|&t| t > LT_AIM_THRESHOLD))
}

/// Whether it has been made to for long enough to stand so. By its aim button: a gun's trigger half pulled does not make
/// the character take the gun as it aims it.
pub fn stands_aiming() -> bool {
    let Some(play) = asked() else { return false };
    state(|s| {
        let aims = s.pad.sights.active || s.triggers[sides(&play).1] > LT_AIM_THRESHOLD;
        let since = if aims { s.pad.aims_since.get_or_insert_with(Instant::now).elapsed() } else { Default::default() };
        if !aims {
            s.pad.aims_since = None;
        }
        since.as_secs_f32() > 0.5
    })
}

/// Whether the player is in a vehicle.
pub fn in_vehicle() -> bool {
    turn::in_vehicle()
}

/// Whether something is drawn in the gun hand, from who draws it there; `None` when nobody can tell.
pub fn holds(held: Option<bool>) {
    state(|s| s.holds = held);
}

/// Whether the title was sent its reload button within `lately`: by the wearer's own or a magazine put in.
pub fn reload_asked(lately: std::time::Duration) -> bool {
    state(|s| s.pad.reload_at.is_some_and(|at| at.elapsed() < lately))
}

/// The gun hand's trigger finger: whether it is on the trigger, and how far that is pulled. On it where the controllers
/// do not feel fingers.
pub fn trigger_finger() -> (bool, f32) {
    let Some(play) = asked() else { return (true, 0.0) };
    state(|s| {
        let pull = s.triggers[sides(&play).0];
        (!s.feels || s.touched || pull > 0.02, pull)
    })
}

/// Whether the other hand's grip is held for the gun, and not for a magazine.
pub fn supports() -> bool {
    asked().is_some_and(|play| state(|s| s.grips[sides(&play).1] && !s.pad.magazine.in_hand()))
}

/// Whether the other hand may close round the gun by being at it, with no grip held: a pistol, while it is aimed. Nobody
/// squeezes for that; the worn session had both hands on it for a minute and the grip never held.
pub fn may_cup() -> bool {
    asked().is_some_and(|play| state(|s| !s.long && !s.pad.magazine.in_hand() && (s.pad.sights.active || s.triggers[sides(&play).1] > LT_AIM_THRESHOLD)))
}

/// The eye the gun is held before: how far right of the middle of the head, in eye distances (-0.5 to 0.5; 0 for
/// none), gliding in and out over 0.25 s. The rule (no text) of jokinclown1's gta6-vr-mod src/vrprobe.c at 7f11c8d
/// (`bs_frame`, `bs_glide`): the picture is taken from the aiming eye, or the sights line up for neither.
pub fn aiming_eye() -> f32 {
    state(|s| {
        let now = clock();
        let dt = (now - std::mem::replace(&mut s.pad.eye_at, now)).clamp(0.0, 0.1);
        let by = if s.pad.sights.active { dt } else { -dt } / 0.25;
        s.pad.eye_share = (s.pad.eye_share + by).clamp(0.0, 1.0);
        let share = s.pad.eye_share;
        s.pad.eye_side * share * share * (3.0 - 2.0 * share)
    })
}

/// The gun hand as the title is made to aim it, from the recentred origin: a gun drawn from anything else points beside its
/// rounds. `None` when the hand does not aim.
pub fn gun() -> Option<Hand> {
    state(|s| s.gun.filter(|(at, _)| at.elapsed() < Duration::from_millis(100)).map(|(_, hand)| hand))
}

/// The title aims what is in the hand with the other hand well ahead on it.
pub fn long_gun(long: bool) {
    state(|s| s.long = long);
}

/// The drawn gun's barrel: `from` its muzzle to `head` (the room's metres, from the recentred origin) `way` along it and `up`
/// from it, in the room's axes and the title's metres.
pub fn bore(head: [f32; 3], from: [f32; 3], way: [f32; 3], up: [f32; 3]) {
    state(|s| (s.bore, s.bore_up) = (Some((Instant::now(), head, from, way)), up));
}

/// The title gave its play camera this vertical view angle (degrees), before ours went over it.
pub fn drawn_angle(vfov_deg: f32) {
    /// First-person play's own, seen in every run.
    const PLAY_DEG: f32 = 54.0;
    let half = |deg: f32| (deg.clamp(1.0, 170.0).to_radians() * 0.5).tan();
    state(|s| s.zoom = (half(PLAY_DEG) / half(vfov_deg)).clamp(1.0, 12.0));
}

/// `hand`'s grip when its aim is moved to `aim`.
fn held_with(hand: &Hand, aim: &gun_hold::Pose) -> head::Pose {
    let turn = qmul(aim.orientation, qconj(hand.aim.orientation));
    let off = std::array::from_fn(|i| hand.grip.position[i] - hand.aim.position[i]);
    let off = qrot(turn, off);
    head::Pose { orientation: qmul(turn, hand.grip.orientation), position: std::array::from_fn(|i| aim.position[i] + off[i]) }
}

/// The gun hand as the wearer holds it: turned by `[vr] aim_yaw_deg` about its grip. (Its pitch is `aim_pitch_deg`,
/// which every user of the pose adds.)
pub fn fitted(hand: Hand) -> Hand {
    let yaw = asked().map_or(0.0, |play| play.aim_yaw_deg);
    if yaw == 0.0 {
        return hand;
    }
    let orientation = qmul(hand.aim.orientation, aim_help::hold_turn([0.0, yaw]));
    let turn = qmul(orientation, qconj(hand.aim.orientation));
    let off = qrot(turn, std::array::from_fn(|i| hand.aim.position[i] - hand.grip.position[i]));
    let position = std::array::from_fn(|i| hand.grip.position[i] + off[i]);
    Hand { aim: head::Pose { orientation, position }, grip: head::Pose { orientation: qmul(turn, hand.grip.orientation), ..hand.grip } }
}

/// Who the gun may stick to, from the drawn head, in the room's axes and the title's metres.
pub fn people(there: Vec<Target>) {
    state(|s| s.people = Some((Instant::now(), there)));
}

/// Whether the gun is aimed along both hands now.
pub fn both_hands() -> bool {
    state(|s| s.steer.lead() == Some(Lead::BothHands))
}

/// The heading to draw a camera of the title from, when it is the one the look leads: `forward` is the way it looks,
/// in the title's world, and `faces` the heading of the player's body there. `None`: draw from the camera itself.
pub fn body(forward: [f32; 3], faces: Option<f32>) -> Option<f32> {
    let play = asked()?;
    state(|s| {
        let level = forward[0].hypot(forward[1]);
        let camera = [(-forward[0]).atan2(forward[1]), forward[2].atan2(level)];
        let mut from = 0.0;
        if let (Some(ride), Some(faces)) = (&mut s.ride, faces) {
            ride.camera(camera, s.look, faces, clock());
            from = faces;
        }
        let body = wrap(s.steer.base()? + from);
        let off = [wrap(camera[0] - s.look[0] - from), camera[1] - s.look[1]];
        s.ours = off.iter().all(|a| a.abs() < SAME_CAMERA);
        s.stats.camera = camera;
        if !s.ours {
            s.stats.other_cameras += 1;
            overlay::no_aim();
            return None;
        }
        let lag = off[0].abs().max(off[1].abs()).to_degrees();
        s.stats.cameras += 1;
        s.stats.lag += lag;
        s.stats.lag_max = s.stats.lag_max.max(lag);
        let by_hand = matches!(s.steer.lead(), Some(Lead::Hand | Lead::BothHands));
        let live = s.looked.is_some_and(|at| at.elapsed() < LIVE);
        // A wheel or a menu fills the panel's middle: it stays whole.
        if by_hand && live && !keyboard_events::WHEEL_SHOWN.load(Relaxed) && !in_menu() {
            // One mark: with the gun's own sights at an eye there is none, and none for an empty hand.
            let aims = s.triggers[sides(&play).1] > LT_AIM_THRESHOLD;
            let size = mark_size(aims, s.zoom, s.pad.to_sights[0]);
            overlay::dot_size(size);
            // An eye behind a red-dot sight's glass sees a small dot there; the title was seen to draw none, from beside the glass.
            overlay::glass(if s.holds.unwrap_or(s.armed) && s.zoom < 1.5 { s.pad.glass } else { [false; 2] });
            let mark = match () {
                () if size <= 0.0 || s.pad.sights.active || s.pad.glass != [false; 2] || !s.holds.unwrap_or(s.armed) => overlay::Mark::Sights,
                () if play.aim_dot => overlay::Mark::Dot,
                () => overlay::Mark::Title,
            };
            s.pad.mark = (Some(mark), size);
            // The same direction and place, in the room's metres.
            let fit = fit();
            let reach = overlay::reach().unwrap_or(AIM_DIST_M);
            let line = s.bore.filter(|(at, ..)| at.elapsed() < LIVE && play.barrel_rounds && s.zoom < 1.5);
            match line.and_then(|(_, head, from, way)| Some((head, steer::angles(steer::along(from, way, reach)?)?))) {
                // Where the rounds go: they leave the drawn muzzle, and the title's own aim meets their line at one distance only.
                Some((head, look)) => overlay::aim(look, head, reach * fit.world_scale, mark),
                None => overlay::aim([wrap(camera[0] - body), camera[1]], fit.into_room(s.eye), reach * fit.world_scale, mark),
            }
        } else {
            s.pad.mark = (None, 0.0);
            overlay::no_aim();
        }
        Some(body)
    })
}

/// The controllers as a pad; `None` when they are not asked for, not there, or the headset's focus is elsewhere.
pub fn pad() -> Option<ControllerState> {
    let play = asked()?;
    let raw = input::sync();
    calibrate::tick();
    let Some(raw) = raw else {
        state(|s| (s.triggers, s.grips, s.ready, s.motors) = Default::default());
        return None;
    };
    let wheel = keyboard_events::WHEEL_SHOWN.load(Relaxed);
    let menu = in_menu();
    let hands = if play.wheel_by_hand && wheel || play.holsters || play.punch || play.sight || play.reload_hand || play.steer_deg > 0.0 || play.wrist_card { input::hands() } else { [None; 2] };
    let now = clock();
    let mode = match (menu, wheel) {
        (true, _) => Mode::Menu,
        (_, true) => Mode::Wheel,
        _ if keyboard_events::capture().phone => Mode::Phone,
        _ if turn::in_vehicle() => Mode::Vehicle,
        _ => Mode::Foot,
    };
    let batteries = if play.battery {
        input::batteries()
    } else {
        [None; 2]
    };
    let shown = |level: &f32| mode == Mode::Menu || mode == Mode::Wheel || *level < LOW;
    overlay::set_lens_away(play.scope_away_m);
    overlay::batteries(batteries.map(|b| b.map(|b| b.level).filter(shown)));
    let (shaped, motors, both) = state(|s| {
        let (gun, _) = sides(&play);
        s.triggers = raw.triggers;
        s.grips = std::array::from_fn(|i| s.pad.grips[i].step(raw.squeezes[i]));
        s.feels = raw.feels;
        s.touched = raw.touches & (button::LEFT_TRIGGER << gun) != 0;
        if s.touched || raw.triggers[gun] > 0.05 {
            s.ready = Some(Instant::now());
        }
        let pulled = s.pulls(&play, &raw, gun);
        let mut levels = levels(&raw);
        if play.trigger_break && pulled[gun].wall {
            levels[LEFT_TRIGGER + gun] = f32::from(u8::from(pulled[gun].broken));
        }
        if std::mem::replace(&mut s.pad.mode, mode) != mode {
            tracing::info!(?mode, "vr.play: the controls' mode");
        }
        let bound = s
            .pad
            .binder
            .step(BINDINGS.get_or_init(Bindings::default), mode, &levels);
        let live = s.looked.is_some_and(|at| at.elapsed() < LIVE);
        let steering = s
            .steer
            .base()
            .filter(|_| live && s.ours && !menu)
            .map(|base| (base, mode))
            // A minigame's right stick is its own.
            .filter(|_| !keyboard_events::capture().minigame());
        let hand = hands[gun]
            .filter(|_| play.wheel_by_hand && wheel)
            .map(|hand| beside(&hand, s.head_yaw));
        let context = Context {
            steering: steering.is_some(),
            wheel,
            left_handed: play.left_handed,
            walk: steering.filter(|&(_, mode)| play.walk_by_head && mode != Mode::Vehicle).map(|(body, _)| wrap(body + s.head_yaw - s.look[0])),
            hand,
        };
        let controls = Controls {
            buttons: bound.buttons,
            triggers: bound.triggers,
            sticks: raw.sticks,
            dpad: raw.dpad,
        };
        let mut shaped = s.pad.shaper.step(&controls, &context, now);
        shaped.recentre |= bound.recentre;
        if play.holsters && raw.dpad && context.steering {
            shaped.buttons |= s.holster(&play, &raw, hands[gun], gun, now);
        }
        if let Some(axis) = s.wheel(&play, &hands, mode == Mode::Vehicle, now)
            && shaped.sticks[0][0].abs() < 0.3
        {
            shaped.sticks[0][0] = axis;
        }
        shaped.buttons |= s.gestures(&play, &hands, mode == Mode::Foot && context.steering, shaped.recentre, now);
        if s.at_the_sights(&play, hands[gun], mode == Mode::Foot && context.steering, now) {
            shaped.triggers[LEFT] = 1.0;
        }
        let own = raw.sticks[0];
        if let Some((base, Mode::Foot)) = steering.filter(|_| context.steering && !wheel) {
            if let Some(stick) = place::stick(own, wrap(base - s.look[0])) {
                shaped.sticks[0] = stick;
            }
        }
        s.turn_body(&play, shaped.turn);
        if context.steering && shaped.sticks[1] == [0.0; 2] {
            shaped.sticks[1][0] = s.keep_awake(&raw, now);
        }
        if shaped.buttons & button::X != 0 {
            s.pad.reload_at = Some(Instant::now());
        }
        if shaped.buttons & button::RIGHT_SHOULDER != 0 {
            s.pad.shot_at = Some(Instant::now());
        }
        if mode == Mode::Vehicle && now - s.pad.drive_said >= 1.0 {
            s.pad.drive_said = now;
            tracing::info!(stick = ?shaped.sticks[0], pedals = ?shaped.triggers, by_hand = s.pad.wheel_held, wheel = s.pad.wheel_sent.0, "vr.play: driving");
        }
        s.pad.last_move_stick = shaped.sticks[0];
        s.pad.last_turn_x = if shaped.turn.abs() > shaped.sticks[1][0].abs() { shaped.turn } else { shaped.sticks[1][0] };
        if matches!(mode, Mode::Foot | Mode::Vehicle) && shaped.buttons & button::Y != 0 {
            s.pad.seat_until = Some(Instant::now() + Duration::from_millis(150));
        }
        if std::mem::replace(&mut s.pad.sent, shaped.buttons) != shaped.buttons {
            tracing::info!(
                buttons = format_args!("{:#x}", shaped.buttons),
                ?mode,
                "vr.play: sent to the title"
            );
        }
        let both = s.steer.lead() == Some(Lead::BothHands);
        (shaped, s.motors(&play, &raw, &pulled), both)
    });
    wrist::update(
        play.wrist_card && !menu && !both,
        play.wrist_card.then(|| head::sample(true).map(|s| s.recentred.position)).flatten(),
        hands[LEFT],
    );
    if shaped.recentre {
        head::recentre();
        let fade = settings().fade_ms;
        if fade > 0.0 {
            overlay::from_black(Duration::from_secs_f32(fade.min(2000.0) / 1000.0));
        }
        input::pulse(LEFT, 0.6, 0.0, Duration::from_millis(40));
        input::pulse(RIGHT, 0.6, 0.0, Duration::from_millis(40));
    }
    for (side, (level, hz)) in motors.into_iter().enumerate() {
        input::vibrate(side, level, hz);
    }
    start_in_first_person(&play, menu);
    let [[left_x, left_y], [right_x, right_y]] = shaped.sticks;
    Some(ControllerState {
        buttons: shaped.buttons,
        left_trigger: shaped.triggers[LEFT],
        right_trigger: shaped.triggers[RIGHT],
        left_x,
        left_y,
        right_x,
        right_y,
        extras: 0,
    })
}

/// How far each control of [`CONTROLS`] is pressed. An end stop is the whole way, wherever the axis then stands.
fn levels(raw: &Raw) -> [f32; CONTROLS.len()] {
    std::array::from_fn(|n| {
        let axis = match n {
            LEFT_GRIP.. => raw.squeezes[n - LEFT_GRIP],
            LEFT_TRIGGER.. => raw.triggers[n - LEFT_TRIGGER],
            _ => 0.0,
        };
        if raw.buttons >> n & 1 != 0 { 1.0 } else { axis }
    })
}

/// The title's motor levels for the controllers.
pub fn rumble(low: u16, high: u16) {
    state(|s| s.motors = [low, high].map(|level| f32::from(level) / f32::from(u16::MAX)));
}

/// The hand right and up of the origin, along the way the head looks.
fn beside(hand: &Hand, head_yaw: f32) -> [f32; 2] {
    let [x, y, z] = hand.grip.position;
    let (s, c) = head_yaw.sin_cos();
    [x * c - z * s, y]
}

impl State {
    fn turn_body(&mut self, play: &VrPlay, push: f32) {
        let now = Instant::now();
        let dt = self.pad.polled.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32().min(0.05));
        if play.turn_snap_deg > 0.0 {
            // A push to the right turns right, which is negative.
            let step = self.pad.flick.step(push);
            if step != 0.0 {
                self.pad.snap_until = Some(now + Duration::from_millis(120));
            }
            self.turn -= step * play.turn_snap_deg.min(180.0).to_radians();
            overlay::dark_edge(0.0);
            return;
        }
        let rate = steer::turn_rate(push) * play.turn_speed_deg.clamp(0.0, 720.0);
        self.turn -= rate.to_radians() * dt;
        overlay::dark_edge(vignette_amount(play.turn_shade, rate.abs(), false));
    }

    /// The title's right stick for this poll: now and then a push while only the head and the hands move, or its idle
    /// camera takes the view after a minute.
    fn keep_awake(&mut self, raw: &Raw, now: f32) -> f32 {
        let pressed = raw.buttons != 0
            || raw.triggers.iter().any(|&t| t > 0.25)
            || raw.sticks.iter().any(|&[x, y]| x.hypot(y) > 0.4);
        let moved = self.moved;
        let idle = self
            .pad
            .idle
            .get_or_insert_with(|| IdleKeepalive::new(KeepaliveConfig { nudge: NUDGE, ..KeepaliveConfig::default() }));
        if let Some(nudge) = idle.poll((f64::from(now) * 1e3) as u64, moved, pressed) {
            (self.pad.nudge, self.pad.nudge_until) = (nudge, now + NUDGE_S);
            self.stats.nudges += 1;
        }
        if now < self.pad.nudge_until { self.pad.nudge } else { 0.0 }
    }

    /// The weapon button for a grip at a holster.
    fn holster(&mut self, play: &VrPlay, raw: &Raw, hand: Option<Hand>, gun: usize, now: f32) -> u32 {
        let pad = &mut self.pad;
        if let (Some(hand), Some(sample)) = (hand, head::sample(true)) {
            let at = sample.recentred.position;
            let (s, c) = self.head_yaw.sin_cos();
            let below = |by: f32| [at[0], at[1] - by, at[2]];
            let body = BodyFrame {
                hips: below(HIPS_BELOW),
                chest: below(CHEST_BELOW),
                right: [c, 0.0, -s],
                up: [0.0, 1.0, 0.0],
                fwd: [-s, 0.0, -c],
            };
            let zones = if gun == RIGHT { DEFAULT_ZONES } else { DEFAULT_ZONES.map(|zone| zone.mirrored()) };
            // Not told whether a gun is out: `armed` is not sure, and one button does both, a tap or a hold.
            let event = pad.holsters.update(&zones, &body, gun, hand.grip.position, raw.squeezes[gun], false, now);
            if let Some(event) = event {
                tracing::info!(?event, "vr.play: holster");
                match event {
                    Event::Wheel { .. } => {
                        pad.weapon_held = true;
                        pad.hand_feel.send(play.hand_haptics, gun, Cue::Hover, 0.0, 0.0, 0.0, now);
                    }
                    Event::Draw { .. } | Event::Stow { .. } => {
                        pad.weapon_until = now + TAP_S;
                        pad.hand_feel.send(play.hand_haptics, gun, Cue::Grab, 1.0, 0.0, 0.0, now);
                    }
                }
            }
        }
        pad.weapon_held &= self.grips[gun];
        if pad.weapon_held || now < pad.weapon_until {
            LEFT_SHOULDER
        } else {
            0
        }
    }

    /// The left stick's sideways value from the hands on a car's wheel: taken by both grips, held while one of them is.
    fn wheel(&mut self, play: &VrPlay, hands: &[Option<Hand>; 2], vehicle: bool, now: f32) -> Option<f32> {
        const GAP_S: f32 = 1.0;
        let grips = self.grips;
        let pad = &mut self.pad;
        let held = vehicle && play.steer_deg > 0.0 && (grips == [true; 2] || pad.wheel_held && grips != [false; 2]);
        if std::mem::replace(&mut pad.wheel_held, held) != held {
            tracing::info!(held, "vr.play: hands on the wheel");
            if held {
                for side in [LEFT, RIGHT] {
                    pad.hand_feel.send(play.hand_haptics, side, Cue::Lock, 0.0, 0.0, 0.0, now);
                }
            }
        }
        if !held {
            pad.wheel.reset();
            return None;
        }
        let missing = (0..2).any(|side| grips[side] && hands[side].is_none());
        if missing {
            // A gap in the tracking: the wheel stays where it is, for a while.
            return (now - pad.wheel_sent.1 < GAP_S).then_some(pad.wheel_sent.0);
        }
        let point = |side: usize| hands[side].map_or(WheelPoint::default(), |hand| {
            let [x, y, _] = hand.grip.position;
            WheelPoint { x, y }
        });
        let which = u8::from(grips[RIGHT]) | u8::from(grips[LEFT]) << 1;
        let turn = pad.wheel.update(which, point(RIGHT), point(LEFT), 0.19, play.steer_deg, 2.0, f32::NAN, f32::NAN);
        let axis = title_stick(turn);
        pad.wheel_sent = (axis, now);
        Some(axis)
    }

    /// The title's buttons for kneeling and for a swing of an empty hand.
    fn gestures(&mut self, play: &VrPlay, hands: &[Option<Hand>; 2], free: bool, recentred: bool, now: f32) -> u32 {
        const PRESS: f32 = 0.10;
        if !play.kneel && !play.punch && !play.reload_hand {
            return 0;
        }
        let head = head::sample(true).map(|sample| sample.recentred.position);
        if recentred {
            self.pad.crouch.forget();
        }
        // Aiming stands the title up.
        let aims = self.triggers.iter().any(|&t| t > LT_AIM_THRESHOLD);
        if play.kneel
            && settings().head_pose == HeadPose::Full
            && let Some(head) = head
            && self.pad.crouch.step(head[1], free && !aims, now)
        {
            tracing::info!(kneels = self.pad.crouch.kneels(), low = self.pad.crouch.low(), "vr.play: crouch by kneeling");
            self.pad.gesture_until[0] = now + PRESS;
        }
        let (s, c) = self.head_yaw.sin_cos();
        for side in [LEFT, RIGHT] {
            let hand = hands[side].zip(head).filter(|_| play.punch && free && !self.holds.unwrap_or(self.armed) && !aims);
            let beside = hand.map(|(hand, head)| {
                let [x, y, z] = std::array::from_fn(|i| hand.grip.position[i] - head[i]);
                [x * c - z * s, y, -x * s - z * c]
            });
            if let Some(speed) = self.pad.swings[side].step(beside, now) {
                tracing::info!(side, speed, "vr.play: a swing hits");
                self.pad.hand_feel.send(play.hand_haptics, side, Cue::Contact, 0.0, speed, 0.0, now);
                self.pad.gesture_until[1] = now + PRESS;
            }
        }
        let (gun, other) = sides(play);
        let gun_out = play.reload_hand && free && self.holds.unwrap_or(self.armed);
        let pair = hands[gun].zip(hands[other]).filter(|_| gun_out).map(|(gun, other)| {
            let turn = |v| qrot(gun.aim.orientation, v);
            (std::array::from_fn(|i| other.grip.position[i] - gun.grip.position[i]), turn([0.0, 0.0, -1.0]), turn([0.0, -1.0, 0.0]))
        });
        let had = self.pad.magazine.in_hand();
        let over = hands[other].zip(head).is_some_and(|(hand, head)| {
            let [x, y, z] = std::array::from_fn(|i| hand.grip.position[i] - head[i]);
            let out = if other == RIGHT { 1.0 } else { -1.0 };
            over_the_shoulder([(x * c - z * s) * out, y, -x * s - z * c])
        });
        if self.pad.magazine.step(pair, over, self.grips[other], now) {
            tracing::info!("vr.play: a magazine goes in");
            if play.hand_haptics {
                self.pad.hand_feel.send(true, other, Cue::Pull, 0.0, 0.0, 160.0, now);
                self.pad.hand_feel.send(true, gun, Cue::Lock, 0.0, 0.0, 120.0, now);
            } else {
                input::pulse(other, 0.7, 160.0, Duration::from_millis(40));
                input::pulse(gun, 0.5, 120.0, Duration::from_millis(40));
            }
            // X reloads while a gun is out (jokinclown1's vrprobe.c, larp-vr's window combat), and hits without one.
            self.pad.gesture_until[1] = now + PRESS;
        } else if !had && self.pad.magazine.in_hand() {
            if !self.pad.hand_feel.send(play.hand_haptics, other, Cue::Grab, 0.3, 0.0, 200.0, now) {
                input::pulse(other, 0.4, 200.0, Duration::from_millis(25));
            }
        }
        let [crouch, melee] = self.pad.gesture_until.map(|until| now < until);
        (if crouch { button::B } else { 0 }) | (if melee { button::X } else { 0 })
    }

    /// `gun`, turned a little toward someone near its way (`[vr] aim_help`): mark, drawn gun and rounds all come from it.
    fn helped(&mut self, play: &VrPlay, gun: [f32; 4], grip: [f32; 3], dt: f32) -> [f32; 4] {
        let known = self.people.as_ref().filter(|(at, _)| at.elapsed() < LIVE && play.aim_help > 0.0 && self.holds.unwrap_or(self.armed));
        // Through a scope the title's own aim stays.
        let there = known.filter(|_| self.zoom < 1.5).map_or(&[][..], |(_, there)| there);
        let head = self.moved.map_or([0.0; 3], |m| m.head_p);
        let from = match self.bore {
            Some((at, _, from, _)) if at.elapsed() < LIVE => from,
            _ => fit().into_title(std::array::from_fn(|i| grip[i] - head[i])),
        };
        let half = play.aim_pitch_deg.to_radians() * 0.5;
        let trim = [half.sin(), 0.0, 0.0, half.cos()];
        let sighted = self.pad.sights.active || self.triggers[sides(play).1] > LT_AIM_THRESHOLD;
        qmul(self.help.step(qmul(gun, trim), from, there, sighted, play.aim_help, dt), qconj(trim))
    }

    /// Whether the gun is held before an eye: jokinclown1's "raise to aim", at the sights and not from the hip.
    fn at_the_sights(&mut self, play: &VrPlay, hand: Option<Hand>, free: bool, now: f32) -> bool {
        let dt = now - std::mem::replace(&mut self.pad.sights_at, now);
        let head = head::sample(true).map(|sample| sample.recentred);
        let held = free && play.sight && self.holds.unwrap_or(self.armed);
        // As it is drawn, or a tremor would press and let go the title's aim in turn.
        let hand = self.gun.filter(|(at, _)| at.elapsed() < LIVE).map(|(_, hand)| hand).or(hand);
        // The eye of last time; at first the gun hand's.
        let usual = match self.pad.eye_side {
            0.0 => sides(play).0 as f32 - 0.5,
            side => side,
        };
        let mut glass = [false; 2];
        let at = hand.zip(head).filter(|_| held).and_then(|(hand, head)| {
            let trim = play.aim_pitch_deg.to_radians() * 0.5;
            let q = qmul(hand.aim.orientation, [trim.sin(), 0.0, 0.0, trim.cos()]);
            let eyes = (head.position, qrot(head.orientation, [1.0, 0.0, 0.0]));
            let (ahead, looks) = (qrot(q, [0.0, 0.0, -1.0]), qrot(head.orientation, [0.0, 0.0, -1.0]));
            let facing = (0..3).map(|i| ahead[i] * looks[i]).sum::<f32>().clamp(-1.0, 1.0).acos().to_degrees();
            let up = qrot(q, [0.0, 1.0, 0.0]);
            let drawn = self.bore.filter(|(at, ..)| at.elapsed() < LIVE).map(|(_, head, from, way)| {
                // Beside the hand on the drawn barrel's line, and up to the sights.
                let muzzle = fit().into_room(from);
                let muzzle: [f32; 3] = std::array::from_fn(|i| head[i] + muzzle[i]);
                let back = (0..3).map(|i| (hand.aim.position[i] - muzzle[i]) * way[i]).sum::<f32>();
                // The iron ones or an optic's glass, whichever the eye is behind.
                (ads::SIGHTS_OVER_BORE_M[usize::from(self.long)].map(|over| std::array::from_fn(|i| muzzle[i] + way[i] * back + self.bore_up[i] * over)), way)
            });
            let (sights, ahead) = drawn.unwrap_or_else(|| ([std::array::from_fn(|i| hand.aim.position[i] + up[i] * ads::SIGHTS_OVER_M); 2], ahead));
            let seen = sights.into_iter().filter_map(|sights| ads::eye_to_sights(eyes, 0.064, usual, sights, ahead));
            glass = if self.long { [false; 2] } else { ads::behind_glass(eyes, 0.064, sights[1], ahead) };
            Some((seen.min_by(|a, b| a.0.total_cmp(&b.0))?, facing))
        });
        let was = self.pad.sights.active;
        let ((beside, behind, side), facing) = at.unwrap_or(((f32::INFINITY, f32::INFINITY, 0.0), 180.0));
        self.pad.glass = if self.bore.is_some_and(|(at, ..)| at.elapsed() < LIVE) { glass } else { [false; 2] };
        self.pad.to_sights = [beside * 100.0, behind * 100.0, facing];
        let keeps = if self.zoom > 1.5 { ads::RELEASE_HOLD_S } else { 0.0 };
        let at_eye = self.pad.sights.step(at.map(|_| (beside, behind, facing)), keeps, dt);
        if at_eye && !was && self.pad.eye_share <= 0.0 {
            self.pad.eye_side = side;
        }
        if at_eye != was {
            tracing::info!(at_eye, beside, behind, facing, side, "vr.play: the gun at the eye");
        }
        at_eye
    }

    /// Both triggers under the title's effects; the gun hand's is the title's right one. Clicks go out at once.
    fn pulls(&mut self, play: &VrPlay, raw: &Raw, gun: usize) -> [feel::Pulled; 2] {
        if !play.fine_haptics && !play.trigger_break {
            return Default::default();
        }
        let effects = pad_effects::title_triggers();
        if self.pad.effects.replace(effects) != Some(effects) {
            tracing::info!(left = ?effects[0], right = ?effects[1], "vr.play: the title's trigger effects");
        }
        std::array::from_fn(|side| {
            let pulled =
                self.pad.pulls[side].poll(effects[usize::from(side == gun)], raw.triggers[side]);
            if let Some(((level, hz), length)) = pulled.click.filter(|_| play.fine_haptics) {
                input::pulse(side, level, hz, length);
            }
            pulled
        })
    }

    /// Each hand's motor: the title's on the gun hand and, softer, the other; a kick of our own when a shot brings none.
    /// With `fine_haptics` also the title's haptic track, by hand, and its shaking triggers.
    fn motors(&mut self, play: &VrPlay, raw: &Raw, pulled: &[feel::Pulled; 2]) -> [feel::Buzz; 2] {
        let (gun, other) = sides(play);
        let (level, hz) = feel::rumble(self.motors);
        let hz = if play.fine_haptics { hz } else { 0.0 };
        let fired = raw.triggers[gun] > 0.6;
        let shot = fired && !std::mem::replace(&mut self.pad.fired, fired);
        self.pad.fired = fired;
        let by_hand = matches!(self.steer.lead(), Some(Lead::Hand | Lead::BothHands));
        let one_hand = self.steer.lead() == Some(Lead::Hand);
        let mut motors = [(0.0, hz); 2];
        motors[gun].0 = level;
        // A trigger with a wall clicks, and its shot is on the title's track.
        if shot && self.armed && by_hand && level < KICK && !(play.fine_haptics && pulled[gun].wall) {
            input::pulse(gun, KICK, 0.0, KICK_LENGTH);
        }
        motors[other].0 = if one_hand { 0.0 } else { level * 0.7 };
        if play.fine_haptics {
            let mut track = self.pad.track.poll();
            if one_hand {
                // The track was made for two hands on one pad: a hand off the gun hardly feels its shots.
                track[gun] = feel::stronger(track[gun], track[other]);
                track[other].0 *= 0.3;
            }
            for (side, motor) in motors.iter_mut().enumerate() {
                *motor = feel::felt(feel::stronger(feel::stronger(*motor, track[side]), pulled[side].buzz));
            }
        }
        motors
    }
}

/// Where people are for the log: yaw and pitch from the head in whole degrees, and metres.
fn ways(there: &[Target]) -> Vec<[i32; 3]> {
    let way = |t: &Target| {
        let [x, y, z] = t.at;
        [(-x).atan2(-z).to_degrees(), y.atan2(x.hypot(z)).to_degrees(), x.hypot(y).hypot(z)].map(|v| v.round() as i32)
    };
    there.iter().map(way).collect()
}

/// How long after a shot from a vehicle the hand still aims there.
const SHOOTS: Duration = Duration::from_secs(2);

/// How large the mark is, 1 at the hip. While the title aims it is a third of that, less again by the zoom, or it would
/// cover the sights; so it is, button or not, once the gun is up (`beside_cm`: the eye from the sights' line), and it goes
/// as the eye comes to them.
fn mark_size(aims: bool, zoom: f32, beside_cm: f32) -> f32 {
    const GONE: f32 = 5.5;
    const UP: f32 = 20.0;
    const HIP: f32 = 35.0;
    let share = |from: f32, to: f32| if beside_cm.is_finite() { ((beside_cm - from) / (to - from)).clamp(0.0, 1.0) } else { 1.0 };
    let up = share(GONE, UP) / 3.0;
    let size = if aims { up } else { up + share(UP, HIP) * (1.0 - up) };
    size / zoom.max(1.0)
}

/// Whether first person is to be asked for again: play came back from a gap (a save loaded, a scene) in another view than
/// it was left in. A view changed in the middle of play is the player's own choice.
fn lost_first(was_first: &mut bool, shown: Option<bool>, playing: Duration) -> bool {
    const SETTLED: Duration = Duration::from_secs(6);
    if shown == Some(true) || shown == Some(false) && playing >= SETTLED {
        *was_first = shown == Some(true);
    }
    *was_first && shown == Some(false)
}

/// Presses View's camera step until the title shows first person, when play has gone on a while: at the start, and after
/// a gap in play that lost it.
fn start_in_first_person(play: &VrPlay, menu: bool) {
    const STEPS: u32 = 8;
    if !play.first_person_start {
        return;
    }
    state(|s| {
        let live = s.looked.is_some_and(|at| at.elapsed() < LIVE) && !menu && !turn::in_vehicle();
        if !live {
            s.pad.playing_since = None;
        }
        if !live {
            return;
        }
        let now = Instant::now();
        let playing = now.duration_since(*s.pad.playing_since.get_or_insert(now));
        let shown = first_person::shown();
        if s.pad.view_steps >= STEPS {
            if !lost_first(&mut s.pad.was_first, shown, playing) {
                return;
            }
            tracing::info!("vr.play: play came back in another view: first person again");
            s.pad.was_first = false;
            s.pad.view_steps = 0;
        }
        if shown == Some(true) {
            tracing::info!(steps = s.pad.view_steps, "vr.play: in first person");
            s.pad.view_steps = STEPS;
            return;
        }
        let waited = s.pad.view_asked.is_none_or(|at| at.elapsed() >= Duration::from_millis(900));
        if playing >= Duration::from_secs(2) && waited {
            keyboard_events::ask_view_step();
            s.pad.view_asked = Some(now);
            s.pad.view_steps += 1;
        }
    });
}

fn report() {
    let Some(line) = state(|s| {
        let since = *s.stats.since.get_or_insert_with(Instant::now);
        (since.elapsed().as_secs_f32() >= 1.0).then(|| {
            let stats = std::mem::replace(&mut s.stats, Stats { since: Some(Instant::now()), ..Stats::default() });
            (s.stats.asked, s.stats.posed) = (stats.asked, stats.posed);
            let ready = s.ready.is_some_and(|at| at.elapsed() < READY);
            (stats, s.steer, s.look, s.head_yaw, s.armed, ready, s.grips, s.pad.to_sights)
        })
    }) else {
        return;
    };
    let (stats, steer, look, head_yaw, armed, ready, grips, sights) = line;
    let deg = |a: [f32; 2]| a.map(f32::to_degrees);
    tracing::info!(looks = stats.looks, nudges = stats.nudges, led = stats.led, locked = stats.locked, lead = ?steer.lead(), armed, ready, ?grips, ?sights,
        first_person = ?first_person::shown(), vehicle = turn::in_vehicle(), body_deg = ?steer.base().map(f32::to_degrees),
        head_yaw_deg = head_yaw.to_degrees(), hand_deg = ?stats.hand.map(deg), look_deg = ?deg(look),
        camera_deg = ?deg(stats.camera), miss_deg = stats.miss / stats.led.max(1) as f32, miss_max_deg = stats.miss_max,
        cameras = stats.cameras, other_cameras = stats.other_cameras,
        lag_deg = stats.lag / stats.cameras.max(1) as f32, lag_max_deg = stats.lag_max,
        wheel = keyboard_events::WHEEL_SHOWN.load(Relaxed),
        "vr.play: per second");
    if let Some([now, ahead, held]) = stats.shake.degrees() {
        let (help_deg, help_on, there) = state(|s| (s.help.degrees(), s.help.on.is_some(), s.people.as_ref().map_or_else(Vec::new, |(_, there)| ways(there))));
        tracing::info!(now, ahead, held, help_deg, help_on, ?there, lead_ms = head::lead_ms(), zoom = state(|s| s.zoom), mark = ?state(|s| s.pad.mark), long = state(|s| s.long), "vr.aim: shake of the gun hand per second, degrees");
    }
    if !stats.aims.is_empty() {
        tracing::info!(aims = ?stats.aims, "vr.aim: trace");
    }
    if !stats.poses.is_empty() {
        tracing::info!(poses = ?stats.poses, "vr.hands: trace");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_never_covers_the_sights() {
        assert_eq!([f32::INFINITY, 60.0, 0.0].map(|beside| mark_size(false, 1.0, beside)), [1.0, 1.0, 0.0]);
        // The gun up without the button, as worn: 10.5 to 15 cm beside.
        assert!(0.52 * mark_size(false, 1.0, 15.0) < 0.12 && mark_size(false, 1.0, 15.0) == mark_size(true, 1.0, 15.0));
        assert!((20..35).all(|cm| mark_size(false, 1.0, cm as f32) < mark_size(false, 1.0, cm as f32 + 1.0)));
        // 0.52 degrees at the hip; aimed and zoomed 1.4 times, under 0.13.
        assert!(0.52 * mark_size(true, 1.4, f32::INFINITY) < 0.13);
        assert!(mark_size(true, 1.4, 9.0) < mark_size(true, 1.4, 14.0));
        assert_eq!(mark_size(true, 1.4, 5.0), 0.0);
    }

    #[test]
    fn a_loaded_save_goes_back_to_first_person_and_a_chosen_view_stays() {
        let (early, late) = (Duration::from_secs(1), Duration::from_secs(20));
        let mut was = false;
        assert!(!lost_first(&mut was, Some(true), late));
        // A save loads: another view, soon after play came back.
        assert!(!lost_first(&mut was, None, early));
        assert!(lost_first(&mut was, Some(false), early));
        // Changed in the middle of play, and still so after the next gap.
        assert!(!lost_first(&mut was, Some(false), late));
        assert!(!lost_first(&mut was, Some(false), early));
    }

    #[test]
    fn without_controllers_nothing_changes() {
        assert_eq!(pad(), None);
        assert_eq!(body([0.0, 1.0, 0.0], None), None);
        assert_eq!(lead([0.0; 2], false), None);
    }

    #[test]
    fn every_control_arrives_at_its_own_number() {
        let raw = Raw {
            triggers: [0.4, 0.0],
            squeezes: [0.0, 0.7],
            buttons: button::A | button::RIGHT_TRIGGER,
            ..Raw::default()
        };
        let mut want = [0.0; CONTROLS.len()];
        (want[2], want[14], want[15], want[17]) = (1.0, 0.4, 1.0, 0.7);
        assert_eq!(levels(&raw), want);
    }

    #[test]
    fn a_shot_shakes_the_gun_hand_and_hardly_the_other() {
        let mut s = State {
            motors: [0.8, 0.2],
            ..State::default()
        };
        let play = VrPlay::default();
        let motors = s.motors(&play, &Raw::default(), &Default::default());
        assert_eq!(
            motors.map(|m| m.1),
            [0.0; 2],
            "without fine haptics the pitch is the controller's own"
        );
        assert!(motors[RIGHT].0 == 0.8 && (motors[LEFT].0 - 0.56).abs() < 1e-6);
        s.steer.step([0.0; 2], [0.0; 2], Lead::Hand, 0.0, 0.01);
        let play = VrPlay {
            fine_haptics: true,
            ..play
        };
        assert_eq!(
            s.motors(&play, &Raw::default(), &Default::default()),
            [(0.0, 60.0), (0.8, 60.0)]
        );
    }

    #[test]
    fn the_hand_beside_a_turned_head_is_right_of_it() {
        let pose = head::Pose { orientation: [0.0, 0.0, 0.0, 1.0], position: [0.0, 0.2, -1.0] };
        let hand = Hand { aim: pose, grip: pose };
        // Looking left, what was ahead is on the right.
        let [x, y] = beside(&hand, std::f32::consts::FRAC_PI_2);
        assert!((x - 1.0).abs() < 1e-5 && (y - 0.2).abs() < 1e-6);
    }

    #[test]
    fn hands_turned_to_the_right_steer_to_the_right_until_let_go() {
        let mut s = State { grips: [true; 2], ..State::default() };
        let play = VrPlay { steer_deg: 90.0, ..VrPlay::default() };
        let at = |deg: f32| {
            let (sin, cos) = deg.to_radians().sin_cos();
            [-0.2f32, 0.2].map(|x| {
                let pose = head::Pose { orientation: [0.0, 0.0, 0.0, 1.0], position: [x * cos, -0.3 - x * sin, -0.4] };
                Some(Hand { aim: pose, grip: pose })
            })
        };
        assert_eq!(s.wheel(&play, &at(0.0), true, 0.0), Some(0.0));
        let half = s.wheel(&play, &at(45.0), true, 0.01).unwrap();
        assert!((0.62..0.66).contains(&half), "{half}");
        assert_eq!(s.wheel(&play, &[None; 2], true, 0.02), Some(half), "a gap");
        s.grips = [false; 2];
        assert_eq!(s.wheel(&play, &at(45.0), true, 0.03), None);
        s.grips = [true, false];
        assert_eq!(s.wheel(&play, &at(0.0), true, 0.04), None, "one hand does not take it");
        s.grips = [true; 2];
        assert_eq!(s.wheel(&play, &at(0.0), false, 0.05), None, "on foot");
        assert_eq!(s.wheel(&VrPlay::default(), &at(0.0), true, 0.06), None);
    }

    #[test]
    fn one_push_turns_one_step_to_the_right() {
        let mut s = State::default();
        let play = VrPlay { turn_snap_deg: 30.0, ..VrPlay::default() };
        for push in [0.0, 1.0, 1.0, 1.0] {
            s.turn_body(&play, push);
        }
        assert!((s.turn.to_degrees() + 30.0).abs() < 1e-3);
    }
}
