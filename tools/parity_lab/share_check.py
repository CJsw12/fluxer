"""Automated two-way screen-share and voice-audio check between the Rust client (parity probe on)
and the official desktop app (CDP). No human needed; both apps must be logged in to the same test server.

    python -I tools/parity_lab/share_check.py --guild G --channel C --out DIR
        [--attach 9334] [--launch-rust PATH_TO_EXE] [--restore-channel CH]
        [--source REGEX] [--rust-window TITLE]

Steps: both join the voice channel with mics muted -> Rust opens screen-share picker via .flx,
selects source/quality and clicks Go Live -> official watches and must receive moving video ->
Rust stops -> official shares the Rust client window -> Rust watches via .flx and must render
moving video without colour cast and with "<name>'s screen" header (no raw "user_") ->
voice participation and speaking structures are inspected on both sides -> finally cleans up both apps.
The muted-microphone check does not verify audible playback.
Verdicts land in DIR/share_check.json.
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

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
DEFAULT_RESTORE_CHANNEL = "1572284491404148743"
STAGE = (405, 125, 1002, 508)  # fallback watched-stream area in the Rust voice stage at 1280x800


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

FLX_CONTROL_BAR_BTN = "voice.voice-control-bar.voice-control-bar-inner.button.undefined--4"
FLX_PANEL_MEDIA_BTN = "voice.voice-connection-status.local-participant-controls.media-button.undefined"
FLX_PICKER_MODAL = "voice.screen-share-picker-modal.preloader.root"
FLX_PICKER_TAB = "ui.tabs.tab.button"  # index 1 = "Entire screen"
FLX_PICKER_APPLICATIONS_TAB = "voice.screen-share-picker-modal.tabs.tab-label"
FLX_PICKER_SOURCE = "voice.screen-share-picker-modal.card.button"  # clicking a card starts the share
FLX_WATCH_STREAM = "voice.voice-stage.watch-stream"
FLX_VIEWER_HEADER = "voice.video-viewer.header"
FLX_VIEWER_STAGE = "voice.video-viewer.stage"
FLX_SPEAKING_STATE = "voice.voice-stage.speaking-state"
FLX_PARTICIPANT_SPEAKING = "voice.voice-stage.participant-speaking"


def official(attach: int, *args: str) -> dict:
    r = subprocess.run(
        ["node", str(HERE / "voice_official.mjs"), "--attach", str(attach), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=120,
    )
    line = (r.stdout.strip().splitlines() or ["{}"])[-1]
    try:
        return json.loads(line)
    except json.JSONDecodeError:
        return {"error": (r.stderr or r.stdout)[-300:]}


def inspect_elements() -> list[dict]:
    res = rp.send("probe_inspect")
    if not res.get("ok"):
        return []
    return res.get("elements") or []


def find_flx(elements: list[dict], flx_id: str) -> list[dict]:
    return [e for e in elements if e.get("flx") == flx_id]


def pick_rust_source(window_title: str | None) -> dict:
    picker_open = bool(find_flx(inspect_elements(), FLX_PICKER_MODAL))
    steps = {"picker_open": picker_open, "go_live": {"ok": False}}
    if not picker_open:
        return steps
    if window_title is None:
        tab = rp.send("probe_click", flx=FLX_PICKER_TAB, index=1)
    else:
        tab = rp.send("probe_click", flx=FLX_PICKER_APPLICATIONS_TAB)
    steps["select_source_tab"] = tab
    if not tab.get("ok"):
        return steps
    time.sleep(1.0)
    cards = find_flx(inspect_elements(), FLX_PICKER_SOURCE)
    steps["source_count"] = len(cards)
    if window_title is None:
        matches = [0] if cards else []
    else:
        matches = [i for i, card in enumerate(cards) if card.get("text") == window_title]
    steps["matching_sources"] = len(matches)
    if len(matches) == 1:
        # shortcut: probe clicks use snapshot indices, match titles in the probe if windows change during a run.
        steps["go_live"] = rp.send("probe_click", flx=FLX_PICKER_SOURCE, index=matches[0])
    return steps


def click_share_button() -> dict:
    """Clicks the Rust screen-share toggle via .flx (control bar button, fallback panel index 1)."""
    res = rp.send("probe_click", flx=FLX_CONTROL_BAR_BTN)
    if res.get("ok"):
        return res
    return rp.send("probe_click", flx=FLX_PANEL_MEDIA_BTN, index=1)


def wait_for_voice_connected(timeout: float = 35.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        state = rp.send("probe_app", cmd="state", args={"last": 0})
        if state.get("voice", {}).get("state") == "Connected":
            return True
        time.sleep(0.5)
    return False


def stop_rust_share() -> dict:
    click = click_share_button()
    if not click.get("ok"):
        return {"ok": False, "click": click}
    time.sleep(0.5)
    stop_menu = rp.send("probe_click", flx="voice.active-screen-share-menu.stop")
    deadline = time.time() + 15.0
    self_stream = None
    ok = False
    while time.time() < deadline:
        state = rp.send("probe_app", cmd="state", args={"last": 0})
        self_stream = state.get("voice", {}).get("stream", {}).get("self_stream")
        if state.get("ok") is True and self_stream is False:
            ok = True
            break
        time.sleep(0.5)
    return {
        "ok": ok,
        "click": click,
        "stop_menu": stop_menu,
        "self_stream": self_stream,
    }


def stage_crop_box() -> tuple[int, int, int, int]:
    """Resolves the watched video viewer box via .flx, falling back to STAGE."""
    matches = find_flx(inspect_elements(), FLX_VIEWER_STAGE)
    if matches:
        x, y, w, h = matches[0].get("rect", [0, 0, 0, 0])
        if w > 80 and h > 80:
            return (int(x + 12), int(y + 40), int(x + w - 12), int(y + h - 12))
    return STAGE


def pixels(path: Path, box: tuple[int, int, int, int]):
    from PIL import Image  # noqa: PLC0415

    im = Image.open(path).convert("RGB").crop(box)
    return im, (list(im.get_flattened_data()) if hasattr(im, "get_flattened_data") else list(im.getdata()))


def red_cast(path: Path, box: tuple[int, int, int, int]) -> float:
    """Share of strongly red-dominant pixels; dark UI video should be close to 0."""
    _, px = pixels(path, box)
    return round(sum(1 for r, g, b in px if r > g + 40 and r > b + 40) / max(len(px), 1), 3)


def changed(a: Path, b: Path, box: tuple[int, int, int, int]) -> float:
    from PIL import ImageChops, ImageStat  # noqa: PLC0415

    ia, _ = pixels(a, box)
    ib, _ = pixels(b, box)
    return round(sum(ImageStat.Stat(ImageChops.difference(ia, ib)).mean), 3)


def ensure_rust_mic_muted() -> str:
    """Read self_mute via parity probe IPC before toggling the mute button."""
    state = rp.send("probe_app", cmd="state", args={"last": 0})
    voice = state.get("voice") if isinstance(state, dict) else None
    if isinstance(voice, dict) and isinstance(voice.get("self_mute"), bool):
        if voice["self_mute"]:
            return "already muted"
        res = rp.send("probe_click", flx="app.user-area.user-area-inner.control-button.mute")
        return "muted now" if res.get("ok") else "unknown (mute click failed)"
    return "unknown (mic state not found)"


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Check two-way screen sharing on the dedicated test server.")
    parser.add_argument("--guild", required=True)
    parser.add_argument("--channel", required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--attach", type=int, default=9334)
    parser.add_argument("--launch-rust", type=Path)
    parser.add_argument("--restore-channel", default=DEFAULT_RESTORE_CHANNEL)
    parser.add_argument("--source", default="Fluxer - #", help="Official client window-title regex")
    parser.add_argument("--rust-window", help="Exact title to share from the Rust client's Applications tab")
    opts = parser.parse_args(argv)
    if opts.rust_window is not None and not opts.rust_window.strip():
        parser.error("--rust-window requires a non-empty title")
    return opts


def main(argv: list[str]) -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    opts = parse_args(argv)
    guild, channel, out = opts.guild, opts.channel, opts.out
    attach = opts.attach
    out.mkdir(parents=True, exist_ok=True)
    report: dict = {}
    rust_proc: subprocess.Popen | None = None

    try:
        if opts.launch_rust:
            rust_proc = launch_rust_same_desktop(opts.launch_rust)
            report["rust_launched_pid"] = rust_proc.pid

        rp.send("probe_resize", w=1280.0, h=800.0)
        mute = ensure_rust_mic_muted()
        report["rust_mic"] = mute
        report["rust_join"] = rp.deep_link(f"fluxer://scene/voice/{guild}/{channel}")
        connected = wait_for_voice_connected(35.0)
        report["rust_connected"] = connected
        if connected:
            time.sleep(1.5)
        report["official_join"] = official(attach, "join", "--guild", guild, "--channel", channel)

        # Rust -> official via Screen Share Picker modal (.flx driven)
        rp.send("probe_key", key="escape")
        time.sleep(0.3)
        report["rust_share_open"] = click_share_button()
        time.sleep(1.5)
        if not find_flx(inspect_elements(), FLX_PICKER_MODAL):
            rp.send("probe_key", key="escape")
            time.sleep(0.5)
            report["rust_share_open_retry"] = click_share_button()
            time.sleep(1.5)
        picker_steps = pick_rust_source(opts.rust_window)
        report["rust_picker"] = picker_steps
        if not picker_steps["go_live"].get("ok"):
            print("Rust share source could not be selected. See share_check.json.", file=sys.stderr)
            return 1
        time.sleep(6)
        rp.screenshot(out / "rust_sharing.png")
        watch = official(attach, "watch")
        vids = watch.get("videos") or []
        report["rust_to_official"] = {
            **watch,
            "picker_ok": True,
            "pass": (
                bool(vids)
                and vids[0].get("width", 0) > 0
                and vids[0].get("frames_2s", 0) > 0
            ),
        }
        report["rust_share_stop"] = stop_rust_share()
        if not report["rust_share_stop"]["ok"]:
            print("Rust did not confirm that sharing stopped. See share_check.json.", file=sys.stderr)
            return 1

        # official -> Rust (shares the Rust client window, so nothing private leaves the machine)
        report["official_share"] = official(attach, "share", "--source", opts.source)
        time.sleep(4)
        report["rust_watch_click"] = rp.send("probe_click", flx=FLX_WATCH_STREAM, index=0)
        time.sleep(8)

        els_watching = inspect_elements()
        header_matches = find_flx(els_watching, FLX_VIEWER_HEADER)
        header_text = (header_matches[0].get("text") or "") if header_matches else ""
        header_ok = ("'s screen" in header_text) and ("user_" not in header_text)
        box = stage_crop_box()

        a, b = out / "rust_watch_a.png", out / "rust_watch_b.png"
        rp.screenshot(a)
        rp.send("probe_hover", x=200.0, y=149.0)  # change the shared window so the video must move
        time.sleep(3)
        rp.screenshot(b)
        rp.send("probe_hover", x=1240.0, y=760.0)
        cast, delta = red_cast(a, box), changed(a, b, box)
        report["official_to_rust"] = {
            "header_text": header_text,
            "header_ok": header_ok,
            "crop_box": list(box),
            "red_cast": cast,
            "frame_change": delta,
            "pass": header_ok and cast < 0.02 and delta > 0.05,
        }

        # Voice audio & speaking structure check (valid even while microphones are muted)
        official_audio = official(attach, "audio")
        speaking_els = find_flx(els_watching, FLX_SPEAKING_STATE)
        participant_speaking = [e.get("text") for e in find_flx(els_watching, FLX_PARTICIPANT_SPEAKING)]
        rust_speaking_text = (speaking_els[0].get("text") or "") if speaking_els else ""
        rust_audio_ok = rust_speaking_text.startswith("active=") and bool(participant_speaking)
        official_audio_ok = bool(official_audio.get("in_voice")) and isinstance(
            official_audio.get("audio_elements"), int
        )
        report["voice_audio"] = {
            "official": official_audio,
            "rust_speaking_state": rust_speaking_text,
            "rust_participants": participant_speaking,
            "audible_playback_verified": False,
            "pass_criteria": "official.in_voice && numeric audio_elements && rust speaking_state & participant_speaking present",
            "pass": official_audio_ok and rust_audio_ok,
        }
    finally:
        # Always stop sharing, leave voice in both apps, restore official #markdown, and stop launched Rust.
        try:
            report["official_stop"] = official(attach, "stop")
        except Exception as exc:
            report["official_stop_error"] = str(exc)
        try:
            report["official_leave"] = official(attach, "leave")
        except Exception as exc:
            report["official_leave_error"] = str(exc)
        try:
            report["official_restore"] = official(
                attach, "restore", "--guild", guild, "--channel", opts.restore_channel
            )
        except Exception as exc:
            report["official_restore_error"] = str(exc)
        try:
            report["rust_leave"] = rp.deep_link("fluxer://scene/voice-leave")
        except Exception as exc:
            report["rust_leave_error"] = str(exc)
        if rust_proc is not None:
            try:
                rust_proc.terminate()
                rust_proc.wait(timeout=10)
            except Exception:
                try:
                    rust_proc.kill()
                except Exception:
                    pass

        (out / "share_check.json").write_text(json.dumps(report, ensure_ascii=False, indent=1), encoding="utf-8")
    r2o = report.get("rust_to_official", {}).get("pass", False)
    o2r = report.get("official_to_rust", {}).get("pass", False)
    va = report.get("voice_audio", {}).get("pass", False)
    ok = bool(r2o and o2r and va)
    print(
        json.dumps(
            {
                "rust_to_official": report.get("rust_to_official"),
                "official_to_rust": report.get("official_to_rust"),
                "voice_audio": report.get("voice_audio"),
            },
            ensure_ascii=False,
        )
    )
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
