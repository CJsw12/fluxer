"""Native audio engine live check (core15): input gain, VAD gate, per-user volume and echo, tester1 (Rust) vs tester2 (official app).

    python -I tools/parity_lab/audio_engine_check.py engine   # flag file on: test-tone uplink, gain/VAD/user-volume sweep
    python -I tools/parity_lab/audio_engine_check.py echo native|platform   # real microphone, tester2 plays a tone, official-side rx level

The engine is switched by `native_audio.flag` next to the worker exe (no client restart; the worker starts per join).
No cursor or global key input is used. The sweep always restores: flag removed, volumes 100%, VAD auto/50, voice left.
"""
import json
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE))
import probe_api as p  # noqa: E402

DIST = ROOT / "dist" / "fluxer_client"
FLAG = DIST / "native_audio.flag"
DIAG = ROOT / "target" / "parity-tmp" / "runner" / "core15_diag.json"
VOICE_CHANNEL = "Voice Room"
MUTE_FLX = "app.user-area.user-area-inner.control-button.mute"
TONE_AMP = 0.04


def official(*args: str) -> dict:
    r = subprocess.run(
        ["node", str(HERE / "voice_tone.mjs"), "--attach", "9334", *args],
        capture_output=True, text=True, encoding="utf-8", timeout=200,
    )
    line = (r.stdout.strip().splitlines() or ["{}"])[-1]
    try:
        return json.loads(line)
    except json.JSONDecodeError:
        return {"error": (r.stderr or r.stdout)[-300:]}


def rx_rms(samples: int = 2) -> float:
    """Highest live received-stream RMS on the official app (Rust's uplink), averaged over a few readings."""
    vals = []
    for _ in range(samples):
        lv = official("levels")
        live = [x["rms"] for x in lv.get("levels", []) if x.get("live")]
        vals.append(max(live) if live else 0.0)
    return statistics.fmean(vals)


def diag() -> dict:
    try:
        return json.loads(DIAG.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def set_flag(on: bool, tone: bool = False) -> None:
    if not on:
        FLAG.unlink(missing_ok=True)
        return
    lines = [f"diag={DIAG}"]
    if tone:
        lines.append(f"test_tone={TONE_AMP}")
    FLAG.write_text("\n".join(lines) + "\n", encoding="utf-8")
    DIAG.unlink(missing_ok=True)


def tester2_id() -> str:
    r = p.rest().get(f"/guilds/{p.guild_id()}/members?limit=100")
    for m in r.json or []:
        if m.get("user", {}).get("username") == "tester2":
            return m["user"]["id"]
    raise SystemExit("tester2 id not found")


def join_both() -> bool:
    gid, vid = p.guild_id(), p.channel_id(VOICE_CHANNEL)
    if p.state()["voice"]["self_mute"]:
        p.click(MUTE_FLX)
        p.wait(lambda: not p.state()["voice"]["self_mute"], 3)
    p.link(f"fluxer://scene/voice/{gid}/{vid}")
    if not p.wait(lambda: p.state()["voice"]["state"] == "Connected", 30, 0.5):
        return False
    j = official("join", "--guild", gid, "--channel", vid)
    if not j.get("in_voice"):
        return False
    t2 = tester2_id()
    return bool(p.wait(lambda: any(t2 in t["identity"] for t in p.state()["voice"]["subscribed"]), 25, 0.5))


def leave_both() -> None:
    gid = p.guild_id()
    try:
        official("tone", "--gain", "0")
        official("leave")
        subprocess.run(
            ["node", str(HERE / "voice_official.mjs"), "--attach", "9334", "restore", "--guild", gid, "--channel", p.channel_id("markdown")],
            capture_output=True, text=True, timeout=60,
        )
    except Exception:  # noqa: BLE001
        pass
    p.link("fluxer://scene/voice-leave")
    p.wait(lambda: p.state()["voice"]["state"] == "Disconnected", 10)


def restore_prefs() -> None:
    p.app("voice_volume", input=100, output=100)
    p.app("voice_vad", auto=True, threshold=50)


def engine_sweep() -> dict:
    out: dict = {}
    set_flag(True, tone=True)
    try:
        assert join_both(), "join failed"
        time.sleep(2.5)
        d = diag()
        out["diag_engine"] = d.get("engine")
        out["frames"] = d.get("frames")
        p.app("voice_vad", auto=False, threshold=0)  # a steady test tone would otherwise pull the auto floor up
        gain = {}
        for vol in (100, 50, 200, 100):
            p.app("voice_volume", input=vol, output=100)
            time.sleep(1.5)
            gain.setdefault(str(vol), []).append(round(rx_rms(), 5))
        out["gain_rx_rms"] = gain
        vad = {}
        p.app("voice_volume", input=100, output=100)
        for thr in (0, 50, 100, 50):
            p.app("voice_vad", auto=False, threshold=thr)
            time.sleep(1.8)
            d = diag()
            vad.setdefault(str(thr), []).append({"rx": round(rx_rms(), 5), "gate_open": d.get("gate_open"), "thr": round(d.get("gate_threshold", 0), 5)})
        out["vad"] = vad
        p.app("voice_vad", auto=True, threshold=50)
        time.sleep(2.0)
        d = diag()
        out["vad_auto"] = {"gate_open": d.get("gate_open"), "thr": d.get("gate_threshold"), "sent_rms": d.get("sent_rms")}
        # per-user volume: tester2 tone into the Rust mixer, read the mix level per user from the worker diagnostics
        t2 = tester2_id()
        users = {}
        for vol in (100, 50, 200, 0, 100):
            p.app("voice_user_volume", user_id=t2, volume=vol)
            peak = 0.0
            # tester2's own voice gate closes on a steady tone, so pulse it and keep the peak per window
            for _ in range(3):
                official("tone", "--gain", "0")
                time.sleep(0.8)
                official("tone", "--gain", "0.03")
                time.sleep(0.4)
                peak = max(peak, diag().get("user_peaks", {}).get(t2, -1))
            users.setdefault(str(vol), []).append(round(peak, 5))
        official("tone", "--gain", "0")
        out["user_peak_rms"] = users
        d = diag()
        out["mixer"] = {k: d.get(k) for k in ("tracks", "buffered_samples", "pushed_samples", "output_open")}
        official("tone", "--gain", "0")
    finally:
        try:
            restore_prefs()
            leave_both()
        finally:
            set_flag(False)
    return out


def echo_run(mode: str) -> dict:
    set_flag(mode == "native")
    out: dict = {"mode": mode}
    try:
        assert join_both(), "join failed"
        time.sleep(2.5)
        out["rx_tone_off"] = round(rx_rms(3), 5)
        official("tone", "--gain", "0.03")
        time.sleep(2.5)
        out["rx_tone_on"] = round(rx_rms(4), 5)
        if mode == "native":
            d = diag()
            out["pre_apm_rms"], out["post_apm_rms"] = d.get("pre_apm_rms"), d.get("post_apm_rms")
        official("tone", "--gain", "0")
    finally:
        try:
            restore_prefs()
            leave_both()
        finally:
            set_flag(False)
    return out


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "engine"
    result = engine_sweep() if cmd == "engine" else echo_run(sys.argv[2] if len(sys.argv) > 2 else "native")
    print(json.dumps(result, indent=1))
