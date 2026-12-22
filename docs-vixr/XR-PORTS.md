# Gameplay taken from other VR mods

What `VI-XR` took from other mods rather than wrote again: where from, which setting, how far it is proven. All are off by
default. Licences and commits: `THIRD-PARTY.md`.

| Feature | Setting | Source | Where | State |
|---|---|---|---|---|
| The view stays over the body while the character bends and bobs | `steady_view` | jokinclown1/gta6-vr-mod `va_step` | `vixr-core/comfort/steady_view.rs`, `apps/pengvin/src/vr_place.rs` | unit tests; not seen in the title |
| The character walks after the wearer's own steps | `roomscale` | jokinclown1/gta6-vr-mod `rs_step`, `rs_learn` | `vixr-core/comfort/roomscale.rs`, `vixr-play/place.rs` | unit tests; not seen in the title |
| Shoulders under the headset, elbows that do not flip | `arms_calm` | jokinclown1/gta6-vr-mod `aw_apply`, `tq_step` | `vixr-core/motion/arm_calm.rs` | unit tests; not seen in the title |
| Only what is really worn on a wrist goes with it | `arms_calm` | bvrmods/larp-vr `Votes` | `vixr-core/motion/arm_calm.rs` | unit tests; not seen in the title |

## steady_view

The title's first-person camera is on the character's head, which bends to the aim, turns with the torso and bobs with each
step. The arms are placed from that camera, so they look steady and the world swings behind them. With the setting on, the
view is the body's place and the head's average offset over two seconds, laid along the picture's heading; the height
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
