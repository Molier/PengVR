#!/usr/bin/env python3
"""view_passes.py views-A.txt [views-B.txt ...] --gpu shader.json [--phases names.tsv] [--out DIR]: the frame's passes with card time and view source.

shader.json is `pengvin profiling gpu --by shader --json -n 9999`; its shaders are named by hash, the census' calls by program id,
and the census' `prog id hash` lines say which is which. Several captures are joined: a program's view is found if any
capture with another camera direction shows it, and `screen` says it works on a picture of the drawn size (or 1/2 .. 1/16).

classes  matrix   a view matrix or ray basis is in a buffer the shader is given
         scales   only the projection's scales, the camera's place or the drawn size are
         raster   a draw into the main view with none found (needs only a viewport)
         LOST     works on the picture, no source found: what the kill criterion counts
         world    no picture of the drawn size, no view: shared by both views"""
import argparse, json, multiprocessing, os, pickle, re, sys
from collections import Counter, defaultdict
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import view_census
from view_census import BUF, IMG, cameras, classify, read

def programs(path):
    out = {}
    for l in open(path):
        if l.startswith("prog "): _, i, h = l.split(); out[i] = h
    return out

def sized(d, size):
    return any(d[0] > 32 and abs(size[0] / d[0] - k) < 0.02 * k and abs(size[1] / d[1] - k) < 0.02 * k for k in (1, 2, 4, 8, 16))

def fresh(): return dict(n=0, phases=Counter(), tags=Counter(), where=Counter(), targets=Counter(), kind=Counter(), screen=0, main=0)

def capture(job):
    """One capture's calls by program, kept beside it: the slow part."""
    path, size = job; kept = f"{path[:-4]}.{size[0]}x{size[1]}.pickle"
    if os.path.exists(kept) and os.path.getmtime(kept) > max(os.path.getmtime(path), os.path.getmtime(view_census.__file__)): return pickle.load(open(kept, "rb"))
    blob, refs, calls, _ = read(path); cams = cameras(blob, refs); known, rows = {}, {}
    for present, m in calls:
        kind, _, _, _, phase, ps, rest = m.groups(); ids = tuple(re.findall(r"-(\w{8})", ps)); r = rows.setdefault((kind, ids), fresh())
        r["n"] += 1; r["phases"][phase] += 1; tags = set()
        for how, param, off, _, _, _, at, n in BUF.findall(rest):
            if not at: continue
            key = (int(at), int(n))
            if key not in known: known[key] = classify(blob[key[0]:key[0] + key[1]], cams, size)
            for t, where in known[key].items():
                t += "?" if how == "u" else ""; tags.add(t)
                first = next(iter(where.values()))[0] if isinstance(where, dict) else min(where); r["where"][f"{t}:{how}{param}+{off or 0}@{first:#x}"] += 1
        for t in tags: r["tags"][t] += 1
        targets = re.findall(r" (?:rt\d|ds)=\w+:(\d+)x(\d+):(\d+)", rest); r["targets"][" ".join(f"{w}x{h}/{f}" for w, h, f in targets)] += 1
        r["main"] += any(sized((int(w), int(h)), size) for w, h, _ in targets); r["kind"][re.search(r"call=(\w+)", rest)[1]] += 1
        pictures = [((int(w1, 16) >> 30 | (int(w2, 16) & 0xFFF) << 2) + 1, (int(w2, 16) >> 14 & 0x3FFF) + 1) for _, _, _, _, w1, w2, _ in IMG.findall(rest)]
        r["screen"] += any(sized(d, size) for d in pictures)
    out = rows, programs(path), max((p for p, _ in calls), default=0) + 1
    pickle.dump(out, open(kept, "wb")); return out

def main():
    a = argparse.ArgumentParser(); a.add_argument("views", nargs="+"); a.add_argument("--gpu", required=True); a.add_argument("--size", required=True)
    a.add_argument("--phases"); a.add_argument("--out", default="."); a = a.parse_args(); size = tuple(map(int, a.size.split("x")))
    names = dict(l.rstrip("\n").split("\t") for l in open(a.phases)) if a.phases else {}
    rows, prog, frames = {}, {}, 0
    with multiprocessing.Pool(3) as pool:
        for some, ids, presents in pool.map(capture, [(v, size) for v in a.views]):
            prog.update(ids); frames += presents
            for k, r in some.items():
                into = rows.setdefault(k, fresh())
                for f, v in r.items(): into[f] += v
    gpu = json.load(open(a.gpu)); byhash = defaultdict(list)
    for k in rows: byhash[frozenset(prog.get(i, i) for i in k[1])].append(k)
    table, lost = [], []
    for row in gpu["rows"]:
        label, ms = row["shader"], row["ms_a_frame"]; hashes = frozenset(re.findall(r"\b[0-9a-f]{16}\b", label)) or frozenset(re.findall(r"\b[0-9a-f]{8}\b", label))
        keys = byhash.get(hashes, []); 
        if not keys: table.append((ms, "unmatched", label, None)); continue
        r = fresh()
        for k in keys:
            for f, v in rows[k].items():
                if f in r: r[f] += v
        kind = keys[0][0]; has = lambda t, least=0.5: r["tags"][t] >= least * r["n"]
        if has("V"): c = "matrix"
        elif has("P") or has("C") or has("S"): c = "scales"
        elif has("V?"): c = "matrix?"
        elif kind == "draw" and r["main"]: c = "raster"
        elif r["screen"] or r["main"]: c = "LOST"
        else: c = "world"
        table.append((ms, c, label, r))
    os.makedirs(a.out, exist_ok=True); top = lambda c, n: ", ".join(f"{k} x{v}" for k, v in c.most_common(n))
    with open(a.out + "/shaders.tsv", "w") as f:
        print("ms", "class", "programs", "calls_a_frame", "phases", "tags", "where", "screen", "targets", "call", sep="\t", file=f)
        for ms, c, label, r in table:
            print(f"{ms:.4f}", c, label, *([f"{r['n'] / frames:.1f}", ", ".join(f"{names.get(p, p)} x{v}" for p, v in r["phases"].most_common(3)), top(r["tags"], 6), top(r["where"], 4), r["screen"], top(r["targets"], 2), top(r["kind"], 2)] if r else []), sep="\t", file=f)
    total = sum(t[0] for t in table); by = Counter()
    for ms, c, *_ in table: by[c] += ms
    print(f"{gpu['frames']} frames, {gpu['ms_a_frame']:.2f} ms a frame, {total:.2f} in the rows")
    for c, ms in by.most_common(): print(f"  {c:10}{ms:7.2f} ms {100 * ms / total:5.1f} %")
    view = sum(by[c] for c in ("matrix", "matrix?", "scales", "raster", "LOST")); print(f"view-dependent {view:.2f} ms; no source found for {by['LOST']:.2f} ms = {100 * by['LOST'] / max(view, 1e-9):.1f} % (kill over 10 %)")
    phase = defaultdict(Counter)
    for ms, c, _, r in table:
        if r:
            for p, v in r["phases"].items(): phase[p][c] += ms * v / r["n"]; phase[p]["calls"] += v / frames
    with open(a.out + "/phases.tsv", "w") as f:
        print("phase", "name", "ms", "calls_a_frame", "classes", sep="\t", file=f)
        for p, c in sorted(phase.items(), key=lambda kv: -sum(v for k, v in kv[1].items() if k != "calls")):
            print(p, names.get(p, ""), f"{sum(v for k, v in c.items() if k != 'calls'):.3f}", f"{c['calls']:.0f}", ", ".join(f"{k} {v:.2f}" for k, v in c.most_common() if k != "calls"), sep="\t", file=f)

if __name__ == "__main__": main()
