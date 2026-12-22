#!/usr/bin/env python3
"""How much of a strip beside a near object is streaks, in the two eye images of one frame.

A streak pixel is level with both neighbours in its row (at most 1 of 255) and steps by 3 or more to the row above or
below: a hole filled with one texel a row. The strip beside a near object's left side is a hole in the left eye and
seen background in the right eye, the right side the other way round, so the other eye tells what the scene itself has.

    late-split-rims.py LEFT.png RIGHT.png  X,Y X,Y  [WxH]     top left corner in each eye; 16x200 if not given
"""
import sys

import numpy as np
from PIL import Image


def streaks(image):
    image = np.asarray(image.convert("RGB")).astype(int)
    level = np.abs(np.diff(image, axis=1)).max(2) <= 1
    step = np.abs(np.diff(image, axis=0)).max(2) >= 3
    return (level[1:-1, 1:] & level[1:-1, :-1] & (step[1:] | step[:-1])[:, 1:-1]).mean()


def main():
    if len(sys.argv) not in (5, 6):
        sys.exit(__doc__)
    width, height = map(int, (sys.argv[5] if len(sys.argv) == 6 else "16x200").split("x"))
    for name, path, corner in zip(("left", "right"), sys.argv[1:3], sys.argv[3:5]):
        x, y = map(int, corner.split(","))
        strip = Image.open(path).crop((x, y, x + width, y + height))
        print(f"{name} eye: {streaks(strip):.0%} streaks")


if __name__ == "__main__":
    main()
