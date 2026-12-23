# Gameplay taken from other VR mods

What `VI-XR` took from other mods rather than wrote again: where from, which setting, how far it is proven. Licences and commits: `THIRD-PARTY.md`.

| Feature | Setting | Source | Where | State |
|---|---|---|---|---|
| The view stays over the body while the character bends and bobs | `steady_view` | jokinclown1/gta6-vr-mod `va_step` | `vixr-core/comfort/steady_view.rs`, `apps/pengvin/src/vr_place.rs` | unit tests; seen in the title on a simulated headset |
| The character walks after the wearer's own steps | `roomscale` | jokinclown1/gta6-vr-mod `rs_step`, `rs_learn` | `vixr-core/comfort/roomscale.rs`, `vixr-play/place.rs` | unit tests; not seen in the title |
| Shoulders under the headset, elbows that do not flip | `arms_calm` | jokinclown1/gta6-vr-mod `aw_apply`, `tq_step` | `vixr-core/motion/arm_calm.rs` | unit tests; seen in the title on a simulated headset |
| Only what is really worn on a wrist goes with it | `arms_calm` | bvrmods/larp-vr `Votes` | `vixr-core/motion/arm_calm.rs` | unit tests; not seen in the title |
| A gun keeps one hold in the hand, whatever the animation does | `arms` | jokinclown1/gta6-vr-mod `gh_ffq`, egali/larp-vr `place_with_anim_body` | `vixr-core/motion/arm_rig.rs` | unit tests; seen in the title on a simulated headset |
| The left hand takes the gun where the animation has it | `two_handed` | REFramework `RE8VR.cpp` | `vixr-core/motion/arm_rig.rs`, `apps/pengvin/src/vr_arms.rs` | unit tests; seen in the title on a simulated headset |
| The picture from the aiming eye while the gun is before it | `sight` | jokinclown1/gta6-vr-mod `bs_frame` | `vixr-play/lib.rs`, `apps/pengvin/src/vr_camera.rs` | seen in the title on a simulated headset |
| The gun hand's tremor kept out of the aim, more so the more the title zooms | `aim_steady`, `aim_lock` | cyberpunk-vr-port `hand_filter.rs`; half the cut-off with both hands: Amusingdock25/larp-roomscale-vr `smooth_dir`; less prediction for a slow hand: ours | `vixr-core/motion/gun_hold.rs` | unit tests; simulated headset with a trembling hand |
| The other hand turns a long gun from where it took hold, and only steadies a pistol | `two_handed` | cyberpunk-vr-port `two_hand.rs` | `vixr-core/motion/gun_hold.rs` | unit tests; simulated headset |
| A scope as a round lens on the line of aim, the 3D world around it | `scope_lens` | the idea: cyberpunk-vr-port `optics.rs`; two views in turn from one camera: ours | `apps/pengvin/src/vr_camera.rs`, `pengvin-xr/present.rs`, `pengvin-xr/overlay.rs` | seen on the simulated headset: world clean, round in the lens's middle, 43 to 45 pictures a second |
| The aim's mark at the distance of what is aimed at | `aim_dot` | ours | `pengvin-vk/vk/swapchain/xr.rs`, `pengvin-xr/overlay.rs` | seen on the simulated headset: right on a wall and on the ground; 12 m when the aim is outside the picture |
| A scope or binoculars on the flat panel at their own zoom | `sight` | jokinclown1/gta6-vr-mod `bino0` | `apps/pengvin/src/vr_camera.rs`, `pengvin-vk/vk/swapchain/xr.rs` | unit test; a scope seen in the title on a simulated headset, binoculars not |
| The phone and a magazine go with the hand that holds them | `arms` | ours | `apps/pengvin/src/vr_arms.rs` | seen in the title on a simulated headset |
| A round kicks the drawn gun, by the kind of gun | `arms` | numbers from Half-Life: Alyx; the round from jokinclown1/gta6-vr-mod `hk_fireinfo` | `apps/pengvin/src/vr_shots.rs` | unit tests; seen in the title on a simulated headset |
| The own body stands under the wearer's head, its neck behind the eyes when they look down | `arms_calm` | jokinclown1/gta6-vr-mod `bs20_neck`, `bs20_obj` | `vixr-core/comfort/own_body.rs`, `apps/pengvin/src/vr_arms.rs` | unit tests; seen in the title on a simulated headset |
| Sleeves go with the drawn arm | `arms_calm` | jokinclown1/gta6-vr-mod `cl71_learn` | `vixr-core/motion/sleeves.rs` | unit test; seen in the title on a simulated headset |
| The player's rounds leave the drawn muzzle along the drawn barrel, and no aim assist bends them | `barrel_rounds` | jokinclown1/gta6-vr-mod `bs88_shot`, `bs90_start`, `ab21_install` | `apps/pengvin/src/vr_shots.rs` | unit tests; seen in the title on a simulated headset: aimed 0.0 to 0.36 degrees off the drawn barrel, right and left-handed; the assist left out not met yet (nobody near) |
| How long a gun's turn and place are smoothed, by its class | `aim_steady` | times read in Titanfall 2 VR (closed; numbers only) | `vixr-core/motion/gun_hold.rs` | unit tests; seen in the title on a simulated headset |
| Aiming by an eye behind the sights: how far beside, behind and turned away | `sight` | the same | `vixr-core/interact/ads.rs` | unit tests; seen in the title on a simulated headset |
| The index finger lies along the gun off the trigger and closes with it | `arms` | the title's own aiming and carrying hands, kept (ours); angles from Half-Life: Alyx; the rule from vilaherba-design/gta6-vr `fingers.rs` | `vixr-core/motion/trigger_finger.rs` | unit tests; seen in the title on a simulated headset |
| A gun's aimed hold is kept from run to run | `arms` | ours | `apps/pengvin/src/vr_grips.rs` | unit tests; seen in the title on a simulated headset |
| A gun never aimed before starts in the palm; how five kinds are aimed is known from the start | `arms` | ours, measured in the title | `apps/pengvin/src/vr_grips.rs` | unit tests; seen in the title on a simulated headset with the real controller's grip offset |
| The gun turned in the hand to how the wearer holds one, measured with the eyes closed | `aim_pitch_deg`, `aim_yaw_deg` | ours; the countdown as the other calibration | `vixr-play/calibrate.rs`, `vixr-core/motion/aim_help.rs` | unit tests; seen in the title on a simulated headset with the real controller's grip offset |
| Near someone who fights the player the gun goes slower than the hand | `aim_help` | Valve's source-sdk-2013 (`GetAutoaimScore`, `AutoaimDeflection`; rules and numbers) | `vixr-core/motion/aim_help.rs`, `pengvin-runtime/vr_people.rs` | unit tests; in the title people are found, the slowing itself not yet seen |
| The other hand closes round an aimed pistol without its grip held | `two_handed` | ours | `vixr-play/lib.rs`, `apps/pengvin/src/vr_arms.rs` | seen in the title on a simulated headset |
| A small red dot in the glass of a pistol's red-dot sight, only for an eye behind it, far away on the barrel's line | `sight` | the behaviour of Titanfall 2 VR and Half-Life: Alyx (closed; behaviour only) | `vixr-core/interact/ads.rs` `behind_glass`, `pengvin-xr/overlay.rs` | unit tests; not yet seen in the title |
| Both grips on a car's wheel steer it; the stick steers without them | `steer_deg` 90 | the title's measured steering curve: Amusingdock25/larp-roomscale-vr `steer.rs` | `vixr-core/motion/wheel.rs`, `vixr-play/lib.rs` | unit tests; seen in the title on a simulated headset: 60 degrees turned the car 44 degrees in 2.5 s |
| In a seat the head turns the title's look and the hand only while it shoots | `vehicle_aim` | ours | `vixr-play/lib.rs` | unit tests; the head's part seen in the title on a simulated headset |
| No reload that was not asked for | `reload_hand` | jokinclown1/gta6-vr-mod `hk_rt` | `apps/pengvin/src/vr_shots.rs` | seen in the title on a simulated headset |

## Gunplay

Iron sights do not zoom the headset's view: a picture that grows while the head stays still makes people sick, and the
donor's testers asked for it to go. A scope does, on the flat panel: in the eyes its picture would be a window as small as
its angle, which magnifies nothing. With `scope_lens` it is a round lens 40 degrees across on the line of aim instead.
The world around it is drawn again `scope_world_hz` times a second and when the head moves, for a change of view costs the
title about 50 ms; between, the runtime keeps it in its place. That needs `pacing = "title"`. The title draws no
crosshair in a scope, so our dot is in its middle. Two hands on a pistol make its kick smaller.

There is one mark at a time: with `aim_dot` a small dot in place of the title's crosshair, without it the crosshair; none
with the gun's own sights at an eye or with an empty hand.

The runtime guesses the hands ahead of time by their speed, which makes a tremor larger. So a slow hand is taken as it is and
only a fast one ahead, and what is left goes through a One-Euro filter whose cut-off falls with the zoom. `vr.aim: shake of
the gun hand per second` has the tremor of the hand (`now`), of the guess (`ahead`) and of the gun (`held`), degrees rms; with
`frame_trace` `vr.aim: trace` has every pose. The kick moves the drawn gun and never the aim. With
`reload_hand` an empty gun stays empty until the reload button is pressed or a magazine is put in.

With `barrel_rounds` a round takes its start and its way from the gun as it was last drawn, before that gun's kick, and the
mark is on that same line as far away as what it is on. Through a scope, in a seat and without `arms` the title sends it
where it aims: a point 12 m out on the hand's line, which near things are not on. The spread stays the title's.
`vr.shots: a round went` has how far it really went from the barrel, spread included.

The title carries a gun 2 to 4 cm elsewhere in the hand than it aims it. Which hold belongs to which kind of gun is learnt
at its first aim and kept in `vr-grips.txt` with the logs' folder; a gun never aimed yet still moves once.

With `left_handed` the character's right arm holds the gun at the left controller: gun, rounds and mark are right, the
hand is the other one's.

The log has a line for each round (`vr.shots: a round of the player's`): `off_the_barrel_deg` is how far it goes from the
way the drawn barrel points, `off_the_scope_deg` how far from the middle of a scope's picture.

## steady_view

The title's first-person camera is on the character's head, which bends to the aim, turns with the torso and bobs with each
step. The arms are placed from that camera, so they look steady and the world swings behind them. With the setting on, the
view is the body's place and the head's average offset over two seconds, laid along the picture's heading, learnt apart
for aiming and not aiming; the height
follows within 0.12 s. A camera far from the body (0.6 m, a cover or a climb) is the title's again, and the change glides
over 0.3 s. The arms and the gun are placed from the same steady place.

`vr.place: per second` is logged with the setting on or off: `title_swing_cm` is how far the title's camera went to and fro
over the body within the second (right, ahead, up), `steady_swing_cm` the same for the steadied one.

## roomscale

Needs `head_pose = "full"` and `aim = "hand"` or `"head"`. More than 30 cm from where the character stands, the left stick
is given for the wearer, in that direction, until the character is there. What the body then walks comes off the head's
offset, so the view stays where the wearer is and the character arrives under it. The wearer's own stick wins at once and for
0.3 s after; nothing is walked while aiming, in a vehicle, in a menu or in a scene. If a wall stops the character, the walk
gives up.

Limit: it does not know that the character swims. There the stick steers under water, so leave the setting off to dive.

## arms_calm

Needs `arms`. The shoulders hang 18 cm to each side of the eyes, 21 cm down and 7 cm back, at most 35 cm from where the
animation has them; the torso they hang on follows the head after 40 degrees. The elbow's side follows from the arm's
direction alone. A loose bone goes with a wrist when it was by it in nine of ten poses, over at least 30.
