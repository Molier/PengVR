// Two routines of the title, their entry bytes and what their arguments hold are from jokinclown1's gta6-vr-mod,
// src/vrprobe.c at 7f11c8d (MIT License, Copyright (c) 2026 jokinclown1): `hk_fireinfo` (a round leaves a weapon) and
// `hk_rt` with `rt_decide` (a reload is set up). VI-XR changes: a round is only looked at, because here the gun is at
// the hand in the picture and not in the title, so the donor's "shoot along the weapon's matrix" would take the
// animation's barrel; ours only tells how far the round goes from the drawn one. The kind of gun by its magazine is the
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

use crate::vr_arms::pointer;

/// `(weapon, info, parameters, _)`; the parameters have who fires at 0x50, from where at 0x70 and at what at 0x78.
const ROUND: usize = 0x00E0_A370;
/// `(task, slot, _, _)`; the task has whose it is at 0x10. Zero: no reload.
const RELOAD: usize = 0x0169_79F0;
/// Both: `push r15; push r14; push rsi; push rdi; push rbp; push rbx`.
const ENTRY: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53];

/// A reload is the wearer's for so long after it was asked for.
const ASKED: Duration = Duration::from_secs(3);

type Four = unsafe extern "win64" fn(usize, usize, usize, usize) -> usize;

static ROUND_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static RELOAD_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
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

fn degrees(a: [f32; 3], b: [f32; 3]) -> Option<f32> {
    let n = (dot3(&a, &a) * dot3(&b, &b)).sqrt();
    (n > 1e-6).then(|| (dot3(&a, &b) / n).clamp(-1.0, 1.0).acos().to_degrees())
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
    if parameters > 0x1_0000 {
        fired(weapon, parameters);
    }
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
    for (what, at, hook, original) in [
        ("rounds", ROUND, round as *const () as usize, &ROUND_ORIGINAL),
        ("reloads", RELOAD, reload as *const () as usize, &RELOAD_ORIGINAL),
    ] {
        if at + ENTRY.len() > size {
            continue;
        }
        // SAFETY: by contract; the detour compares the entry, which is whole instructions without relative operands.
        match unsafe { pengvin_loader::detour::detour(base + at, &ENTRY, &[], hook, original) } {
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
    fn a_round_is_told_from_the_barrel_in_degrees() {
        assert!((degrees([0.0, 10.0, 0.0], [0.0, 1.0, 1.0]).unwrap() - 45.0).abs() < 1e-3);
        assert_eq!(degrees([0.0; 3], [0.0, 1.0, 0.0]), None);
    }
}
