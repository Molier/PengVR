// Tagging a frame through the low bits of its camera's near plane is the method of egaliTechnology/larp-vr,
// crates/larp-gpu/src/vr/mod.rs (`stamp_cam_render_pose_q`, `lookup_stamped_pose`) at 9ead949 (GPL-3.0). Code is ours.
//! The head pose a title frame is drawn with, from the camera hook to `xrEndFrame`.
//!
//! ```text
//! present worker   xrWaitFrame -> Tracker::clock (when that frame will be shown)
//! title's thread   sample(): xrLocateSpace(VIEW in LOCAL) at the time this frame should be shown
//!                  stamp(): the pose goes in a ring, its slot number in the near plane's low bits
//! upscaler record  rendered(near, far): the slot back from the planes the title gives its upscaler
//! present worker   the eyes are turned from that pose to the newest one and submitted in LOCAL
//! ```
//!
//! One runtime session a process, so the state is static. [`crate::present::Display`] puts it up and takes it down.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use openxr as xr;
use vixr_core::comfort::recenter::Center;
use vixr_core::stereo::camera::recentred;

use crate::{G, XrError, session};

/// Without an `xrWaitFrame` for this long the headset is not showing us: the title keeps its own camera.
const CLOCK_STALE: Duration = Duration::from_millis(500);
/// A frame that carries its own tag may come this late.
const TAG_STALE: Duration = Duration::from_secs(3);
const LEAD_NS: std::ops::RangeInclusive<i64> = 0..=150_000_000;
const SLOTS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    /// `x, y, z, w`.
    pub orientation: [f32; 4],
    pub position: [f32; 3],
}

impl From<xr::Posef> for Pose {
    fn from(p: xr::Posef) -> Self {
        let (q, v) = (p.orientation, p.position);
        Self { orientation: [q.x, q.y, q.z, q.w], position: [v.x, v.y, v.z] }
    }
}

/// What one title frame was drawn with.
#[derive(Clone, Copy, Debug)]
pub struct Rendered {
    /// A director other than gameplay owns this picture. Keep the shot on a screen.
    pub theatre: bool,
    /// The head in LOCAL space, as located.
    pub head: Pose,
    /// Which way the title's camera looked, in LOCAL: the head's orientation, or pitched from it.
    pub drawn: [f32; 4],
    /// The head's place moved the camera, not only its direction.
    pub moved: bool,
    /// Which LOCAL space it is in: the runtime can move the space's origin.
    pub epoch: u32,
    /// The display time it was predicted for: a refresh of the headset's.
    pub target_ns: i64,
    /// The same before it was put on a refresh, for learning the lead.
    pub wanted_ns: i64,
    pub sampled: Instant,
    /// The title's camera as drawn, head included: right, forward and up, and the place, in the title's world.
    pub camera: Option<([[f32; 3]; 3], [f32; 3])>,
    /// How far to the right of the head's middle that place is, the title's metres ([`beside`]).
    pub aside_m: f32,
    /// `[vr] reference`: the eye that place is.
    pub turn: Option<Turn>,
}

/// `[vr] reference`: the eye a frame's camera stands at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn {
    /// Camera ordinal. A missing turn invalidates the two-tick motion chain.
    pub ordinal: u32,
    pub pair: u32,
    pub right: bool,
    /// The last frame there, which is shown.
    pub show: bool,
}

/// A head pose for the frame the title is about to draw.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub rendered: Rendered,
    /// The same head from the recentred, level origin: what goes on the camera.
    pub recentred: Pose,
}

/// How long after sampling a frame is shown, learned from the frames shown.
#[derive(Clone, Copy, Debug)]
struct Lead(i64);

impl Lead {
    fn shown(&mut self, late_ns: i64) {
        self.0 = (self.0 + late_ns / 8).clamp(*LEAD_NS.start(), *LEAD_NS.end());
    }
}

/// `wanted` moved to the nearest refresh. A picture is only ever shown at one, so a pose for the time in between is up to
/// half a refresh wrong, another way each frame: a hand moving evenly goes in uneven steps. The runtime turns the picture
/// to the newest head, but the hand is drawn into it. (That its cause is the time and not the tracking is from
/// cyberpunk-vr-port, src/Runtimes/OpenXRFrameLoop.cpp, MIT.)
fn on_refresh(display_ns: i64, refresh_ns: i64, wanted_ns: i64) -> i64 {
    if refresh_ns <= 0 {
        return wanted_ns;
    }
    display_ns + (wanted_ns - display_ns + refresh_ns / 2).div_euclid(refresh_ns) * refresh_ns
}

impl Tracker {
    /// When a frame drawn now should be shown: on a refresh, and as reckoned. `None` while the headset does not show us.
    fn target(&self, now: Instant) -> Option<[i64; 2]> {
        let (at, display_ns) = self.clock?;
        let since = now.duration_since(at);
        let wanted = display_ns + since.as_nanos() as i64 + self.lead.0;
        (since <= CLOCK_STALE).then(|| [on_refresh(display_ns, self.refresh_ns, wanted), wanted])
    }
}

struct Tracker {
    view: xr::Space,
    local: xr::Space,
    /// The room, with its floor; `None` where the runtime has none.
    stage: Option<xr::Space>,
    /// The last `xrWaitFrame`'s return and the display time it gave.
    clock: Option<(Instant, i64)>,
    /// The shortest period the runtime named: the panel's refresh. It names two of them while it runs an app at half rate.
    refresh_ns: i64,
    lead: Lead,
    center: Center,
    origin: [f32; 3],
    recentre: bool,
    epoch: u32,
    last: Option<Pose>,
}

static TRACKER: Mutex<Option<Tracker>> = Mutex::new(None);
static SCREEN: Mutex<Screen> = Mutex::new(Screen { eyes: None, source: None });
/// What the lenses show of each eye's picture: closed outlines, tangents, right and up positive. Empty when not given.
static OUTLINES: Mutex<[Vec<[f32; 2]>; 2]> = Mutex::new([const { Vec::new() }; 2]);
static RING: Mutex<Ring> = Mutex::new(Ring::new());
/// The vertical view angle the title last drew a scope's or the binoculars' picture with, radians, and when.
static LENS: Mutex<Option<(f32, Instant)>> = Mutex::new(None);
/// Its pictures come a few frames after its camera; later ones as narrow are something else's.
const LENS_LASTS: Duration = Duration::from_millis(300);
static LENS_SHOWN: AtomicBool = AtomicBool::new(false);

/// The title draws through a scope now, with this vertical view angle in degrees.
pub fn set_lens(vfov_deg: f32) {
    *lock(&LENS) = Some((vfov_deg.to_radians(), Instant::now()));
}

/// Whether a 3D picture drawn with `fov_y` radians is a scope's. In the eyes it would be a window as small as its angle,
/// which magnifies nothing; on the panel it is as large as any flat picture. By the picture's own angle, as it comes
/// some frames after its camera.
pub fn through_a_lens(fov_y: f32) -> bool {
    let lens = *lock(&LENS);
    lens.is_some_and(|(lens, at)| at.elapsed() < LENS_LASTS && is_lens(lens, fov_y))
}

/// Whether the picture just handed on is a scope's, on the panel.
pub fn show_lens(shown: bool) {
    LENS_SHOWN.store(shown, Ordering::Relaxed);
}

pub(crate) fn lens_shown() -> bool {
    LENS_SHOWN.load(Ordering::Relaxed)
}

fn is_lens(lens: f32, fov_y: f32) -> bool {
    // A zoom under way changes it from frame to frame.
    lens > 0.0 && (fov_y - lens).abs() < 0.25 * lens
}

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the title's picture must cover, and its size.
#[derive(Clone, Copy, Debug)]
struct Screen {
    eyes: Option<[[f32; 4]; 2]>,
    source: Option<[u32; 2]>,
}

pub(crate) fn start(session: &xr::Session<G>) -> Result<(), XrError> {
    let space = |ty| session::create_reference_space(session, ty);
    let tracker = Tracker {
        view: space(xr::ReferenceSpaceType::VIEW)?,
        local: space(xr::ReferenceSpaceType::LOCAL)?,
        stage: space(xr::ReferenceSpaceType::STAGE).ok(),
        clock: None,
        refresh_ns: 0,
        lead: Lead(50_000_000),
        center: Center::default(),
        origin: [0.0; 3],
        recentre: false,
        epoch: 0,
        last: None,
    };
    *lock(&TRACKER) = Some(tracker);
    Ok(())
}

/// The spaces hold the session: this runs before the host destroys its Vulkan device.
pub(crate) fn stop() {
    drop(lock(&TRACKER).take());
    lock(&SCREEN).eyes = None;
}

pub(crate) fn waited(display_ns: i64, period_ns: i64) {
    if let Some(t) = lock(&TRACKER).as_mut() {
        if period_ns >= 4_000_000 && (t.refresh_ns == 0 || period_ns < t.refresh_ns) {
            t.refresh_ns = period_ns;
        }
        t.clock = Some((Instant::now(), display_ns));
    }
}

/// The runtime moves LOCAL's origin: the next sample takes a new centre, and frames drawn before it no longer fit.
pub(crate) fn space_changed() {
    if let Some(t) = lock(&TRACKER).as_mut() {
        t.recentre = true;
        t.epoch = t.epoch.wrapping_add(1);
        t.last = None;
    }
}

/// `rendered` is shown at `display_ns`. False when it belongs to a LOCAL space that is gone.
pub(crate) fn shown(rendered: &Rendered, display_ns: i64) -> bool {
    lock(&TRACKER).as_mut().is_some_and(|t| {
        t.lead.shown(display_ns - rendered.wanted_ns);
        t.epoch == rendered.epoch
    })
}

/// How far ahead of now the pictures' poses are asked for, milliseconds.
pub fn lead_ms() -> f64 {
    lock(&TRACKER).as_ref().map_or(0.0, |t| t.lead.0 as f64 / 1e6)
}

pub(crate) fn set_eyes(eyes: [[f32; 4]; 2]) {
    lock(&SCREEN).eyes = Some(eyes);
}

pub(crate) fn set_outlines(outlines: [Vec<[f32; 2]>; 2]) {
    *lock(&OUTLINES) = outlines;
}

/// `f` with both lenses' outlines; `None` when the runtime gave none.
pub fn with_outlines<T>(f: impl FnOnce(&[Vec<[f32; 2]>; 2]) -> T) -> Option<T> {
    let outlines = lock(&OUTLINES);
    outlines.iter().all(|o| o.len() >= 3).then(|| f(&outlines))
}

/// The size of the title's picture, from the present that shows it.
pub fn set_source(size: [u32; 2]) {
    lock(&SCREEN).source = Some(size);
}

pub(crate) fn source() -> Option<[u32; 2]> {
    lock(&SCREEN).source
}

/// The title picture's aspect; 3:2, our launcher's, until one was seen.
pub(crate) fn aspect() -> f32 {
    screen().map_or(1.5, |(_, aspect)| aspect)
}

/// Both eyes' tangents (left, right, up, down; signed) and the title picture's aspect, once the headset gave them.
pub fn screen() -> Option<([[f32; 4]; 2], f32)> {
    let screen = *lock(&SCREEN);
    let [w, h] = screen.source.filter(|s| !s.contains(&0)).unwrap_or([16, 9]);
    Some((screen.eyes?, w as f32 / h as f32))
}

/// The head for the frame the title draws now, at the time that frame should be shown. `moves`: its place is used
/// too. `None` while the headset does not show us or has given no pose yet; a short loss of tracking holds the last.
pub fn sample(moves: bool) -> Option<Sample> {
    let mut tracker = lock(&TRACKER);
    let t = tracker.as_mut()?;
    let now = Instant::now();
    let [target_ns, wanted_ns] = t.target(now)?;
    let found = t.view.locate(&t.local, xr::Time::from_nanos(target_ns)).ok();
    let valid = found.filter(|l| {
        l.location_flags.contains(xr::SpaceLocationFlags::ORIENTATION_VALID | xr::SpaceLocationFlags::POSITION_VALID)
    });
    if let Some(location) = valid {
        let head = Pose::from(location.pose);
        t.last = Some(head);
        if t.center.update(std::mem::take(&mut t.recentre), Some(head.orientation), Some(head.position), true) {
            t.origin = head.position;
            tracing::info!(heading = ?t.center.heading, origin = ?t.origin, "vr.head: recentred");
        }
    }
    let (head, heading) = (t.last?, t.center.heading?);
    let (orientation, position) = recentred(heading, t.origin, head.orientation, head.position);
    Some(Sample {
        rendered: Rendered { theatre: false, head, drawn: head.orientation, moved: moves, epoch: t.epoch, target_ns, wanted_ns, sampled: now, camera: None, aside_m: 0.0, turn: None },
        recentred: Pose { orientation, position },
    })
}

/// The time a frame drawn now should be shown, while the headset shows us.
pub(crate) fn target_ns() -> Option<i64> {
    let tracker = lock(&TRACKER);
    let t = tracker.as_ref()?;
    t.target(Instant::now()).map(|[target, _]| target)
}

/// The recentred origin in LOCAL: its level heading and its place. `None` before the first head pose.
pub fn center() -> Option<Pose> {
    let tracker = lock(&TRACKER);
    let t = tracker.as_ref()?;
    Some(Pose { orientation: t.center.heading?, position: t.origin })
}

/// How far the eyes are over the runtime's floor now, metres. A room that was never set up may have a wrong one.
pub fn over_floor() -> Option<f32> {
    let tracker = lock(&TRACKER);
    let t = tracker.as_ref()?;
    let [target_ns, _] = t.target(Instant::now())?;
    let found = t.view.locate(t.stage.as_ref()?, xr::Time::from_nanos(target_ns)).ok()?;
    found.location_flags.contains(xr::SpaceLocationFlags::POSITION_VALID).then_some(found.pose.position.y)
}

/// Moves the recentred origin by `by` metres in its own level axes: right, up, back. Heads and hands count from there.
pub fn move_centre(by: [f32; 3]) {
    if let Some(t) = lock(&TRACKER).as_mut()
        && let Some(heading) = t.center.heading
        && by.iter().all(|v| v.is_finite())
    {
        t.origin = moved(t.origin, heading, by);
    }
}

fn moved(origin: [f32; 3], heading: [f32; 4], by: [f32; 3]) -> [f32; 3] {
    let by = vixr_core::stereo::orient::qrot(heading, by);
    std::array::from_fn(|i| origin[i] + by[i])
}

/// Takes the next head pose as the new centre.
pub fn recentre() {
    if let Some(t) = lock(&TRACKER).as_mut() {
        t.recentre = true;
    }
}

/// The last frames' poses, by the near plane each camera was given.
struct Ring {
    slots: [Option<(u32, Rendered)>; SLOTS],
    next: usize,
}

impl Ring {
    const fn new() -> Self {
        Self { slots: [None; SLOTS], next: 0 }
    }

    fn stamp(&mut self, near: f32, rendered: Rendered) -> f32 {
        let slot = self.next;
        self.next = (slot + 1) % SLOTS;
        // Seven of the 23 mantissa bits: at most 1.6 parts in 100000 of the distance.
        let bits = near.to_bits() & !(SLOTS as u32 - 1) | slot as u32;
        self.slots[slot] = Some((bits, rendered));
        f32::from_bits(bits)
    }

    fn find(&self, planes: [f32; 2]) -> Option<(Rendered, bool)> {
        for plane in planes.map(f32::to_bits) {
            if let Some((bits, rendered)) = self.slots[plane as usize % SLOTS]
                && bits == plane
            {
                return Some((rendered, true));
            }
        }
        self.slots[(self.next + SLOTS - 1) % SLOTS].map(|(_, newest)| (newest, false))
    }
}

/// Keeps `rendered` for the frame whose camera gets the returned near plane.
pub fn stamp(near: f32, rendered: Rendered) -> f32 {
    lock(&RING).stamp(near, rendered)
}

/// What the frame with these camera planes (in either order) was drawn with, and whether its tag said so. When the
/// tag did not come through, the newest pose stands in while the camera is still being written.
pub fn rendered(near: f32, far: f32) -> Option<(Rendered, bool)> {
    let found = seen(near, far);
    let exact = matches!(found, Some((_, true)));
    // One caller at a time: the title's upscaling.
    TAGGED.store(if exact { TAGGED.load(Ordering::Relaxed).saturating_add(1) } else { 0 }, Ordering::Relaxed);
    found
}

/// The same for any other caller: it counts nothing.
pub fn seen(near: f32, far: f32) -> Option<(Rendered, bool)> {
    // The reference mode's frames take long, and only their own tag counts there.
    lock(&RING).find([near, far]).filter(|(r, exact)| r.sampled.elapsed() < if *exact { TAG_STALE } else { CLOCK_STALE })
}

/// Frames in a row whose tag came through.
static TAGGED: AtomicU32 = AtomicU32::new(0);
/// So many of them before a camera is put beside the head.
const TAGGED_LEAST: u32 = 45;

/// How far to the right of the head the title's next camera goes, for a step of `m` metres: to one side and the other in
/// turn, so that what a near thing hides from one frame the next one sees. The warp takes the step out again by the
/// frame's own tag; were it to guess, the picture would jump, so without tags the camera stays where the head is.
pub fn beside(m: f32) -> f32 {
    static SIDE: AtomicBool = AtomicBool::new(false);
    let right = SIDE.fetch_xor(true, Ordering::Relaxed);
    step_beside(m, right, TAGGED.load(Ordering::Relaxed))
}

/// The reference mode needs fewer: a frame whose tag is lost is not shown there.
const TAGGED_FEW: u32 = 4;

/// `[vr] reference`: where the title's next camera stands (`half` the eye distance to a side, the title's metres) and for
/// which eye: `hold` frames at the left one, then as many at the right one. `None` until tags come through.
pub fn in_turn(half: f32, hold: f32) -> Option<(f32, Turn)> {
    if !(half > 0.0) || TAGGED.load(Ordering::Relaxed) < TAGGED_FEW {
        AT.store(0, Ordering::Relaxed);
        return None;
    }
    *lock(&TURNED) = Some(Instant::now());
    let turn = turn_at(AT.fetch_add(1, Ordering::Relaxed), hold);
    Some((if turn.right { half } else { -half }, turn))
}

/// The next frame of [`in_turn`], and when it last gave one.
static AT: AtomicU32 = AtomicU32::new(0);
static TURNED: Mutex<Option<Instant>> = Mutex::new(None);

/// A screen has taken over. Stop holding the clock immediately and return to play with a left frame.
pub fn leave_turns() {
    *lock(&TURNED) = None;
    AT.store(0, Ordering::Relaxed);
}

/// Whether the next camera of [`in_turn`] is the right eye's.
pub fn right_next(hold: f32) -> bool {
    turn_at(AT.load(Ordering::Relaxed), hold).right
}

/// Whether the title's world is to stand still for the frame it begins now; `None` while no eyes are in turn.
pub fn world_still(hold: f32) -> Option<bool> {
    lock(&TURNED).is_some_and(|at| at.elapsed() < CLOCK_STALE).then(|| still_at(AT.load(Ordering::Relaxed), hold))
}

/// Stereo 3 advances on the left and gives the intervening wall time back on the next left.
/// There is no guard frame as in reference mode. Compare the tagged FSR deltas against the clock log.
pub fn stereo3_still() -> Option<bool> {
    lock(&TURNED).is_some_and(|at| at.elapsed() < CLOCK_STALE).then(|| right_next(1.0))
}

/// The world moves in the left eye's frames but its first and its last: so both shown frames have the same world also
/// when the clock runs a frame ahead of the camera or behind it.
fn still_at(frame: u32, hold: f32) -> bool {
    let hold = frames(hold);
    hold >= 4 && !(1..hold - 1).contains(&(frame % (2 * hold)))
}

fn frames(hold: f32) -> u32 {
    if hold.is_finite() { hold.round().clamp(1.0, 32.0) as u32 } else { 1 }
}

fn turn_at(frame: u32, hold: f32) -> Turn {
    let hold = frames(hold);
    Turn { ordinal: frame, pair: frame / (2 * hold), right: frame / hold % 2 == 1, show: frame % hold == hold - 1 }
}

/// The distance between the wearer's eyes as the headset says, tenths of a millimetre; 0 is not known.
static IPD: AtomicU32 = AtomicU32::new(0);

pub(crate) fn set_ipd(mm: f32) {
    if (45.0..80.0).contains(&mm) {
        IPD.store((mm * 10.0).round() as u32, Ordering::Relaxed);
    }
}

pub fn ipd_mm() -> Option<f32> {
    Some(IPD.load(Ordering::Relaxed)).filter(|&n| n > 0).map(|n| n as f32 / 10.0)
}

/// How far to the right of the head the title's next camera goes to be at `m` metres there, frame after frame.
pub fn aside(m: f32) -> f32 {
    if TAGGED.load(Ordering::Relaxed) < TAGGED_LEAST { 0.0 } else { m }
}

fn step_beside(m: f32, right: bool, tagged: u32) -> f32 {
    if !(m > 0.0) || tagged < TAGGED_LEAST {
        return 0.0;
    }
    if right { m } else { -m }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_stays_at_an_eye_and_only_its_last_frame_there_is_shown() {
        let turns = |hold: f32| (0..8).map(|n| turn_at(n, hold)).map(|t| (t.right, t.show)).collect::<Vec<_>>();
        let (l, r) = (false, true);
        for hold in [1, 4, 6, 32] {
            let at = |n| turn_at(n, hold as f32);
            assert_eq!(at(hold - 1).pair, at(2 * hold - 1).pair);
            assert_ne!(at(hold - 1).pair, at(4 * hold - 1).pair);
        }
        assert_eq!(turns(1.0), [(l, true), (r, true)].repeat(4));
        assert_eq!(turns(3.0), [(l, false), (l, false), (l, true), (r, false), (r, false), (r, true), (l, false), (l, false)]);
        assert_eq!(turns(f32::NAN), turns(0.0));
        // Between the left's shown frame (3) and the right's (7) the world stands still, a frame more on both sides.
        assert_eq!((0..9).map(|n| still_at(n, 4.0)).collect::<Vec<_>>(), [true, false, false, true, true, true, true, true, true]);
        assert!((0..9).all(|n| !still_at(n, 3.0)));
    }

    #[test]
    fn a_centre_moved_along_its_own_axes_takes_that_much_off_the_head() {
        // Recentred facing 90 degrees left, the head half a metre to the right of there and a little ahead.
        let k = std::f32::consts::FRAC_1_SQRT_2;
        let heading = [0.0, k, 0.0, k];
        let (origin, head) = ([1.0, 1.6, -2.0], [0.9, 1.6, -2.5]);
        let before = vixr_core::stereo::camera::recentred(heading, origin, heading, head).1;
        let after = vixr_core::stereo::camera::recentred(heading, moved(origin, heading, [0.2, 0.0, -0.05]), heading, head).1;
        assert!(before.iter().zip([0.5, 0.0, -0.1]).all(|(a, b)| (a - b).abs() < 1e-5), "{before:?}");
        assert!(after.iter().zip([0.3, 0.0, -0.05]).all(|(a, b)| (a - b).abs() < 1e-5), "{after:?}");
    }

    fn drawn(target_ns: i64) -> Rendered {
        let head = Pose { orientation: [0.0, 0.0, 0.0, 1.0], position: [0.0; 3] };
        Rendered { theatre: false, head, drawn: head.orientation, moved: true, epoch: 0, target_ns, wanted_ns: target_ns, sampled: Instant::now(), camera: None, aside_m: 0.0, turn: None }
    }

    #[test]
    fn a_tagged_near_plane_finds_its_own_frame() {
        let mut ring = Ring::new();
        assert!(ring.find([0.15, 10000.0]).is_none());
        let tagged: Vec<f32> = (0..200).map(|n| ring.stamp(if n % 2 == 0 { 0.15 } else { 0.05 }, drawn(n))).collect();
        for (n, &near) in tagged.iter().enumerate().skip(200 - SLOTS) {
            assert!((near - if n % 2 == 0 { 0.15 } else { 0.05 }).abs() < 1e-5);
            // The title gives inverted depth's planes the other way round.
            for planes in [[near, 10000.0], [10000.0, near]] {
                let (found, exact) = ring.find(planes).unwrap();
                assert!(exact);
                assert_eq!(found.target_ns, n as i64);
            }
        }
    }

    #[test]
    fn the_camera_steps_aside_only_while_every_frame_tells_its_own() {
        assert_eq!([true, false].map(|right| step_beside(0.04, right, TAGGED_LEAST)), [0.04, -0.04]);
        assert_eq!(step_beside(0.04, true, TAGGED_LEAST - 1), 0.0);
        assert_eq!([0.0, -1.0, f32::NAN].map(|m| step_beside(m, true, 1000)), [0.0; 3]);
    }

    #[test]
    fn an_unknown_plane_falls_back_to_the_newest_frame() {
        let mut ring = Ring::new();
        for n in 0..5 {
            ring.stamp(0.15, drawn(n));
        }
        let (found, exact) = ring.find([0.3, 10000.0]).unwrap();
        assert!(!exact);
        assert_eq!(found.target_ns, 4);
        // A reused slot does not answer for the frame it held before.
        let old = ring.stamp(0.15, drawn(5));
        for n in 6..6 + SLOTS as i64 {
            ring.stamp(0.05, drawn(n));
        }
        assert!(!ring.find([old, 10000.0]).unwrap().1);
    }

    #[test]
    fn the_lead_settles_on_the_real_delay_and_stays_bounded() {
        let mut lead = Lead(50_000_000);
        for _ in 0..100 {
            lead.shown(35_000_000 - lead.0);
        }
        assert!((lead.0 - 35_000_000).abs() < 100_000, "{}", lead.0);
        for _ in 0..100 {
            lead.shown(1_000_000_000);
        }
        assert_eq!(lead.0, 150_000_000);
        for _ in 0..100 {
            lead.shown(-1_000_000_000);
        }
        assert_eq!(lead.0, 0);
    }

    #[test]
    fn a_hand_moving_evenly_is_drawn_in_even_steps() {
        const R: i64 = 11_111_111;
        // Frames 22.2 ms apart, sampled a few ms sooner or later each: all for the refresh they are shown at.
        for (n, off) in [0i64, 3, -4, 5, -5, 1].into_iter().enumerate() {
            let shown = 1_000 + n as i64 * 2 * R;
            assert_eq!(on_refresh(1_000, R, shown + off * 1_000_000), shown);
        }
        assert_eq!(on_refresh(1_000, R, 900), 1_000);
        assert_eq!(on_refresh(1_000, 0, 1_234), 1_234, "before the runtime named a period");
    }

    #[test]
    fn a_scopes_picture_is_told_by_its_angle() {
        let [scope, zooming, play] = [18.2f32, 21.8, 92.0].map(f32::to_radians);
        assert!(!is_lens(0.0, play) && !is_lens(0.0, scope));
        assert!(is_lens(scope, scope) && is_lens(scope, zooming) && !is_lens(scope, play));
        assert!(!is_lens(scope, f32::NAN));
    }

    #[test]
    fn without_a_session_there_is_no_head() {
        assert!(sample(true).is_none());
        assert!(screen().is_none());
    }
}
