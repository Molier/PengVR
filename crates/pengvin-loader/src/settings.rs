//! VI-XR: what `[vr]` asks for, below every crate that reads it. The title's own are in `pengvin_game::settings`.

use std::sync::atomic::{AtomicPtr, Ordering};

use pengvin_core::config::Installed;

#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// `[vr] two_pass` and `[vr] two_pass_clock` (VI-XR kill tests K1 and K2).
    pub two_pass: crate::stereo::TwoPass,
    pub two_pass_clock: crate::stereo::TwoPassClock,
    /// `[vr] late_split*` (VI-XR E1): an eye from the centre view after the upscaler.
    pub openxr: bool,
    pub late_split: crate::stereo::LateSplit,
    pub late_split_holes: crate::stereo::LateSplitHoles,
    pub late_split_fill: crate::stereo::LateSplitFill,
    /// How far to either side of the head the title's camera goes in turn, millimetres; 0 keeps it in the middle.
    pub look_beside_mm: f32,
    /// VI-XR: the title's camera at the left eye and the right in turn, each held for `reference_hold` frames, and each eye
    /// shown the title's own picture for it. Slow, and nothing in it is made from another picture.
    pub stereo3: bool,
    pub reference: bool,
    pub reference_hold: f32,
    /// The world stands still between the two eyes' shown pictures.
    pub reference_still: bool,
    /// A box of the picture upscaled a second time, finer, where the wearer looks; its width and pixels a degree at the
    /// view's middle, its soft edge in degrees, and whether it goes with the eyes.
    pub inset: bool,
    pub inset_deg: f32,
    pub inset_density: f32,
    pub inset_blend_deg: f32,
    pub inset_gaze: bool,
    /// To compare: with and without it in turn, this many seconds each; 0 always shows it.
    pub inset_compare_s: f32,
    /// Eye distance, millimetres; 0 means the default.
    pub late_split_ipd_mm: f32,
    /// Search clamp, output pixels; 0 means the default.
    pub late_split_max_px: u32,
    /// `[vr] camera_*`, `head_pose` and `flat_quad`: the headset's view on the title's camera.
    pub camera_fov: crate::stereo::CameraFov,
    /// Added on each side of the eyes' width, degrees.
    pub camera_margin_deg: f32,
    pub head_pose: crate::stereo::HeadPose,
    pub camera_base: crate::stereo::CameraBase,
    pub flat_quad: bool,
    pub flat_depth: bool,
    pub flat_deg: f32,
    /// Metres the eyes are above where the title puts them.
    pub height_m: f32,
    /// Above 1 the world seems larger; 0 is 1.
    pub world_scale: f32,
    /// How much further than the player's hand the character's reaches; 0 is 1.
    pub reach: f32,
    /// How long the view comes back from black after a cut or a recentring; 0 never goes black.
    pub fade_ms: f32,
    /// The eyes' pictures only where the lenses show them, and their size against what the runtime asks for.
    pub lens_mask: bool,
    pub eye_scale: f32,
    /// How much of the eyes' height is drawn and shown, degrees; 0 is all of it.
    pub view_deg: f32,
    pub eye_density: f32,
    pub eye_compare_s: f32,
    /// Tests on a simulated headset: with a Steam Frame's eyes.
    pub test_lens: bool,
    pub pacing: crate::stereo::Pacing,
    /// `[vr] steady`: an even number of refreshes per pair where the title makes about half the rate.
    pub steady: bool,
    /// `[vr] frame_trace`.
    pub vr_trace: bool,
    pub vr_play: VrPlay,
}

impl Settings {
    /// With `reference`, everything off that makes a picture from another one, whatever config.toml or the menu says.
    pub fn as_reference(mut self) -> Self {
        if self.stereo3 {
            self.reference = true;
            self.reference_hold = 1.0;
        }
        if self.reference {
            self.inset &= self.stereo3;
            self.late_split_holes = crate::stereo::LateSplitHoles::Fill;
            self.look_beside_mm = 0.0;
            // The headset's own.
            self.late_split_ipd_mm = 0.0;
            self.eye_compare_s = 0.0;
            self.fade_ms = 0.0;
            // The presents drive the headset: the pacer's thread releases images by itself.
            self.pacing = crate::stereo::Pacing::Title;
            self.vr_play.scope_lens = false;
            self.vr_play.blink = false;
        }
        self
    }
}

/// `[vr] controllers`, `aim` and what goes with them: playing with the headset's controllers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VrPlay {
    pub controllers: bool,
    pub aim: crate::stereo::Aim,
    pub left_handed: bool,
    pub turn_snap_deg: f32,
    pub turn_speed_deg: f32,
    pub walk_by_head: bool,
    pub aim_pitch_deg: f32,
    pub aim_yaw_deg: f32,
    pub aim_help: f32,
    pub aim_help_all: bool,
    pub aim_dot: bool,
    /// How strongly the aim is steadied, 0 to 3; and more the more the title enlarges what is aimed at.
    pub aim_steady: f32,
    pub aim_lock: bool,
    /// A scope's picture is a lens before the eye in the 3D world, not a flat panel.
    pub scope_lens: bool,
    /// How far away that lens hangs, metres; as wide from the eye at any distance.
    pub scope_away_m: f32,
    /// The player's own rounds leave the drawn muzzle along the drawn barrel.
    pub barrel_rounds: bool,
    /// How often a second the world around that lens is drawn again; 0 only when the head moves.
    pub scope_world_hz: f32,
    pub two_handed: bool,
    pub holsters: bool,
    pub wheel_by_hand: bool,
    pub turn_shade: f32,
    pub first_person_start: bool,
    /// The width of the title's interface in the headset, degrees; 0 leaves it out.
    pub interface_deg: f32,
    /// The hand aims only with a finger on its trigger; else the head does.
    pub trigger_ready: bool,
    /// The player's own arms are drawn at the controllers, in first person on foot.
    pub arms: bool,
    /// The look is led in a vehicle's seat too.
    pub vehicle_aim: bool,
    /// How far the hands turn a car's wheel for full lock, degrees; 0 leaves steering to the stick.
    pub steer_deg: f32,
    /// Kneeling presses the title's crouch.
    pub kneel: bool,
    /// Swinging an empty hand presses the title's melee.
    pub punch: bool,
    /// The free hand takes a magazine from the belt to the gun: the title reloads.
    pub reload_hand: bool,
    /// The gun raised to an eye aims down the title's sights, and a scope's picture is shown flat.
    pub sight: bool,
    /// The arms do not take the animation's unrest.
    pub arms_calm: bool,
    /// The view stays over the body while the character moves its head.
    pub steady_view: bool,
    /// The character walks after the wearer's own steps in the room.
    pub roomscale: bool,
    /// Closes the view while the title's camera moves by itself (falls, vaults, seat changes).
    pub blink: bool,
    /// Limits how fast stairs and kerbs lift the camera base on foot.
    pub smooth_steps: bool,
    /// Detects looking at the back of the left hand like a watch.
    pub wrist_card: bool,
    /// Uses calibrated hand-interaction haptic pulse strengths.
    pub hand_haptics: bool,
    /// Logs where the eyes look (`XR_EXT_eye_gaze_interaction`).
    pub gaze_log: bool,
    /// The gun hand's trigger fires at the weapon's own break.
    pub trigger_break: bool,
    /// The title's haptic track and trigger effects on the controllers, not only its two motors.
    pub fine_haptics: bool,
    /// The controllers' batteries at the panel's lower corners.
    pub battery: bool,
}

static SETTINGS: Installed<Settings> = Installed::new();

pub fn install(settings: Settings) {
    SETTINGS.install(settings);
}

/// What [`change`] made of the installed ones; null before the first change.
static CHANGED: AtomicPtr<Settings> = AtomicPtr::new(std::ptr::null_mut());

pub fn settings() -> &'static Settings {
    // SAFETY: null, or a leaked `Settings` nobody writes to again.
    let changed = unsafe { CHANGED.load(Ordering::Acquire).as_ref() };
    changed.unwrap_or_else(|| SETTINGS.get_or_install(Settings::default))
}

/// Changes the settings of the run from now on: what a player picks in the menu. What was read once at the start stays.
/// Each change keeps the old ones, which others may still read: for a hand's picks, not for every frame.
pub fn change(with: impl FnOnce(&mut Settings)) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut next = settings().clone();
    with(&mut next);
    let next = next.as_reference();
    CHANGED.store(Box::into_raw(Box::new(next)), Ordering::Release);
}

#[cfg(test)]
mod stereo_tests {
    use super::*;

    #[test]
    fn only_stereo3_keeps_the_box_and_forces_one_frame_per_eye() {
        let base = Settings { reference: true, reference_hold: 6.0, inset: true, ..Default::default() };
        assert!(!base.clone().as_reference().inset);
        let s = Settings { reference: false, stereo3: true, ..base }.as_reference();
        assert!(s.reference && s.inset && s.reference_hold == 1.0);
    }
}
