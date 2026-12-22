// The steps (a wait, then a second's average, told in words) are those of vilaherba-design's gta6-vr, vivr/src/lib.rs
// (`lead_tick`; GPL-3.0). The maths is in vixr_core::comfort::body.
//! The calibration: asked for in the menu, it waits for the player to stand with the arms out, measures, and sets
//! `[vr] world_scale`, `reach` and `height_m`.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use pengvin_loader::settings;
use pengvin_xr::input::{self, LEFT, RIGHT};
use pengvin_xr::head;
use vixr_core::comfort::body::{self, Body, Fitted, Why};

const WAIT: Duration = Duration::from_secs(4);
const MEASURE: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Run {
    asked: Option<Instant>,
    ticks: u64,
    sum: [[f32; 3]; 3],
    floor: f32,
    floors: u32,
    count: u32,
    said: String,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);
static CHARACTER: Mutex<Body> = Mutex::new(Body { eyes: 0.0, arm: 0.0 });
static KEEP: OnceLock<fn(Fitted)> = OnceLock::new();

fn run<R>(with: impl FnOnce(&mut Run) -> R) -> R {
    with(RUN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

/// What to do with a result, besides using it from now on: writing it to the config.
pub fn keep(with: fn(Fitted)) {
    let _ = KEEP.set(with);
}

/// The character standing: eyes over the feet, and shoulder to wrist, in metres; `None` leaves what is known.
pub fn character(eyes: Option<f32>, arm: Option<f32>) {
    let mut known = CHARACTER.lock().unwrap_or_else(|e| e.into_inner());
    // Crouched it is lower: the standing height is the highest seen for long.
    if let Some(eyes) = eyes.filter(|e| (1.2..2.2).contains(e)) {
        known.eyes = if eyes > known.eyes { eyes.min(known.eyes.max(1.2) + 0.02) } else { known.eyes + (eyes - known.eyes) * 0.0002 };
    }
    if let Some(arm) = arm {
        known.arm = arm;
    }
}

pub fn start() {
    let character = *CHARACTER.lock().unwrap_or_else(|e| e.into_inner());
    tracing::info!(?character, "vr.calibrate: asked for");
    run(|r| *r = Run { asked: Some(Instant::now()), said: "Stand straight and stretch both arms out to the sides.".into(), ..Run::default() });
}

/// What the menu shows under the row: empty before the first time.
pub fn said() -> String {
    run(|r| r.said.clone())
}

fn both(level: f32, hz: f32, ms: u64) {
    for side in [LEFT, RIGHT] {
        input::pulse(side, level, hz, Duration::from_millis(ms));
    }
}

/// Once an input poll, menus included.
pub(crate) fn tick() {
    let Some((since, tick)) = run(|r| {
        let since = r.asked?.elapsed();
        let tick = since.as_secs() > r.ticks && since < WAIT;
        r.ticks = since.as_secs();
        Some((since, tick))
    }) else {
        return;
    };
    if tick {
        both(0.3, 120.0, 40);
    }
    if since < WAIT {
        return;
    }
    if since < WAIT + MEASURE {
        if let Some(seen) = head::sample(true)
            && let [Some(left), Some(right)] = input::hands_at(&seen)
        {
            let floor = head::over_floor();
            run(|r| {
                for (sum, at) in r.sum.iter_mut().zip([seen.recentred.position, left.grip.position, right.grip.position]) {
                    (0..3).for_each(|i| sum[i] += at[i]);
                }
                r.count += 1;
                if let Some(floor) = floor {
                    r.floor += floor;
                    r.floors += 1;
                }
            });
        }
        return;
    }
    let (count, [head, left, right], floor) = run(|r| {
        r.asked = None;
        let n = r.count.max(1) as f32;
        (r.count, r.sum.map(|v| v.map(|x| x / n)), (r.floors > 0).then(|| r.floor / r.floors as f32))
    });
    let character = *CHARACTER.lock().unwrap_or_else(|e| e.into_inner());
    let player = if count < 5 { Err(Why::Unseen) } else { body::measure(head, [left, right], floor) };
    let fitted = player.and_then(|player| body::fit(player, character));
    tracing::info!(count, ?floor, ?player, ?character, ?fitted, "vr.calibrate: measured");
    let said = match (player, fitted) {
        (Ok(player), Ok(fitted)) => {
            settings::change(|s| (s.world_scale, s.reach, s.height_m) = (fitted.world_scale, fitted.reach, 0.0));
            // The player stands straight now: this is where the character's eyes are.
            head::recentre();
            if let Some(keep) = KEEP.get() {
                keep(fitted);
            }
            both(0.8, 180.0, 350);
            format!("Done. Your eyes are {:.2} m up and your arms {:.2} m long: world {:.0}%, reach {:.0}%.",
                player.eyes, player.arm, fitted.world_scale * 100.0, fitted.reach * 100.0)
        }
        (_, Err(why)) | (Err(why), _) => {
            both(0.5, 50.0, 120);
            format!("Not measured. {}", match why {
                Why::Unseen => "Both controllers must be awake and in sight.",
                Why::Span => "Stretch both arms out to the sides.",
                Why::Level => "Hold both hands at the height of your shoulders.",
                Why::Character => "Play on foot for a moment first, with Arms at the hands on.",
            })
        }
    };
    run(|r| r.said = said);
}
