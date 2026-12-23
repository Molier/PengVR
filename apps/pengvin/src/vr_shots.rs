// Two routines of the title, their entry bytes and what their arguments hold are from jokinclown1's gta6-vr-mod,
// src/vrprobe.c at 7f11c8d (MIT License, Copyright (c) 2026 jokinclown1): `hk_fireinfo` (a round leaves a weapon) and
// `hk_rt` with `rt_decide` (a reload is set up). The same file's `bs88_shot` and `bs90_start` (a round leaves the gun as
// the hand holds it: which three pointers it takes, and the muzzle learnt from the title's own start), `hk_shotev` with
// `bs_event` (where a round went) and `ab21_install` (no bend toward a person). VI-XR changes: the gun is the one last
// drawn, so a round takes that matrix, before its kick; nothing is learnt about the hold; through a scope the title's own
// aim stays, and so does its spread. The kind of gun by its magazine is the
// donor's v98, a long one by where its aiming pose has the other hand ours. How far each kind kicks and for how long are numbers measured in Half-Life: Alyx's recoil animations
// (no code, text or asset of it is here). See THIRD-PARTY.md.
//! The player's own rounds and reloads: a kick in the hand for every round, and no reload nobody asked for.

#![allow(unsafe_code)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pengvin_loader::settings::settings;
use pengvin_loader::title_read;
use vixr_core::motion::qmath::dot3;

use crate::vr_arms::{Matrix, pointer};

/// `(weapon, info, parameters, _)`; the parameters have who fires at 0x50, from where at 0x70 and at what at 0x78.
const ROUND: usize = 0x00E0_A370;
/// `(task, slot, _, _)`; the task has whose it is at 0x10. Zero: no reload.
const RELOAD: usize = 0x0169_79F0;
/// `(weapon, event)`: a round that left; the event has whose at 8, from where at 0x50 and to where at 0x60.
const LEFT: usize = 0x00DF_A9C0;
/// `(who, info)`: bends a round toward a person near its way.
const BEND: usize = 0x0252_F9A0;
/// `push r14; push rsi; push rdi; push rbx`.
const BEND_ENTRY: [u8; 5] = [0x41, 0x56, 0x56, 0x57, 0x53];
/// The others: `push r15; push r14; push rsi; push rdi; push rbp; push rbx`.
const ENTRY: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53];

/// A reload is the wearer's for so long after it was asked for.
const ASKED: Duration = Duration::from_secs(3);

type Four = unsafe extern "win64" fn(usize, usize, usize, usize) -> usize;

static ROUND_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static RELOAD_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static LEFT_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static BEND_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static UNBENT: AtomicU32 = AtomicU32::new(0);
/// The last round sent along the drawn barrel: when, from where and which way, in the title's world.
static SENT: Mutex<Option<(Instant, [f32; 3], [f32; 3])>> = Mutex::new(None);
/// Where each weapon's muzzle is from its own place, in its own axes: from the title's starts that lay on its barrel.
static MUZZLES: Mutex<Vec<(usize, [f32; 3])>> = Mutex::new(Vec::new());
/// The donor's, for a weapon whose starts were all at the eyes.
const MUZZLE: [f32; 3] = [0.227, 0.0, 0.057];
/// The gun a weapon is drawn as; the matrix of that is at 0x40.
const DRAWN_AS: usize = 0x340;
/// Bit 1: it has a barrel and rounds.
const BARREL_AT: usize = 0x11CB;
static FIRED: Mutex<Option<(Instant, Kick)>> = Mutex::new(None);
static REFUSED: AtomicU32 = AtomicU32::new(0);

fn place(at: usize) -> Option<[f32; 3]> {
    let mut raw = [0; 12];
    title_read::read(at as u64, &mut raw).then(|| std::array::from_fn(|i| f32::from_le_bytes(std::array::from_fn(|b| raw[4 * i + b]))))
}

/// After so many milliseconds, so far back (millimetres) and so far up (degrees).
type Kick = &'static [[f32; 3]];
const HANDGUN: Kick = &[[0., 0., 6.7], [25., 15., 12.], [50., 30.7, 5.6], [75., 20.1, 1.9], [100., 11.9, 0.], [125., 6.4, -0.4],
    [150., 3., -0.5], [200., 0., -0.3], [275., -1.3, 0.2], [425., 0., 0.]];
/// The handgun's with the other hand on it, as Alyx has it (`b_LowKick`).
const HANDGUN_BOTH: Kick = &[[0., 0., 0.], [25., 0., 2.7], [50., 7.4, 5.4], [75., 4.8, 2.3], [100., 2.8, -0.2], [125., 1., -1.3],
    [150., -0.3, -1.4], [200., -1.5, -0.9], [250., -2., -0.2], [325., -1.3, 0.2], [450., 0., 0.]];
const SHOTGUN: Kick = &[[0., 0., 0.], [29., 117., -3.6], [57., 77.5, 1.1], [86., 46.2, 4.6], [114., 23.1, 5.8], [143., 6.9, 6.4],
    [171., -3., 6.4], [200., -8.4, 5.9], [257., -12.2, 3.2], [314., -9.9, 0.7], [457., 0., 0.]];
const AUTOMATIC: Kick = &[[0., 0., 0.], [20., 15., 0.2], [50., 8., 0.4], [110., 1.5, 0.1], [120., 0., 0.]];

/// How many rounds a weapon's magazine takes, in the weapon.
const MAGAZINE_AT: usize = 0x11A0;

/// `long`: the title aims it with the other hand well ahead on it. A handgun can hold as few rounds as a shotgun.
fn kind(magazine: u32, long: bool, both: bool) -> Kick {
    match magazine {
        1..=8 if long => SHOTGUN,
        21.. => AUTOMATIC,
        _ if both => HANDGUN_BOTH,
        _ => HANDGUN,
    }
}

fn kick_at(kick: Kick, ms: f32) -> [f32; 2] {
    let Some([a, b]) = kick.array_windows().find(|[a, b]| (a[0]..b[0]).contains(&ms)) else { return [0.0; 2] };
    let share = (ms - a[0]) / (b[0] - a[0]);
    [1, 2].map(|i| a[i] + (b[i] - a[i]) * share)
}

/// How far the last round still kicks the drawn gun: metres back, degrees up.
pub fn kick() -> [f32; 2] {
    let fired = *FIRED.lock().unwrap_or_else(|e| e.into_inner());
    let [back, up] = fired.map_or([0.0; 2], |(at, kick)| kick_at(kick, at.elapsed().as_secs_f32() * 1000.0));
    [back / 1000.0, up]
}

/// A round has just left: the title still shakes the gun in the character's hand.
pub fn fired_lately() -> bool {
    FIRED.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|(at, _)| at.elapsed() < Duration::from_millis(600))
}

fn degrees(a: [f32; 3], b: [f32; 3]) -> Option<f32> {
    let n = (dot3(&a, &a) * dot3(&b, &b)).sqrt();
    (n > 1e-6).then(|| (dot3(&a, &b) / n).clamp(-1.0, 1.0).acos().to_degrees())
}

/// The muzzle learnt last, for the mark: of the gun that fired last, or the donor's.
pub fn muzzle() -> [f32; 3] {
    MUZZLES.lock().unwrap_or_else(|e| e.into_inner()).first().map_or(MUZZLE, |(_, at)| *at)
}

/// What a round takes from us; the title gets their addresses, so they outlive the call.
#[repr(C, align(16))]
struct Way {
    /// Barrel, left, up, and the start with the title's own fourth number.
    axes: [[f32; 4]; 4],
    start: [f32; 4],
}
struct Ways([std::cell::UnsafeCell<Way>; 16]);
// SAFETY: a slot is written by the thread that took its number and only read after; sixteen rounds later it is free.
unsafe impl Sync for Ways {}
static WAYS: Ways = Ways([const { std::cell::UnsafeCell::new(Way { axes: [[0.0; 4]; 4], start: [0.0; 4] }) }; 16]);
static NEXT_WAY: AtomicUsize = AtomicUsize::new(0);

/// A place given in 32 m steps, as whole metres.
fn whole(row: [f32; 4]) -> [f32; 3] {
    crate::vr_arms::between([0.0; 4], row)
}

/// Where the title's start is from the gun's place, in the gun's axes, when it lies on the barrel's line.
fn muzzle_of(gun: &Matrix, start: [f32; 3]) -> Option<[f32; 3]> {
    let at = whole(gun[3]);
    let off: [f32; 3] = std::array::from_fn(|i| start[i] - at[i]);
    let own: [f32; 3] = std::array::from_fn(|i| dot3(&[gun[i][0], gun[i][1], gun[i][2]], &off));
    (own[1].abs() < 0.05 && own[2].abs() < 0.10 && (0.03..1.0).contains(&own[0])).then_some(own)
}

/// From where and with which axes a round leaves a gun drawn as `drawn`; `None` for a matrix that is no gun's.
fn leaves(drawn: &Matrix, muzzle: [f32; 3]) -> Option<([f32; 3], [[f32; 3]; 3])> {
    let axes = [0, 1, 2].map(|i| [drawn[i][0], drawn[i][1], drawn[i][2]]);
    if !axes.iter().all(|a| (0.81..1.21).contains(&dot3(a, a))) {
        return None;
    }
    let at = whole(drawn[3]);
    Some((std::array::from_fn(|i| at[i] + (0..3).map(|k| axes[k][i] * muzzle[k]).sum::<f32>()), axes))
}

/// The parameters of a round while they are ours; the title's come back with the drop.
struct Turned {
    parameters: usize,
    /// At 0x68 (the axes; none), 0x70 and 0x78.
    was: [usize; 3],
}
impl Drop for Turned {
    fn drop(&mut self) {
        title_read::write(self.parameters + 0x68, self.was.map(usize::to_le_bytes).as_flattened());
    }
}

/// Sends a round of the player's from the drawn muzzle along the drawn barrel.
fn along_the_barrel(weapon: usize, parameters: usize) -> Option<Turned> {
    if !settings().vr_play.barrel_rounds || crate::vr_camera::scope().is_some() || pointer(parameters + 0x50)? != crate::vr_arms::player()? {
        return None;
    }
    let mut raw = [0; 24];
    title_read::read((parameters + 0x68) as u64, &mut raw).then_some(())?;
    let was = [0, 8, 16].map(|at| usize::from_le_bytes(std::array::from_fn(|i| raw[at + i])));
    let mut kind = [0; 1];
    let barrel = title_read::read((weapon + BARREL_AT) as u64, &mut kind) && kind[0] & 2 != 0;
    if was[0] != 0 || was[1] < 0x1_0000 || was[2] < 0x1_0000 || !barrel {
        return None;
    }
    let own = pointer(weapon + DRAWN_AS)?;
    let (drawn, itself) = crate::vr_arms::drawn_gun(own)?;
    let start = place(was[1])?;
    let mut fourth = [0; 4];
    title_read::read((was[1] + 12) as u64, &mut fourth).then_some(())?;
    let seen = crate::vr_arms::matrix(own + 0x40).and_then(|gun| muzzle_of(&gun, start));
    let muzzle = {
        let mut known = MUZZLES.lock().unwrap_or_else(|e| e.into_inner());
        let at = known.iter().position(|(of, _)| *of == weapon);
        match (seen, at) {
            (Some(seen), Some(i)) => known[i].1 = seen,
            (Some(seen), None) => {
                known.truncate(31);
                known.insert(0, (weapon, seen));
            }
            _ => {}
        }
        seen.or(at.map(|i| known[i].1)).unwrap_or(MUZZLE)
    };
    let (from, axes) = leaves(&drawn, muzzle)?;
    let off: [f32; 3] = std::array::from_fn(|i| from[i] - start[i]);
    if !(dot3(&off, &off) < 9.0) {
        return None;
    }
    let slot = WAYS.0[NEXT_WAY.fetch_add(1, Ordering::Relaxed) % WAYS.0.len()].get();
    let fourth = f32::from_le_bytes(fourth);
    let row = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
    let way = Way { axes: [row(axes[0], 0.0), row(axes[1], 0.0), row(axes[2], 0.0), row(from, fourth)], start: row(from, fourth) };
    // SAFETY: this slot is ours by its number.
    let ours = unsafe {
        slot.write(way);
        [&raw const (*slot).axes as usize, &raw const (*slot).start as usize, 0]
    };
    let turned = Turned { parameters, was };
    title_read::write(parameters + 0x68, ours.map(usize::to_le_bytes).as_flattened()).then_some(())?;
    *SENT.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), from, axes[0]));
    tracing::info!(?muzzle, seen = seen.is_some(), itself, moved_cm = dot3(&off, &off).sqrt() * 100.0, "vr.shots: along the drawn barrel");
    Some(turned)
}

unsafe extern "win64" fn left(weapon: usize, event: usize, c: usize, d: usize) -> usize {
    // SAFETY: as in `round`.
    let out = unsafe {
        let original: Four = std::mem::transmute(LEFT_ORIGINAL.load(Ordering::Acquire));
        original(weapon, event, c, d)
    };
    if event > 0x1_0000 && pointer(event + 8).is_some_and(|who| Some(who) == crate::vr_arms::player()) {
        went(event);
    }
    out
}

/// Tells how far a round really went from the drawn barrel's line.
fn went(event: usize) -> Option<()> {
    let (from, to) = (place(event + 0x50)?, place(event + 0x60)?);
    let sent = (*SENT.lock().unwrap_or_else(|e| e.into_inner())).filter(|(at, ..)| at.elapsed() < Duration::from_millis(500));
    let way: [f32; 3] = std::array::from_fn(|i| to[i] - from[i]);
    let (off, start) = sent.map_or((None, None), |(_, muzzle, barrel)| {
        let by: [f32; 3] = std::array::from_fn(|i| from[i] - muzzle[i]);
        (degrees(way, barrel), Some(dot3(&by, &by).sqrt() * 100.0))
    });
    let off = off.or_else(|| degrees(way, crate::vr_arms::barrel()?));
    tracing::info!(off_the_barrel_deg = ?off, from_the_muzzle_cm = ?start, metres = dot3(&way, &way).sqrt(), unbent = UNBENT.load(Ordering::Relaxed), "vr.shots: a round went");
    Some(())
}

unsafe extern "win64" fn bend(who: usize, info: usize, c: usize, d: usize) -> usize {
    let ours = || {
        let sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
        sent.is_some_and(|(at, ..)| at.elapsed() < Duration::from_millis(500))
    };
    if who > 0x1_0000 && ours() && crate::vr_arms::player() == Some(who) {
        UNBENT.fetch_add(1, Ordering::Relaxed);
        return 0;
    }
    // SAFETY: as in `round`.
    unsafe {
        let original: Four = std::mem::transmute(BEND_ORIGINAL.load(Ordering::Acquire));
        original(who, info, c, d)
    }
}

fn fired(weapon: usize, parameters: usize) -> Option<()> {
    if pointer(parameters + 0x50)? != crate::vr_arms::player()? {
        return None;
    }
    let mut raw = [0; 4];
    let magazine = title_read::read((weapon + MAGAZINE_AT) as u64, &mut raw).then(|| u32::from_le_bytes(raw));
    *FIRED.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), kind(magazine.unwrap_or(0), crate::vr_arms::long_gun(), crate::vr_arms::both_hands())));
    let way = pointer(parameters + 0x70).and_then(place).zip(pointer(parameters + 0x78).and_then(place));
    let way = way.map(|(from, to)| std::array::from_fn(|i| to[i] - from[i]));
    let off = way.zip(crate::vr_arms::barrel()).and_then(|(way, barrel)| degrees(way, barrel));
    let off_scope = way.zip(crate::vr_camera::scope()).and_then(|(way, scope)| degrees(way, scope));
    tracing::info!(?magazine, off_the_barrel_deg = ?off, off_the_scope_deg = ?off_scope, metres = ?way.map(|way: [f32; 3]| dot3(&way, &way).sqrt()), "vr.shots: a round of the player's");
    Some(())
}

unsafe extern "win64" fn round(weapon: usize, info: usize, parameters: usize, d: usize) -> usize {
    let _turned = (parameters > 0x1_0000 && weapon > 0x1_0000).then(|| {
        fired(weapon, parameters);
        along_the_barrel(weapon, parameters)
    });
    // SAFETY: set by the detour before the hook can be reached; the title's arguments, passed on.
    unsafe {
        let original: Four = std::mem::transmute(ROUND_ORIGINAL.load(Ordering::Acquire));
        original(weapon, info, parameters, d)
    }
}

/// Whether the reload `task` sets up is the player's and nobody asked for it: only while the hands are ours.
fn unasked(task: usize) -> bool {
    settings().vr_play.reload_hand
        && crate::vr_arms::barrel().is_some()
        && pointer(task + 0x10).is_some_and(|who| Some(who) == crate::vr_arms::player())
        && !vixr_play::reload_asked(ASKED)
}

unsafe extern "win64" fn reload(task: usize, slot: usize, c: usize, d: usize) -> usize {
    if task > 0x1_0000 && unasked(task) {
        // The title asks again every frame.
        if REFUSED.fetch_add(1, Ordering::Relaxed).is_multiple_of(200) {
            tracing::info!("vr.shots: a reload nobody asked for is left out");
        }
        return 0;
    }
    // SAFETY: as in `round`.
    unsafe {
        let original: Four = std::mem::transmute(RELOAD_ORIGINAL.load(Ordering::Acquire));
        original(task, slot, c, d)
    }
}

/// Puts the hooks in, when `[vr] arms` asks for the hands they belong to.
///
/// # Safety
/// `base` is the title's image, `size` bytes, mapped, and none of its code has run yet.
pub unsafe fn install(base: usize, size: usize) {
    let s = settings();
    if !s.openxr || !s.vr_play.arms {
        return;
    }
    let hooks: [(&str, usize, &[u8], usize, &AtomicUsize); 4] = [
        ("rounds", ROUND, &ENTRY, round as *const () as usize, &ROUND_ORIGINAL),
        ("reloads", RELOAD, &ENTRY, reload as *const () as usize, &RELOAD_ORIGINAL),
        ("rounds that left", LEFT, &ENTRY, left as *const () as usize, &LEFT_ORIGINAL),
        ("the bend", BEND, &BEND_ENTRY, bend as *const () as usize, &BEND_ORIGINAL),
    ];
    for (what, at, entry, hook, original) in hooks {
        if at + entry.len() > size {
            continue;
        }
        // SAFETY: by contract; the detour compares the entry, which is whole instructions without relative operands.
        match unsafe { pengvin_loader::detour::detour(base + at, entry, &[], hook, original) } {
            Ok(()) => tracing::info!(what, "vr.shots: hooked"),
            Err(why) => tracing::warn!(what, %why, "vr.shots: not hooked"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_gun_kicks_at_once_and_comes_to_rest() {
        for magazine in [6, 17, 30, 0] {
            let kick = kind(magazine, magazine == 6, magazine == 0);
            assert!(kick.array_windows().all(|[a, b]| a[0] < b[0]));
            assert_eq!([-1.0, 460.0, f32::NAN].map(|ms| kick_at(kick, ms)), [[0.0; 2]; 3]);
        }
        assert_eq!(kick_at(kind(8, false, false), 25.0), [15.0, 12.0]);
        assert_eq!(kick_at(kind(8, false, true), 50.0), [7.4, 5.4]);
        assert!(kick_at(kind(6, true, false), 29.0)[0] > 100.0 && kick_at(kind(30, true, false), 119.0)[0] < 1.0);
    }

    #[test]
    fn a_round_leaves_the_drawn_muzzle_along_the_drawn_barrel() {
        let step = f32::from_bits(2 | 1 << 16);
        // The title's gun looks along +y, 64 m east and 32 m north of its cells' origin.
        let gun = [[0.0, 1.0, 0.0, 0.0], [-1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [1.0, 2.0, 3.0, step]];
        let muzzle = muzzle_of(&gun, [65.0, 34.4, 3.05]).unwrap();
        assert!(muzzle.iter().zip([0.4, 0.0, 0.05]).all(|(a, b)| (a - b).abs() < 1e-4), "{muzzle:?}");
        assert_eq!(muzzle_of(&gun, [65.0, 34.0, 3.6]), None, "from the eyes");
        // Drawn half a metre beside it, along +x.
        let drawn = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [1.5, 2.0, 3.0, step]];
        let (from, axes) = leaves(&drawn, muzzle).unwrap();
        assert!(from.iter().zip([65.9, 34.0, 3.05]).all(|(a, b)| (a - b).abs() < 1e-3), "{from:?}");
        assert_eq!(axes[0], [1.0, 0.0, 0.0]);
        assert!(leaves(&[[0.0; 4]; 4], muzzle).is_none());
    }

    #[test]
    fn a_rounds_parameters_are_the_titles_again_after_it() {
        let parameters = [0usize; 20];
        let at = parameters.as_ptr() as usize;
        drop(Turned { parameters: at, was: [0, 5, 6] });
        assert_eq!(std::hint::black_box(&parameters)[13..16], [0, 5, 6]);
    }

    #[test]
    fn a_round_is_told_from_the_barrel_in_degrees() {
        assert!((degrees([0.0, 10.0, 0.0], [0.0, 1.0, 1.0]).unwrap() - 45.0).abs() < 1e-3);
        assert_eq!(degrees([0.0; 3], [0.0, 1.0, 0.0]), None);
    }
}
