//! VI-XR: two pictures per simulation tick, flat, no eye offset (kill tests K1 and K2).
//!
//! `[vr] two_pass` chooses how, and is off by default: with `off` nothing in this module is placed
//! and the title runs exactly as without it.
//!
//! - `freeze` (K1): every other title frame runs with the title's simulation clock frozen
//!   (seconds per tick 0), so each simulation tick is drawn twice. Port of egali's "Synced
//!   Sequential" stereo, egali larp-vr 9ead949, `apps/larp/src/hooks.rs` `ingame_ticking`
//!   (GPL-3.0-or-later); see THIRD-PARTY.md.
//! - `phases` (K2): the title's render-phase driver is called a second time after the first call
//!   returned, with the simulation run once. Ours.
//!
//! `[vr] two_pass_clock` (only with `freeze`): `off` leaves the live tick's clock as the title sets
//! it and logs the ratio of title time to wall time; `adaptive` is egali's controller, which scales
//! the live tick's seconds per tick so that ratio returns to 1.

use serde::{Deserialize, Serialize};

/// `[vr] two_pass`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TwoPass {
    #[default]
    Off,
    /// K1: every other title frame on a frozen simulation clock.
    Freeze,
    /// K2: the render-phase driver called twice per simulation tick.
    Phases,
}

pengvin_core::choices!(TwoPass {
    TwoPass::Off => "Off",
    TwoPass::Freeze => "Freeze",
    TwoPass::Phases => "Phases",
});

/// `[vr] two_pass_clock`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TwoPassClock {
    #[default]
    Off,
    /// egali's controller: the live tick's seconds per tick times a multiplier steered to a clock
    /// ratio of 1.
    Adaptive,
}

pengvin_core::choices!(TwoPassClock {
    TwoPassClock::Off => "Off",
    TwoPassClock::Adaptive => "Adaptive",
});

/// `[vr] late_split` (VI-XR E1): after the upscaler, show an eye made from the centre view by a
/// depth warp. Off by default: with `off` no pass is recorded and nothing changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LateSplit {
    #[default]
    Off,
    /// The right eye over the whole screen.
    Eye2,
    /// Both eyes, each squeezed into half the screen (left eye left).
    Sbs,
    /// The right and left eye alternating every 8 frames.
    Wiggle,
}

pengvin_core::choices!(LateSplit {
    LateSplit::Off => "Off",
    LateSplit::Eye2 => "Right eye",
    LateSplit::Sbs => "Side by side",
    LateSplit::Wiggle => "Wiggle",
});

/// `[vr] late_split_holes`: what the warp puts where no texel of the centre view lands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LateSplitHoles {
    /// The background beside the hole, moved by its own shift.
    #[default]
    Fill,
    /// Magenta, for counting holes in a screenshot.
    Mark,
    /// What earlier frames showed there, where they did; the rest as `Fill`.
    Remember,
    /// As `Remember`, with magenta for the rest.
    MarkUnknown,
    /// As `Fill`, with the depth each pixel was moved by over it: near red, far blue. Shows what has no depth of its own.
    Depth,
}

impl LateSplitHoles {
    pub fn remembers(self) -> bool {
        matches!(self, Self::Remember | Self::MarkUnknown)
    }
}

pengvin_core::choices!(LateSplitHoles {
    LateSplitHoles::Fill => "Fill",
    LateSplitHoles::Mark => "Mark",
    LateSplitHoles::Remember => "Remember",
    LateSplitHoles::MarkUnknown => "Mark unknown",
    LateSplitHoles::Depth => "Show depth",
});

/// `[vr] late_split_fill`: what is made up for a hole that nothing is known of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LateSplitFill {
    /// The background beside it, smeared along the rows.
    #[default]
    Smear,
    /// The background beside it, mirrored: its own detail.
    Mirror,
}

pengvin_core::choices!(LateSplitFill {
    LateSplitFill::Smear => "Smear",
    LateSplitFill::Mirror => "Mirror",
});

/// `[vr] debug_view`: what is painted over the eyes' pictures to see how they were made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugView {
    #[default]
    Off,
    /// Where each pixel is from: drawn for this eye, warped, remembered or made up.
    Draws,
    /// Outlines of the finer box, the near things, the drawn view and the panels, and a cross at the gaze.
    Bounds,
    Both,
}

impl DebugView {
    pub fn draws(self) -> bool {
        matches!(self, Self::Draws | Self::Both)
    }

    pub fn bounds(self) -> bool {
        matches!(self, Self::Bounds | Self::Both)
    }
}

pengvin_core::choices!(DebugView {
    DebugView::Off => "Off",
    DebugView::Draws => "Draws",
    DebugView::Bounds => "Bounds",
    DebugView::Both => "Both",
});

/// `[vr] camera_fov`: how wide the title's cameras see while a headset is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraFov {
    /// The title's own, or the pause menu's rows.
    #[default]
    Title,
    /// Both eyes' width, with the height the output's shape gives.
    Eyes,
    /// All of both eyes. With the head on the camera it is also pitched to the middle of their height.
    Whole,
    /// As `Whole`, but only what the lenses show of it: the corners of the eyes' pictures stay black. Lets a picture only
    /// about 1.25 times as wide as high hold everything.
    Lens,
}

pengvin_core::choices!(CameraFov {
    CameraFov::Title => "Title default",
    CameraFov::Eyes => "Both eyes' width",
    CameraFov::Whole => "All of both eyes",
    CameraFov::Lens => "All the lenses show",
});

/// `[vr] head_pose`: what of the head goes on the title's camera.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadPose {
    /// Nothing: the picture is fixed to the head.
    #[default]
    Off,
    /// Where it looks.
    Rotation,
    /// Where it looks and where it is.
    Full,
}

impl HeadPose {
    pub fn any(self) -> bool {
        self != Self::Off
    }
}

pengvin_core::choices!(HeadPose {
    HeadPose::Off => "Off",
    HeadPose::Rotation => "Rotation",
    HeadPose::Full => "Rotation and position",
});

/// `[vr] aim`: what leads the title's look, and with it the character and the gun, in first person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aim {
    /// The right stick, as with any pad.
    #[default]
    Title,
    /// Where the head looks.
    Head,
    /// The gun hand while a weapon is out, else the head.
    Hand,
}

pengvin_core::choices!(Aim {
    Aim::Title => "Right stick",
    Aim::Head => "Head",
    Aim::Hand => "Gun hand",
});

/// `[vr] pacing`: who runs the headset's frames.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pacing {
    /// Each present of the title is a frame of the headset, and waits for it.
    #[default]
    Title,
    /// A thread of its own at the headset's rate, showing the newest pair.
    Refresh,
}

pengvin_core::choices!(Pacing {
    Pacing::Title => "The title's frames",
    Pacing::Refresh => "The headset's refresh",
});

/// `[vr] camera_base`: what of the title's camera the head is added to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraBase {
    /// Its heading: a level horizon.
    #[default]
    Level,
    /// Its heading and pitch.
    Pitch,
    /// All of it, with roll.
    Full,
}

pengvin_core::choices!(CameraBase {
    CameraBase::Level => "Level horizon",
    CameraBase::Pitch => "Heading and pitch",
    CameraBase::Full => "Whole camera",
});
