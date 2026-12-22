//! What the title made for a DualSense, on motors that take a strength and a pitch: its haptic track, its trigger
//! effects, and its two rumble motors where it sends no more.

use std::time::{Duration, Instant};

use pengvin_linux::input::report::Trigger;
use pengvin_loader::haptics;
use vixr_core::haptics::Wave;
use vixr_core::motion::trigger::trigger::{TriggerEvent, TriggerProfile, WeaponTrigger};

/// Strength (0 to 1) and pitch (Hz, 0 for the controller's own).
pub type Buzz = (f32, f32);

/// The pitches the two motors of a pad stand for: the heavy one's and the light one's.
const RUMBLE_HZ: [f32; 2] = [60.0, 170.0];
/// A trigger's wall giving way, and its reset.
const BREAK: (Buzz, Duration) = ((0.8, 220.0), Duration::from_millis(14));
const RESET: (Buzz, Duration) = ((0.2, 220.0), Duration::from_millis(8));

pub fn stronger(a: Buzz, b: Buzz) -> Buzz {
    if b.0 > a.0 { b } else { a }
}

pub fn rumble([low, high]: [f32; 2]) -> Buzz {
    if low > high {
        (low, RUMBLE_HZ[0])
    } else {
        (high, RUMBLE_HZ[1])
    }
}

/// The title's haptic track, by hand.
#[derive(Default)]
pub struct Track {
    waves: [Wave; 2],
    last: [Buzz; 2],
    heard: Option<Instant>,
}

/// Fainter than this is not worth a motor's start.
const FAINT: f32 = 0.03;
/// A wave that crosses zero more often is a crack, not a tone: it goes out at the controller's own pitch, its strongest.
const TONE_HZ: f32 = 320.0;
/// The title mixes in blocks, and a poll can fall between two: until this long after the last one its strength holds.
const GAP: Duration = Duration::from_millis(50);

impl Track {
    /// What came since the last poll.
    pub fn poll(&mut self) -> [Buzz; 2] {
        let mut samples = [[0.0; 2]; 1024];
        let n = haptics::tapped(&mut samples);
        // As loud as on the pad it was made for.
        let gain = 2.5 * haptics::haptics_strength().get();
        if n > 0 {
            self.heard = Some(Instant::now());
            for (side, wave) in self.waves.iter_mut().enumerate() {
                let samples = samples[..n].iter().map(|s| (s[side] * gain).clamp(-1.0, 1.0));
                self.last[side] = played(wave.read(samples, haptics::TAP_RATE as f32));
            }
        } else if self.heard.is_none_or(|at| at.elapsed() > GAP) {
            self.last = Default::default();
        }
        self.last
    }
}

fn played((level, hz): Buzz) -> Buzz {
    (level, if hz > TONE_HZ { 0.0 } else { hz })
}

pub fn felt(buzz: Buzz) -> Buzz {
    if buzz.0 < FAINT { (0.0, buzz.1) } else { buzz }
}

/// One trigger under the title's effect for it.
#[derive(Default)]
pub struct Pull {
    wall: TriggerProfile,
    trigger: WeaponTrigger,
}

/// What a poll of a trigger gives.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pulled {
    /// Behind the effect's wall: the pull a gun fires at.
    pub broken: bool,
    /// The effect has a wall.
    pub wall: bool,
    pub click: Option<(Buzz, Duration)>,
    pub buzz: Buzz,
}

impl Pull {
    pub fn poll(&mut self, effect: Trigger, travel: f32) -> Pulled {
        let wall = matches!(effect, Trigger::Weapon { .. });
        let mut strength = 0.0;
        if let Trigger::Weapon {
            start,
            end,
            strength: s,
        } = effect
        {
            self.wall = TriggerProfile::of_wall(start, end);
            strength = f32::from(s) / 8.0;
        }
        // Followed through other effects too: a gun that shakes the trigger while it fires does not lose the pull.
        let (broken, event) = self.trigger.update_with(true, travel, self.wall);
        let click = match event {
            TriggerEvent::Break => Some(BREAK),
            TriggerEvent::Reset => Some(RESET),
            TriggerEvent::None => None,
        };
        let click = click
            .filter(|_| wall)
            .map(|((level, hz), length)| ((level * (0.4 + 0.6 * strength), hz), length));
        let zone = (travel.clamp(0.0, 1.0) * 9.0) as usize;
        let buzz = match effect {
            Trigger::Vibration {
                position,
                amplitude,
                frequency,
            } if travel > 0.02 && zone >= usize::from(position) => {
                (f32::from(amplitude) / 8.0, f32::from(frequency))
            }
            Trigger::MultiVibration {
                frequency,
                amplitudes,
            } if travel > 0.02 => (f32::from(amplitudes[zone]) / 8.0, f32::from(frequency)),
            _ => (0.0, 0.0),
        };
        Pulled {
            broken,
            wall,
            click,
            buzz,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guns_wall_breaks_once_a_pull_and_clicks() {
        let gun = Trigger::Weapon {
            start: 2,
            end: 5,
            strength: 8,
        };
        let mut pull = Pull::default();
        let mut click = 0;
        let broken: Vec<bool> = [0.0, 0.3, 0.5, 0.7, 1.0, 0.6, 0.2, 0.7]
            .map(|travel| {
                let pulled = pull.poll(gun, travel);
                click += u32::from(pulled.click.is_some_and(|((level, _), _)| level > 0.5));
                pulled.broken
            })
            .to_vec();
        assert_eq!(broken, [false, false, false, true, true, true, false, true]);
        assert_eq!(click, 2);
        // Shaking while it fires keeps the pull, and shakes the hand at the title's pitch.
        let shaking = pull.poll(
            Trigger::Vibration {
                position: 4,
                amplitude: 4,
                frequency: 30,
            },
            0.8,
        );
        assert_eq!(
            (shaking.broken, shaking.buzz, shaking.click),
            (true, (0.5, 30.0), None)
        );
        assert!(pull.poll(gun, 0.8).broken);
        assert_eq!(
            pull.poll(
                Trigger::Vibration {
                    position: 4,
                    amplitude: 4,
                    frequency: 30
                },
                0.2
            )
            .buzz,
            (0.0, 0.0)
        );
    }

    #[test]
    fn a_trigger_without_an_effect_says_nothing() {
        let mut pull = Pull::default();
        for travel in [0.0, 1.0, 0.0] {
            let pulled = pull.poll(Trigger::Off, travel);
            assert_eq!(
                (pulled.wall, pulled.click, pulled.buzz),
                (false, None, (0.0, 0.0))
            );
        }
        let mut zones = [0; 10];
        zones[9] = 8;
        assert_eq!(
            pull.poll(
                Trigger::MultiVibration {
                    frequency: 20,
                    amplitudes: zones
                },
                1.0
            )
            .buzz,
            (1.0, 20.0)
        );
    }

    #[test]
    fn a_crack_goes_out_at_the_controllers_own_pitch() {
        assert_eq!(played((0.7, 150.0)), (0.7, 150.0));
        assert_eq!(played((0.7, 900.0)), (0.7, 0.0));
        assert_eq!((felt((0.02, 150.0)), felt((0.2, 150.0))), ((0.0, 150.0), (0.2, 150.0)));
    }

    #[test]
    fn the_stronger_motor_gives_the_pitch() {
        assert_eq!(rumble([0.5, 0.2]), (0.5, 60.0));
        assert_eq!(rumble([0.1, 0.2]), (0.2, 170.0));
        assert_eq!(stronger((0.5, 60.0), (0.4, 200.0)), (0.5, 60.0));
    }
}
