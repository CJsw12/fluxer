#!/usr/bin/env python3
"""CPU and frame rate while a window is moved or resized, without touching the real mouse cursor.

    python -I tools/parity_lab/window_move_cpu.py rust|official [--mode move|resize|both] [--secs 3] [--runs 3]

Replays what a title-bar drag does to the window (`WM_ENTERSIZEMOVE`, a stream of `SetWindowPos` calls at 60 Hz,
`WM_EXITSIZEMOVE`) from this process. Never calls `SetCursorPos`/`mouse_event`/`SendInput`; the user shares the PC.

CPU is measured from process cycle counters (`QueryProcessCycleTime`, immune to the coarse tick sampling that made the
earlier numbers jump between 2 and 48 %) and expressed as a percentage of one fully busy core, calibrated with a
spinning thread. For `official` all Electron processes of the CDP-launched test app are summed.
Renders per second: Rust = `probe_app state` render counter, official = `requestAnimationFrame` callbacks (CDP).
The window is restored to its original rectangle at the end.
"""

from __future__ import annotations

import argparse
import ctypes
import ctypes.wintypes as w
import json
import math
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

u32 = ctypes.windll.user32
k32 = ctypes.windll.kernel32
k32.OpenProcess.restype = w.HANDLE
k32.GetCurrentThread.restype = w.HANDLE
k32.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
k32.CloseHandle.argtypes = [w.HANDLE]
k32.QueryProcessCycleTime.argtypes = [w.HANDLE, ctypes.POINTER(ctypes.c_ulonglong)]
k32.QueryThreadCycleTime.argtypes = [w.HANDLE, ctypes.POINTER(ctypes.c_ulonglong)]
u32.SetWindowPos.argtypes = [w.HWND, w.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, w.UINT]
u32.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]

SWP_NOZORDER, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOMOVE = 0x0004, 0x0010, 0x0001, 0x0002
WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE = 0x0231, 0x0232
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000


def pids_of_exe(exe: Path) -> list[int]:
    import env  # noqa: PLC0415

    return [p["pid"] for p in env.process_snapshot() if env.matches_exe(p, exe)]


def main_window(pids: list[int], cls: str) -> int:
    found: list[int] = []

    @ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def cb(h, _):
        if not u32.IsWindowVisible(h):
            return True
        pid = w.DWORD()
        u32.GetWindowThreadProcessId(h, ctypes.byref(pid))
        name = ctypes.create_unicode_buffer(100)
        u32.GetClassNameW(h, name, 100)
        if pid.value in pids and name.value == cls and u32.GetWindowTextLengthW(h) > 0:
            found.append(h)
        return True

    u32.EnumWindows(cb, 0)
    if not found:
        raise SystemExit(f"no visible {cls} window for pids {pids}")
    return found[0]


def cycles(pids: list[int]) -> int:
    total = 0
    for pid in pids:
        h = k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not h:
            continue
        c = ctypes.c_ulonglong()
        if k32.QueryProcessCycleTime(h, ctypes.byref(c)):
            total += c.value
        k32.CloseHandle(h)
    return total


def cycles_per_core_second() -> float:
    """Cycle-counter ticks one fully busy thread accumulates per wall second."""
    th = k32.GetCurrentThread()
    stop = time.perf_counter() + 0.5
    c0 = ctypes.c_ulonglong()
    k32.QueryThreadCycleTime(th, ctypes.byref(c0))
    t0 = time.perf_counter()
    while time.perf_counter() < stop:
        pass
    c1 = ctypes.c_ulonglong()
    k32.QueryThreadCycleTime(th, ctypes.byref(c1))
    return (c1.value - c0.value) / (time.perf_counter() - t0)


def rect(h: int) -> tuple[int, int, int, int]:
    r = w.RECT()
    u32.GetWindowRect(h, ctypes.byref(r))
    return r.left, r.top, r.right - r.left, r.bottom - r.top


def drive(h: int, mode: str, secs: float, hz: int = 60, amp: int = 60) -> int:
    """One title-bar-drag-like burst; returns the number of SetWindowPos calls."""
    x0, y0, w0, h0 = rect(h)
    u32.PostMessageW(h, WM_ENTERSIZEMOVE, 0, 0)
    n = 0
    start = time.perf_counter()
    step = 1.0 / hz
    try:
        while True:
            t = time.perf_counter() - start
            if t >= secs:
                break
            s = math.sin(t * 2 * math.pi * 0.7)
            if mode == "move":
                u32.SetWindowPos(h, 0, x0 + int(amp * s), y0 + int(amp * 0.5 * s), 0, 0, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE)
            else:
                u32.SetWindowPos(h, 0, 0, 0, w0 + int(amp * s), h0 + int(amp * 0.5 * s), SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE)
            n += 1
            nxt = start + n * step
            delay = nxt - time.perf_counter()
            if delay > 0:
                time.sleep(delay)
    finally:
        u32.SetWindowPos(h, 0, x0, y0, w0, h0, SWP_NOZORDER | SWP_NOACTIVATE)
        u32.PostMessageW(h, WM_EXITSIZEMOVE, 0, 0)
    return n


class RustFrames:
    def __init__(self) -> None:
        import probe_api as p  # noqa: PLC0415

        self.p = p

    def start(self) -> None:
        self.r0 = self.p.app("state").get("renders")

    def stop(self) -> int | None:
        r1 = self.p.app("state").get("renders")
        return None if self.r0 is None or r1 is None else r1 - self.r0


class OfficialFrames:
    """Counts requestAnimationFrame callbacks of the official page through a short-lived CDP node helper."""

    def __init__(self) -> None:
        self.script = HERE / "raf_count.mjs"

    def _run(self, mode: str) -> int | None:
        r = subprocess.run(["node", str(self.script), mode], capture_output=True, text=True, timeout=30)
        try:
            return int(r.stdout.strip().splitlines()[-1])
        except (ValueError, IndexError):
            return None

    def start(self) -> None:
        self._run("start")

    def stop(self) -> int | None:
        return self._run("stop")


def measure(label: str, target: str, mode: str, secs: float, runs: int) -> dict:
    import env  # noqa: PLC0415

    cfg = env.load_config()
    exe = cfg.rust_exe if target == "rust" else cfg.official_exe
    pids = pids_of_exe(exe)
    if not pids:
        raise SystemExit(f"{target} is not running")
    if target == "rust":
        h = main_window(pids, "Zed::Window")
        frames = RustFrames()
    else:
        h = main_window(pids, "Chrome_WidgetWin_1")
        frames = OfficialFrames()
    cps = cycles_per_core_second()
    out = {"target": target, "mode": mode, "window": rect(h), "runs": []}
    for _ in range(runs):
        time.sleep(1.5)  # settle
        idle0, ti0 = cycles(pids), time.perf_counter()
        time.sleep(2.0)
        idle = (cycles(pids) - idle0) / (time.perf_counter() - ti0) / cps * 100
        frames.start()
        c0, t0 = cycles(pids), time.perf_counter()
        calls = drive(h, mode, secs)
        dt = time.perf_counter() - t0
        c1 = cycles(pids)
        renders = frames.stop()
        out["runs"].append({
            "cpu_pct": round((c1 - c0) / dt / cps * 100, 1),
            "idle_cpu_pct": round(idle, 1),
            "renders_per_s": None if renders is None else round(renders / dt, 1),
            "setwindowpos_per_s": round(calls / dt, 1),
        })
    out["restored"] = rect(h)
    out["median_cpu_pct"] = statistics.median(r["cpu_pct"] for r in out["runs"])
    rps = [r["renders_per_s"] for r in out["runs"] if r["renders_per_s"] is not None]
    out["median_renders_per_s"] = statistics.median(rps) if rps else None
    out["median_idle_cpu_pct"] = statistics.median(r["idle_cpu_pct"] for r in out["runs"])
    return out


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("target", choices=["rust", "official"])
    ap.add_argument("--mode", choices=["move", "resize", "both"], default="both")
    ap.add_argument("--secs", type=float, default=3.0)
    ap.add_argument("--runs", type=int, default=3)
    args = ap.parse_args()
    modes = ["move", "resize"] if args.mode == "both" else [args.mode]
    res = [measure(args.target, args.target, m, args.secs, args.runs) for m in modes]
    print(json.dumps(res, ensure_ascii=False, indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
