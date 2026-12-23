#!/usr/bin/env python3
"""view_near.py views-N.txt [--out near.tsv]: which draws are the player's gun and arms.

Gun: a draw given a matrix whose three directions are those `vr_arms` gave the held thing (`ref gun`), or parallel to them
in any order. Arms: a draw given a bone range the player's palette was found at (`found palette`). For each, the draw's place in
the frame, programs, buffers that say so, and the same programs' other draws: a program shared with others cannot be the mark."""
import argparse, os, re, sys
from collections import Counter, defaultdict
import numpy as np
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from view_census import BUF, directions, read

def guns(blob, refs):
    out = []
    for name, at, n, present in refs:
        if name not in ("gun", "body"): continue
        f = np.frombuffer(blob, "<f4", 16, at).astype(float); rows = np.array([f[0:3], f[4:7], f[8:11]])
        size = np.linalg.norm(rows, axis=1)
        if (size > 1e-3).all() and not any(np.allclose(rows / size[:, None], g["rows"], atol=1e-5) for g in out):
            out.append(dict(name=name, rows=rows / size[:, None], pos=f[12:15], present=present))
    return out

def held(raw, things):
    """(which gun, byte offset) of the first whole matrix of one of them, else None."""
    f = np.frombuffer(raw, "<f4").astype(float); f = np.where(np.isfinite(f), f, 0.0)
    for k, g in enumerate(things):
        hit = directions(f, g); marks = sorted((o, a) for a in hit for o in hit[a])
        for i, (o, _) in enumerate(marks):
            if {a for p, a in marks[i:i + 24] if p - o <= 40} == {0, 1, 2}: return k, o
    return None

def main():
    a = argparse.ArgumentParser(); a.add_argument("views"); a.add_argument("--out"); a = a.parse_args()
    blob, refs, calls, found = read(a.views); things = guns(blob, refs)
    ranges = defaultdict(set)
    for l in found:
        m = re.match(r"found (\S+) ref=(\d+) in=(\w+) at=(\d+)", l)
        if m and m[1].startswith("palette"): ranges[m[3]].add(int(m[4]))
    print(Counter(r[0] for r in refs), len(things), "different gun matrices; palettes found in", {k: sorted(v)[:4] for k, v in ranges.items()})
    known, marked, programs = {}, defaultdict(list), defaultdict(Counter)
    for present, m in calls:
        kind, n, _, _, phase, ps, rest = m.groups(); what = set()
        for how, param, off, base, stride, size, at, length in BUF.findall(rest):
            if at:
                key = (int(at), int(length))
                if key not in known: known[key] = held(blob[key[0]:key[0] + key[1]], things) if things else None
                if known[key] is not None: what.add(f"{things[known[key][0]]['name']}:{how}{param}+{off or 0}@{known[key][1]:#x}")
            if base in ranges: what.add(f"bones:{how}{param}+{off or 0}")
        programs[ps]["near" if any(w[:3] in ("gun", "bod") for w in what) else "other"] += 1
        for w in what: marked[(kind, w)].append((present, int(phase), ps, n))
    out = open(a.out, "w") if a.out else sys.stdout
    print("kind\tmark\tcalls\tphases\tprograms\tof those programs' calls, near/other", file=out)
    for (kind, w), rows in sorted(marked.items(), key=lambda kv: -len(kv[1])):
        ps = Counter(r[2] for r in rows)
        print(kind, w, len(rows), dict(Counter(r[1] for r in rows).most_common(8)), len(ps),
              " ".join(f"{p.strip(',')}:{programs[p]['near']}/{programs[p]['other']}" for p, _ in ps.most_common(6)), sep="\t", file=out)

if __name__ == "__main__": main()
