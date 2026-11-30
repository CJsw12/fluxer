"""Long-run memory probe: cycles channels and opens profiles, logs RSS and cache lengths every interval.

Each round walks the text channels of the test guild (deep link), opens a few member profiles
(member-list row click + Escape), then idles until the interval ends. A CSV row is written after the
work (phase `work`) and at the end of the idle part (phase `idle`), so growth from the walk and growth
over time can be told apart. The client PID is pinned at the start; if it changes the run stops.

    python -I tools/parity_lab/memory_longrun.py --minutes 30 --interval 300 --out target/parity-tmp/runner/memory_longrun_core27.csv

Needs a client build with the `caches` probe action. Test server only; no real cursor input.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import probe_api as p  # noqa: E402

MEMBER_ROW = "channel.member-list-item.content"
HEADER = "t_min,phase,rss_mb,private_mb,windows,outgoing,parked,profile_cache,image_entries,image_pixels,image_mb,renders"


def process_mb(pid: int) -> tuple[float, float]:
    """(working set, private bytes) in MB for one pid, via PowerShell."""
    cmd = f"$q = Get-Process -Id {pid}; \"$($q.WorkingSet64) $($q.PrivateMemorySize64)\""
    r = subprocess.run(["powershell", "-NoProfile", "-Command", cmd], capture_output=True, text=True, timeout=60)
    ws, priv = (int(x) for x in r.stdout.split())
    return round(ws / 1048576, 1), round(priv / 1048576, 1)


def sample(pid: int, t0: float, phase: str) -> str:
    rss, priv = process_mb(pid)
    c = p.app("caches")
    row = (
        f"{(time.time() - t0) / 60:.1f},{phase},{rss},{priv},{c['windows']},{c['outgoing']},{c['parked']},"
        f"{c['profile_cache']},{c['image_entries']},{c['image_pixels']},{c['image_bytes'] / 1048576:.1f},{c['renders']}"
    )
    print(row, flush=True)
    return row


def text_channels() -> list[str]:
    guild = p.guild_id()
    reply = p.rest().get(f"/guilds/{guild}/channels")
    return [c["id"] for c in reply.json if c.get("type") == 0][:10]


def work(guild: str, channels: list[str], profiles: int) -> None:
    for cid in channels:
        p.link(f"fluxer://channels/{guild}/{cid}")
        time.sleep(1.5)
        for index in range(min(profiles, len(p.elements(MEMBER_ROW)))):
            p.click(MEMBER_ROW, index)
            time.sleep(0.8)
            p.key("escape")
            time.sleep(0.3)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--minutes", type=float, default=30)
    ap.add_argument("--interval", type=float, default=300, help="seconds between rounds")
    ap.add_argument("--profiles", type=int, default=2, help="profiles opened per channel")
    ap.add_argument("--out", default="")
    args = ap.parse_args()

    pid = int(p._rp.pid())
    guild = p.guild_id()
    channels = text_channels()
    print(f"pid={pid} guild={guild} channels={len(channels)}", flush=True)
    out = open(args.out, "w", encoding="utf-8") if args.out else None

    def log(row: str) -> None:
        if out:
            out.write(row + "\n")
            out.flush()

    if out:
        out.write(HEADER + "\n")
    print(HEADER, flush=True)
    t0 = time.time()
    log(sample(pid, t0, "start"))
    rounds = int(args.minutes * 60 // args.interval)
    for n in range(rounds):
        round_end = t0 + (n + 1) * args.interval
        if int(p._rp.pid()) != pid:
            log("client restarted: stop")
            break
        try:
            work(guild, channels, args.profiles)
        except Exception as exc:  # keep sampling; a failed walk is itself a data point
            print(f"work failed: {exc}", flush=True)
        log(sample(pid, t0, "work"))
        time.sleep(max(round_end - time.time(), 0))
        log(sample(pid, t0, "idle"))
    if out:
        out.close()


if __name__ == "__main__":
    main()
