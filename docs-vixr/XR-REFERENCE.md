# The reference picture (`vr.reference`)

To see what the title looks like when nothing is saved, not to play: both eyes get the title's own picture, at a few pairs a second.

## How a pair is made
1. The title's camera stands at the left eye for `vr.reference_hold` title frames (default 6), then as long at the right one
   (`head::in_turn`, `vr_camera.rs`). The eye distance is the headset's own.
2. Only the last frame of each stay is shown: by then the title's upscaler has settled on that eye. Its one history serves both
   eyes; the title's motion vectors know the camera's step of an eye distance.
3. The left eye's image waits until the right one's is there. Then both go to the headset at once. In between the last whole
   pair is shown again, with the interface and the dot live.
4. Each eye is submitted with the pose it was drawn from. The runtime alone turns it to the newest head.
5. `vr.reference_still` (default on, needs a hold of 4): the title's clock stands from the left eye's shown frame to the
   right's (`vr_clock.rs`), so both eyes see the same moment. The world makes up for it while the camera is at the left eye, in
   steps of at most the title's own 1/15 s; below about 30 title frames a second it runs slower than life.

## What is off, whatever config.toml or the menu says (`Settings::as_reference`)
The depth warp from one picture to two eyes, hole filling and the background memory, the sharp box, the lens around a scope (a
scope is on the flat screen), the closing at jumps, the pacer thread. The eye pass still fits the title's picture to the lens (one
resampling, no depth).

## Settings
| key | default | |
|---|---|---|
| `vr.reference` | false | the mode |
| `vr.reference_hold` | 6 | title frames an eye, 1 to 32; in the VR tab |
| `vr.reference_still` | true | both eyes the same moment; in the VR tab |
| `vr.view_deg`, `display.output`, `display.upscaler_quality` | | how fine: pixels drawn over degrees |
| `vr.eye_density` | | the eye images, pixels a degree; above the upscaled picture's nothing is gained |

Log: `vr.reference: the title draws` (at every change: drawn size and `drawn_px_per_deg`), `vr.reference: per second` (title
frames and shown ones for each eye, pairs a second, the time between the two eyes' heads).
