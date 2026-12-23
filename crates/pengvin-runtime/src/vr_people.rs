// Which calls list the people near the player and tell a fighting one, and that a chest is 0.28 m over the place the title
// gives a person: this crate's own route/rush_hour.rs (`nearby`) and route/rush_hour/pursuit.rs (`Police::track`).
//! Who the gun may stick to (`[vr] aim_help`): the people near the player who fight them, where they are and where they go.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use pengvin_loader::settings;

use crate::route::{Ped, call, flag, located, unpack};
use crate::script_hook::{Cells, Native, Natives};

/// Who they are changes slowly: looked for once in so many frames; where they are, every frame.
const LOOK_EVERY: u32 = 8;
const MOST: usize = 8;
const CHEST_M: f32 = 0.28;

#[derive(Clone, Copy, Debug)]
pub struct Person {
    pub id: u64,
    /// The middle of the chest in the title's world, and metres a second.
    pub at: [f32; 3],
    pub goes: [f32; 3],
}

struct People {
    known: Vec<Ped>,
    seen: Vec<Person>,
    at: Option<Instant>,
}

static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
static PEOPLE: Mutex<People> = Mutex::new(People { known: Vec::new(), seen: Vec::new(), at: None });

fn on() -> Option<bool> {
    let s = settings::settings();
    let play = &s.vr_play;
    (s.openxr && play.controllers && play.aim_help > 0.0).then_some(play.aim_help_all)
}

/// Whether the calls are to be found when the title starts: the VR tab can turn the help on later.
pub(crate) fn wanted() -> bool {
    let s = settings::settings();
    s.openxr && s.vr_play.controllers
}

pub(crate) fn needs(native: Native) -> bool {
    wanted() && matches!(native, Native::NearbyPeds | Native::IsDead | Native::InCombat | Native::GetEntityVelocity | Native::DoesEntityExist)
}

pub(crate) fn due(frame: u32) -> bool {
    on().is_some() && LAST.load(Ordering::Relaxed) != frame
}

/// The people of the last frame, and how long ago that was in seconds.
pub fn seen() -> (Vec<Person>, f32) {
    let people = PEOPLE.lock().unwrap_or_else(|e| e.into_inner());
    let age = people.at.map_or(f32::INFINITY, |at| at.elapsed().as_secs_f32());
    if age > 0.25 { (Vec::new(), age) } else { (people.seen.clone(), age) }
}

fn nearby(n: &Natives<'_>, player: Ped) -> Vec<Ped> {
    let mut list = Cells([0; 16]);
    let address = list.0.as_mut_ptr() as u64;
    call(n, Native::NearbyPeds, &[player[0], player[1], address, u64::from(u32::MAX)], 0);
    let array = std::hint::black_box(&list).0[0];
    let mut header = [0u8; 40];
    if !pengvin_loader::title_read::read(array, &mut header) {
        return Vec::new();
    }
    let count = u64::from_le_bytes(std::array::from_fn(|i| header[16 + i]));
    if !(1..=512).contains(&count) {
        return Vec::new();
    }
    let mut raw = [0u8; 16 * 48];
    let data = &mut raw[..16 * count.min(48) as usize];
    if !pengvin_loader::title_read::read(array.saturating_add(40), data) {
        return Vec::new();
    }
    let word = |b: &[u8]| u64::from_le_bytes(std::array::from_fn(|i| b[i]));
    data.chunks_exact(16).map(|b| [word(&b[..8]), word(&b[8..])]).filter(|&ped| ped != player && ped != [0, 0]).collect()
}

pub(crate) fn tick(frame: u32, n: &Natives<'_>) {
    LAST.store(frame, Ordering::Relaxed);
    let Some(everyone) = on() else { return };
    let player = call(n, Native::PlayerPedId, &[], 2);
    if player[0] == 0 {
        return;
    }
    let there = |ped: &Ped| flag(n, Native::DoesEntityExist, ped) && !flag(n, Native::IsDead, ped);
    let mut known = {
        let mut people = PEOPLE.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut people.known)
    };
    if frame.is_multiple_of(LOOK_EVERY) {
        known = nearby(n, player);
        known.retain(|ped| there(ped) && (everyone || flag(n, Native::InCombat, &[ped[0], ped[1], player[0], player[1]])));
        known.truncate(MOST);
    } else {
        known.retain(there);
    }
    let seen: Vec<Person> = known
        .iter()
        .map(|&[a, b]| {
            let mut at = located(n, [a, b], true);
            at[2] += CHEST_M;
            // The id names the person for the help only; both cells tell two apart.
            Person { id: a ^ b.rotate_left(32), at, goes: unpack(call(n, Native::GetEntityVelocity, &[a, b, u64::from(u32::MAX)], 2)) }
        })
        .collect();
    let mut people = PEOPLE.lock().unwrap_or_else(|e| e.into_inner());
    if people.seen.len() != seen.len() {
        tracing::info!(people = seen.len(), everyone, "vr.people: near the player");
    }
    *people = People { known, seen, at: Some(Instant::now()) };
}
