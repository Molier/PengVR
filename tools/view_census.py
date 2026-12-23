#!/usr/bin/env python3
"""view_census.py views-N.txt [--gpu shader-ms.txt] [--out table.tsv]: where each draw and dispatch takes its view from.

Reads what `dev.draw_probe`'s request `views` wrote (list/view_census.rs). The cameras the title made (`ref camera`) are
looked for in every buffer a call was given, as directions: any three floats, 4 bytes apart, in a row or in a matrix' column,
that point along the camera's right, up or forward. Two different ones within 64 bytes are a view (one alone can be chance).
Also looked for: the projection's two scales, the camera's place, and the drawn size.
Tags: V view directions, v the camera before, P projection scales, C the camera's place, S the drawn size."""
import argparse, re, sys
from collections import Counter, defaultdict
import numpy as np

TOL = 3e-3

def cameras(blob, refs):
    out = []
    for name, at, n, present in refs:
        if name != "camera": continue
        f = np.frombuffer(blob, "<f4", n // 4, at)
        rows = np.array([f[0:3], f[4:7], f[8:11]], float)
        steps = np.frombuffer(blob, "<i2", 2, at + 0x3C)
        out.append(dict(rows=rows, pos=np.array(f[12:15], float), world=np.array([f[12] + 32 * steps[0], f[13] + 32 * steps[1], f[14]], float), vfov=float(f[20]), near=float(f[21]), present=present))
    return out

def vectors(f):
    """Every three floats as a row, and as a column of rows 4 and 3 floats long: (first index, vectors)."""
    n = len(f); got = []
    for step in (1, 4, 3):
        m = n - 2 * step
        if m > 0: i = np.arange(m); got.append((i, np.stack([f[i], f[i + step], f[i + 2 * step]], 1)))
    return got

def directions(f, cam):
    """Byte offsets where the camera's right, forward and up stand, as {axis: set}."""
    hit = {0: set(), 1: set(), 2: set()}
    for i, v in vectors(f):
        size = np.linalg.norm(v, axis=1); ok = np.isfinite(size) & (size > 1e-6) & (size < 1e7)
        if not ok.any(): continue
        c = np.abs(v[ok] @ cam["rows"].T) / size[ok, None]
        for axis in range(3):
            for j in np.nonzero(c[:, axis] > 1 - TOL * TOL / 2)[0]: hit[axis].add(int(i[ok][j]) * 4)
    return hit

def view_at(hit):
    marks = sorted((o, a) for a in hit for o in hit[a])
    return sorted({o for k, (o, a) in enumerate(marks) for p, b in marks[k + 1:k + 24] if p - o <= 64 and a != b})

def classify(raw, cams, size):
    f = np.frombuffer(raw, "<f4").astype(float); f = np.where(np.isfinite(f), f, 0.0); tags = {}
    if len(f) < 3: return tags
    for k, cam in enumerate(cams):
        if at := view_at(directions(f, cam)): tags.setdefault("V", {})[k] = at[:12]
        sy = 1 / np.tan(np.radians(cam["vfov"]) / 2); sx = sy * size[1] / size[0]
        for a, b in ((sx, sy), (1 / sx, 1 / sy), (2 / sx, 2 / sy)):
            x = np.nonzero(np.abs(np.abs(f) / a - 1) < 5e-4)[0]; y = np.nonzero(np.abs(np.abs(f) / b - 1) < 5e-4)[0]
            if len(x) and len(y) and (near := [int(i) * 4 for i in x if np.abs(y - i).min() <= 16]): tags.setdefault("P", set()).update(near[:4])
        for place in (cam["pos"], cam["world"]):
            if len(f) >= 3 and np.abs(place).max() > 1:
                d = np.abs(np.abs(np.stack([f[:-2], f[1:-1], f[2:]], 1)) - np.abs(place)).max(1)
                if (d < 0.02).any(): tags.setdefault("C", set()).update((np.nonzero(d < 0.02)[0] * 4).tolist()[:4])
    u = np.frombuffer(raw, "<u4")
    for a, b in ((float(size[0]), float(size[1])), (1 / size[0], 1 / size[1])):
        d = (np.abs(f[:-1] / a - 1) < 1e-5) & (np.abs(f[1:] / b - 1) < 1e-5)
        if d.any(): tags.setdefault("S", set()).update((np.nonzero(d)[0] * 4).tolist()[:4])
    d = (u[:-1] == size[0]) & (u[1:] == size[1])
    if d.any(): tags.setdefault("S", set()).update((np.nonzero(d)[0] * 4).tolist()[:4])
    return tags

CALL = re.compile(r"^(draw|disp) n=(\d+) list=(\w+) rec=(\d+) phase=(\d+) ps=(\S*)(.*)$")
BUF = re.compile(r" ([tur])(\d+)(?:\+(\d+))?=([0-9a-f]+):(\d+):(\d+)(?:@(\d+)\+(\d+))?")
IMG = re.compile(r" i([tu])(\d+)\+(\d+)=(\w+):(\w+):(\w+):(\w+)")

def read(path):
    blob = open(path[:-4] + ".bin", "rb").read(); refs, calls, found, present = [], [], [], 0
    for line in open(path):
        if line.startswith("ref "):
            p = line.split(); at, n = p[4][1:].split("+"); refs.append((p[1], int(at), int(n), present))
        elif line.startswith("present"): present += 1
        elif line.startswith("found"): found.append(line.strip())
        elif m := CALL.match(line): calls.append((present, m))
    return blob, refs, calls, found

def main():
    a = argparse.ArgumentParser(); a.add_argument("views"); a.add_argument("--gpu"); a.add_argument("--out"); a.add_argument("--size"); a = a.parse_args()
    blob, refs, calls, found = read(a.views); cams = cameras(blob, refs)
    if a.size: size = tuple(map(int, a.size.split("x")))
    else: size = max(((tuple(map(int, d.split("x"))), n) for d, n in Counter(re.findall(r" ds=\w+:(\d+x\d+)", " ".join(m[7] for _, m in calls))).items() if d[0] != "0"), key=lambda s: (s[0][0] > s[0][1], s[1]))[0]
    print(f"{len(calls)} calls, {max((p for p, _ in calls), default=0) + 1} presents, {len(cams)} cameras, drawn {size}, {len(blob) >> 20} MiB, {len(refs)} references, {len(found)} found")
    for c in cams[:4]: print("camera", c["present"], np.round(c["rows"], 4).tolist(), np.round(c["world"], 3).tolist(), "vfov", round(c["vfov"], 3), "near", c["near"])
    known = {}; rows = defaultdict(lambda: dict(n=0, phases=Counter(), tags=Counter(), where=Counter(), targets=Counter(), kinds=Counter(), screen=0))
    for present, m in calls:
        kind, _, _, _, phase, ps, rest = m.groups(); r = rows[(kind, ps)]; r["n"] += 1; r["phases"][int(phase)] += 1; tags = set()
        for how, param, off, _, _, _, at, n in BUF.findall(rest):
            if not at: continue
            key = (int(at), int(n))
            if key not in known: known[key] = classify(blob[key[0]:key[0] + key[1]], cams, size)
            for t, where in known[key].items():
                t = t if how != "u" else t.lower() + "?"; tags.add(t)
                first = next(iter(where.values()))[0] if isinstance(where, dict) else min(where)
                r["where"][f"{t}:{how}{param}+{off or 0}@{first:#x}"] += 1
        for t in tags: r["tags"][t] += 1
        t = re.findall(r" (?:rt\d|ds)=\w+:(\d+x\d+):(\d+)", rest); r["targets"][" ".join(f"{d}/{f}" for d, f in t)] += 1
        r["kinds"][re.search(r"call=(\w+)", rest)[1]] += 1
        for _, _, _, _, w1, w2, _ in IMG.findall(rest):
            w1, w2 = int(w1, 16), int(w2, 16); d = ((w1 >> 30 | (w2 & 0xFFF) << 2) + 1, (w2 >> 14 & 0x3FFF) + 1)
            if d[0] > 32 and any(abs(size[0] / d[0] - k) < 0.02 * k and abs(size[1] / d[1] - k) < 0.02 * k for k in (1, 2, 4, 8, 16)): r["screen"] += 1; break
    ms = {}
    if a.gpu:
        for l in open(a.gpu):
            if m := re.match(r"(\S+)\t([\d.]+)", l): ms[m[1]] = float(m[2])
    out = open(a.out, "w") if a.out else sys.stdout
    print("kind\tprograms\tcalls\tms\tphases\ttags\twhere\tscreen_images\ttargets\tcall", file=out)
    for (kind, ps), r in sorted(rows.items(), key=lambda kv: (-ms.get(kv[0][1].strip(","), 0), -kv[1]["n"])):
        top = lambda c, n: ",".join(f"{k}x{v}" for k, v in c.most_common(n))
        print(kind, ps.strip(","), r["n"], ms.get(ps.strip(","), ""), top(r["phases"], 4), top(r["tags"], 8), top(r["where"], 5), r["screen"], top(r["targets"], 2), top(r["kinds"], 2), sep="\t", file=out)

if __name__ == "__main__": main()
