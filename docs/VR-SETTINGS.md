# VR settings

Every `[vr]` setting in this tree, generated from `apps/pengvin/src/settings.rs`. Set them in the `[vr]` table of
`config.toml` or with `--set vr.name=value`. Menu names and help texts are the program's own.

## The VR tab

In the headset the title's settings menu gets a **PengVIn VR** page with a **VR** tab. Changes there apply at once and are
saved to `config.toml`. Besides the rows below it has the actions **Calibrate** and **Recentre** (Your body) and
**Fit the gun to my hand** (Hands; not yet tried in the headset).

### Your body

| Setting | Menu name | Default | What it does |
|---|---|---|---|
| `vr.world_scale` | World scale | `1.0` | How large the world seems, 0.5 to 2: above 1 larger. Eye distance and the head's and hands' movements follow. Needs head_pose. |
| `vr.height_m` | Height (metres) | `0.0` | Raises the eyes above where the title puts them, or lowers them, -0.8 to 0.8. Needs head_pose. |
| `vr.reach` | Reach | `1.0` | How far the character's hands go for yours, from the shoulder: 0.75 to 1.35. Calibrate in the VR menu sets it. Needs arms. |
| `vr.kneel` | Kneel to crouch | `false` | In first person on foot, going down 30 cm crouches and coming up again stands up; the view goes down only as far as the head. Needs head_pose = full, and aim = hand or head. |

### Picture

| Setting | Menu name | Default | What it does |
|---|---|---|---|
| `vr.view_deg` | View height (degrees) | `90.0` | How much of the headset's height is drawn. The title draws the same number of pixels, so a lower view is sharper everywhere, with a dark soft edge above and below; smaller is sharper. 0 draws all the headset asks for, about 110. |
| `vr.eye_density` | Eye picture sharpness (pixels a degree) | `27.5` | How fine the pictures handed to the headset are straight ahead. SteamVR streams the part you look at from them pixel for pixel, so this is the most detail the headset can show there; a Steam Frame's screens hold about 27. 0 takes the size SteamVR asks for. |
| `vr.eye_compare_s` | Compare the eye pictures (seconds) | `0.0` | Shows the size SteamVR asks for and the sharper pictures in turn, this many seconds each, to see the difference. 0 keeps the sharper ones. |
| `vr.inset` | Sharp where you look | `true` | Upscales a part of the view a second time, finer than the rest: the middle, or where the eyes look with inset_gaze. Needs openxr with late_split sbs, and AMD's upscaler. |
| `vr.inset_deg` | Sharp part (degrees) | `50.0` | How wide the finer part is, 20 to 100. Wider costs more. |
| `vr.inset_density` | Sharp part's density (pixels a degree) | `36.0` | How fine it is made, at most three times what the title draws. The headset's own picture holds about 18, and 23 at a view height of 90. |
| `vr.inset_blend_deg` | Sharp part's soft edge (degrees) | `4.0` | Over how much of its border it goes over into the rest. |
| `vr.inset_gaze` | Sharp part follows the eyes | `true` | Where the headset tracks the eyes and shares it; else, and while the gaze is lost, the part stays in the middle. Needs controllers. |
| `vr.inset_compare_s` | Compare the sharp part (seconds) | `0.0` | Shows the view with the finer part and without it in turn, this many seconds each; 0 always shows it. |

### Hands

| Setting | Menu name | Default | What it does |
|---|---|---|---|
| `vr.aim_pitch_deg` | Gun pitch in the hand (degrees) | `0.0` | Tilts the gun against the controller; positive is up. |
| `vr.aim_yaw_deg` | Gun turned in the hand (degrees) | `0.0` | Turns the gun sideways against the controller; positive is to the left. The fit above sets both. |
| `vr.aim_help` | Aim sticks to people | `0.5` | With aim = hand: near someone who fights you the gun follows your hand more slowly, so it lingers on them; never more than 1.5 degrees from the hand. 0: off. Mark, gun and rounds stay together. |
| `vr.aim_help_all` | Aim sticks to everyone | `false` | Also to people who do not fight you. |
| `vr.trigger_ready` | Finger on the trigger aims | `false` | With aim = hand, the gun follows the hand only while a finger rests on its trigger, and the view otherwise: doors and people are then picked by looking. Needs controllers that feel fingers; without them the hand aims all the time. |
| `vr.aim_steady` | Steady aim | `1.0` | Takes the tremor out of the gun hand: 0 not at all, 1 a little, 3 the most. More of it follows a fast hand later. |
| `vr.aim_lock` | Steadier when zoomed | `true` | The more the title zooms, the steadier the aim. With the gun at an eye, the other hand's trigger held is a held breath. |
| `vr.aim_dot` | Aim dot | `false` | A small dot where the rounds go, in place of the title's crosshair; none while the gun is at an eye. Off: the title's own crosshair. |
| `vr.two_handed` | Two-handed guns | `true` | Gripping with the other hand along the barrel aims the gun along both hands. |
| `vr.arms_calm` | Calm arms | `false` | With arms: the shoulders hang under the headset and not where the walking character swings them, the elbows do not flip, and only what is really worn on a wrist goes with the hand. |
| `vr.sight` | Raise the gun to aim | `true` | The gun held before an eye presses the title's aim, for its sights or its scope; a scope is shown on the flat panel. |
| `vr.scope_lens` | Scope as a lens | `true` | Looking through a scope, its picture is a round lens on the line of aim and the world stays 3D around it. Off: the picture on the flat panel. Needs pacing by the title. |
| `vr.scope_away_m` | Scope's distance (m) | `6.0` | How far away the lens is seen, always as large: near the gun the eyes cross for it, far away they rest as in a real scope. |
| `vr.barrel_rounds` | Rounds along the barrel | `true` | With arms: your own rounds leave the drawn gun's muzzle and go where its barrel points, near things included, and no aim assist bends them. Off: they go to the point 12 m ahead the title aims at. |
| `vr.scope_world_hz` | World around the scope (a second) | `3.0` | How often the world around the lens is drawn again; between, it stands still. More makes the lens itself less smooth. 0: only when the head moves. |
| `vr.reload_hand` | Reload by hand | `false` | With a gun out, close the other hand's grip at the belt and bring it to the gun: reloads. Needs aim = hand. |
| `vr.holsters` | Holsters | `false` | Gripping at the hip or shoulder with the gun hand presses the weapon button: short puts the gun away or takes it, long opens the wheel. |
| `vr.punch` | Swing to punch | `false` | In first person on foot without a weapon, a fast swing of either hand ahead presses melee. Needs aim = hand or head. |
| `vr.wrist_card` | Wrist card | `true` | Detects looking at the back of the left hand like a watch. |
| `vr.hand_haptics` | Hand haptics | `true` | Uses calibrated pulse strengths for grabs, locks, reloads, holsters and empty-hand swings. |
| `vr.vehicle_aim` | Aim from vehicles | `false` | In first person in a vehicle, aim works as on foot: the view stays with the head and the car, the gun follows the hand while one is out. The right stick then does not look around. Needs aim = hand or head. |
| `vr.steer_deg` | Steer by hand (degrees) | `0.0` | In a vehicle, gripping with both hands takes hold of a wheel in the air and turning them steers; this many degrees are full lock, 15 to 180. 0 leaves steering to the left stick, which always wins when pushed. 100 is a start. |

### Comfort

| Setting | Menu name | Default | What it does |
|---|---|---|---|
| `vr.steady_view` | Steady view | `false` | In first person on foot, the view stays over the body while the character bends to its aim and bobs with its steps: the world does not float behind the hands. Needs head_pose, and aim = hand or head. |
| `vr.roomscale` | Walk in the room | `false` | In first person on foot, stepping more than 30 cm away from where the character stands walks it there, walls and stairs included; the left stick always wins. Needs head_pose = full, and aim = hand or head. |
| `vr.blink` | Close the view on sudden motion | `false` | Closes the view to black while the title's camera turns, falls or changes vehicle seat without your stick asking for it. |
| `vr.smooth_steps` | Soft stairs | `true` | Limits how fast stairs and kerbs lift the camera base on foot; your own head movement is never smoothed. |
| `vr.turn_snap_deg` | Turn step (degrees) | `0.0` | How far one push of the right stick turns; 0 turns smoothly. Used while aim is head or hand. |
| `vr.turn_speed_deg` | Turn speed (degrees a second) | `120.0` | The right stick's full turn speed when turn_snap_deg is 0. |
| `vr.turn_shade` | Dark edges while turning | `0.0` | 0 to 1: how much of the view's edge goes dark while the stick turns smoothly. |
| `vr.walk_by_head` | Walk where the head looks | `true` | While aim is head or hand, pushing the left stick ahead walks where the head looks, not where the gun points. |
| `vr.interface_deg` | Interface width in the headset (degrees) | `0.0` | With openxr on, shows the title's menus and HUD on a see-through panel two metres ahead, this wide; 0 leaves them out. 60 to 70 reads well. |
| `vr.flat_deg` | Flat screen width (degrees) | `72.0` | How wide menus, loading screens and scripted shots are shown, 40 to 110 degrees; 0 gives one source pixel to each headset pixel at the centre (about 100 degrees for a 3840 wide picture). Needs flat_quad. |

## Not in the tab (config or `--set` only)

Several of these are test switches.

| Setting | Menu name | Default | What it does |
|---|---|---|---|
| `vr.openxr` | OpenXR headset | `off` | Keep the centre view in the window. Use late_split=sbs for stereo in the headset, off for session testing. |
| `vr.two_pass` | Two pictures per simulation tick | `off` | Test switch, flat: freeze draws every other title frame on a frozen clock (K1); phases calls the render-phase driver twice (K2). Off: as upstream. |
| `vr.two_pass_clock` | Clock control for two_pass freeze | `off` | Off logs the title clock's ratio to wall time; adaptive scales the live tick's clock towards 1. |
| `vr.late_split` | Late split eye | `off` | Flat: after the upscaler show an eye made from the centre view by a depth warp: eye2 (right eye), sbs (both eyes side by side) or wiggle (alternating). Off: as upstream. |
| `vr.late_split_holes` | Late split holes | `fill` | Fill takes the background beside a hole. Remember takes what earlier frames showed there, where they did; it needs openxr and head_pose. Mark paints holes magenta, mark_unknown those that remember has nothing for. |
| `vr.late_split_fill` | Late split fill | `smear` | What is made up beside near things, where neither the picture nor remember has anything: smear draws the background out along the rows, mirror continues it with its own detail. |
| `vr.look_beside_mm` | Look beside near things (mm) | `0.0` | With late_split_holes remember and head_pose, moves the title's camera this far to the right and to the left in turn, so that remember knows what is behind near things while standing still too; the eyes' pictures do not move. A little more than half the eye distance (42) reaches behind everything. 0 is off. |
| `vr.late_split_ipd_mm` | Late split eye distance (mm) | `63.0` | Distance between the eyes in millimetres; each eye moves half of it from the centre view. 0 takes the headset's own with openxr. |
| `vr.late_split_max_px` | Late split search (pixels) | `96` | Largest per-eye shift searched, in output pixels (at most 256). |
| `vr.camera_fov` | Camera field of view | `title` | With openxr on, eyes makes the title draw as wide as both eyes see, and the output's shape decides the height; whole draws all they see, best with head_pose on and a 3:2 output; lens leaves out the corners the lenses hide, for an output 1.25 times as wide as high. With title the picture is a small window. |
| `vr.camera_margin_deg` | Camera margin (degrees) | `3.0` | Drawn beyond what the eyes see on each side, for the head turning while a frame is made. Used with camera_fov eyes, whole and lens. |
| `vr.head_pose` | Head on the camera | `off` | With openxr on and late_split sbs, turns (rotation) or turns and moves (full) the title's camera with the head. Aiming stays with the title's own camera. |
| `vr.camera_base` | Camera under the head | `level` | What of the title's camera the head is added to: level (heading only), pitch (heading and pitch) or full (roll too). |
| `vr.flat_quad` | Menus as a flat screen | `false` | With openxr on and late_split sbs, shows frames without a 3D picture as a screen two metres ahead. |
| `vr.flat_depth` | Depth on the cinema screen | `false` | Experimental. Use the title's own depth for a shallow stereo effect on scripted shots. Menus and video without depth stay flat. |
| `vr.fade_ms` | Fade from black (milliseconds) | `0.0` | The view comes back from black this slowly after a cut to another camera and after recentring; 0 never goes black. 250 reads well. Needs controllers and head_pose. |
| `vr.controllers` | Controllers as the gamepad | `false` | With openxr on, the headset's controllers are the title's pad: sticks, triggers, face buttons and D-pad. Holding Menu recentres. |
| `vr.aim` | Aim | `title` | In first person, hand makes the gun follow the gun hand and head the view; the right stick then turns the body. Title leaves aiming on the right stick. Needs controllers and head_pose. |
| `vr.left_handed` | Left-handed | `false` | The left hand has the gun; triggers and shoulders change sides. |
| `vr.wheel_by_hand` | Weapon wheel by hand | `false` | While a wheel is open, moving the gun hand picks a slot. |
| `vr.first_person_start` | Start in first person | `false` | Steps the camera to first person once, when play begins. Needs title.first_person. |
| `vr.arms` | Arms at the hands | `false` | In first person on foot, the player's own arms and the gun are drawn where the controllers are. Reloads and other hand animations are then not seen. Needs controllers, and aim = hand or head. With left_handed the character's right arm holds the gun at the left controller. |
| `vr.gaze_log` | Log the gaze | `false` | Writes once a second to the log how far the eyes looked each way, where the headset tracks them. Needs the controllers. Changes nothing in the picture. |
| `vr.trigger_break` | Trigger breaks like the gun's | `false` | The gun hand's trigger fires where the title puts the weapon's own resistance, and must come back before the next shot. |
| `vr.fine_haptics` | Fine vibration | `false` | Gives the controllers the title's haptic track and trigger effects with their strength and pitch, by hand; off, only its two motors. |
| `vr.battery` | Controller batteries | `false` | Shows both batteries under the interface's panel, in menus and wheels and whenever one is low. Needs interface_deg. |
| `vr.lens_mask` | Only what the lenses show | `false` | With openxr on, leaves the corners the lenses hide out of the eyes' pictures. Costs nothing to look at and saves the card their warp. |
| `vr.eye_scale` | Eye picture size | `1.0` | The eyes' pictures' width and height against what the headset asks for, 0.5 to 1. Less costs less, and shows less once it is coarser than the output. |
| `vr.test_lens` | Steam Frame lenses on a simulated headset (test) | `false` | For tests without a headset: the eyes' angles and picture size of a Steam Frame, whatever the runtime says. Wrong in any real headset. |
| `vr.pacing` | Headset pacing | `title` | refresh runs the headset's frames on a thread of their own at its refresh rate, showing the newest pair, so that the title never waits for the headset. title makes every present of the title a frame of the headset. |
| `vr.steady` | Even pace of pairs | `false` | Where the title makes about half the headset's rate, a pair that comes one refresh after the last waits one more, so that movement goes in even steps. Used with pacing title. |
| `vr.frame_trace` | Trace the headset's frames | `false` | Logs once a second where every frame's time went: the runtime's calls, our own work, the rest. |

`[vr.bindings]` changes what each controller button sends: [XR-CONTROLLERS.md](../docs-vixr/XR-CONTROLLERS.md).

## Settings on experimental branches

Not in this tree. All are experimental; see [VR-STATUS.md](VR-STATUS.md).

| Branch | Settings (default) |
|---|---|
| `vixr/xr-ref` | `vr.reference` (false), `vr.reference_hold` (6), `vr.reference_still` (true) |
| `vixr/xr-ports` | `vr.steer_deg` default becomes 90 |
| `vixr/xr-fovea` | `vr.camera_margin_deg` default becomes 0; `vr.edge_fill` (true), `vr.clean_colour` (true), `vr.eye_outer` (true), `vr.spark_limit` (0) |
| `vixr/xr-census` | `vr.near_stereo` (false), `vr.debug_view` (off), `vr.fresh_background_s` (0), `vr.still_background` (false), `vr.background_age_s` (0) |
| `vixr/xr-gazecam` | `vr.gaze_cam` (false), `vr.gaze_cam_deg` (50), `vr.gaze_cam_every` (4), `vr.gaze_cam_carry` (false) |
| `vixr/xr-tween` | `vr.tween` (false) |
| `vixr/xr-stereo3` | `vr.stereo3` (false), plus those of `vixr/xr-ref` |
