# The player's arms at the hands

`[vr] arms = true`: in first person on foot, the player's own arms and the gun are drawn where the controllers are. Off by
default. Needs `controllers`, `head_pose`, and `aim = "hand"` or `"head"`; not with `left_handed`, as the title holds guns in
the right hand.

## How

1. **Where the hands are.** For each frame's camera, the grip's place against the head goes on the drawn camera, and from
   there into the player's model space. The hand points the way the aim pose does, `aim_pitch_deg` included: where the gun
   points is where the shots go. The wrist is 7 cm behind the grip.
2. **The arms.** The title builds the skinning matrices of a skeleton in two routines. Before either runs for the player,
   shoulder, elbow, wrist and all that hangs from them are moved in the skeleton's model-space bones: a two-bone solve with
   the elbow out and down, the hand's twist shared with the forearm, no bone stretched. When the routine returns, the bones
   are put back. The animation, the game's own aiming and the next frame see nothing of it.
3. **The gun.** Things in the hand have a matrix of their own, moved after the title made it. Each keeps the place it has
   in the bone it hangs on: the mean of its first 60 frames, learnt anew only when the title has it 1 cm or 2 degrees
   elsewhere for 30. For every pose that bone is put in the controller and turned until the gun's barrel, its first axis,
   goes along it; so the fingers close around the gun as the animation has them, and it stays when they move. Without a gun
   the fingers go along the controller. The title places held things up
   to three times a frame, once after the body's next step and before the next camera; so they go by the body as it is at
   that moment, as the arms are drawn, and not by the camera's.
4. **A lost hand** stays where it was for up to a second and glides to where it is when tracking is back.
5. **Two hands** (`two_handed`): with both hands on the gun the barrel goes along them. With its grip held, the left hand
   within 12 cm of where the animation has it on the gun is put there.

The arms are found by their fingers and lengths, not by numbers of bones, so other clothes and the other player character
need nothing. The three routines' first bytes are compared before anything is hooked; in another build of the title nothing is.

## Not seen while it is on

Reloads, drawing a gun, smoking, phone: any animation of the arms. The arms are the title's again in a vehicle, in third
person, in scripted cameras, when the title locks the look, and 0.1 s after the last frame with a head pose.

## In the log

`vr.arms: hooked`, `vr.arms: the player's arms` (once per clothes), and once a second `vr.arms: per second`: `palm_m_support` (how far
the grip's bone is from the wrist, and how much of the left hand is on the gun), `led` (the
look is ours, so the arms may move), `wrists` (metres in the player's axes), `palettes` moved, `bones` in each, `held_moved`
and `held_left` (attached things nearby that no hand holds).

## Checked

By tests on made-up skeletons in memory: the arms go to the targets, no bone stretches, everything is put back bit for bit,
another person's skeleton is left alone, the gun follows. In the title, on a simulated
headset: the arms are at the hands in five poses.
