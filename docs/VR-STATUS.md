# VR status, 2026-12-24

One tester, one machine: RX 9070 XT (16 GB, RADV), Ryzen 7 5800X3D, a Steam Frame streamed through SteamVR.
"Worn" means seen in the real headset; "simulated" means a simulated headset with a Steam Frame's angles and picture
sizes. Most figures are single runs. The worn build is `vixr/xr-test8`.

## Measured

Pixels per degree are at the middle of the view. "Drawn" is what the title shades, the figure that decides detail.

| Mode | View height | Output / drawn size | Drawn px/deg (share of flat 4K) | Upscaled px/deg | Eye image px/deg | Pairs/s | Video memory | How |
|---|---|---|---|---|---|---|---|---|
| Flat 4K, FSR 4 quality | 54° | 3840x2160 / 2560x1440 | 24.7 (100 %) | 37.0 | - | - | - | simulated |
| Default VR (test8) | 90° | 3072x2048 / 2048x1360 | 11.9 (48 %) | 17.9; 35.6 in the sharp box | 27.5 | 45 on foot, 41.5 in cars (median) | 13.3-14.1 GB | worn |
| Reference, sharp (`vixr/xr-ref`) | 60° (about 82° wide) | 3840x2560 / 2560x1696 | 25.6 (104 %) | 38.7 | 37.7 | 4.0 | 14.2-14.3 GiB | simulated; worn |
| Reference, wide (`vixr/xr-ref`) | 90° | 4224x2816 / 2816x1872 | 16.3 (66 %) | 24.6 | 27.8 | 3.9 | 14.9 GiB | simulated |
| Reference, wider still (dropped) | 90° | 4608x3072 / 3072x2048 | 17.9 (72 %) | 26.8 | 29.5 | 1.9 | 14.9 GiB, spills into system memory | simulated |

Flat 4K's density over a 90° view would need an output of about 6370x4246, which does not fit this card.

Share of flat 4K's detail by spatial frequency (cycles per degree), left eye, simulated:

| Mode | 3-5 | 5-7.5 | 7.5-10 | 10-13 |
|---|---|---|---|---|
| Reference, sharp (two places) | 0.95-0.99 | 0.81-0.95 | 0.81-0.96 | 0.72-0.82 |
| Reference, wide (two places) | 0.98-1.01 | 0.92-0.94 | 0.78-0.83 | 0.46-0.54 |
| An earlier default-style build (mean of four, another place) | 0.97 | 0.63 | 0.35 | 0.17 |

## Reference mode

Both eyes are really rendered by the title, one after the other, with the world's clock held between them. Worn once:
the detail was judged right, and 2D screens and the HUD looked good. It runs at about 4 pairs a second, turning shows
black edges, and guns were invisible in the headset (they showed in simulated runs). It is the target picture, not a way
to play.

## Known defects in the worn build

| Seen by the tester | What is known |
|---|---|
| Outlines shimmer on people close by | the eyes are made from one render; what is behind a person is filled in. Cause not proven |
| Fog in the distance looks bad | cause not established; the low drawn density is the leading suspect |
| Birds and other small fast things look bad | likely the low density and each pair being shown twice |
| Black edges on fast head turns | a fix is on `vixr/xr-fovea`, not yet run in the title |
| A large red ring with a dot in the pistol's red-dot sight | it is the title's own; not fixed |
| Driving by hand does nothing | off by default here (`vr.steer_deg` 0); on in `vixr/xr-ports`, seen simulated only, still in progress |
| Artifacts around the arms and gun | they have no true depth of their own per eye |

## Experimental branches

| Branch | What | State |
|---|---|---|
| `vixr/xr-stereo3` | real per-eye rendering made playable: an upscaler history per eye, the clock held for the second eye | in progress; not yet run in the title |
| `vixr/xr-ref` | reference mode | worn once; see above |
| `vixr/xr-ports` | driving by hand, a smaller aim dot, aim help | in progress; simulated only |
| `vixr/xr-fovea` | fills the picture's edge on head turns, cleans broken colours, coarser eye pictures outside the sharp box | not yet run in the title |
| `vixr/xr-census` | per-eye layer for gun and arms (`vr.near_stereo`), `vr.debug_view`, background memory changes | experimental; partly run simulated, the latest changes not run in the title |
| `vixr/xr-gazecam` | the title's camera turned to where the eyes look | parked: it tore arms and gun when worn |
| `vixr/xr-tween` | a predicted picture between two of the title's | experimental, off by default |

## Not tested

Long guns, scopes and left-handed play in the real headset; other headsets; other cards.
