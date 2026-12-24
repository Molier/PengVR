// The hooked routine, its address and prologue, and the camera frame's layout are from egaliTechnology/larp-vr,
// crates/larp-hle/src/vrcam.rs at 9ead949 (GPL-3.0). See THIRD-PARTY.md and docs-vixr/XR-CAMERA.md.
//! The headset on the title's camera: `[vr] camera_fov` and `head_pose`.
//!
//! Each frame the title copies its published camera frame to the stack and hands the copy to
//! `CViewportGame::PropagateFromCamFrame`, which makes the viewport the frame is drawn with. The hook changes that copy
//! first. The camera objects keep the title's values, so the next frame's camera does not see the head. The published frame
//! gets the head's place, for hair, and the title's own back in the next call, so nothing adds up from frame to frame. Every camera passes here, scripted shots too.
//!
//! | camera frame | what                                              |
//! |--------------|---------------------------------------------------|
//! | +0x00        | right, forward, up: unit f32x3, 16 bytes apart    |
//! | +0x30        | position, f32x3, world metres, Z up               |
//! | +0x3c        | two 16-bit steps of 32 m to add to x and y        |
//! | +0x50        | vertical field of view, degrees                   |
//! | +0x54        | near plane, metres                                |
//!
//! The gameplay cameras' field of view is also written where the pause menu's rows are
//! (`pengvin_menu::gameplay_fov`), so it holds without this hook.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, Once};
use std::time::Instant;

use pengvin_loader::settings::settings;
use pengvin_loader::stereo::{CameraBase, CameraFov, LateSplit, Pacing};
use pengvin_xr::head;
use vixr_core::comfort::recenter::quat_to_ypr;
use vixr_core::comfort::scale::{Fit, scale_ipd};
use vixr_core::comfort::scenecut::{SceneCutConfig, SceneCutDetector, SceneCutSample};
use vixr_core::stereo::camera::{self, Base, Basis, Cover};
use vixr_core::stereo::late_split::DEFAULT_IPD_MM;

const PROPAGATE: usize = 0x04A2_47E0;
/// `push r14; push rsi; push rdi; push rbx; sub rsp, 48h`.
const PROLOGUE: [u8; 9] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x48];
const POSITION_AT: usize = 0x30;
const STEPS_AT: usize = 0x3C;
const VFOV_AT: usize = 0x50;
const NEAR_AT: usize = 0x54;

/// The camera frame the title published last, the one the hook gets a copy of: hair and cloth are drawn from its place.
/// Address and use from egaliTechnology/larp-vr (GLOBAL_CAM_FRAME_RVA, vrcam.rs at 9ead949, GPL-3.0); vilaherba-design's
/// vivr and PengVIn's own `mods/villain-wear` (`section_cam.rs`) name the same one.
const PUBLISHED: usize = 0x0A02_CF40;

/// The player's actor (`vr_arms`): its matrix, whose second row is the way the body faces.
const PLAYER_SLOT: usize = 0x0AB5_6E38;
const FACES_AT: usize = 0x50;
const BODY_Z_AT: usize = 0x78;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);

/// Two numbers of the player's actor.
fn player(at: usize) -> Option<[f32; 2]> {
    let read = |at: usize| {
        let mut raw = [0; 8];
        (at >= 0x1_0000 && pengvin_loader::title_read::read(at as u64, &mut raw)).then_some(raw)
    };
    let base = BASE.load(Ordering::Acquire);
    let actor = usize::from_le_bytes(read(base.checked_add(PLAYER_SLOT).filter(|_| base != 0)?)?);
    let raw = read(actor.checked_add(at)?)?;
    Some([0, 4].map(|i| f32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]])))
}

/// The player's body: its matrix, as the arms are placed in.
fn body_matrix() -> Option<crate::vr_arms::Matrix> {
    let slot = BASE.load(Ordering::Acquire);
    let mut raw = [0; 8];
    let at = slot.checked_add(PLAYER_SLOT).filter(|_| slot != 0)?;
    pengvin_loader::title_read::read(at as u64, &mut raw).then_some(())?;
    crate::vr_arms::matrix(usize::from_le_bytes(raw).checked_add(FACES_AT - 0x10)?)
}

/// The heading (radians, left positive) the player's body faces, in a car the car's: aiming from one needs it.
fn faces() -> Option<f32> {
    let [x, y] = player(FACES_AT)?;
    (x.hypot(y) > 0.1).then(|| (-x).atan2(y))
}

/// A title's view narrower than this is through a scope or a lens: far zoom, no place to stand in. A guess between the
/// first-person view's 40 degrees and a rifle scope's few; what the title says is in `own_vfov_deg`.
const SCOPE_DEG: f32 = 20.0;

/// The view angle the title gave its play camera last, before ours went over it.
static OWN_VFOV: AtomicU32 = AtomicU32::new(0);

/// Whether a play camera of the title at `vfov` degrees is a scope's, which keeps its zoom.
pub fn scoped(vfov: f32) -> bool {
    OWN_VFOV.store(vfov.to_bits(), Ordering::Relaxed);
    vixr_play::drawn_angle(vfov);
    let s = settings();
    s.openxr && s.vr_play.sight && vfov > 0.0 && (vfov < SCOPE_DEG || SCOPE.load(Ordering::Relaxed))
}

/// Whether the title's last camera looked through a scope or binoculars.
static SCOPE: AtomicBool = AtomicBool::new(false);

/// Two numbers of a camera frame, which only a scope's or the binoculars' view has: from jokinclown1's gta6-vr-mod
/// src/vrprobe.c at 7f11c8d (`bino0`), whose frame is this one.
const LENS_AT: [usize; 2] = [0x60, 0x68];

fn through_a_scope(lens: [f32; 2]) -> bool {
    (lens[0] - 1.0).abs() < 0.01 && (lens[1] - 650.0).abs() < 1.0
}

/// The fields of a camera frame the headset changes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    rows: Basis,
    position: [f32; 3],
    steps: u32,
    vfov: f32,
    near: f32,
}

/// The distance between the eyes in the title's metres.
fn eyes_apart(s: &pengvin_loader::settings::Settings) -> f32 {
    // What the camera stands at in the reference mode is the wearer's own eye.
    let own = if s.reference { head::ipd_mm() } else { None }.unwrap_or(DEFAULT_IPD_MM);
    let ipd_mm = if s.late_split_ipd_mm > 0.0 { s.late_split_ipd_mm } else { own };
    scale_ipd(ipd_mm / 1000.0, s.world_scale)
}

/// The view the title's cameras get for the headset, no higher than `[vr] view_deg`; `None` leaves them the title's.
fn cover() -> Option<Cover> {
    let most = settings().view_deg;
    let limit = |vfov: f32| if (40.0..130.0).contains(&most) { vfov.min(most) } else { vfov };
    whole().map(|cover| Cover { vfov_deg: limit(cover.vfov_deg), ..cover })
}

fn whole() -> Option<Cover> {
    let s = settings();
    if !s.openxr || s.camera_fov == CameraFov::Title {
        return None;
    }
    let (eyes, aspect) = head::screen()?;
    // 0 is the headset's own, which the warp has; here it only widens the edges a little.
    // A camera beside the head is that much further from one of the eyes.
    let (ipd_m, margin) = (eyes_apart(s) + 2.0 * step_m(s), s.camera_margin_deg);
    // Only a frame with a head pose tells the warp which way it was drawn.
    if s.camera_fov == CameraFov::Lens
        && let Some(seen) = head::with_outlines(|outlines| camera::cover_seen(outlines, aspect, ipd_m, margin, head_on(s))).flatten()
    {
        return Some(seen);
    }
    if matches!(s.camera_fov, CameraFov::Whole | CameraFov::Lens) {
        return camera::cover_eyes(&eyes, aspect, ipd_m, margin, head_on(s));
    }
    camera::cover_width_vfov_deg(&eyes, aspect, ipd_m, margin).map(|vfov_deg| Cover { vfov_deg, pitch_deg: 0.0 })
}

/// How far to either side of the head the title's camera goes, the title's metres: only for a plate that remembers.
fn step_m(s: &pengvin_loader::settings::Settings) -> f32 {
    if head_on(s) && s.late_split_holes.remembers() { scaled_step(s.look_beside_mm, s.world_scale) } else { 0.0 }
}

fn scaled_step(mm: f32, world_scale: f32) -> f32 {
    // `scale_ipd` takes nothing for the usual eye distance.
    if mm > 0.0 { scale_ipd(mm.min(60.0) / 1000.0, world_scale) } else { 0.0 }
}

/// Moves the camera along its own right.
fn beside(frame: &mut Frame, aside_m: f32) {
    for (at, right) in frame.position.iter_mut().zip(frame.rows[0]) {
        *at += aside_m * right;
    }
}

/// The vertical field of view (degrees) of [`cover`].
pub fn vfov() -> Option<f32> {
    cover().map(|cover| cover.vfov_deg)
}

/// Whether the head goes on the camera. Only with the eyes that take it back out: else it would shake the window.
fn head_on(s: &pengvin_loader::settings::Settings) -> bool {
    s.openxr && s.late_split == LateSplit::Sbs && s.head_pose.any()
}

/// `frame` seen from the recentred `head`, whose place is the title's metres, and the body it is on when the title's
/// look is led by us; `None` when its rows are no camera.
fn turned(frame: &Frame, keep: Base, head: &head::Pose) -> Option<(Frame, Option<Basis>)> {
    let body = vixr_play::body(frame.rows[1], faces()).map(camera::level);
    let base = match body {
        // The title's look is led by a hand or the head: the picture is drawn from the body's heading.
        Some(body) => body,
        None => camera::base(&frame.rows, keep)?,
    };
    let (rows, by) = camera::compose(&base, head.orientation, head.position);
    Some((Frame { rows, position: std::array::from_fn(|i| frame.position[i] + by[i]), ..*frame }, body))
}

#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    frames: u32,
    posed: u32,
    no_head: u32,
    no_camera: u32,
}

static STATS: Mutex<Stats> = Mutex::new(Stats { since: None, frames: 0, posed: 0, no_head: 0, no_camera: 0 });

/// Black at once when the title cuts to another camera, and back over `[vr] fade_ms`: the eyes do not see the jump.
fn cut(title: &Frame) {
    if settings().fade_ms <= 0.0 {
        return;
    }
    // As soon as the camera jumps, and not again while a cut is still settling. The field of view is no sign of one:
    // aiming changes it too.
    const AT_ONCE: SceneCutConfig = SceneCutConfig {
        pos_jump_m: 3.0,
        angle_jump_deg: 35.0,
        large_angle_jump_deg: 70.0,
        fov_jump_deg: 8.0,
        stable_frames: 0,
        max_pending_s: 0.25,
        cooldown_s: 0.75,
        min_dt_s: 1e-4,
        max_dt_s: 0.5,
    };
    static CUTS: Mutex<Option<(SceneCutDetector, Instant)>> = Mutex::new(None);
    let mut cuts = CUTS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let (detector, before) = cuts.get_or_insert_with(|| (SceneCutDetector::new(AT_ONCE), now));
    let seen = SceneCutSample {
        pos: title.position,
        forward: title.rows[1],
        fov_deg: None,
        director_id: 0,
        in_vehicle: false,
        in_play: true,
        theatre: false,
        aiming: false,
        // Our own turns of the title's look are no cuts, however large a step.
        snapping: vixr_play::leads(),
        dt_s: now.duration_since(std::mem::replace(before, now)).as_secs_f32(),
    };
    if let Some(why) = detector.observe(true, seen) {
        tracing::info!(?why, at = ?title.position, "vr.camera: a cut, the view fades in");
        pengvin_xr::overlay::from_black(std::time::Duration::from_secs_f32(settings().fade_ms.min(2000.0) / 1000.0));
    }
}

// Director slots and comparison from Amusingdock25/larp-roomscale-vr,
// larp-hle/src/vehicle.rs (GPL-3.0). The first-person preference can stay
// set while a completely different director supplies the rendered view.
fn theatre() -> bool {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return false;
    }
    let director = |offset| crate::vr_arms::pointer(base + offset);
    matches!((director(0x099f_ece8), director(0x098c_14e8)), (Some(play), Some(now)) if play != now)
}

/// The steadying goes by real time, also while the title's clock is held for `[vr] reference`: the right eye's frames get
/// what the left eye's last one had, or the right eye stands higher or lower than the left.
fn steadied(right: bool, by: [f32; 3]) -> [f32; 3] {
    static LEFT: Mutex<[f32; 3]> = Mutex::new([0.0; 3]);
    let mut left = LEFT.lock().unwrap_or_else(|e| e.into_inner());
    if !right {
        *left = by;
    }
    *left
}

fn apply(frame: &mut Frame) {
    let s = settings();
    let title = *frame;
    let scripted = s.flat_quad && head_on(s) && theatre();
    static THEATRE: AtomicBool = AtomicBool::new(false);
    if THEATRE.swap(scripted, Ordering::Relaxed) != scripted {
        tracing::info!(scripted, title_vfov_deg = title.vfov, "vr.theatre: director changed");
    }
    let through = SCOPE.load(Ordering::Relaxed);
    let zoom = s.vr_play.sight && title.vfov > 0.0 && (title.vfov < SCOPE_DEG || through);
    if s.stereo3 && (scripted || zoom) {
        head::leave_turns();
    }
    if scripted {
        // Keep the original framing and position, including through the first frame of a cut.
        // Carry the decision with *this* depth copy, never the latest camera on another thread.
        pengvin_xr::overlay::no_aim();
        *SCOPED.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::vr_comfort::leave_play();
        if let Some(sample) = head::sample(false) {
            let [x, y, z] = title.position;
            let at = [x, y, z, f32::from_bits(title.steps)];
            crate::vr_arms::camera(None, at, &sample);
            crate::vr_arms::stand(None, at, at, &sample);
            crate::vr_arms::shoulders(None, at, &sample);
            if title.near.is_finite() && title.near > 0.0 {
                frame.near = head::stamp(title.near, head::Rendered { theatre: true, ..sample.rendered });
            }
        }
        return;
    }
    let wide = cover();
    if let Some(wide) = wide {
        frame.vfov = wide.vfov_deg;
    }
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    stats.frames += 1;
    let moves = s.head_pose == pengvin_loader::stereo::HeadPose::Full;
    let stands = body_matrix().filter(|_| head_on(s));
    crate::vr_place::body_moved(stands.as_ref());
    let sample = head_on(s).then(|| head::sample(moves)).flatten();
    if let Some(sample) = &sample {
        let keep = match s.camera_base {
            CameraBase::Level => Base::Level,
            CameraBase::Pitch => Base::Pitch,
            CameraBase::Full => Base::Full,
        };
        let pitch_deg = wide.map_or(0.0, |wide| wide.pitch_deg);
        let looks = |head| camera::pitched(head, pitch_deg);
        let fit = Fit::new(s.world_scale, s.height_m);
        let place = fit.into_title(if moves { sample.recentred.position } else { [0.0; 3] });
        let seen = head::Pose { orientation: looks(sample.recentred.orientation), position: place };
        cut(&title);
        if let Some((seen, body)) = turned(frame, keep, &seen) {
            *frame = seen;
            crate::vr_comfort::blink(title.position, title.steps, body.map_or(title.rows[1], |b| b[1]), title.rows[1]);
            let body = body.filter(|_| !vixr_play::in_vehicle());
            if body.is_some()
                && let (Some([z, _]), Some(feet)) = (player(BODY_Z_AT), crate::vr_arms::feet_below())
            {
                vixr_play::calibrate::character(Some(title.position[2] - z + feet), None);
            }
            let mut raised = 0.0;
            if body.is_some() && s.vr_play.kneel
                && let Some([z, _]) = player(BODY_Z_AT)
            {
                raised = vixr_play::crouched(title.position[2] - z);
                frame.position[2] += raised;
            }
            let [x, y, z] = title.position;
            let by = crate::vr_place::steady(stands.as_ref(), [x, y, z, f32::from_bits(frame.steps)], raised, body.as_ref(), place);
            let on_foot_fp = pengvin_game::first_person::shown() == Some(true)
                && !vixr_play::in_vehicle()
                && !vixr_play::in_menu();
            let step_z = crate::vr_comfort::step_smooth(stands.as_ref(), title.position[2], raised, on_foot_fp);
            let by = steadied(s.reference && s.reference_still && head::right_next(s.reference_hold), [by[0], by[1], by[2] + step_z]);
            frame.position = std::array::from_fn(|i| frame.position[i] + by[i]);
            let tag = frame.near.is_finite() && frame.near > 0.0;
            let held = if s.reference && tag && !(s.stereo3 && zoom) {
                head::in_turn(eyes_apart(s) * 0.5, s.reference_hold)
            } else { None };
            // Both the head and the controller targets belong to the pair. Keep the left's centre before adding
            // either eye offset. This also keeps stick rotation and the gun's live aim out of the half-pair.
            let paired = if s.stereo3 && s.reference_still {
                static CENTRE: Mutex<Option<(u32, Frame, head::Sample)>> = Mutex::new(None);
                let mut centre = CENTRE.lock().unwrap_or_else(|e| e.into_inner());
                match held {
                    Some((_, turn)) if !turn.right => {
                        *centre = Some((turn.ordinal, *frame, *sample));
                        None
                    }
                    Some((_, turn)) => centre.take().and_then(|(n, before, head)| {
                        let same = n.wrapping_add(1) == turn.ordinal && before.steps == frame.steps
                            && head.rendered.epoch == sample.rendered.epoch && head.rendered.sampled.elapsed().as_millis() < 90;
                        if same {
                            frame.rows = before.rows;
                            frame.position = before.position;
                            Some(head)
                        } else { None }
                    }),
                    None => { *centre = None; None }
                }
            } else { None };
            if paired.is_none() {
                let [x, y, z] = frame.position;
                crate::vr_arms::camera(body.as_ref(), [x, y, z, f32::from_bits(frame.steps)], sample);
                let [ex, ey, ez] = title.position;
                crate::vr_arms::stand(body.as_ref(), [ex, ey, ez, f32::from_bits(frame.steps)], [x, y, z, f32::from_bits(frame.steps)], sample);
                crate::vr_arms::shoulders(body.as_ref(), [x, y, z, f32::from_bits(frame.steps)], sample);
            }
            let sample = paired.as_ref().unwrap_or(sample);
            // After the arms, which hang on the head and not on the camera.
            let eye = if s.vr_play.sight { vixr_play::aiming_eye() } else { 0.0 };
            let aside_m = match tag {
                true if s.reference => held.map_or(0.0, |(aside, _)| aside),
                true if eye != 0.0 => head::aside(eye * eyes_apart(s)),
                true => head::beside(step_m(s)),
                false => 0.0,
            };
            beside(frame, aside_m);
            if frame.near.is_finite() && frame.near > 0.0 {
                let drawn = looks(sample.rendered.head.orientation);
                let camera = Some((frame.rows, frame.position));
                frame.near = head::stamp(frame.near, head::Rendered { drawn, camera, aside_m, turn: held.map(|(_, turn)| turn), ..sample.rendered });
            }
            stats.posed += 1;
        } else {
            stats.no_camera += 1;
        }
    } else if head_on(s) {
        stats.no_head += 1;
    }
    if zoom {
        // Its zoom is the title's own: without a head on the camera the picture goes on the flat panel or in the lens.
        // Around a lens the world goes on: now and then a frame stays the headset's.
        let around = s.vr_play.scope_lens && s.pacing == Pacing::Title && sample.as_ref().is_some_and(|sample| world_due(&sample.recentred, s.vr_play.scope_world_hz));
        let world = std::mem::replace(frame, title);
        let own = f32::from_bits(OWN_VFOV.load(Ordering::Relaxed));
        // Ours is the wider one; a lens the title gives no play camera leaves an old `own`.
        if through && (1.0..frame.vfov).contains(&own) {
            frame.vfov = own;
        }
        head::set_lens(frame.vfov);
        *SCOPED.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), frame.rows[1]));
        if around {
            *frame = world;
        }
    }
    let since = *stats.since.get_or_insert_with(Instant::now);
    if since.elapsed().as_secs_f64() < 1.0 {
        return;
    }
    let Stats { frames, posed, no_head, no_camera, .. } =
        std::mem::replace(&mut *stats, Stats { since: Some(Instant::now()), ..Stats::default() });
    drop(stats);
    let at = sample.map(|sample| sample.recentred);
    let [yaw, pitch, roll] = at.map_or([0.0; 3], |at| {
        let (yaw, pitch, roll) = quat_to_ypr(at.orientation);
        [yaw, pitch, roll].map(f32::to_degrees)
    });
    let held = wide.and_then(|w| Some(camera::held_height(&head::screen()?.0, w)));
    tracing::info!(frames, posed, no_head, no_camera, title_vfov_deg = title.vfov, own_vfov_deg = f32::from_bits(OWN_VFOV.load(Ordering::Relaxed)), vfov_deg = frame.vfov,
        camera_pitch_deg = wide.map_or(0.0, |wide| wide.pitch_deg),
        held_up_down = ?held, head_yaw = yaw, head_pitch = pitch, head_roll = roll,
        head_at = ?at.map(|at| at.position), title_forward = ?title.rows[1], forward = ?frame.rows[1],
        near = frame.near, body_deg = ?faces().map(f32::to_degrees), in_vehicle = vixr_play::in_vehicle(), "vr.camera: per second");
}

/// Whether the world around a scope's lens is to be drawn again: `hz` times a second, and sooner when the head has moved
/// from where it was drawn. Each time costs the title about 50 ms (a cut to another view and back), so not by turns.
fn world_due(head: &head::Pose, hz: f32) -> bool {
    static DRAWN: Mutex<Option<(Instant, head::Pose)>> = Mutex::new(None);
    let mut drawn = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
    let due = drawn.as_ref().is_none_or(|(at, was)| {
        let since = at.elapsed().as_secs_f32();
        let same: f32 = was.orientation.iter().zip(head.orientation).map(|(a, b)| a * b).sum();
        let went: f32 = was.position.iter().zip(head.position).map(|(a, b)| (a - b) * (a - b)).sum();
        // 6 degrees, 4 cm.
        let moved = same.abs() < 0.99863 || went > 0.0016;
        hz > 0.0 && since * hz >= 1.0 || moved && since > 0.12
    });
    if due {
        *drawn = Some((Instant::now(), *head));
    }
    due
}

/// Where a scope's picture looked last, and when.
static SCOPED: Mutex<Option<(Instant, [f32; 3])>> = Mutex::new(None);

/// The way through the scope the wearer looks through now.
pub fn scope() -> Option<[f32; 3]> {
    let seen = *SCOPED.lock().unwrap_or_else(|e| e.into_inner());
    seen.filter(|(at, _)| at.elapsed().as_millis() < 200).map(|(_, way)| way)
}

/// The place put into the published frame last, and the title's own that was there.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Shifted {
    ours: [f32; 3],
    titles: [f32; 3],
}

static SHIFTED: Mutex<Option<Shifted>> = Mutex::new(None);

impl Shifted {
    /// The title's own place, when it has not published since and handed ours back.
    fn undo(last: Option<Self>, place: [f32; 3]) -> [f32; 3] {
        last.filter(|last| last.ours == place).map_or(place, |last| last.titles)
    }
}

/// Puts the head's place into the published frame too, or hair stays where it was seen from without the head: beards float
/// off faces as soon as the wearer leans. `copied` is the place the title handed on, so the frame it came from holds it.
///
/// # Safety
/// `at` is the published frame's place, readable and writable.
unsafe fn publish(at: *mut [f32; 3], copied: [f32; 3], last: &mut Option<Shifted>, titles: [f32; 3], ours: [f32; 3]) -> bool {
    // SAFETY: by contract.
    unsafe {
        if at.read_unaligned() != copied || !ours.iter().all(|v| v.is_finite()) {
            *last = None;
            return false;
        }
        if ours != copied {
            at.write_unaligned(ours);
        }
    }
    *last = (ours != titles).then_some(Shifted { ours, titles });
    true
}

type Propagate = unsafe extern "win64" fn(*mut u8, usize, usize, usize) -> u64;

unsafe extern "win64" fn hook(frame: *mut u8, cam: usize, viewport: usize, d: usize) -> u64 {
    if frame as usize > 0x1_0000 {
        let row = |i: usize| frame.wrapping_add(16 * i).cast::<[f32; 3]>();
        let float = |at: usize| frame.wrapping_add(at).cast::<f32>();
        // SAFETY: the title's own camera frame on its stack, valid for the call, which reads all of these fields.
        unsafe {
            let mut last = SHIFTED.lock().unwrap_or_else(|e| e.into_inner());
            let copied = frame.add(POSITION_AT).cast::<[f32; 3]>().read_unaligned();
            let title = Frame {
                rows: [row(0).read_unaligned(), row(1).read_unaligned(), row(2).read_unaligned()],
                position: Shifted::undo(*last, copied),
                steps: frame.add(STEPS_AT).cast::<u32>().read_unaligned(),
                vfov: float(VFOV_AT).read_unaligned(),
                near: float(NEAR_AT).read_unaligned(),
            };
            let through = through_a_scope(LENS_AT.map(|at| float(at).read_unaligned()));
            if SCOPE.swap(through, Ordering::Relaxed) != through {
                tracing::info!(through, vfov_deg = title.vfov, own_vfov_deg = f32::from_bits(OWN_VFOV.load(Ordering::Relaxed)), "vr.camera: a scope's view");
            }
            let mut seen = title;
            apply(&mut seen);
            if seen != title || copied != title.position {
                for (i, r) in seen.rows.iter().enumerate() {
                    row(i).write_unaligned(*r);
                }
                frame.add(POSITION_AT).cast::<[f32; 3]>().write_unaligned(seen.position);
                float(VFOV_AT).write_unaligned(seen.vfov);
                float(NEAR_AT).write_unaligned(seen.near);
            }
            let published = BASE.load(Ordering::Acquire);
            if published != 0 {
                let at = (published + PUBLISHED + POSITION_AT) as *mut [f32; 3];
                static ONCE: Once = Once::new();
                if !publish(at, copied, &mut last, title.position, seen.position) {
                    ONCE.call_once(|| tracing::warn!(?copied, "vr.camera: the published frame is not the one handed on; hair may sit off heads"));
                }
            }
        }
        static FIRST: Once = Once::new();
        FIRST.call_once(|| tracing::info!("vr.camera: the title's first camera frame passed the hook"));
    }
    // SAFETY: set by the detour before the hook can be reached; the title's arguments, passed on.
    unsafe {
        let original: Propagate = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
        original(frame, cam, viewport, d)
    }
}

/// Puts the headset's hooks in, when `[vr]` asks for any.
///
/// # Safety
/// `base` is the title's image, `size` bytes, mapped, and none of its code has run yet.
pub unsafe fn install(base: usize, size: usize) {
    let s = settings();
    if !s.openxr {
        return;
    }
    if s.late_split == LateSplit::Sbs {
        // Before the title's first upscaling, for the menus ahead of it.
        pengvin_gpu::external::late_split::install_headset();
    } else if s.head_pose.any() || s.flat_quad {
        tracing::warn!("vr.camera: head_pose and flat_quad need vr.late_split=sbs; nothing is shown in the headset");
    }
    if s.camera_fov == CameraFov::Title && !head_on(s) {
        return;
    }
    if PROPAGATE + PROLOGUE.len() > size {
        tracing::warn!(size, "vr.camera: another build's image; the title's camera is left alone");
        return;
    }
    if PLAYER_SLOT + 8 <= size && PUBLISHED + NEAR_AT + 4 <= size {
        BASE.store(base, Ordering::Release);
    }
    // SAFETY: by contract; the detour compares the prologue, which is whole instructions without relative operands.
    match unsafe { pengvin_loader::detour::detour(base + PROPAGATE, &PROLOGUE, &[], hook as *const () as usize, &ORIGINAL) } {
        Ok(()) => tracing::info!(at = format_args!("title+{PROPAGATE:#x}"), fov = ?s.camera_fov, head = ?s.head_pose,
            base = ?s.camera_base, margin_deg = s.camera_margin_deg, "vr.camera: hooked"),
        Err(why) => tracing::warn!(%why, "vr.camera: not hooked; no head pose, and field of view on gameplay cameras only"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_scopes_camera_is_one() {
        assert!(through_a_scope([1.0, 650.0]));
        assert!(!through_a_scope([0.9, 650.0]) && !through_a_scope([1.0, 40.0]) && !through_a_scope([f32::NAN; 2]));
    }

    #[test]
    fn hair_is_drawn_from_where_the_head_is_and_no_shift_adds_up() {
        let mut there = [1.0, 2.0, 3.0];
        let at = &raw mut there;
        let mut last = None;
        // SAFETY: a local.
        let mut frame = |copied: [f32; 3], lean: f32| unsafe {
            let titles = Shifted::undo(last, copied);
            let ours = [titles[0] + lean, titles[1], titles[2]];
            let ok = publish(at, copied, &mut last, titles, ours);
            (titles, ok, at.read())
        };
        assert_eq!(frame([1.0, 2.0, 3.0], 0.25), ([1.0, 2.0, 3.0], true, [1.25, 2.0, 3.0]));
        // The title did not publish: its place comes back out of ours.
        assert_eq!(frame([1.25, 2.0, 3.0], 0.5), ([1.0, 2.0, 3.0], true, [1.5, 2.0, 3.0]));
        assert_eq!(frame([1.5, 2.0, 3.0], 0.0), ([1.0, 2.0, 3.0], true, [1.0, 2.0, 3.0]));
        // Another camera's frame is not touched.
        assert_eq!(frame([9.0, 9.0, 9.0], 0.5), ([9.0, 9.0, 9.0], false, [1.0, 2.0, 3.0]));
    }

    const TITLE: Frame = Frame {
        rows: [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        position: [100.0, -200.0, 30.0],
        steps: 0,
        vfov: 49.55,
        near: 0.15,
    };

    #[test]
    fn the_right_eye_stands_as_steadied_as_the_left() {
        assert_eq!(steadied(false, [0.1, 0.2, 0.3]), [0.1, 0.2, 0.3]);
        assert_eq!(steadied(true, [0.4, 0.5, 0.6]), [0.1, 0.2, 0.3]);
        assert_eq!(steadied(false, [0.7, 0.8, 0.9]), [0.7, 0.8, 0.9]);
    }

    #[test]
    fn a_head_turned_left_and_leaning_ahead_does_so_on_the_titles_camera() {
        let (s, c) = 45f32.to_radians().sin_cos();
        let head = head::Pose { orientation: [0.0, s, 0.0, c], position: [0.0, 0.0, -0.2] };
        let (seen, led) = turned(&TITLE, Base::Level, &head).unwrap();
        assert_eq!(led, None);
        // Facing east, a quarter turn left is north; ahead stays east.
        for (got, want) in [(seen.rows[1], [0.0, 1.0, 0.0]), (seen.position, [100.2, -200.0, 30.0])] {
            assert!(got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-3), "{got:?}");
        }
        assert_eq!((seen.vfov, seen.near), (TITLE.vfov, TITLE.near));
        let still = head::Pose { position: Fit::new(1.0, 0.1).into_title([0.0; 3]), ..head };
        assert_eq!(turned(&TITLE, Base::Level, &still).unwrap().0.position, [100.0, -200.0, 30.1]);
        assert_eq!(turned(&Frame { rows: [[0.0; 3]; 3], ..TITLE }, Base::Level, &head), None);
    }

    #[test]
    fn a_camera_beside_the_head_moves_along_its_right_and_turns_nowhere() {
        let mut frame = TITLE;
        beside(&mut frame, 0.04);
        // Facing east, right is south.
        assert_eq!(frame, Frame { position: [100.0, -200.04, 30.0], ..TITLE });
        assert_eq!(step_m(settings()), 0.0);
        assert_eq!([0.0, -5.0, f32::NAN].map(|mm| scaled_step(mm, 1.0)), [0.0; 3]);
        assert!((scaled_step(42.0, 1.0) - 0.042).abs() < 1e-6 && (scaled_step(500.0, 1.0) - 0.06).abs() < 1e-6);
    }

    #[test]
    fn without_a_headset_the_camera_is_the_titles() {
        let mut frame = TITLE;
        apply(&mut frame);
        assert_eq!(frame, TITLE);
        assert_eq!(vfov(), None);
    }

    /// Stands in for the title's routine: what it is called with.
    unsafe extern "win64" fn viewport(frame: *mut u8, cam: usize, vp: usize, d: usize) -> u64 {
        // SAFETY: the test's frame.
        let vfov = unsafe { frame.add(VFOV_AT).cast::<f32>().read_unaligned() };
        u64::from(vfov.to_bits()) + (cam + vp + d) as u64
    }

    #[test]
    fn the_hook_passes_everything_on() {
        ORIGINAL.store(viewport as *const () as usize, Ordering::Release);
        let mut frame = [0f32; 48];
        frame[VFOV_AT / 4] = 49.55;
        let before = frame;
        // SAFETY: a frame of the layout above.
        let got = unsafe { hook(frame.as_mut_ptr().cast(), 1, 2, 3) };
        assert_eq!(got, u64::from(49.55f32.to_bits()) + 6);
        assert_eq!(frame, before);
    }
}
