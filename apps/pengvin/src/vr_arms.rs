// The hooked routines, their addresses, prologues and signatures, the player's slot, the skeleton's and the held
// thing's layouts, and when a thing counts as held are from egaliTechnology/larp-vr at 9ead949 (GPL-3.0):
// crates/larp-hle/src/arm_ik.rs, crates/larp-game/src/hooks.rs and apps/larp/src/hooks.rs, themselves from
// kestrel-next 021b70bb (GPL-3.0-or-later). See THIRD-PARTY.md and docs-vixr/XR-ARMS.md.
//! The player's own arms at the controllers, `[vr] arms`: only in what is drawn.
//!
//! Before the title builds the skinning matrices of the player's skeleton, the bones of both arms are moved so that
//! the wrists are where the hands are; when the routine returns they are put back, so the animation, the game and the
//! next frame never see it. What the hand holds is drawn by its own matrix, which is moved after the title made it.
//!
//! Only in first person, on foot, while the title's look is led by the hand or the head.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use pengvin_loader::settings::settings;
use pengvin_loader::title_read;
use pengvin_xr::{head, input};
use vixr_core::comfort::own_body::{OwnBody, neck_back};
use vixr_core::comfort::scale::Fit;
use vixr_core::motion::arm_calm::{Calm, Torso, Votes};
use vixr_core::motion::arm_rig::{self, Binding, Bone, Held, Rig, Wrist};
use vixr_core::motion::grip_target::{GripPose, WristTarget, camera_basis, grip_offset_valid, grip_target, wrist_tilt};
use vixr_core::motion::qmath::{dot3, quat_mul, quat_norm, quat_rotate_vec};
use vixr_core::motion::reacquire::Reacquire;
use vixr_core::motion::sleeves::Sleeve;
use vixr_core::motion::trigger_finger::{Fingers, Off, Shapes};
use vixr_core::stereo::camera::Basis;

/// `(skeleton, out, flags, remap, count, a, b)`.
const PALETTE: usize = 0x04E3_32B0;
const PALETTE_ENTRY: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55];
/// `(out, skeleton, remap, count, flag)`.
const PALETTE_ALT: usize = 0x0534_D620;
const PALETTE_ALT_ENTRY: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54];
/// `(entity, out, flag)`: where a thing attached to another is drawn.
const HELD: usize = 0x04FA_A1D0;
const HELD_ENTRY: [u8; 6] = [0x48, 0x89, 0xC8, 0x48, 0x89, 0xD1];
/// `(handle)`: the attachment's record. Called, not hooked.
const RECORD: usize = 0x050E_D6C0;
const RECORD_ENTRY: [u8; 8] = [0xB8, 0x11, 0x05, 0x00, 0x00, 0x48, 0x8D, 0x15];
/// The player's actor; PengVIn's own tables have it too (`rico::look_lift`).
const PLAYER_SLOT: usize = 0x0AB5_6E38;

const INSTANCE_AT: usize = 0x28;
const BODY_AT: usize = 0x40;
const HANDLE_AT: usize = 0x9C;
/// The main picture's palettes in the player's instance.
const MAIN_PALETTES: [usize; 2] = [0x268, 0x2A8];

/// Older hands than this move nothing: the title is not drawing play.
const LIVE: Duration = Duration::from_millis(100);
const HELD_LIVE: Duration = Duration::from_millis(300);
/// A binding outlives short pauses, so that a gun is not bound again in the middle of a move.
const BOUND: Duration = Duration::from_secs(600);

/// Three rows and a place; the fourth numbers are the title's, the last one two 16-bit steps of 32 m.
pub(crate) type Matrix = [[f32; 4]; 4];

static BASE: AtomicUsize = AtomicUsize::new(0);
static BUILD: AtomicUsize = AtomicUsize::new(0);
static BUILD_ALT: AtomicUsize = AtomicUsize::new(0);
static HELD_MATRIX: AtomicUsize = AtomicUsize::new(0);
/// The player's instance while the arms are to be moved, else 0: what most calls end at.
static INSTANCE: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct Hands {
    when: Instant,
    player: usize,
    instance: usize,
    body: Matrix,
    /// Left, right, in the player's model space: where the controllers have the wrists and the aim.
    targets: [Option<WristTarget>; 2],
    /// The left one before it was put on the gun's line, while its grip is held for the gun.
    support: Option<WristTarget>,
    /// The heading, the place and the head (room, metres) the picture is drawn from.
    from: (Basis, [f32; 4], [f32; 3]),
}

struct Posed {
    wrist: Wrist,
    when: Instant,
}

/// What a held thing is bound by: its parent, itself, and the bones of both.
type HeldKey = (u32, u32, i16, i16);

struct Bound {
    key: HeldKey,
    seen: Instant,
    /// The hand its grip was last learnt from: once for each frame.
    learnt: Instant,
    binding: Binding,
}

/// What a hand holds: a gun can come as several things, and each keeps its own place.
#[derive(Default)]
struct Hold {
    /// The first is the one the hand is turned for, for as long as it is drawn.
    bound: Vec<Bound>,
    /// Things seen near the hand under another parent than the player, in how many poses.
    candidates: Vec<(HeldKey, Instant, u8)>,
    /// The aiming pose's hold of every kind of gun so far, by the bones it hangs on: the title makes a new thing each time a
    /// gun is taken out, and carried it sits 2 to 4 cm elsewhere in the hand until it is first aimed.
    grips: Vec<((i16, i16), Binding)>,
}

/// The left hand on the gun: where the animation has it there.
#[derive(Default)]
struct Support {
    on: bool,
    share: f32,
    stepped: Option<Instant>,
}

/// How near to the animation's own place on the gun the left hand takes it; further when it already aims the gun.
const SUPPORT_NEAR_M: [f32; 2] = [0.12, 0.30];

impl Support {
    /// How much of the way the left hand goes to `spot`, for the frame of `when`.
    fn step(&mut self, when: Instant, hand: Option<&WristTarget>, spot: Option<&WristTarget>, aims: bool) -> f32 {
        let before = self.stepped.replace(when);
        if before == Some(when) {
            return self.share * self.share * (3.0 - 2.0 * self.share);
        }
        let dt = before.map_or(0.0, |before| when.duration_since(before).as_secs_f32().min(0.1));
        self.on = hand.zip(spot).is_some_and(|(hand, spot)| {
            let off: [f32; 3] = std::array::from_fn(|i| hand.wrist[i] - spot.wrist[i]);
            // Let go a quarter further than taken: Half-Life: Alyx takes at 11.4 cm and lets go at 12.7, for a hand tracked at 90 Hz.
            dot3(&off, &off).sqrt() < SUPPORT_NEAR_M[usize::from(aims)] * if self.on { 1.25 } else { 1.0 }
        });
        // In within 0.22 s and out within 0.40: cyberpunk-vr-port's two_hand.rs.
        self.share = (self.share + if self.on { dt / 0.22 } else { -dt / 0.40 }).clamp(0.0, 1.0);
        self.share * self.share * (3.0 - 2.0 * self.share)
    }
}

fn blend(from: WristTarget, to: WristTarget, share: f32) -> WristTarget {
    let sign = if (0..4).map(|i| from.rotation[i] * to.rotation[i]).sum::<f32>() < 0.0 { -1.0 } else { 1.0 };
    let mut rotation = std::array::from_fn(|i| from.rotation[i] + (sign * to.rotation[i] - from.rotation[i]) * share);
    quat_norm(&mut rotation);
    WristTarget { wrist: std::array::from_fn(|i| from.wrist[i] + (to.wrist[i] - from.wrist[i]) * share), rotation }
}

struct Found {
    data: usize,
    parents: Vec<i16>,
    /// `None`: no arms in it at that time.
    rig: Result<Rig, Instant>,
    /// The right hand's.
    fingers: Option<Fingers>,
}

#[derive(Default)]
struct State {
    hands: Option<Hands>,
    /// The skeleton and its definition the main picture's palettes are built from.
    skeleton: usize,
    data: usize,
    /// `[vr] arms_calm`: the torso, and where the shoulders are to be in the player's model space.
    torso: (Torso, Option<Instant>),
    shoulders: Option<[[f32; 3]; 2]>,
    worn: Votes,
    sleeves: [Sleeve; 2],
    /// `[vr] arms_calm` too: the drawn body under the view, and how far it goes in the title's world.
    own: (OwnBody, Option<Instant>),
    under: [f32; 3],
    /// The same of the pose that was drawn last, which `wrists` are of.
    drawn_under: [f32; 3],
    found: Option<Found>,
    /// What was drawn in the right hand lately, before its kick: the thing, its key, its matrix.
    drawn: Vec<(usize, HeldKey, Matrix, Instant)>,
    wrists: [Option<Posed>; 2],
    holds: [Hold; 2],
    /// Things near a hand that stayed where the title has them, told once each.
    left: Vec<(u32, i16, i16)>,
    /// What [`LONG_GUN`] was learnt of.
    long: Option<HeldKey>,
    support: Support,
    /// How far the wrists stayed from the hands at most since the last report: the character's arm is too short.
    short_cm: [f32; 2],
    /// The index finger off the trigger: how far now, for the frame of when.
    off: (Off, f32, Option<Instant>),
    /// The title's own hand by the kind of gun (the bones it hangs by), and since when it aims or does not.
    shapes: Vec<((i16, i16), Shapes)>,
    aiming: Option<(bool, Instant)>,
    shaped: Option<(i16, i16)>,
    /// For hands that lose tracking and find it again, and when they were last asked for.
    back: [Reacquire; 2],
    asked: Option<Instant>,
}

impl State {
    /// The thing in the right hand, when one was drawn there lately.
    fn gun(&self) -> Option<Binding> {
        self.holds[input::RIGHT].bound.iter().find(|b| b.seen.elapsed() < HELD_LIVE).map(|b| b.binding)
    }

    /// As what the hand is turned for was drawn last.
    fn gun_drawn(&self) -> Option<&(usize, HeldKey, Matrix, Instant)> {
        let key = self.holds[input::RIGHT].bound.iter().find(|b| b.seen.elapsed() < HELD_LIVE)?.key;
        self.drawn.iter().find(|(_, of, ..)| *of == key)
    }

    /// The wrists' targets with the gun's grip in the right controller, its barrel along it, and the left hand where
    /// the animation has it on the gun: all from the pose about to be drawn, or the gun would tip with the animation.
    fn on_the_gun(&mut self, hands: &Hands, poses: &[Bone], map: &[i16]) -> Option<[Option<WristTarget>; 2]> {
        let gun = self.gun()?;
        let key = self.holds[input::RIGHT].bound.iter().find(|b| b.seen.elapsed() < HELD_LIVE).map(|b| b.key);
        if std::mem::replace(&mut self.long, key) != key {
            LONG_GUN.store(false, Ordering::Relaxed);
            vixr_play::long_gun(false);
        }
        let [left, right] = self.found.as_ref()?.rig.as_ref().ok()?.each_ref().map(|arm| arm.joints[2]);
        let [mut other, aim] = hands.targets;
        let palm = arm_rig::between(poses, map, gun.bone(), right)?;
        let goal = gun.gripping(aim?, &palm);
        let support = arm_rig::between(poses, map, left, gun.bone());
        if let Some(at) = support.filter(|_| vixr_play::stands_aiming()) {
            LONG_GUN.store((0.2..0.55).contains(&at.from_origin()), Ordering::Relaxed);
            vixr_play::long_gun(long_gun());
        }
        let spot = support.and_then(|at| Binding::support(&goal, &palm, &at));
        let share = self.support.step(hands.when, hands.support.as_ref(), spot.as_ref(), vixr_play::both_hands());
        if let (Some(hand), Some(spot)) = (&mut other, spot) {
            *hand = blend(*hand, spot, share);
        }
        gripped(&palm, share);
        Some([other, Some(goal)])
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// One palette at a time moves the bones of a buffer (by its address); two at once would each restore the other's.
static MOVING: [Mutex<()>; 32] = [const { Mutex::new(()) }; 32];

static PALETTES: AtomicU32 = AtomicU32::new(0);
static BONES: AtomicU32 = AtomicU32::new(0);
static HELD_MOVED: AtomicU32 = AtomicU32::new(0);
static HELD_LEFT: AtomicU32 = AtomicU32::new(0);
static BUSY: AtomicU32 = AtomicU32::new(0);
/// Poses the title wrote anew while ours were in their place.
static OVERTAKEN: AtomicU32 = AtomicU32::new(0);
/// Between a frame's camera and the main picture's palettes: the longest wait (ms), and how far (m) and by how much
/// (degrees) the body went meanwhile. The arms are off by that.
static BEHIND: Mutex<[f32; 3]> = Mutex::new([0.0; 3]);
/// The player's lowest bone below the body's place, metres: how far down the feet are.
static FEET: AtomicU32 = AtomicU32::new(0);

/// How far the feet are below the body's place; `None` before the arms were found.
pub fn feet_below() -> Option<f32> {
    Some(f32::from_bits(FEET.load(Ordering::Relaxed))).filter(|low| (0.5..1.5).contains(low))
}

/// Tells the calibration the character's size, from the skeleton the title has just posed.
fn sized(rig: &Rig, poses: &[Bone], map: &[i16]) {
    let point = |i: usize| {
        let bone = poses.get(usize::try_from(*map.get(i)?).ok()?)?;
        Some([bone[4], bone[5], bone[6]]).filter(|at| at.iter().all(|v| v.is_finite()))
    };
    let low = (0..map.len()).filter_map(point).fold(0.0f32, |low, at| low.min(at[2]));
    FEET.store((-low).to_bits(), Ordering::Relaxed);
    let apart = |a: usize, b: usize| {
        let (a, b) = (point(a)?, point(b)?);
        let d: [f32; 3] = std::array::from_fn(|i| a[i] - b[i]);
        Some(dot3(&d, &d).sqrt())
    };
    let [shoulder, elbow, wrist] = rig[input::RIGHT].joints;
    vixr_play::calibrate::character(None, apart(shoulder, elbow).zip(apart(elbow, wrist)).map(|(a, b)| a + b));
}

fn state<R>(with: impl FnOnce(&mut State) -> R) -> R {
    with(STATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(State::default))
}

fn asked() -> bool {
    let s = settings();
    s.openxr && s.vr_play.controllers && s.vr_play.arms
}

fn bytes<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut out = [0; N];
    title_read::read(at as u64, &mut out).then_some(out)
}
pub(crate) fn pointer(at: usize) -> Option<usize> {
    bytes(at).map(usize::from_le_bytes).filter(|&p| p >= 0x1_0000)
}
fn number(at: usize) -> Option<u32> {
    bytes(at).map(u32::from_le_bytes)
}
fn floats<const N: usize>(at: usize, count: usize) -> Option<Vec<[f32; N]>> {
    let mut raw = vec![0; count * N * 4];
    title_read::read(at as u64, &mut raw).then(|| {
        raw.chunks_exact(N * 4)
            .map(|one| std::array::from_fn(|i| f32::from_le_bytes([one[4 * i], one[4 * i + 1], one[4 * i + 2], one[4 * i + 3]])))
            .collect()
    })
}
fn shorts(at: usize, count: usize) -> Option<Vec<i16>> {
    let mut raw = vec![0; count * 2];
    title_read::read(at as u64, &mut raw)
        .then(|| raw.chunks_exact(2).map(|two| i16::from_le_bytes([two[0], two[1]])).collect())
}
pub(crate) fn matrix(at: usize) -> Option<Matrix> {
    floats::<4>(at, 4)?.try_into().ok()
}

fn xyz(row: [f32; 4]) -> [f32; 3] {
    [row[0], row[1], row[2]]
}
fn rows(m: &Matrix) -> [[f32; 3]; 3] {
    [xyz(m[0]), xyz(m[1]), xyz(m[2])]
}
fn steps(row: [f32; 4]) -> [f32; 2] {
    let packed = row[3].to_bits();
    [f32::from(packed as i16), f32::from((packed >> 16) as i16)]
}
/// From one place to another, both with their 32 m steps: exact wherever on the map they are.
pub(crate) fn between(from: [f32; 4], to: [f32; 4]) -> [f32; 3] {
    let (a, b) = (steps(from), steps(to));
    [to[0] - from[0] + 32.0 * (b[0] - a[0]), to[1] - from[1] + 32.0 * (b[1] - a[1]), to[2] - from[2]]
}
/// World directions in the player's axes, and back.
fn into(axes: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    axes.map(|axis| dot3(&axis, &v))
}
fn out_of(axes: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| axes[0][i] * v[0] + axes[1][i] * v[1] + axes[2][i] * v[2])
}

/// The camera of the frame about to be drawn: `base` is the body's level heading, `place` where the drawn camera is
/// (with the title's own fourth number), `seen` the head it was drawn with.
pub fn camera(base: Option<&Basis>, place: [f32; 4], seen: &head::Sample) {
    if !asked() || BASE.load(Ordering::Acquire) == 0 {
        return;
    }
    let gun = state(|s| s.gun().is_some());
    let mut hands = base.and_then(|base| hands_at(base, place, seen, gun));
    state(|s| {
        if let (Some(now), Some(before)) = (&hands, &s.hands)
            && (now.player, now.instance) != (before.player, before.instance)
        {
            *s = State::default();
        }
        match &mut hands {
            Some(h) => {
                let dt = s.asked.replace(h.when).map_or(0.0, |before| h.when.duration_since(before).as_secs_f32());
                for (back, target) in s.back.iter_mut().zip(&mut h.targets) {
                    *target = back.step(*target, dt);
                }
            }
            None => (s.back, s.asked) = Default::default(),
        }
    });
    let hands = hands.filter(|h| h.targets.iter().any(Option::is_some));
    vixr_play::holds(hands.map(|_| gun));
    vixr_play::people(hands.as_ref().map_or_else(Vec::new, people));
    let instance = hands.map_or(0, |h| h.instance);
    state(|s| {
        s.hands = hands.map(|mut h| {
            h.support = h.targets[input::LEFT].filter(|_| settings().vr_play.two_handed && (vixr_play::supports() || vixr_play::may_cup()));
            h
        });
    });
    INSTANCE.store(instance, Ordering::Release);
    report(base.is_some(), hands.map(|h| h.targets));
}

/// The player's actor, while its arms are ours.
pub fn player() -> Option<usize> {
    state(|s| s.hands).filter(|h| h.when.elapsed() < HELD_LIVE).map(|h| h.player)
}

/// The way the barrel of the drawn gun points, in the title's world; `None` without a gun in a hand of ours.
pub fn barrel() -> Option<[f32; 3]> {
    let hands = state(|s| s.gun().and(s.hands)).filter(|h| h.when.elapsed() < HELD_LIVE)?;
    let aim = hands.targets[input::RIGHT]?;
    Some(out_of(&camera_basis(&rows(&hands.body))?, quat_rotate_vec(&aim.rotation, &[1.0, 0.0, 0.0])))
}

/// Puts the drawn body under the view for `[vr] arms_calm`; after [`camera`], with what it was given. `eyes` is the
/// title's own camera, which is at the body's eyes.
pub fn stand(base: Option<&Basis>, eyes: [f32; 4], place: [f32; 4], seen: &head::Sample) {
    let off = base.filter(|_| settings().vr_play.arms_calm).map(|base| {
        let by = between(eyes, place);
        let [right, back] = neck_back(seen.recentred.orientation);
        ([by[0], by[1]], [0, 1].map(|i| base[0][i] * right - base[1][i] * back))
    });
    state(|s| {
        let now = Instant::now();
        let dt = s.own.1.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32());
        let [x, y] = s.own.0.step(off, dt);
        s.under = [x, y, 0.0];
    });
}

static LONG_GUN: AtomicBool = AtomicBool::new(false);

/// Whether the left hand is on the gun.
pub fn both_hands() -> bool {
    state(|s| s.support.share > 0.5)
}

/// Whether the title aims what is in the hand with the other hand well ahead on it.
pub fn long_gun() -> bool {
    LONG_GUN.load(Ordering::Relaxed)
}

/// Where the shoulders hang under the headset, for `[vr] arms_calm`; after [`camera`], with what it was given.
pub fn shoulders(base: Option<&Basis>, place: [f32; 4], seen: &head::Sample) {
    if !asked() || BASE.load(Ordering::Acquire) == 0 {
        return;
    }
    let body = || matrix(pointer(BASE.load(Ordering::Acquire) + PLAYER_SLOT)?.checked_add(BODY_AT)?);
    let stand = base.filter(|_| settings().vr_play.arms_calm).zip(body());
    state(|s| {
        s.shoulders = stand.and_then(|(base, body)| {
            let now = Instant::now();
            let dt = s.torso.1.replace(now).map_or(0.0, |at| now.duration_since(at).as_secs_f32());
            s.torso.0.step(seen.recentred.orientation, if dt < 0.2 { dt } else { 0.0 });
            let (axes, eye) = (camera_basis(&rows(&body))?, between(body[3], place));
            Some(s.torso.0.shoulders().map(|[right, ahead, up]| {
                into(&axes, std::array::from_fn(|i| eye[i] + base[0][i] * right + base[1][i] * ahead + base[2][i] * up))
            }))
        });
    });
}

/// `gun`: the right hand holds one, whose own barrel is put along the controller; an empty hand has upstream's turn.
fn hands_at(base: &Basis, place: [f32; 4], seen: &head::Sample, gun: bool) -> Option<Hands> {
    let player = pointer(BASE.load(Ordering::Acquire) + PLAYER_SLOT)?;
    let instance = pointer(player + INSTANCE_AT)?;
    let body = matrix(player + BODY_AT)?;
    let s = settings();
    let fit = Fit::new(s.world_scale, s.height_m);
    let eye = fit.into_title(seen.recentred.position);
    let mut hands = input::hands_at(seen);
    // The title holds guns in its right hand, whichever hand of the wearer's that is: a left-handed one's gun is in the
    // left controller, held by the title's right arm.
    if s.vr_play.left_handed {
        hands.swap(input::LEFT, input::RIGHT);
    }
    // The very hand the title was made to aim, or the gun would point beside its rounds and tremble.
    if gun {
        hands[input::RIGHT] = vixr_play::gun().or(hands[input::RIGHT].map(vixr_play::fitted));
    }
    let targets = [input::LEFT, input::RIGHT].map(|side| {
        let hand = hands[side]?;
        let real: [f32; 3] = std::array::from_fn(|i| hand.grip.position[i] - seen.recentred.position[i]);
        if !grip_offset_valid(real) {
            return None;
        }
        let at = fit.into_title(hand.grip.position);
        // The way the shots go, not the way the handle leans.
        let q = quat_mul(&hand.aim.orientation, &wrist_tilt(s.vr_play.aim_pitch_deg, side == input::RIGHT && !gun));
        let grip = GripPose {
            offset: vixr_core::comfort::body::reach(std::array::from_fn(|i| at[i] - eye[i]), s.reach),
            forward: quat_rotate_vec(&q, &[0.0, 0.0, -1.0]),
            up: quat_rotate_vec(&q, &[0.0, 1.0, 0.0]),
        };
        grip_target(base, &rows(&body), between(body[3], place), [0.0; 3], &grip)
    });
    Some(Hands { when: Instant::now(), player, instance, body, targets, support: None, from: (*base, place, seen.recentred.position) })
}

/// How far the bone of the grip is from the wrist, and the left hand's share on the gun, for the log.
static GRIPPED: Mutex<[f32; 2]> = Mutex::new([0.0; 2]);

fn gripped(palm: &arm_rig::Joint, support: f32) {
    *GRIPPED.lock().unwrap_or_else(|e| e.into_inner()) = [palm.from_origin(), support];
}

fn report(led: bool, targets: Option<[Option<WristTarget>; 2]>) {
    static SINCE: Mutex<Option<Instant>> = Mutex::new(None);
    let mut since = SINCE.lock().unwrap_or_else(|e| e.into_inner());
    if since.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(1) {
        return;
    }
    *since = Some(Instant::now());
    drop(since);
    let count = |n: &AtomicU32| n.swap(0, Ordering::Relaxed);
    let wrists = targets.map(|t| t.map(|t| t.map(|t| t.wrist)));
    tracing::info!(led, ?wrists, palettes = count(&PALETTES), bones = count(&BONES), busy = count(&BUSY), overtaken = count(&OVERTAKEN), finger = ?state(|s| s.off.1),
        under_cm = ?state(|s| s.under).map(|v| v * 100.0),
        behind_ms_m_deg = ?std::mem::take(&mut *BEHIND.lock().unwrap_or_else(|e| e.into_inner())),
        sleeves = ?state(|s| s.sleeves.each_ref().map(Sleeve::known)),
        short_cm = ?state(|s| std::mem::take(&mut s.short_cm)),
        kept = ?state(|s| s.gun().map(|gun| gun.kept())),
        palm_m_support = ?std::mem::take(&mut *GRIPPED.lock().unwrap_or_else(|e| e.into_inner())),
        held_moved = count(&HELD_MOVED), held_left = count(&HELD_LEFT), "vr.arms: per second");
}

/// Puts the title's bones back when the routine they were moved for has returned.
struct Moved {
    /// Where, what was there, and what is there of ours.
    before: Vec<(usize, Vec<Bone>, Vec<Bone>)>,
    _alone: MutexGuard<'static, ()>,
}

impl Drop for Moved {
    fn drop(&mut self) {
        for (at, bones, ours) in &self.before {
            // What the title wrote meanwhile is newer than what was there: only what is still ours goes back.
            let still = floats::<12>(*at, ours.len()).is_some_and(|now| now.as_flattened().iter().zip(ours.as_flattened()).all(|(a, b)| a.to_bits() == b.to_bits()));
            if still {
                write(*at, bones);
            } else {
                OVERTAKEN.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn write(at: usize, bones: &[Bone]) -> bool {
    let raw: Vec<u8> = bones.as_flattened().iter().flat_map(|v| v.to_le_bytes()).collect();
    title_read::write(at, &raw)
}

/// Whether the palette at `out` from `skeleton` is the player's, and whether it is the main picture's.
fn players(skeleton: usize, out: usize, hands: &Hands, s: &State) -> Option<bool> {
    if out.checked_sub(hands.instance).is_some_and(|at| MAIN_PALETTES.contains(&at)) {
        return Some(true);
    }
    let data = pointer(skeleton + 0x18)?;
    if skeleton == s.skeleton {
        return (s.data == data).then_some(false);
    }
    // Another model of the player's: by the actor's own matrix, never by a definition other people share.
    let own = pointer(skeleton + 8)? == hands.player + BODY_AT;
    (own && (s.data == 0 || s.data == data)).then_some(s.data == 0)
}

/// Moves the arms in `skeleton` for the palette about to be built at `out`, when it is the player's.
fn move_arms(skeleton: usize, out: usize) -> Option<Moved> {
    let instance = INSTANCE.load(Ordering::Acquire);
    if instance == 0 || skeleton < 0x1_0000 {
        return None;
    }
    let (hands, main) = state(|s| {
        let hands = s.hands.filter(|h| h.instance == instance && h.when.elapsed() < LIVE)?;
        players(skeleton, out, &hands, s).map(|main| (hands, main))
    })?;
    if pointer(BASE.load(Ordering::Acquire) + PLAYER_SLOT)? != hands.player || pointer(hands.player + INSTANCE_AT)? != instance {
        return None;
    }
    let buffer = pointer(skeleton)?;
    let data = pointer(skeleton + 0x18)?;
    let (bones, model) = (number(skeleton + 0x1D0)? as usize, number(skeleton + 0x1D8)? as usize);
    if !(32..4096).contains(&bones) || !(bones..4096).contains(&model) || !buffer.is_multiple_of(4) {
        return None;
    }
    let Ok(alone) = MOVING[(buffer >> 6) % MOVING.len()].try_lock() else {
        BUSY.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let first = buffer + 0x30 + model * 48;
    let parents = shorts(pointer(data + 0x40)?, bones)?;
    let as_given = floats::<12>(first, model)?;
    let goes = state(|s| s.under);
    let under = into(&camera_basis(&rows(&hands.body))?, goes);
    let mut poses = as_given.clone();
    for bone in poses.iter_mut() {
        for (at, by) in bone[4..7].iter_mut().zip(under) {
            *at += by;
        }
    }
    let map = shorts(first + model * 48, bones)?;
    let changes = state(|s| {
        let known = s.found.as_ref().is_some_and(|f| {
            f.data == data && f.parents == parents && f.rig.as_ref().err().is_none_or(|at| at.elapsed() < Duration::from_secs(1))
        });
        if !known {
            let rig = arm_rig::discover(&parents, &as_given, &map);
            tracing::info!(bones, model, joints = ?rig.as_ref().map(|r| r.each_ref().map(|arm| arm.joints)), "vr.arms: the player's arms");
            (s.worn, s.sleeves) = Default::default();
            if let Some(rig) = &rig {
                let beside = arm_rig::beside_the_upper_arms(rig, &parents, &poses, &map);
                tracing::info!(?beside, "vr.arms: bones by the upper arms that are none of them");
            }
            let fingers = rig.as_ref().and_then(|rig| Fingers::find(&parents, &as_given, &map, rig[input::RIGHT].joints[2]));
            tracing::info!(index = ?fingers.as_ref().map(Fingers::index), "vr.arms: the trigger finger");
            s.found = Some(Found { data, parents: parents.clone(), rig: rig.ok_or_else(Instant::now), fingers });
        }
        let targets = s.on_the_gun(&hands, &poses, &map).unwrap_or(hands.targets);
        let rig = s.found.as_ref()?.rig.as_ref().ok()?;
        let mut wrists = [None, None];
        if skeleton == s.skeleton {
            // Until the plan holds: without one the body is drawn where the title has it.
            s.drawn_under = [0.0; 3];
        }
        let calm = s.shoulders.map(|shoulders| Calm { shoulders, votes: &mut s.worn, sleeves: &mut s.sleeves });
        let mut changes = arm_rig::plan_with(rig, &parents, &poses, &map, targets, &mut wrists, calm)?;
        let short = |side: usize| wrists[side].as_ref().zip(targets[side].as_ref()).map_or(0.0, |(wrist, goal)| wrist.short_of(goal) * 100.0);
        s.short_cm = std::array::from_fn(|side| s.short_cm[side].max(short(side)));
        if let Some(fingers) = s.found.as_ref().and_then(|f| f.fingers.as_ref()).filter(|_| targets[input::RIGHT].is_some() && s.gun().is_some()) {
            let (on, pull) = vixr_play::trigger_finger();
            if s.off.2 != Some(hands.when) {
                let dt = s.off.2.replace(hands.when).map_or(0.0, |at| hands.when.duration_since(at).as_secs_f32().min(0.1));
                s.off.1 = s.off.0.step(on, dt);
            }
            let kind = s.holds[input::RIGHT].bound.iter().find(|b| b.seen.elapsed() < HELD_LIVE).map(|b| (b.key.2, b.key.3));
            let aims = vixr_play::stands_aiming();
            if s.aiming.is_none_or(|(was, _)| was != aims) || kind != s.shaped {
                (s.aiming, s.shaped) = (Some((aims, Instant::now())), kind);
            }
            let off = s.off.1;
            if let Some(kind) = kind {
                let n = s.shapes.iter().position(|(of, _)| *of == kind).unwrap_or_else(|| {
                    s.shapes.truncate(15);
                    s.shapes.insert(0, (kind, Shapes::default()));
                    0
                });
                let shapes = &mut s.shapes[n].1;
                if main && !crate::vr_shots::fired_lately() {
                    let since = s.aiming.map_or(0.0, |(_, at)| at.elapsed().as_secs_f32());
                    let known = shapes.both().is_some();
                    shapes.learn(aims, since, || fingers.shape(&as_given, &map));
                    if !known && shapes.both().is_some() {
                        tracing::info!(?kind, "vr.arms: the title's hand on a gun is known, aiming and carrying");
                    }
                }
                if let Some((on, away)) = shapes.both() {
                    fingers.take(&mut changes, &map, on, away, off);
                }
            }
            fingers.pose(&mut changes, &map, off, pull);
        }
        if main {
            sized(rig, &poses, &map);
            (s.skeleton, s.data) = (skeleton, data);
        }
        if skeleton == s.skeleton {
            s.drawn_under = goes;
            s.wrists = wrists.map(|w| w.map(|wrist| Posed { wrist, when: hands.when }));
        }
        Some(changes)
    })?;
    let mut moved = Moved { before: Vec::with_capacity(changes.len()), _alone: alone };
    if under == [0.0; 3] {
        for (i, bone) in &changes {
            let at = first + i * 48;
            if !write(at, &[*bone]) {
                return None;
            }
            moved.before.push((at, vec![as_given[*i]], vec![*bone]));
        }
    } else {
        for (i, bone) in &changes {
            poses[*i] = *bone;
        }
        // All of the body goes with it, in one piece.
        if !write(first, &poses) {
            write(first, &as_given);
            return None;
        }
        moved.before.push((first, as_given, poses));
    }
    PALETTES.fetch_add(1, Ordering::Relaxed);
    if main && let Some(body) = matrix(hands.player + BODY_AT) {
        let went = between(hands.body[3], body[3]);
        let turned = dot3(&rows(&hands.body)[1], &rows(&body)[1]).clamp(-1.0, 1.0).acos().to_degrees();
        let now = [hands.when.elapsed().as_secs_f32() * 1000.0, dot3(&went, &went).sqrt(), turned];
        let mut most = BEHIND.lock().unwrap_or_else(|e| e.into_inner());
        *most = std::array::from_fn(|i| most[i].max(now[i]));
    }
    BONES.store(changes.len() as u32, Ordering::Relaxed);
    Some(moved)
}

/// From the wrist to the grip in the palm, ahead (as `arm_rig` has it) and down (by eye), metres: a kicked gun turns there.
const PALM: [f32; 2] = [0.07, 0.02];

/// The gun with its last round's kick: back along the barrel and up about the palm. The hand keeps still under it, as in
/// Half-Life: Alyx, whose numbers it goes by, and the aim is not touched.
fn kicked(gun: Held, aim: &WristTarget) -> Held {
    let [back_m, up_deg] = crate::vr_shots::kick();
    if back_m == 0.0 && up_deg == 0.0 {
        return gun;
    }
    let (sin, cos) = (up_deg.to_radians() * 0.5).sin_cos();
    // A wrist's +x is along the barrel, +y up and +z to the right.
    let right = quat_rotate_vec(&aim.rotation, &[0.0, 0.0, 1.0]);
    let up = [right[0] * sin, right[1] * sin, right[2] * sin, cos];
    let ahead = quat_rotate_vec(&aim.rotation, &[1.0, 0.0, 0.0]);
    let above = quat_rotate_vec(&aim.rotation, &[0.0, 1.0, 0.0]);
    let palm: [f32; 3] = std::array::from_fn(|i| aim.wrist[i] + ahead[i] * PALM[0] - above[i] * PALM[1]);
    let from: [f32; 3] = std::array::from_fn(|i| gun.at[i] - palm[i]);
    let turned = quat_rotate_vec(&up, &from);
    Held { axes: gun.axes.map(|axis| quat_rotate_vec(&up, &axis)), at: std::array::from_fn(|i| palm[i] + turned[i] - ahead[i] * back_m) }
}

/// Where a thing attached to the player's moved hand is drawn, for the matrix the title gave it.
fn held(entity: usize, given: &Matrix, record_of: impl Fn(u32) -> usize) -> Option<Matrix> {
    let instance = INSTANCE.load(Ordering::Acquire);
    if instance == 0 || entity < 0x1_0000 {
        return None;
    }
    let hands = state(|s| s.hands).filter(|h| h.instance == instance && h.when.elapsed() < HELD_LIVE)?;
    // The body as it is now, as bvrmods/larp-vr (GPL-3.0) carries what is held: the title also places held things after
    // the body's next step and before the next camera, and by the camera's body they would trail a step (5 cm walking)
    // behind the hand, which is drawn with the body it has then.
    let body = matrix(hands.player + BODY_AT)?;
    let reach = between(body[3], given[3]);
    if !(dot3(&reach, &reach) < 9.0) {
        return None;
    }
    let owner = number(hands.player + HANDLE_AT)?;
    let handle = number(entity + HANDLE_AT)?;
    let record = Some(record_of(handle)).filter(|&r| r >= 0x1_0000)?;
    let parent = number(record + 0xA0)?;
    let pair = number(record + 0x148)?;
    let (bone, own) = (pair as i16, (pair >> 16) as i16);
    let key = (parent, handle, bone, own);
    let bone = usize::try_from(bone).ok()?;
    let axes = camera_basis(&rows(&body))?;
    // Where the animated hand of the moved body has it; what hangs on the rest of the body goes with that.
    let under = into(&axes, state(|s| s.drawn_under));
    let at = into(&axes, reach);
    let as_given = Held { axes: rows(given).map(|v| into(&axes, v)), at: std::array::from_fn(|i| at[i] + under[i]) };
    // The title's own function: not under our lock.
    let through = || {
        let link = record_of(parent);
        link >= 0x1_0000 && link != record && number(link + 0xA0) == Some(owner)
    };
    let ours = owner != u32::MAX && (parent == owner || (parent != u32::MAX && parent != handle && through()));
    let placed = state(|s| {
        let (side, posed) = s.wrists.iter().enumerate().find_map(|(side, posed)| {
            let posed = posed.as_ref()?;
            let live = posed.when.elapsed() < HELD_LIVE && hands.targets[side].is_some();
            (live && posed.wrist.carries(bone)).then_some((side, posed))
        })?;
        let hold = &mut s.holds[side];
        hold.bound.retain(|b| b.seen.elapsed() < BOUND);
        let known = hold.bound.iter().position(|b| b.key == key);
        if !ours && known.is_none() {
            // The first-person arms can have a handle of their own: near the animated wrist in three poses is held.
            // What hangs on the hand by its own origin (`own` < 0: the phone, a magazine) counts too.
            // A thing hung on by a grip of its own can be long: a bolt-action rifle's origin is 0.33 to 0.44 m from the wrist.
            let near = if own >= 0 { 0.6 } else { 0.18 };
            if parent == u32::MAX || parent == handle || !(posed.wrist.from_animation(as_given.at) < near) {
                return None;
            }
            hold.candidates.retain(|(_, at, _)| at.elapsed() < Duration::from_millis(400));
            let seen = match hold.candidates.iter_mut().find(|(k, ..)| *k == key) {
                Some((_, at, n)) => {
                    if posed.when > std::mem::replace(at, posed.when) {
                        *n = n.saturating_add(1);
                    }
                    *n
                }
                None => {
                    hold.candidates.push((key, posed.when, 1));
                    1
                }
            };
            if seen < 3 {
                return None;
            }
        }
        if own < 0 {
            return posed.wrist.moved(&as_given).map(|moved| (moved, None));
        }
        let kind = (key.2, key.3);
        let mut slot = match known {
            Some(i) => Some(hold.bound[i].binding),
            None => hold.grips.iter().find(|(k, _)| *k == kind).map(|(_, grip)| *grip).or_else(|| crate::vr_grips::known(side, kind)),
        };
        let learn = known.is_none_or(|i| hold.bound[i].learnt != posed.when).then(|| vixr_play::stands_aiming() && !crate::vr_shots::fired_lately());
        let placed = Binding::place(&mut slot, &posed.wrist, bone, &as_given, learn)?;
        let now = Bound { key, seen: Instant::now(), learnt: posed.when, binding: slot? };
        if let Some(row) = now.binding.hold() {
            crate::vr_grips::keep(side, kind, row);
        }
        if now.binding.kept().1 {
            match hold.grips.iter_mut().find(|(k, _)| *k == kind) {
                Some((_, grip)) => *grip = now.binding,
                None => hold.grips.push((kind, now.binding)),
            }
        }
        if let Some(i) = known {
            hold.bound[i] = now;
        } else {
            // The hand is turned for the newest; a gun put away keeps its place for when it is drawn again.
            hold.bound.insert(0, now);
            hold.bound.truncate(8);
            tracing::info!(side, bone, own, things = hold.bound.len(), direct = parent == owner, ours, "vr.arms: a held thing goes with the hand");
        }
        Some(if side == input::RIGHT { (kicked(placed, hands.targets[side].as_ref()?), Some(placed)) } else { (placed, None) })
    });
    let placed = placed.or_else(|| (ours && under != [0.0; 3]).then_some((as_given, None)));
    let Some((placed, still)) = placed else {
        HELD_LEFT.fetch_add(1, Ordering::Relaxed);
        state(|s| {
            let near = s.wrists.each_ref().map(|w| w.as_ref().map_or(9.0, |w| w.wrist.from_animation(as_given.at)));
            let key = (handle, key.2, own);
            if near.iter().any(|&m| m < 0.45) && s.left.len() < 24 && !s.left.contains(&key) {
                s.left.push(key);
                let carried = s.wrists.each_ref().map(|w| w.as_ref().is_some_and(|w| w.wrist.carries(bone)));
                tracing::info!(bone, own, ?near, ?carried, ours, direct = parent == owner, "vr.arms: a thing near a hand is left where it was");
            }
        });
        return None;
    };
    HELD_MOVED.fetch_add(1, Ordering::Relaxed);
    let world = |placed: Held| {
        let mut to = *given;
        for (row, axis) in to.iter_mut().zip(placed.axes) {
            row[..3].copy_from_slice(&out_of(&axes, axis));
        }
        let by = out_of(&axes, std::array::from_fn(|i| placed.at[i] - at[i]));
        for (at, by) in to[3].iter_mut().zip(by) {
            *at += by;
        }
        to
    };
    if let Some(still) = still {
        let gun = world(still);
        state(|s| {
            s.drawn.retain(|(thing, .., at)| *thing != entity && at.elapsed() < HELD_LIVE);
            s.drawn.push((entity, key, gun, Instant::now()));
        });
        if entity == state(|s| s.gun_drawn().map_or(0, |(thing, ..)| *thing)) {
            bore(&hands, &gun);
        }
    }
    Some(world(placed))
}

/// Who is near and fights the player, from the head, as [`bore`] tells the muzzle.
fn people(hands: &Hands) -> Vec<vixr_core::motion::aim_help::Target> {
    let (base, place, _) = &hands.from;
    let (there, age) = pengvin_runtime::vr_people::seen();
    let eye = between([0.0; 4], *place);
    let target = |p: &pengvin_runtime::vr_people::Person| {
        let off: [f32; 3] = std::array::from_fn(|i| p.at[i] + p.goes[i] * age - eye[i]);
        let [right, ahead, up] = [0, 1, 2].map(|i| dot3(&base[i], &off));
        vixr_core::motion::aim_help::Target { id: p.id, at: [right, up, -ahead] }
    };
    there.iter().map(target).collect()
}

/// Tells who shows the mark which line the drawn barrel has, from the head, in the room's axes.
fn bore(hands: &Hands, gun: &Matrix) {
    let (base, place, head) = &hands.from;
    let room = |v: [f32; 3]| {
        let [right, ahead, up] = [0, 1, 2].map(|i| dot3(&base[i], &v));
        [right, up, -ahead]
    };
    let muzzle = crate::vr_shots::muzzle();
    let off = between(*place, gun[3]);
    let from = std::array::from_fn(|i| off[i] + (0..3).map(|k| gun[k][i] * muzzle[k]).sum::<f32>());
    vixr_play::bore(*head, room(from), room(xyz(gun[0])), room(xyz(gun[2])));
}

/// The matrix the gun `thing` is drawn with in the right hand, before its kick, and whether it is that very thing: a
/// weapon can be drawn as more than one.
pub fn drawn_gun(thing: usize) -> Option<(Matrix, bool)> {
    state(|s| {
        let live = |at: &Instant| at.elapsed() < Duration::from_millis(150);
        let itself = s.drawn.iter().find(|(is, .., at)| *is == thing && live(at)).map(|(_, _, m, _)| (*m, true));
        itself.or_else(|| s.gun_drawn().filter(|(.., at)| live(at)).map(|(_, _, m, _)| (*m, false)))
    })
}

type Build = unsafe extern "win64" fn(usize, usize, u32, usize, u16, u8, u8) -> usize;
type BuildAlt = unsafe extern "win64" fn(usize, usize, usize, u32, u8) -> usize;
type HeldMatrix = unsafe extern "win64" fn(usize, *mut Matrix, u8) -> u8;
type RecordOf = unsafe extern "win64" fn(u32) -> usize;

unsafe extern "win64" fn build(skeleton: usize, out: usize, flags: u32, remap: usize, count: u16, a: u8, b: u8) -> usize {
    let _moved = move_arms(skeleton, out);
    // SAFETY: set by the detour before the hook can be reached; the title's arguments, passed on.
    unsafe {
        let original: Build = std::mem::transmute(BUILD.load(Ordering::Acquire));
        let made = original(skeleton, out, flags, remap, count, a, b);
        note_palette(_moved.is_some(), out, made);
        made
    }
}

/// The player's palette and what holds it, for the census of what each draw is given (`dev.draw_probe`, `views`).
fn note_palette(players: bool, out: usize, made: usize) {
    if !players {
        return;
    }
    use pengvin_gpu::d3d12x::view_census::reference;
    reference("body", || bytes::<64>(pointer(BASE.load(Ordering::Acquire) + PLAYER_SLOT)? + BODY_AT).map(|b| b.to_vec()));
    reference("palette-holder", || bytes::<256>(out).map(|b| b.to_vec()));
    reference("palette-made", || bytes::<256>(made).map(|b| b.to_vec()));
    for at in [0, 8, 16, 24] {
        reference("palette", || bytes::<4800>(pointer(out + at)?).map(|b| b.to_vec()));
    }
}

unsafe extern "win64" fn build_alt(out: usize, skeleton: usize, remap: usize, count: u32, flag: u8) -> usize {
    let _moved = move_arms(skeleton, out);
    // SAFETY: as in `build`.
    unsafe {
        let original: BuildAlt = std::mem::transmute(BUILD_ALT.load(Ordering::Acquire));
        let made = original(out, skeleton, remap, count, flag);
        note_palette(_moved.is_some(), out, made);
        made
    }
}

unsafe extern "win64" fn held_matrix(entity: usize, out: *mut Matrix, flag: u8) -> u8 {
    // SAFETY: as in `build`.
    let made = unsafe {
        let original: HeldMatrix = std::mem::transmute(HELD_MATRIX.load(Ordering::Acquire));
        original(entity, out, flag)
    };
    if made != 0 && !out.is_null() && INSTANCE.load(Ordering::Acquire) != 0 {
        let record_of = |handle| {
            // SAFETY: the title's own lookup, whose entry was checked, on the thread it calls it from.
            unsafe {
                let lookup: RecordOf = std::mem::transmute(BASE.load(Ordering::Acquire) + RECORD);
                lookup(handle)
            }
        };
        // SAFETY: the title's own matrix, which it has just filled.
        unsafe {
            if let Some(moved) = held(entity, &out.read_unaligned(), record_of) {
                out.write_unaligned(moved);
                pengvin_gpu::d3d12x::view_census::reference("gun", || bytes::<64>(out as usize).map(|b| b.to_vec()));
            }
        }
    }
    made
}

/// Puts the hooks in, when `[vr] arms` asks for them.
///
/// # Safety
/// `base` is the title's image, `size` bytes, mapped, and none of its code has run yet.
pub unsafe fn install(base: usize, size: usize) {
    if !asked() {
        return;
    }
    let hooks: [(usize, &[u8], usize, &AtomicUsize); 3] = [
        (PALETTE, &PALETTE_ENTRY, build as *const () as usize, &BUILD),
        (PALETTE_ALT, &PALETTE_ALT_ENTRY, build_alt as *const () as usize, &BUILD_ALT),
        (HELD, &HELD_ENTRY, held_matrix as *const () as usize, &HELD_MATRIX),
    ];
    // All or none: arms without their gun, or a gun without its arm, are worse than the animation.
    let known = PLAYER_SLOT + 8 <= size
        && hooks.iter().map(|h| (h.0, h.1)).chain([(RECORD, &RECORD_ENTRY[..])]).all(|(at, entry)| {
            // SAFETY: inside the mapped image, by contract.
            at + entry.len() <= size && unsafe { std::slice::from_raw_parts((base + at) as *const u8, entry.len()) } == entry
        });
    if !known {
        tracing::warn!(size, "vr.arms: another build's image; the arms stay the animation's");
        return;
    }
    for (at, entry, hook, original) in hooks {
        // SAFETY: by contract; whole instructions without relative operands, compared above and by the detour.
        if let Err(why) = unsafe { pengvin_loader::detour::detour(base + at, entry, &[], hook, original) } {
            tracing::warn!(%why, at = format_args!("title+{at:#x}"), "vr.arms: not hooked; the arms stay the animation's");
            return;
        }
    }
    BASE.store(base, Ordering::Release);
    tracing::info!("vr.arms: hooked");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_far_from_the_maps_origin_are_told_apart_to_the_millimetre() {
        let step = |x: i16, y: i16| f32::from_bits(u32::from(x as u16) | u32::from(y as u16) << 16);
        let body = [15.999, -3.0, 40.0, step(200, -150)];
        let gun = [-15.999, -2.75, 41.5, step(201, -150)];
        let by = between(body, gun);
        for (got, want) in by.iter().zip([0.002, 0.25, 1.5]) {
            assert!((got - want).abs() < 1e-4, "{by:?}");
        }
    }

    #[test]
    fn directions_go_into_the_players_axes_and_back() {
        let axes = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        assert_eq!(into(&axes, [1.0, 0.0, 0.0]), [0.0, 1.0, 0.0]);
        assert_eq!(out_of(&axes, into(&axes, [0.3, -0.4, 0.5])), [0.3, -0.4, 0.5]);
    }

    /// A player with a skeleton of `arm_rig`'s test shape in our own memory.
    #[test]
    fn the_arms_move_for_the_players_palette_only_and_go_back() {
        const N: usize = 61;
        let mut parents = vec![-1i16; N];
        let mut poses = vec![[0f32; 12]; N];
        poses.iter_mut().for_each(|b| b[3] = 1.0);
        for (s, sign) in [(1usize, -1.0f32), (31, 1.0)] {
            (parents[s], parents[s + 1], parents[s + 2]) = (0, s as i16, s as i16 + 1);
            poses[s][4..7].copy_from_slice(&[0.20 * sign, 0.0, 1.3]);
            poses[s + 1][4..7].copy_from_slice(&[0.30 * sign, 0.0, 1.0]);
            poses[s + 2][4..7].copy_from_slice(&[0.25 * sign, 0.3, 1.15]);
            for i in 0..15 {
                let bone = s + 3 + i;
                parents[bone] = if i % 3 == 0 { s as i16 + 2 } else { bone as i16 - 1 };
                poses[bone][4..7].copy_from_slice(&[0.25 * sign + 0.02 * (i % 3 + 1) as f32, 0.3, 1.15]);
            }
        }
        // Local poses, then model poses, then each bone's place among them.
        let mut buffer = vec![0f32; 12 + N * 12];
        buffer.extend(poses.as_flattened());
        buffer.extend((0..N as u32).step_by(2).map(|i| f32::from_bits(i | (i + 1) << 16)));
        let untouched: Vec<u32> = buffer.iter().map(|f| f.to_bits()).collect();
        let bits = |buffer: &[f32]| -> Vec<u32> { buffer.iter().map(|f| f.to_bits()).collect() };
        let mut data = [0usize; 16];
        data[8] = parents.as_ptr() as usize;
        let player = [0usize; 64];
        let player_at = player.as_ptr() as usize;
        let mut skeleton = [0usize; 64];
        skeleton[0] = buffer.as_ptr() as usize;
        skeleton[1] = player_at + BODY_AT;
        skeleton[3] = data.as_ptr() as usize;
        skeleton[0x1D0 / 8] = N;
        skeleton[0x1D8 / 8] = N;
        let at = skeleton.as_ptr() as usize;
        // The player's slot and instance.
        let slot = Box::new(player_at);
        let instance = 0x7654_3210usize;
        assert!(title_read::write(player_at + INSTANCE_AT, &instance.to_le_bytes()));
        BASE.store((&raw const *slot as usize).wrapping_sub(PLAYER_SLOT), Ordering::Release);
        let ahead = |x: f32| Some(WristTarget { wrist: [x, 0.37, 1.25], rotation: [0.5; 4] });
        let mut body = [[0f32; 4]; 4];
        (body[0][0], body[1][1], body[2][2]) = (1.0, 1.0, 1.0);
        let stand = |body: &Matrix| {
            let raw: Vec<u8> = body.as_flattened().iter().flat_map(|f| f.to_le_bytes()).collect();
            assert!(title_read::write(player_at + BODY_AT, &raw));
        };
        stand(&body);
        let hands = Hands { when: Instant::now(), player: player_at, instance, body, targets: [ahead(-0.1), ahead(0.1)], support: None,
            from: ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 4], [0.0; 3]) };
        state(|s| s.hands = Some(hands));
        assert!(move_arms(at, instance + 0x268).is_none(), "no hands are out yet");
        INSTANCE.store(instance, Ordering::Release);
        let moved = move_arms(at, instance + 0x268).expect("the player's arms");
        assert_eq!(moved.before.len(), 36);
        let wrist = 12 + N * 12 + 33 * 12 + 4;
        // SAFETY: our own buffer, just written through its address.
        let got: [f32; 3] = std::array::from_fn(|i| unsafe { buffer.as_ptr().add(wrist + i).read_volatile() });
        assert!(got.iter().zip([0.1, 0.37, 1.25]).all(|(a, b)| (a - b).abs() < 1e-3), "{got:?}");
        assert!(move_arms(at, instance + 0x268).is_none(), "one at a time");
        drop(moved);
        assert_eq!(bits(std::hint::black_box(&buffer)), untouched);
        // The whole body under the view, the hands still where they are asked for, and back.
        state(|s| {
            s.under = [0.0, -0.3, 0.0];
            // A loaded machine can have let them go stale since.
            s.hands = Some(Hands { when: Instant::now(), ..hands });
        });
        let moved = move_arms(at, instance + 0x268).expect("the player's body");
        // SAFETY: as above.
        let read = |bone: usize| -> [f32; 3] { std::array::from_fn(|i| unsafe { buffer.as_ptr().add(12 + N * 12 + bone * 12 + 4 + i).read_volatile() }) };
        assert_eq!(read(0), [0.0, -0.3, 0.0]);
        assert!(read(33).iter().zip([0.1, 0.37, 1.25]).all(|(a, b)| (a - b).abs() < 1e-3), "{:?}", read(33));
        drop(moved);
        assert_eq!(bits(std::hint::black_box(&buffer)), untouched);
        state(|s| s.under = [0.0; 3]);
        // Someone else's skeleton.
        let mut other = skeleton;
        other[1] = 0;
        assert!(move_arms(other.as_ptr() as usize, 0x11_1111).is_none());

        // The gun in the right hand: bone 40 of the player, at the animated wrist.
        let mut gun = [0usize; 32];
        gun[0x9C / 8] = 7 << 32;
        let mut record = [0usize; 64];
        record[0x148 / 8] = 40;
        assert!(title_read::write(player_at + HANDLE_AT, &5u32.to_le_bytes()));
        record[0xA0 / 8] = 5;
        let mut given = body;
        given[3] = [0.25, 0.35, 1.15, 0.0];
        let record_at = record.as_ptr() as usize;
        let to = held(gun.as_ptr() as usize, &given, |handle| if handle == 7 { record_at } else { 0 }).expect("held");
        for (got, want) in to[3].iter().zip([0.1, 0.37, 1.30]) {
            assert!((got - want).abs() < 2e-3, "{to:?}");
        }
        assert!((to[0][1] - 1.0).abs() < 1e-3, "the barrel is along the hand: {to:?}");
        assert!(drawn_gun(gun.as_ptr() as usize).is_some_and(|(m, itself)| itself && m == to) && drawn_gun(1).is_some_and(|(_, itself)| !itself));
        // The body has made its next step, and the gun with it, before there is a camera for it.
        let mut walked = body;
        walked[3][1] = 0.055;
        stand(&walked);
        given[3][1] += 0.055;
        for _ in 0..50 {
            let next = held(gun.as_ptr() as usize, &given, |handle| if handle == 7 { record_at } else { 0 }).expect("held");
            let by: [f32; 3] = std::array::from_fn(|i| next[3][i] - to[3][i]);
            assert!(by.iter().zip([0.0, 0.055, 0.0]).all(|(a, b)| (a - b).abs() < 1e-3), "in the hand still: {by:?}");
        }
        assert!(held(gun.as_ptr() as usize, &given, |_| 0).is_none());
        INSTANCE.store(0, Ordering::Release);
        assert!(held(gun.as_ptr() as usize, &given, |_| record_at).is_none());
        BASE.store(0, Ordering::Release);
        state(|s| *s = State::default());
    }
}
