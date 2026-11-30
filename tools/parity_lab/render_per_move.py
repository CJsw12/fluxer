"""Marks how many ClientView renders one mouse move causes (probe_hover -> dispatch_move, no real cursor).

For each point set the script sends N hovers to distinct points, one at a time (each waits for the next
frame), and prints renders per move next to an idle window of the same length. Run it once per code
condition (current build, a handler removed, an empty channel) and compare the "renders/move" column.

    python -I tools/parity_lab/render_per_move.py [--channel markdown] [--moves 40] [--label current]
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import probe_api as p  # noqa: E402

# Point sets for a 1280x800 window: (x, y) lists that always change position between moves.
SETS = {
    "messages": [(420 + (i * 37) % 420, 140 + (i * 53) % 480) for i in range(200)],
    "sidebar": [(40 + (i * 11) % 180, 120 + (i * 29) % 520) for i in range(200)],
    "jitter-msg": [(600 + i % 7, 300 + i % 3) for i in range(200)],
    "jitter-side": [(120 + i % 7, 300 + i % 3) for i in range(200)],
    "header": [(500 + (i * 41) % 500, 20 + (i * 3) % 14) for i in range(200)],
    "members": [(1100 + (i * 13) % 150, 120 + (i * 31) % 520) for i in range(200)],
}


def renders() -> int:
    return int(p.state()["renders"])


def measure(points: list[tuple[int, int]]) -> dict:
    """Hover every point once; returns renders delta and elapsed seconds."""
    before, t0 = renders(), time.time()
    for x, y in points:
        r = p.send("probe_hover", x=float(x), y=float(y))
        if not r.get("ok"):
            raise SystemExit(f"hover failed: {r}")
    elapsed = time.time() - t0
    time.sleep(0.3)  # let a pending frame land
    return {"moves": len(points), "renders": renders() - before, "seconds": round(elapsed, 2)}


def idle(seconds: float) -> int:
    before = renders()
    time.sleep(seconds)
    return renders() - before


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--channel", default="markdown", help="channel name opened before measuring")
    ap.add_argument("--moves", type=int, default=40)
    ap.add_argument("--label", default="current")
    ap.add_argument("--sets", default=",".join(SETS), help="comma separated point sets")
    ap.add_argument("--out", default="", help="append the JSON result to this file")
    args = ap.parse_args()

    if not p.open_channel(args.channel):
        raise SystemExit(f"could not open #{args.channel}")
    time.sleep(1.0)
    p.send("probe_hover", x=5.0, y=5.0)  # park the pointer on a neutral corner
    time.sleep(0.5)
    rows = []
    for name in args.sets.split(","):
        pts = SETS[name][: args.moves]
        base = idle(1.0)
        m = measure(pts)
        idle_during = round(base * m["seconds"], 2)  # idle renders expected over the same time
        net = max(m["renders"] - idle_during, 0)
        rows.append({
            "set": name, **m, "idle_per_s": base, "per_move": round(m["renders"] / m["moves"], 2),
            "net_per_move": round(net / m["moves"], 2),
        })
    result = {"label": args.label, "channel": args.channel, "rows": rows}
    print(f"[{args.label}] channel=#{args.channel} moves={args.moves}")
    print(f"{'set':10} {'moves':>5} {'renders':>7} {'sec':>6} {'idle/s':>6} {'renders/move':>12} {'net/move':>8}")
    for r in rows:
        print(f"{r['set']:10} {r['moves']:>5} {r['renders']:>7} {r['seconds']:>6} {r['idle_per_s']:>6} "
              f"{r['per_move']:>12} {r['net_per_move']:>8}")
    if args.out:
        with open(args.out, "a", encoding="utf-8") as f:
            f.write(json.dumps(result, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
