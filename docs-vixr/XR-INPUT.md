# Playing with the headset's controllers

The controllers are the title's gamepad, the gun follows the hand, and the title's menus and HUD hang on a panel in
the headset. All the controllers have, the full binding table and how to change it: [XR-CONTROLLERS.md](XR-CONTROLLERS.md).
Everything is off by default. What was measured is under [Checked](#checked).

## Settings (`[vr]`, all need `openxr = "on"`)

| Setting | Default | What |
|---|---|---|
| `controllers` | false | the controllers as the gamepad |
| `aim` | `title` | `hand`: the gun hand aims in first person. `head`: the head does. `title`: the right stick does |
| `interface_deg` | 0 | width of the panel with menus and HUD; 0 leaves it out. 64 reads well |
| `turn_snap_deg` | 0 | turn in steps of this many degrees; 0 turns smoothly |
| `turn_speed_deg` | 120 | smooth turning at full stick, degrees a second |
| `turn_shade` | 0 | how dark the edge gets while turning smoothly, 0 to 1 |
| `walk_by_head` | true | left stick ahead walks where the head looks, not where the gun points |
| `aim_dot` | false | a small dot where the title aims, in place of its crosshair; a third as large once the gun is up or the title aims, less by its zoom, and gone as an eye comes to the sights |
| `aim_steady` | 1 | takes the tremor out of the gun hand, 0 to 3 |
| `aim_lock` | true | steadier the more the title zooms |
| `scope_lens` | true | a scope's picture is a lens in the 3D world |
| `scope_away_m` | 6 | how far away that lens hangs, always as large |
| `barrel_rounds` | true | the player's rounds leave the drawn gun along its barrel |
| `scope_world_hz` | 3 | how often that world is drawn again; 0 only when the head moves |
| `aim_pitch_deg` | 0 | tilts the gun against the controller |
| `aim_yaw_deg` | 0 | turns it sideways, positive to the left; "Fit the gun to my hand" in the VR tab measures both |
| `aim_help` | 0.5 | how much slower than the hand the gun goes near someone who fights the player, 0 to 0.9; never more than 1.5 degrees off the hand |
| `aim_help_all` | false | also near people who do not |
| `two_handed` | true | gripping with the other hand turns a long gun and steadies a pistol |
| `wheel_by_hand` | false | with a wheel open, the gun hand moved 10 cm points at a slot |
| `holsters` | false | gripping at hip or shoulder: short takes the gun out or away, held opens the wheel |
| `left_handed` | false | the left hand has the gun; triggers and shoulders change sides |
| `first_person_start` | false | steps View to first person once, when play begins |

`aim = "hand"` or `"head"` also needs `head_pose` and `late_split = "sbs"` ([XR-CAMERA.md](XR-CAMERA.md)), and
`title.first_person = true` for first person to exist at all. It works on foot in first person. In third person and in
vehicles the right stick turns the title's camera as on any pad, and the head looks round on top of that.

## Bindings

| Control | Title's pad | Differs when |
|---|---|---|
| left stick, press | left stick, press | on foot with `aim`: turned by the head (`walk_by_head`) |
| right stick | right stick | on foot with `aim`: left and right turn the body |
| right stick press | the same | |
| triggers | LT aims, RT fires | left-handed: swapped |
| bumpers (Frame), else grips | LB, RB | left-handed: swapped |
| A B X Y | A B X Y | |
| D-pad (Frame) | D-pad | controllers without one: right stick up and down, on foot with `aim` |
| View | View (camera, map when held) | |
| Menu | Menu, when let go | held 0.7 s: recentre |
| View and Menu, 2 s | ends the title | as with any pad |

Profiles asked for: Steam Frame controllers (through their extension), Touch, Index and the simple controller. The
runtime picks; `vr.input: controllers in use` names it.

## How the aim works

The title turns the player's look by a small amount each update. PengVIn's mouse look already adds to that amount
(`rico::turn`); the same hook now asks who leads:

```text
B            the body's heading in the title's world. Only the stick turns it (and a recentre re-reads the head).
picture      B + head                 the camera hook draws from B instead of the title's camera
title's look B + hand                 turn of this update = wanted look - look now
```

- The hand's line starts at the hand, not at the eye. The look is pointed at where that line is 12 m out.
- The gun, the bullets, the crosshair and the arms are the title's own and follow its look. Nothing in the title's
  weapon code is changed. The picture does not turn with the hand.
- First person has a look state of its own, apart from third person's: the hook leads the one the view uses.
- A camera more than 0.5 rad from the look is another one (a cut scene, the idle camera): drawn as it is.
- The title's idle camera cuts in after a minute without the pad. While the head or a hand moves, the pad gives a
  short right-stick push every 8 s; the hook takes the resulting turn out again.

## The panel

The title presents its interface as a picture of its own. The bytes are copied into a swapchain that names them sRGB,
and shown as a see-through quad 2 m ahead of where the head was; it glides after the head beyond 29 degrees or 35 cm.
Menus and loading screens hang in the same place as their background (`flat_quad`). While the hand aims, the middle of
the picture (a square a tenth of its height, where the title draws its crosshair) hangs on the line of aim instead, or is
left out when `aim_dot` has a mark of its own there.

## Log lines, once a second

- `vr.input`: syncs, `active`, hands `located`, raw buttons, triggers, sticks.
- `vr.play`: `lead` (Hand, BothHands, Head), `hand_deg` wanted, `look_deg` the title's, `camera_deg` as drawn from,
  `miss_deg` (look against what was asked the update before), `lag_deg` (camera against look), `body_deg`,
  `other_cameras`, `wheel`, `nudges`.

## Checked

With scripted controllers and head on the real runtime and headset, nobody wearing it, 40 title frames a second:

- Look and drawn camera against the wanted look: under 0.001 degrees, at six hand angles. Turning the head 40 degrees
  leaves the aim alone; turning the hand leaves the picture alone.
- Three pistol shots at the ground: marks around the dot, their middle about 0.5 degrees from it.
- By buttons alone: out of the main menu, pause menu, map, wheel with the stick, phone, reload, getting into a car and out.
- Holster: a tap draws, a hold opens the wheel; the hand moved right picked the slot on the right. Left-handed aiming.
- Walking goes where the head looks. Smooth turning; steps of 30 degrees, one a push. 100 s without a button: the idle camera stayed away.

Not checked: a person holding real controllers, the grip's angle in the hand (`aim_pitch_deg`), two-handed aiming beyond
its taking over, the title's crosshair on the line of aim (none was drawn).

## Known gaps

- After loading, the title shows the player from outside until the first input; the stick turns that camera, not the body.
- The arms are the title's: they aim with the hand but do not sit where the hand is, and an unaimed gun is held as the
  title holds it. A shot starts at the title's muzzle.
- What the title picks to interact with (a car door, a person) goes by its look, so by the hand; with `trigger_ready` by
  the head while no finger is on the trigger.
- Vehicles: no aiming by hand; the right stick looks round as on a pad.
- The title fades to black on its interface: in the headset that is a black panel, not a black view.
- Translucent parts of the panel blend in linear light, a little darker than on the monitor.
- The view turns about the title's eye, not about the wearer's place in the room.
- No height setting; `head_pose = "full"` keeps the real changes in height.
- `holsters`: the places are those of a generic adult and take any weapon.

## Files

`pengvin-xr`: `input.rs` (action set, profiles, haptics), `interface.rs` (panel), `overlay.rs` (dot, dark edge).
`vixr-core`: `motion/steer.rs`, `interact/vr_pad.rs`, `comfort/follow.rs`. `vixr-play`: joins them to the title.
A session takes its action sets once: a second set (gaze) must join the attach in `Input::new` and the sync call.
