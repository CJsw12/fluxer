"""Live M9.3 resize parity checker against official CDP measurements (`Logs/parity/m93_official/resize_spec.json`).

    python -I tools/parity_lab/check_resize.py --launch-rust dist/fluxer_client/fluxer_client.exe --out Logs/parity/m93_after
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rust_probe as rp  # noqa: E402

REPO = Path(__file__).resolve().parents[2]
GUILD = "1572284491404148736"
CHANNEL = "1572284491404148743"
VOICE_CHANNEL = "1572284491404148740"

SB_HANDLE = "app.sidebar-resize-handle"
SB_INDICATOR = "app.sidebar-resize-handle.indicator"
SB_NAV = "app.guild-sidebar.guild-navbar"
USER_AREA = "app.user-area.user-area-inner.section"
HEADER = "channel.channel-header.header-wrapper"
EMOJI_PANEL = "expressions.expression-picker-popout.container"
EMOJI_HANDLE = "ui.resizable-pane.resizable-pane-handles.handle.button"
VOICE_SECTION = "voice.compact-voice-call-view.compact-voice-call-view-inner.section.voice-root-pointer-activity"
VOICE_HANDLE = "voice.compact-voice-call-view.compact-voice-call-view-inner.resize-handle.resize-key-down"


def launch_rust_same_desktop(exe: Path) -> subprocess.Popen:
    env = dict(os.environ)
    env.pop("SSL_CERT_FILE", None)
    env["FLUXER_PARITY_PROBE"] = "1"
    env["LOCALAPPDATA"] = os.environ.get("PARITY_PROFILE", str(REPO.parent / "Logs" / "fluxer_test_profile"))
    ipc = rp.DEFAULT_IPC
    old_mtime = ipc.stat().st_mtime if ipc.exists() else 0.0
    proc = subprocess.Popen([str(exe), "--no-os-integration"], cwd=str(exe.parent), env=env)
    deadline = time.time() + 35.0
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"Rust client exited early with code {proc.returncode}")
        if ipc.exists() and ipc.stat().st_mtime > old_mtime:
            try:
                info = json.loads(ipc.read_text(encoding="utf-8"))
                if int(info.get("pid", 0)) == proc.pid:
                    r = rp.send("probe_inspect")
                    if r.get("ok"):
                        status = next(
                            (e.get("text") for e in r.get("elements", []) if e.get("flx") == "app.user-area.user-area-inner.user-status"),
                            None,
                        )
                        if status == "Online":
                            print(f"rust launched pid={proc.pid} status=Online")
                            return proc
            except Exception:
                pass
        time.sleep(0.5)
    proc.terminate()
    raise RuntimeError("Rust client did not reach Status: Online within 35s")


def rect_of(inspect_data: dict, flx: str, index: int = 0) -> list[int] | None:
    hits = [e for e in inspect_data.get("elements", []) if e.get("flx") == flx]
    if 0 <= index < len(hits):
        return [round(v) for v in hits[index]["rect"]]
    return None


def inspect_settled() -> dict:
    # Drag, click and key IPC calls acknowledge on the next frame.
    return rp.send("probe_inspect")


def drag_and_inspect(
    name: str, handle: str, target: str, axis: int, start: int, to_x: float, to_y: float,
    *, index: int = 0, steps: int = 8, tol: int = 2,
) -> dict:
    def geometry(frame: dict):
        return rect_of(frame, handle, index), rect_of(frame, target)

    def wait_for_geometry(accept, timeout):
        previous = None
        stable = False

        def ready(frame):
            nonlocal previous, stable
            current = geometry(frame)
            stable = current == previous
            previous = current
            hit, measured = current
            return stable and hit and measured and accept(measured[axis])

        frame = rp.inspect_until(ready, timeout)
        return frame, stable and bool(frame.get("ok"))

    for attempt in range(2):
        parked = rp.send("probe_hover", flx=handle, index=index)
        frame, stable = wait_for_geometry(lambda value: abs(value - start) <= tol, 0.75)
        hit, measured = geometry(frame)
        if not parked.get("ok") or not stable or not hit or not measured or abs(measured[axis] - start) > tol:
            print(f"  {name}: drag start unavailable (wanted {start}, got {measured}, hover={parked})")
            return {}
        before = measured[axis]
        reply = rp.send("probe_drag", flx=handle, index=index, to_x=to_x, to_y=to_y, steps=steps)
        frame, stable = wait_for_geometry(lambda value: value != before, 0.75)
        hit, measured = geometry(frame)
        if not stable or not hit or not measured:
            print(f"  {name}: drag result did not settle")
            return {}
        if measured[axis] != before:
            return frame
        if attempt == 0:
            print(f"  {name}: retrying unapplied drag (still {before}, probe ok={reply.get('ok')})")
    return frame


def check_eq(checks: list[dict], name: str, got, want, tol: int = 2) -> None:
    if got is None:
        ok = False
    elif isinstance(want, (int, float)) and isinstance(got, (int, float)):
        ok = abs(got - want) <= tol
    elif isinstance(want, list) and isinstance(got, list) and len(want) == len(got):
        ok = all(abs(a - b) <= tol for a, b in zip(got, want))
    else:
        ok = got == want
    checks.append({"name": name, "ok": ok, "got": got, "want": want})
    status = "PASS" if ok else "FAIL"
    print(f"  [{status}] {name:38} got={got} want={want}")


def main(argv: list[str]) -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(
        description="Live resize parity check (sidebar, emoji picker, voice split) against official CDP measurements. "
        "The voice-split scene starts from the 320px default and restores the saved height on voice-leave.",
    )
    parser.add_argument("--selftest", action="store_true", help="run the offline selftest and exit")
    parser.add_argument("--out", default="Logs/parity/m93_after", help="report output directory")
    parser.add_argument("--spec", default="Logs/parity/m93_official/resize_spec.json", help="official resize spec JSON")
    parser.add_argument("--launch-rust", default=None, metavar="EXE", help="launch this Rust client exe for the run")
    args = parser.parse_args(argv)
    if args.selftest:
        selftest()
        return 0
    out = Path(args.out)
    spec_path = Path(args.spec)
    exe = args.launch_rust
    out.mkdir(parents=True, exist_ok=True)
    spec = json.loads(spec_path.read_text(encoding="utf-8"))

    proc = launch_rust_same_desktop(Path(exe)) if exe else None
    checks: list[dict] = []
    joined_voice = False
    # The voice step force-mutes before joining (no live audio); remember the user's state so
    # it can be restored afterwards (docs/PARITY_LAB.md 10.5: mic stays on between runs).
    was_muted = "Unmute microphone" in json.dumps(rp.send("probe_inspect").get("a11y", ""))

    try:
        rp.send("probe_resize", w=1280.0, h=800.0)
        rp.deep_link(f"fluxer://channels/{GUILD}/{CHANNEL}")
        rp.inspect_until(rp.markdown_ready, 1.5)
        for _ in range(2):
            rp.send("probe_key", keystroke="escape")

        # 1. Sidebar width resize
        print("=== Sidebar Resize ===")
        rp.send("probe_dblclick", flx=SB_HANDLE)
        d0 = inspect_settled()
        sb_spec = spec["sidebar"]
        check_eq(checks, "sidebar.default.nav_w", (rect_of(d0, SB_NAV) or [0, 0, 0, 0])[2], sb_spec["default"]["navbar"]["rect"][2])
        check_eq(checks, "sidebar.default.user_area_w", (rect_of(d0, USER_AREA) or [0, 0, 0, 0])[2], sb_spec["default"]["user_area"]["rect"][2])
        check_eq(checks, "sidebar.default.header_x", (rect_of(d0, HEADER) or [0, 0, 0, 0])[0], sb_spec["default"]["channel_header"]["rect"][0])
        check_eq(checks, "sidebar.default.handle_rect", rect_of(d0, SB_HANDLE), sb_spec["default"]["handle"]["rect"], tol=4)

        dmin = drag_and_inspect("sidebar.min", SB_HANDLE, SB_NAV, 2, sb_spec["default"]["navbar"]["rect"][2],
                                150.0, 350.0, steps=10)
        check_eq(checks, "sidebar.min.nav_w", (rect_of(dmin, SB_NAV) or [0, 0, 0, 0])[2], sb_spec["min"]["navbar"]["rect"][2])
        check_eq(checks, "sidebar.min.user_area_w", (rect_of(dmin, USER_AREA) or [0, 0, 0, 0])[2], sb_spec["min"]["user_area"]["rect"][2])
        check_eq(checks, "sidebar.min.header_x", (rect_of(dmin, HEADER) or [0, 0, 0, 0])[0], sb_spec["min"]["channel_header"]["rect"][0])

        dmax = drag_and_inspect("sidebar.max", SB_HANDLE, SB_NAV, 2, sb_spec["min"]["navbar"]["rect"][2],
                                650.0, 350.0, steps=10)
        check_eq(checks, "sidebar.max.nav_w", (rect_of(dmax, SB_NAV) or [0, 0, 0, 0])[2], sb_spec["max"]["navbar"]["rect"][2])
        check_eq(checks, "sidebar.max.user_area_w", (rect_of(dmax, USER_AREA) or [0, 0, 0, 0])[2], sb_spec["max"]["user_area"]["rect"][2])
        check_eq(checks, "sidebar.max.header_x", (rect_of(dmax, HEADER) or [0, 0, 0, 0])[0], sb_spec["max"]["channel_header"]["rect"][0])

        rp.send("probe_dblclick", flx=SB_HANDLE)
        drst = inspect_settled()
        check_eq(checks, "sidebar.dblclick_reset", (rect_of(drst, SB_NAV) or [0, 0, 0, 0])[2], sb_spec["after_double_click"]["navbar"]["rect"][2])

        rp.send("probe_click", flx=SB_HANDLE)
        rp.send("probe_key", keystroke="right")
        check_eq(checks, "sidebar.key.right", (rect_of(inspect_settled(), SB_NAV) or [0, 0, 0, 0])[2], sb_spec["keyboard"]["after_arrow_right"])
        rp.send("probe_key", keystroke="shift-right")
        check_eq(checks, "sidebar.key.shift_right", (rect_of(inspect_settled(), SB_NAV) or [0, 0, 0, 0])[2], sb_spec["keyboard"]["after_shift_arrow_right"])
        rp.send("probe_key", keystroke="home")
        check_eq(checks, "sidebar.key.home", (rect_of(inspect_settled(), SB_NAV) or [0, 0, 0, 0])[2], sb_spec["keyboard"]["after_home"])
        rp.send("probe_key", keystroke="end")
        check_eq(checks, "sidebar.key.end", (rect_of(inspect_settled(), SB_NAV) or [0, 0, 0, 0])[2], sb_spec["keyboard"]["after_end"])
        rp.send("probe_key", keystroke="enter")
        check_eq(checks, "sidebar.key.enter_reset", (rect_of(inspect_settled(), SB_NAV) or [0, 0, 0, 0])[2], sb_spec["keyboard"]["after_enter_reset"])

        # 2. Emoji picker resize
        print("=== Emoji Picker Resize ===")
        rp.deep_link("fluxer://scene/emoji-picker")
        ep0 = rp.inspect_until(lambda d: rect_of(d, EMOJI_HANDLE, 1) is not None, 0.85)
        ep_spec = spec["expression_picker"]
        check_eq(checks, "emoji.default.rect", rect_of(ep0, EMOJI_PANEL), ep_spec["default_container"]["rect"], tol=4)
        left_rect = rect_of(ep0, EMOJI_HANDLE, index=1)
        top_rect = rect_of(ep0, EMOJI_HANDLE, index=0)
        if left_rect:
            ep_wide = drag_and_inspect("emoji.snap_wider", EMOJI_HANDLE, EMOJI_PANEL, 2,
                                       ep_spec["default_container"]["rect"][2],
                                       float(left_rect[0] - 144), float(left_rect[1] + 50), index=1, tol=4)
            ep_min_w = drag_and_inspect("emoji.min_w", EMOJI_HANDLE, EMOJI_PANEL, 2, 736,
                                        950.0, float(left_rect[1] + 50), index=1, tol=48)
        else:
            ep_wide = ep_min_w = {}
        check_eq(checks, "emoji.snap_wider.w", (rect_of(ep_wide, EMOJI_PANEL) or [0, 0, 0, 0])[2], 736, tol=48)
        check_eq(checks, "emoji.min_w", (rect_of(ep_min_w, EMOJI_PANEL) or [0, 0, 0, 0])[2], 400)
        ep_min_h = drag_and_inspect("emoji.min_h", EMOJI_HANDLE, EMOJI_PANEL, 3,
                                    ep_spec["default_container"]["rect"][3], 800.0, 700.0, tol=4) if top_rect else {}
        check_eq(checks, "emoji.min_h", (rect_of(ep_min_h, EMOJI_PANEL) or [0, 0, 0, 0])[3], 360)
        rp.send("probe_dblclick", flx=EMOJI_HANDLE, index=1)
        ep_rst = inspect_settled()
        check_eq(checks, "emoji.dblclick_reset", (rect_of(ep_rst, EMOJI_PANEL) or [0, 0, 0, 0])[2:], ep_spec["default_container"]["rect"][2:], tol=4)
        rp.send("probe_key", keystroke="escape")
        time.sleep(0.3)

        # 3. Compact voice call <-> chat split height
        print("=== Voice Split Resize ===")
        rp.deep_link("fluxer://scene/voice-mute/on")
        time.sleep(0.3)
        rp.deep_link(f"fluxer://scene/voice-split/{GUILD}/{VOICE_CHANNEL}")
        joined_voice = True
        vc0 = rp.inspect_until(
            lambda d: rect_of(d, VOICE_SECTION) is not None and rect_of(d, VOICE_HANDLE) is not None, 4.75,
        )
        vc_spec = spec["voice_compact"]
        check_eq(checks, "voice_split.default.h", (rect_of(vc0, VOICE_SECTION) or [0, 0, 0, 0])[3], vc_spec["default_section"]["rect"][3], tol=4)

        vh_rect = rect_of(vc0, VOICE_HANDLE)
        if vh_rect:
            vc_max = drag_and_inspect("voice_split.drag_max", VOICE_HANDLE, VOICE_SECTION, 3,
                                      vc_spec["default_section"]["rect"][3], float(vh_rect[0] + vh_rect[2] / 2), 760.0, tol=4)
            check_eq(checks, "voice_split.drag_max.h", (rect_of(vc_max, VOICE_SECTION) or [0, 0, 0, 0])[3], vc_spec["drag_max"]["rect"][3], tol=4)

            rp.send("probe_click", flx=VOICE_HANDLE)
            rp.send("probe_key", keystroke="up")
            vc_up = inspect_settled()
            check_eq(checks, "voice_split.key.up.h", (rect_of(vc_up, VOICE_SECTION) or [0, 0, 0, 0])[3], vc_spec["keyboard"]["after_arrow_up"], tol=4)

            vc_min = drag_and_inspect("voice_split.drag_min", VOICE_HANDLE, VOICE_SECTION, 3,
                                      vc_spec["keyboard"]["after_arrow_up"], float(vh_rect[0] + vh_rect[2] / 2), 120.0, tol=4)
            check_eq(checks, "voice_split.drag_min.h", (rect_of(vc_min, VOICE_SECTION) or [0, 0, 0, 0])[3], vc_spec["drag_min"]["rect"][3], tol=4)
        else:
            check_eq(checks, "voice_split.handle_present", None, "handle rect")
    finally:
        if joined_voice:
            try:
                rp.deep_link("fluxer://scene/voice-leave")
                time.sleep(0.8)
                rp.deep_link(f"fluxer://scene/voice-mute/{'on' if was_muted else 'off'}")
                time.sleep(0.3)
                rp.deep_link(f"fluxer://channels/{GUILD}/{CHANNEL}")
                time.sleep(0.5)
            except Exception:
                pass
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()

    passed = sum(1 for c in checks if c["ok"])
    report = {"passed": passed, "total": len(checks), "checks": checks}
    (out / "resize_report.json").write_text(json.dumps(report, indent=1), encoding="utf-8")
    print(f"\nSUMMARY: {passed}/{len(checks)} passed -> {out / 'resize_report.json'}")
    return 0 if passed == len(checks) else 1


def selftest() -> None:
    from unittest.mock import patch

    def frame(width):
        return {"ok": True, "elements": [
            {"flx": SB_HANDLE, "rect": [width, 0, 6, 10]},
            {"flx": SB_NAV, "rect": [0, 0, width, 10]},
        ]}

    def check(samples, expected, moves):
        frames = iter(map(frame, samples))

        def inspect_until(ready, _timeout):
            first, last = next(frames), next(frames)
            assert not ready(first)
            ready(last)
            return last

        with patch.object(rp, "inspect_until", inspect_until), patch.object(rp, "send", return_value={"ok": True}) as send:
            result = drag_and_inspect("selftest", SB_HANDLE, SB_NAV, 2, 320, 150.0, 350.0)
            assert rect_of(result, SB_NAV) == expected
            assert sum(call.args[0] == "probe_drag" for call in send.call_args_list) == moves

    check([320] * 6 + [200] * 2, [0, 0, 200, 10], 2)
    check([320] * 2 + [480] * 2, [0, 0, 480, 10], 1)
    check([480] * 2, None, 0)
    print("check_resize selftest: OK")


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
