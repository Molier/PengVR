# The Steam Frame controllers, whole

What the controllers have, what SteamVR gives an app of it, what each control does in the title and how to change that.
How aiming, turning and the panel work: [XR-INPUT.md](XR-INPUT.md).

## What they have and what arrives

Profile `/interaction_profiles/valve/frame_controller_valve`, through `XR_VALVE_frame_controller_interaction`. Paths are
under `/user/hand/left|right`. "Before" is the first version of the controller input, "now" is this one.

| Control | Path, type | Delivered | Before | Now |
|---|---|---|---|---|
| A B X Y, Menu (right hand) | `input/{a,b,x,y,menu}/click` bool | yes | yes | yes |
| D-pad, View (left hand) | `input/{dpad_up,dpad_down,dpad_left,dpad_right,view}/click` bool | yes | yes | yes |
| Touch on each of these ten | `.../touch` bool | yes | no | read, logged |
| Bumpers | `input/bumper/click` bool (`shoulder` is taken as another name) | yes | yes | yes |
| Touch on the bumpers | `input/bumper/touch` bool | yes | no | read, logged |
| Triggers | `input/trigger/value` float | yes | yes | yes |
| Trigger's end stop | `input/trigger/click` bool | yes | no | a full pull, whatever the axis says |
| Finger on the trigger | `input/trigger/touch` bool | yes | no | the gun follows the hand or not |
| Grips | `input/squeeze/value` float | yes | over 0.5 | with separate points for taking hold and letting go |
| Grip's end stop, touch | `input/squeeze/click`, `/touch` bool | yes | no | a full grip; read, logged |
| Sticks | `input/thumbstick` vec2 (also `/x`, `/y`) | yes | yes | yes |
| Stick press | `input/thumbstick/click` bool | yes | yes | yes |
| Touch on the sticks | `input/thumbstick/touch` bool | yes | no | read, logged |
| System button | `input/system/touch` bool | touch yes; the press is SteamVR's own | no | touch read, logged |
| Hand's poses | `input/{grip,aim}/pose` | yes | yes | yes |
| Other poses | `input/{palm_ext,pinch_ext,poke_ext}/pose` | yes | no | no: grip and aim say the same |
| Vibration | `output/haptic`: strength, frequency, length | yes | strength only | all three |
| Battery | `XR_EXT_interaction_profile_battery_state_display`: level, charging | yes | no | under the panel |
| Finger joints | `XR_EXT_hand_tracking`, source "controller" | a tracker is made and names the controller; joints not seen, the controllers were asleep | no | no: for drawn hands later |
| Gaze (headset) | `XR_EXT_eye_gaze_interaction` | the system says yes | no | no: needs its own set of actions |
| Thumb rest | `input/thumbrest/{touch,force}` | **refused** | | |
| Force on grip and trigger | `input/{squeeze,trigger}/force` | **refused** | | |
| Finger near the trigger, grip | `input/{squeeze,trigger}/proximity` | **refused** | | |
| Motors apart, waveforms | `output/haptic_trigger`, `haptic_thumb`; any extension for sampled or shaped haptics | **refused**; no such extension offered | | |

"Delivered" is what the runtime (SteamVR/OpenXR 2.19.7 on Linux) did in a probe of 2026-12-22: it took the path and named
a source on the real controller for it (`xrEnumerateBoundSourcesForAction`). The controllers lay still and asleep, so live
values from a real hand have not been seen; the title was driven with scripted values in the same actions.

### Sources

- The probe itself: every line above marked delivered or refused.
- SteamVR's `drivers/frame_controller/resources/input/frame_controller_profile.json`: the parts of the controller. The thumb
  rest is in it, marked `InputValueVisibility_SteamVRInternal`: known to SteamVR, kept from apps.
- Valve, Steam Frame input: <https://partner.steamgames.com/doc/steamhardware/steamframe/input>, and for own engines
  <https://partner.steamgames.com/doc/steamframe/engines/custom>.
- Khronos, batteries: <https://registry.khronos.org/OpenXR/specs/1.1/man/html/XR_EXT_interaction_profile_battery_state_display.html>.
  The Frame's own extension was not in the Khronos registry when this was written.
- Not known: whether the motors follow the frequency asked for. SteamVR passes it on (inferred from its log text); nobody
  has felt it.

## Settings (`[vr]`)

All need `controllers = true`. Without them the controllers work as [XR-INPUT.md](XR-INPUT.md) says.

| Setting | Default | What |
|---|---|---|
| `arms` | false | the player's own arms and the gun are drawn at the controllers: `XR-ARMS.md` |
| `vehicle_aim` | false | aims from a vehicle's seat as on foot, in first person: the view is the car's heading with the head on top, the gun follows the hand while right bumper shoots and for 2 s after, and the head otherwise. In a seat the title's look counts from the car, not from north; nothing is led until its camera has shown that. The right stick does not look around then |
| `steer_deg` | 90 | in a vehicle, both grips take hold of a wheel in the air; turned this far (15 to 180) it is at full lock. One hand may let go; the stick wins when pushed. Do not bind the grips in a vehicle then |
| `kneel` | false | going down 30 cm presses crouch, coming up to 20 cm presses it again; the title's own drop is taken out of the view, so it goes down as far as the head |
| `sight` | true | the gun held before an eye (the eye within 5.5 cm of the line of its sights, 5 to 125 cm behind the hand) presses the title's aim until it leaves; a scope's view is a round lens in the 3D world (`scope_lens`; off: the flat panel) |
| `steady` | false | shows pairs at an even number of the headset's refreshes, about half its rate: the hands and the world move evenly instead of two refreshes, then one |
| `reach` | 1.0 | how much longer or shorter the character's reach is than the wearer's; the calibration sets it |
| `reload_hand` | false | with a gun out: the other hand's grip closed at the belt (30 cm or more below the gun hand) or over its own shoulder and brought to the gun within 4 s presses X, which reloads |
| `arms_calm` | false | with `arms`: the shoulders hang under the headset, the elbows do not flip, only what is worn on a wrist goes with it: `XR-PORTS.md` |
| `steady_view` | false | in first person on foot, the view stays over the body while the character bends and bobs: `XR-PORTS.md` |
| `roomscale` | false | in first person on foot, a step of more than 30 cm in the room walks the character there: `XR-PORTS.md` |
| `punch` | false | without a weapon, a swing of a hand ahead at 2.2 m/s or more presses melee, at most every 0.65 s |
| `gaze_log` | false | writes once a second how far the eyes looked each way, where the runtime tracks them |
| `trigger_ready` | false | with `aim = "hand"`: the gun follows the hand while a finger rests on its trigger or the title aims, and for 0.7 s after; otherwise the look follows the head |
| `trigger_break` | false | the gun's trigger fires where the title puts that weapon's resistance, and has to come back before the next shot |
| `fine_haptics` | false | the title's haptic track and trigger effects, by hand, with strength and pitch |
| `battery` | false | both batteries under the panel, in menus and wheels and when one is under 20 % (needs `interface_deg`) |
| `[vr.bindings]` | empty | changes to the table below |

## The VR tab, and the calibration

With `openxr` the title's own settings menu has a **VR** tab. Its rows work at once and are kept in the `[vr]` table of
`config.toml`; a row given on the command line with `--set` can be changed there too, for that run.

*Calibrate*: stand up straight, hold both arms out to the sides, and wait for the long buzz. It counts four seconds down
with short buzzes, then measures for one. From the height of the eyes over the floor and the distance between the hands it
sets `world_scale` (the wearer's eyes are as high as the character's) and `reach` (so are the hands as far out), puts
`height_m` back to 0 and recentres. A headset on a table, or arms that hang, are refused, and it says why.
`vr.calibrate: measured` in the log has the numbers. The method is vivr's (`THIRD-PARTY.md`).

## Bindings

The left hand has the D-pad, the right hand the four face buttons: together a whole gamepad, so every control sends its
own namesake, nothing needs a chord and nothing is sent by two controls. What the title does with each:

| Control | On foot | Aiming, where different | Vehicle | Wheel open | Phone, menus |
|---|---|---|---|---|---|
| left stick | move, where the head looks | | turn | | move |
| left stick press | run | | horn, nitrous | | |
| right stick | turns the body (`aim`), else look | | look | points at a slot | map, scroll |
| right stick press | look behind | zoom, throw path | look behind | | |
| left trigger | aim, interact | | brake, reverse | | |
| right trigger | shoot | | accelerate | | |
| left bumper | holster; held: the wheel | | the same | let go: takes the slot | page |
| right bumper | cover | | shoot | weapons or items | page |
| A | jump, climb | | handbrake | | select |
| B | crouch | | headlights | | back |
| X | melee | | melee | first item | reminders, as shown |
| Y | interact | quick swap | get out | second item | as shown |
| D-pad up | phone | scope closer | phone | | move |
| D-pad left | radio | other shoulder | indicate left | | move |
| D-pad down | objective, minimap | scope wider | objective, minimap | | move |
| D-pad right | explosives; held: partner | explosives | indicate right | | move |
| View | map, camera | | map, camera | | |
| Menu, let go | pause | | pause | | leaves |
| Menu, held 0.7 s | recentres the headset | | the same | the same | the same |
| left grip | on the gun: aims with both hands (`two_handed`) | | nothing | nothing | nothing |
| right grip | hip or shoulder: draws; held: the wheel (`holsters`) | | nothing | nothing | nothing |

The functions are what the title's own Settings, Control Scheme (Default) lists; the wheel's and the phone's are the
prompts it shows. That screen has aircraft, bicycle, swimming, melee and parachute too, on the same controls, so they come
along. Left-handed: triggers, bumpers and grips change sides, after the table.

The grips send nothing of their own because a hand that holds a controller closes on them by itself. They are the place
for what the title otherwise wants as two presses at once, such as its special ability (both sticks pressed) or the item
wheel (right bumper and D-pad down).

### Changing them

```toml
[vr.bindings]
left_grip = "right_bumper"      # in every mode
"vehicle.left_grip" = "a"       # in one mode; wins over the line above
"foot.left_grip" = "left_stick+right_stick"   # both at once
"menu.y" = "none"
right_stick = "recentre"
```

Or for one start: `--set vr.bindings.vehicle.left_grip=a`.

- Controls: `menu view a b x y up down left right left_bumper right_bumper left_stick right_stick left_trigger
  right_trigger left_grip right_grip` (`left_stick`, `right_stick`: the press).
- They send any of these except the grips, several with `+` between them, `recentre`, or `none`. Another name is refused at
  the start with the list.
- Modes: `foot`, `wheel`, `vehicle`, `phone` (on foot or driving), `menu`.
- A control keeps the meaning it was pressed with until it is let go.
- An analogue control sent as a button presses above 0.55 and lets go below 0.35.
- Bindings change what is sent. Two-handed aiming and holsters read the grips themselves, whatever the grips send.

## What the extras do

- **Finger on the trigger** (`trigger_ready`). Finger off: gun down, the look and with it doors, people and cars follow the
  head. Finger on: the hand has the gun. Controllers that do not feel fingers keep the hand in the lead.
- **The trigger's wall** (`trigger_break`). The title sends every weapon's resistance for a DualSense, also when the pad is
  another one. For a pistol it is a wall (`Weapon { start: 2, end: 6 }` of 9): the pull goes to the title as nothing before
  the wall and as a full pull behind it, with a click in the hand. Where the title sets no wall, the pull goes through as is.
- **Haptics** (`fine_haptics`). The title mixes a haptic track for the DualSense's voice coils, left and right. It is read
  while it plays: strength is the wave's peak, pitch its zero crossings; above 320 Hz it is a crack without a pitch and goes
  out at the controller's own. With the gun in one hand that hand gets the stronger side and the other a third of its own.
  A trigger that shakes in the title shakes that hand. The two rumble motors count too, at 60 and 170 Hz.
- **Grip** as an axis: taken above 0.55 and let go below 0.35, so a hold does not flutter.
- **Battery**: read every ten seconds.

## Checked

In the title on the real runtime and headset, with scripted controllers (`vr-dev`), nobody holding them:

- All 20 touches arrive, each at its own bit; every button, the D-pad, both bumpers and stick presses arrive and go out as
  the same button of the pad. On foot, wheel, vehicle, phone and menu are told apart; the phone 0.2 s after it comes up.
- The pistol: the title gave the trigger a wall as soon as it was out; three slow pulls gave three clicks (220 Hz, 14 ms) and
  three shots, each with the title's own track after it (0.73 at 224 Hz on the gun hand, 0.21 on the other).
- Driving: the track differs between left and right, up to full strength.
- Finger on the trigger: the hand leads; finger off: the head leads again.
- The grip as an axis: 0.5 does not take hold, 0.7 does, 0.45 still holds, 0.2 lets go.
- Bindings from the command line: the left grip got into a car (Y) and sent A in it; bound to two controls it pressed both
  sticks at once.
- Left-handed: the left hand's finger gives it the lead and its 25 degrees arrive as 24.94; the right hand's finger does not;
  the right bumper opens the wheel.
- Batteries: a low one alone during play, both under the pause menu, as the headset's own panels showed them.

For some seconds after loading the title takes few buttons: no wheel, no phone.

Not checked: a real hand. That goes for the live values, how any of the vibration feels, whether the motors follow the
frequency, whether a wall in the middle of the pull feels right, and whether fingers rest on the trigger more than they should.

## Files

`pengvin-xr`: `input.rs` (actions, profiles, haptics, batteries), `overlay.rs` (battery marks). `vixr-core`:
`interact/bindings.rs`, `haptics.rs` (`Wave`), `motion/trigger.rs`. `vixr-play`: `lib.rs`, `feel.rs`. PengVIn's own files:
`haptics.rs` (the tap), `pad_effects.rs` (the triggers as the title set them), `settings.rs`.
