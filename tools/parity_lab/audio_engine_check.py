"""Native audio engine live check (core15/core45): gain/VAD/user-volume, echo, A/B speaker RMS, soak, device recovery.

    python -I tools/parity_lab/audio_engine_check.py engine
    python -I tools/parity_lab/audio_engine_check.py echo native|platform
    python -I tools/parity_lab/audio_engine_check.py ab [--seconds 20]
    python -I tools/parity_lab/audio_engine_check.py soak [--seconds 600]
    python -I tools/parity_lab/audio_engine_check.py recovery

The engine is switched by sibling flag files next to the worker exe (no client restart; the worker starts per join).
No cursor or global key input is used. Always restores: flags cleaned, volumes 100%, VAD auto/50, devices default, voice left.
"""
import argparse
import json
import math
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
DEV_DIR = ROOT / "target" / "fc-root" / "debug"
DIAG = ROOT / "target" / "parity-tmp" / "runner" / "core15_diag.json"
VOICE_CHANNEL = "Voice Room"
MUTE_FLX = "app.user-area.user-area-inner.control-button.mute"
TONE_AMP = 0.04


def _worker_dirs() -> list[Path]:
    return [d for d in (DIST, DEV_DIR) if d.is_dir()]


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


def rms_to_dbfs(rms: float) -> float:
    return round(20.0 * math.log10(max(rms, 1e-9)), 2)


def set_flag(on: bool, tone: bool = False, platform_diag: bool = False) -> None:
    DIAG.unlink(missing_ok=True)
    for d in _worker_dirs():
        flag = d / "native_audio.flag"
        pflag = d / "platform_audio.flag"
        if on:
            pflag.unlink(missing_ok=True)
            lines = [f"diag={DIAG}"]
            if tone:
                lines.append(f"test_tone={TONE_AMP}")
            flag.write_text("\n".join(lines) + "\n", encoding="utf-8")
        elif platform_diag:
            flag.unlink(missing_ok=True)
            pflag.write_text(f"diag={DIAG}\n", encoding="utf-8")
        else:
            flag.unlink(missing_ok=True)
            pflag.unlink(missing_ok=True)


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
    p.app("voice_devices", input="", output="")


def engine_sweep() -> dict:
    out: dict = {}
    set_flag(True, tone=True)
    try:
        assert join_both(), "join failed"
        time.sleep(2.5)
        d = diag()
        out["diag_engine"] = d.get("engine")
        out["frames"] = d.get("frames")
        p.app("voice_vad", auto=False, threshold=0)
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
        t2 = tester2_id()
        users = {}
        for vol in (100, 50, 200, 0, 100):
            p.app("voice_user_volume", user_id=t2, volume=vol)
            peak = 0.0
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
        out["mixer"] = {k: d.get(k) for k in ("tracks", "buffered_samples", "pushed_samples", "output_open", "delay_ms", "drift_ppm", "out_buffer", "rebuild_count")}
    finally:
        try:
            restore_prefs()
            leave_both()
        finally:
            set_flag(False)
    return out


def echo_run(mode: str) -> dict:
    set_flag(mode == "native", platform_diag=(mode != "native"))
    out: dict = {"mode": mode}
    try:
        assert join_both(), "join failed"
        time.sleep(2.5)
        out["rx_tone_off"] = round(rx_rms(3), 5)
        official("tone", "--gain", "0.03")
        time.sleep(2.5)
        out["rx_tone_on"] = round(rx_rms(4), 5)
        d = diag()
        out["out_rms"] = round(float(d.get("out_rms") or 0.0), 6)
        out["loopback_open"] = d.get("loopback_open")
        if mode == "native":
            out["pre_apm_rms"], out["post_apm_rms"] = d.get("pre_apm_rms"), d.get("post_apm_rms")
            out["delay_ms"], out["drift_ppm"], out["out_buffer"] = d.get("delay_ms"), d.get("drift_ppm"), d.get("out_buffer")
        official("tone", "--gain", "0")
    finally:
        try:
            restore_prefs()
            leave_both()
        finally:
            set_flag(False)
    return out


def _measure_output(mode: str, seconds: int) -> dict:
    set_flag(mode == "native", platform_diag=(mode != "native"))
    try:
        assert join_both(), f"join failed ({mode})"
        p.app("voice_volume", input=100, output=100)
        time.sleep(2.0)
        # Pulse the remote tone so tester2's WebRTC VAD gate stays open on every burst.
        bursts = max(5, seconds // 2)
        burst_peaks = []
        delays = []
        drifts = []
        buffers = []
        loopback_open = False
        for _ in range(bursts):
            official("tone", "--gain", "0")
            time.sleep(0.7)
            official("tone", "--gain", "0.03")
            peak = 0.0
            for _ in range(3):
                time.sleep(0.35)
                d = diag()
                if d.get("loopback_open"):
                    loopback_open = True
                peak = max(peak, float(d.get("out_rms") or 0.0))
                if "delay_ms" in d:
                    delays.append(int(d["delay_ms"]))
                if "drift_ppm" in d:
                    drifts.append(int(d["drift_ppm"]))
                if "out_buffer" in d:
                    buffers.append(int(d["out_buffer"]))
            if peak > 0.0:
                burst_peaks.append(peak)
        rx_on = round(rx_rms(3), 5)
        official("tone", "--gain", "0")
        d = diag()
        med_rms = statistics.median(burst_peaks) if burst_peaks else 0.0
        avg_rms = statistics.fmean(burst_peaks) if burst_peaks else 0.0
        peak_rms = max(burst_peaks) if burst_peaks else 0.0
        res = {
            "mode": mode,
            "engine_diag": d.get("engine"),
            "loopback_open": loopback_open,
            "samples": len(burst_peaks),
            "out_rms_median": round(med_rms, 6),
            "out_rms_avg": round(avg_rms, 6),
            "out_rms_peak": round(peak_rms, 6),
            "out_dbfs_median": rms_to_dbfs(med_rms),
            "out_dbfs_avg": rms_to_dbfs(avg_rms),
            "out_dbfs_peak": rms_to_dbfs(peak_rms),
            "echo_rx_rms": rx_on,
            "echo_rx_dbfs": rms_to_dbfs(rx_on),
        }
        if delays:
            res["delay_ms"] = {"min": min(delays), "max": max(delays), "last": delays[-1]}
        if drifts:
            res["drift_ppm"] = {"min": min(drifts), "max": max(drifts), "last": drifts[-1]}
        if buffers:
            res["out_buffer_max"] = max(buffers)
        return res
    finally:
        try:
            restore_prefs()
            leave_both()
        finally:
            set_flag(False)


def ab_run(seconds: int = 20) -> dict:
    plat = _measure_output("platform", seconds)
    time.sleep(1.5)
    nat = _measure_output("native", seconds)
    out: dict = {"seconds_per_mode": seconds, "platform": plat, "native": nat}
    if plat["out_rms_median"] > 1e-6 and nat["out_rms_median"] > 1e-6:
        delta_db = round(nat["out_dbfs_median"] - plat["out_dbfs_median"], 2)
        out["output_delta_db"] = delta_db
        out["output_pass_3db"] = abs(delta_db) <= 3.0
    else:
        out["output_delta_db"] = None
        out["output_pass_3db"] = False
    if plat["echo_rx_rms"] > 1e-6 and nat["echo_rx_rms"] > 1e-6:
        echo_delta_db = round(nat["echo_rx_dbfs"] - plat["echo_rx_dbfs"], 2)
        out["echo_delta_db"] = echo_delta_db
        out["echo_pass_3db"] = echo_delta_db <= 3.0
    else:
        out["echo_delta_db"] = None
        out["echo_pass_3db"] = True
    return out


def soak_run(seconds: int = 600) -> dict:
    set_flag(True)
    out: dict = {"target_seconds": seconds}
    try:
        assert join_both(), "join failed"
        time.sleep(2.0)
        official("tone", "--gain", "0.03")
        step = 10 if seconds >= 60 else 2
        start = time.time()
        timeline = []
        while time.time() - start < seconds:
            d = diag()
            timeline.append({
                "t": round(time.time() - start, 1),
                "delay_ms": d.get("delay_ms"),
                "drift_ppm": d.get("drift_ppm"),
                "out_buffer": d.get("out_buffer"),
                "frames": d.get("frames"),
                "dropped": d.get("dropped"),
                "out_rms": round(float(d.get("out_rms") or 0.0), 5),
                "input_open": d.get("input_open"),
                "output_open": d.get("output_open"),
            })
            time.sleep(step)
        official("tone", "--gain", "0")
        d = diag()
        delays = [x["delay_ms"] for x in timeline if x["delay_ms"] is not None]
        drifts = [x["drift_ppm"] for x in timeline if x["drift_ppm"] is not None]
        bufs = [x["out_buffer"] for x in timeline if x["out_buffer"] is not None]
        frames = int(d.get("frames") or 0)
        dropped = int(d.get("dropped") or 0)
        drop_pct = round((dropped / frames * 100.0) if frames > 0 else 0.0, 4)
        out["elapsed_sec"] = round(time.time() - start, 1)
        out["samples"] = len(timeline)
        out["delay_ms"] = {"min": min(delays) if delays else None, "max": max(delays) if delays else None, "last": delays[-1] if delays else None}
        out["drift_ppm"] = {"min": min(drifts) if drifts else None, "max": max(drifts) if drifts else None, "last": drifts[-1] if drifts else None}
        out["out_buffer_max"] = max(bufs) if bufs else None
        out["frames"] = frames
        out["dropped"] = dropped
        out["drop_rate_pct"] = drop_pct
        out["all_open"] = all(x["input_open"] and x["output_open"] for x in timeline)
        out["converged"] = bool(
            delays and max(delays) <= 200 and abs(drifts[-1] if drifts else 0) <= 4500 and drop_pct < 1.0 and out["all_open"]
        )
        out["head_tail"] = timeline[:3] + timeline[-3:] if len(timeline) > 6 else timeline
    finally:
        try:
            restore_prefs()
            leave_both()
        finally:
            set_flag(False)
    return out


def recovery_run() -> dict:
    set_flag(True)
    out: dict = {}
    try:
        assert join_both(), "join failed"
        time.sleep(2.0)
        d0 = diag()
        rc0 = int(d0.get("rebuild_count") or 0)
        out["initial"] = {k: d0.get(k) for k in ("input_open", "output_open", "rebuild_count", "last_error")}
        # Switch to a nonexistent device -> must fall back to default and recover within 3s
        t0 = time.time()
        p.app("voice_devices", input="__nonexistent_in__", output="__nonexistent_out__")
        ok1 = p.wait(lambda: int(diag().get("rebuild_count") or 0) >= rc0 + 2 and diag().get("input_open") and diag().get("output_open"), 5.0, 0.2)
        dt1 = round(time.time() - t0, 2)
        d1 = diag()
        out["fallback_switch"] = {
            "recovered": bool(ok1),
            "elapsed_sec": dt1,
            "rebuild_count": d1.get("rebuild_count"),
            "input_open": d1.get("input_open"),
            "output_open": d1.get("output_open"),
            "last_error": d1.get("last_error"),
        }
        rc1 = int(d1.get("rebuild_count") or 0)
        # Switch back to system default
        t1 = time.time()
        p.app("voice_devices", input="", output="")
        ok2 = p.wait(lambda: int(diag().get("rebuild_count") or 0) >= rc1 + 2 and diag().get("input_open") and diag().get("output_open"), 5.0, 0.2)
        dt2 = round(time.time() - t1, 2)
        d2 = diag()
        out["restore_default"] = {
            "recovered": bool(ok2),
            "elapsed_sec": dt2,
            "rebuild_count": d2.get("rebuild_count"),
            "input_open": d2.get("input_open"),
            "output_open": d2.get("output_open"),
        }
        out["pass"] = bool(ok1 and ok2 and dt1 <= 3.0 and dt2 <= 3.0)
    finally:
        try:
            restore_prefs()
            leave_both()
        finally:
            set_flag(False)
    return out


def main() -> None:
    ap = argparse.ArgumentParser(description="Native audio engine live check harness")
    ap.add_argument("cmd", nargs="?", default="engine", choices=("engine", "echo", "ab", "soak", "recovery"))
    ap.add_argument("mode", nargs="?", default="native", help="for echo: native|platform")
    ap.add_argument("--seconds", type=int, default=None, help="duration for ab (default 20) or soak (default 600)")
    args = ap.parse_args()
    if args.cmd == "engine":
        res = engine_sweep()
    elif args.cmd == "echo":
        res = echo_run(args.mode)
    elif args.cmd == "ab":
        res = ab_run(args.seconds or 20)
    elif args.cmd == "soak":
        res = soak_run(args.seconds or 600)
    else:
        res = recovery_run()
    print(json.dumps(res, indent=1))


if __name__ == "__main__":
    main()
