#!/usr/bin/env python3
"""Manage Fluxer parity batch sessions and audit completed batches."""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import re
import shutil
import subprocess
import sys
from collections import deque
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from tempfile import NamedTemporaryFile

sys.stdout.reconfigure(encoding="utf-8")

REPO = Path(__file__).resolve().parents[2]
STATE_PATH = REPO / "Logs" / "handoff" / "DIRECTOR_STATE.json"
RETRO_PATH = REPO / "Logs" / "handoff" / "worker_retro.md"
VERIFY_ROOT = REPO / "target" / "parity-tmp" / "verify"
USAGE_SCRIPT = Path.home() / ".agent-rules" / "usage.py"
ORCA_BIN = os.environ.get("ORCA_CLI_COMMAND") or shutil.which("orca") or "orca"
ROTATION_PROMPT = STATE_PATH.with_name("DIRECTOR_ROTATE_PROMPT.txt")
# User directive 2026-11-29: the Director is always Claude; batch workers run on
# Codex or Gemini (Antigravity), picked by remaining quota. DeepSeek stays for T0.
DIRECTOR = ("claude", "claude-opus-5-5", "medium", "--model claude-opus-5-5 --effort medium")
# User directive 2026-11-29 (2): drain Gemini to 0%, then fall back to Claude workers.
ALLOWED_AGENTS = ("codex", "antigravity", "claude")  # batch worker providers
AGENT_MODELS = {
    "codex": ("gpt-6.2-sol", "medium", "--model gpt-6.2-sol -c model_reasoning_effort=medium"),
    "antigravity": ("gemini-4-neon", "medium", "--model gemini-4-neon"),
    "claude": ("claude-sonnet-5-5", "high", "--model claude-sonnet-5-5 --effort high"),
}
# Quota floor for workers and the Director. 5% keeps a small buffer for T3 cross-review;
# weekly quota left near a reset is otherwise wasted (lowered from 15 on 2026-11-29).
CREDIT_FLOOR = 5
# Per-provider worker floor (score must be strictly greater). Gemini is drained to 0.
WORKER_FLOOR = {"codex": CREDIT_FLOOR, "antigravity": 0, "claude": CREDIT_FLOOR}
WATCHDOG_NAME = "Fluxer director quota resume"
OLD_WATCHDOG_NAMES = ("Fluxer director quota resume (codex)", "Fluxer director quota resume (antigravity)")
WATCHDOG_CRON = "*/10 * * * *"
# A director that hit its limit can die without running `pause`; treat the
# state as abandoned after this long without a save/heartbeat.
STALE_DIRECTOR_MIN = 150
LAUNCH_GUARD_MIN = 20


def now_utc() -> dt.datetime:
    return dt.datetime.now(dt.timezone.utc)


def iso_utc(ts: dt.datetime | None = None) -> str:
    return (ts or now_utc()).strftime("%Y-%m-%dT%H:%M:%SZ")


def load_state() -> dict:
    if not STATE_PATH.exists():
        raise SystemExit(f"ERROR: missing state file {STATE_PATH}")
    return json.loads(STATE_PATH.read_text(encoding="utf-8"))


def save_state(state: dict) -> None:
    state["updated_utc"] = iso_utc()
    STATE_PATH.write_text(
        json.dumps(state, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )


def run_cmd(cmd: list[str], timeout: int = 30) -> tuple[int, str]:
    try:
        p = subprocess.run(
            cmd,
            cwd=str(REPO),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
        return p.returncode, (p.stdout + ("\n" + p.stderr if p.stderr else "")).strip()
    except Exception as exc:
        return 1, f"EXCEPTION: {exc}"


def parse_usage() -> tuple[str, dict]:
    if not USAGE_SCRIPT.exists():
        return "usage.py not found", {}
    rc, out = run_cmd([sys.executable, "-I", str(USAGE_SCRIPT)], timeout=25)
    def uncertain(text: str) -> list[str]:
        result = []
        for name in ("Codex", "Claude"):
            line = next((s for s in text.splitlines() if s.startswith(name)), "")
            age = re.search(r"as of (\d+)m ago", line)
            # A snapshot is rewritten whenever that provider is used, so an old snapshot with
            # known reset times is still accurate; only a missing/unknown reset is uncertain.
            if not age or len(re.findall(r"reset \d\d-\d\d \d\d:\d\d", line)) < 2:
                result.append(name.lower())
        return result

    if uncertain(out):
        rc, out = run_cmd([sys.executable, "-I", str(USAGE_SCRIPT)], timeout=25)
    info: dict = {}
    info["uncertain"] = uncertain(out)
    m_cw = re.search(r"Codex\s*:.*?week\s+(\d+)%\s+left", out)
    m_c5 = re.search(r"Codex\s*:.*?5h\s+(\d+)%\s+left", out)
    m_gw = re.search(r"Gemini Models Weekly Limit Remaining\s+(\d+)%\s*(\S+)?", out)
    m_g5 = re.search(r"Gemini Models Five Hour Limit Remaining\s+(\d+)%\s*(\S+)?", out)
    m_clw = re.search(r"Claude\s*:.*?seven_day\s+(\d+)%\s+left", out)
    m_cl5 = re.search(r"Claude\s*:.*?five_hour\s+(\d+)%\s+left", out)
    if m_cw:
        info["codex_week"] = int(m_cw.group(1))
    if m_c5:
        info["codex_5h"] = int(m_c5.group(1))
    if m_clw:
        info["claude_week"] = int(m_clw.group(1))
    if m_cl5:
        info["claude_5h"] = int(m_cl5.group(1))
    # usage.py reads the newest Codex session snapshot, which stays at the old
    # (exhausted) value until a new Codex session runs. A window whose reset
    # time has passed is full again.
    for provider, key, label in (("Codex", "codex_5h", "5h"), ("Codex", "codex_week", "week"),
                                 ("Claude", "claude_5h", "five_hour"), ("Claude", "claude_week", "seven_day")):
        m = re.search(rf"{provider}\s*:.*?{label}\s+\d+%\s+left\s+\(reset\s+(\d\d)-(\d\d)\s+(\d\d):(\d\d)\)", out)
        if not m:
            continue
        local_now = dt.datetime.now().astimezone()
        try:
            reset = local_now.replace(month=int(m.group(1)), day=int(m.group(2)),
                                      hour=int(m.group(3)), minute=int(m.group(4)), second=0, microsecond=0)
        except ValueError:
            continue
        if reset - local_now > dt.timedelta(days=200):  # December reset seen in January
            reset = reset.replace(year=reset.year - 1)
        info[f"{key}_reset"] = iso_utc(reset.astimezone(dt.timezone.utc))
        if reset <= local_now and key in info:
            info[key] = 100
    if m_gw:
        info["gemini_week"] = int(m_gw.group(1))
        if m_gw.group(2) and m_gw.group(2)[:4].isdigit():
            info["gemini_week_reset"] = m_gw.group(2)
    if m_g5:
        info["gemini_5h"] = int(m_g5.group(1))
        if m_g5.group(2) and m_g5.group(2)[:4].isdigit():
            info["gemini_5h_reset"] = m_g5.group(2)
    if "codex" in info["uncertain"]:
        info.pop("codex_week", None)
        info.pop("codex_5h", None)
    return out, info


def load_blocked_providers() -> dict:
    """Providers known to be rate-limited (DIRECTOR_STATE.json provider_blocked_until)."""
    blocked = {}
    try:
        for ag_name, until in (load_state().get("provider_blocked_until") or {}).items():
            if now_utc() < dt.datetime.fromisoformat(until.replace("Z", "+00:00")):
                blocked[ag_name] = until
    except Exception:
        return {}
    return blocked


def parse_iso(value: str | None) -> dt.datetime | None:
    if not value:
        return None
    try:
        t = dt.datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return None
    return t if t.tzinfo else t.replace(tzinfo=dt.timezone.utc)


def provider_scores(u: dict, blocked: dict | None = None) -> dict[str, int]:
    # usage.py can report stale headroom after a provider hit its session limit;
    # DIRECTOR_STATE.json "provider_blocked_until" {agent: ISO-UTC} overrides it.
    if blocked is None:
        blocked = load_blocked_providers()
    scores = {
        "codex": min(u.get("codex_week", -1), u.get("codex_5h", -1)),
        "antigravity": min(u.get("gemini_week", -1), u.get("gemini_5h", -1)),
        "claude": claude_score(u),
    }
    for ag in blocked:
        if ag in scores:
            scores[ag] = -1
    return scores


def pick_best_director(u: dict, blocked: dict | None = None) -> tuple[str, str, str, str]:
    """Return (agent, model, effort, reason); agent is "" when Codex and Gemini are both exhausted."""
    scores = provider_scores(u, blocked)
    candidates = [
        (score, 2 if ag == "codex" else 1, ag)
        for ag, score in scores.items()
        if ag != "claude" and score > WORKER_FLOOR[ag]
    ]
    if not candidates and scores["claude"] > WORKER_FLOOR["claude"]:
        candidates = [(scores["claude"], 0, "claude")]
    if candidates:
        candidates.sort(reverse=True)
        score, _, ag = candidates[0]
        model, effort, _ = AGENT_MODELS[ag]
        return ag, model, effort, f"{ag} min={score}%"
    return "", "", "", (
        f"Codex({scores['codex']}%) & Gemini({scores['antigravity']}%) & Claude({scores['claude']}%) exhausted -> pause until "
        f"{earliest_reset(u, blocked) or 'unknown'}"
    )


def earliest_reset(u: dict, blocked: dict | None = None) -> str:
    """Earliest UTC time at which Codex or Gemini should have headroom again."""
    if blocked is None:
        blocked = load_blocked_providers()
    now = now_utc()
    fallback = now + dt.timedelta(hours=1)
    times = []
    for agent, provider in (("codex", "codex"), ("antigravity", "gemini")):
        limits = [parse_iso(u.get(f"{provider}_{period}_reset")) or fallback
                  for period in ("week", "5h") if u.get(f"{provider}_{period}", -1) <= WORKER_FLOOR[agent]]
        until = parse_iso(blocked.get(agent))
        if until and until > now:
            limits.append(until)
        times.append(max([now, *limits]))
    return iso_utc(min(times))


def should_rotate(state: dict, u: dict) -> tuple[bool, list[str]]:
    reasons = []
    b_cnt = state.get("batches_in_current_session", 0)
    b_max = state.get("rotate_session_after_batches", 4)
    if b_cnt >= b_max:
        reasons.append(f"session_batches {b_cnt}/{b_max}")
    cur_ag = (state.get("current_director") or {}).get("agent", "")
    if cur_ag != DIRECTOR[0]:
        reasons.append(f"director agent {cur_ag!r} is not {DIRECTOR[0]} (Director is fixed to Claude)")
    return bool(reasons), reasons


def recommend_agent(u: dict) -> str:
    ag, mod, eff, why = pick_best_director(u)
    uncertainty = f"; 불확실: {', '.join(u['uncertain'])}" if u.get("uncertain") else ""
    if not ag:
        return f"WORKER RECOMMEND: NONE ({why}{uncertainty}) -> run `director_ctl.py pause` and stop this session"
    cw, c5 = u.get("codex_week", -1), u.get("codex_5h", -1)
    gw, g5 = u.get("gemini_week", -1), u.get("gemini_5h", -1)
    return f"WORKER RECOMMEND: {ag} / {mod} {eff} ({why}; Codex 5h={c5}% wk={cw}%, Gemini 5h={g5}% wk={gw}%{uncertainty})"


def claude_score(u: dict) -> int:
    if "claude" in u.get("uncertain", []):
        return -1
    return min(u.get("claude_week", -1), u.get("claude_5h", -1))


def get_active_workers(state: dict) -> dict[str, dict]:
    """Returns lane-keyed active workers dict (supports legacy single `active_worker`)."""
    workers: dict[str, dict] = {}
    raw = state.get("active_workers")
    if isinstance(raw, dict):
        for k, v in raw.items():
            if isinstance(v, dict):
                workers[str(k)] = dict(v)
    legacy = state.get("active_worker")
    if isinstance(legacy, dict):
        key = str(legacy.get("lane", 0))
        if key not in workers:
            workers[key] = dict(legacy)
    return workers


def set_active_workers(state: dict, workers: dict[str, dict]) -> None:
    """Persists lane-keyed `active_workers` and keeps `active_worker` synced for legacy callers."""
    if workers:
        state["active_workers"] = workers
        state["active_worker"] = workers.get("0") or (next(iter(workers.values())) if len(workers) == 1 else None)
    else:
        state["active_workers"] = {}
        state["active_worker"] = None


def check_active_worker(state: dict) -> str:
    workers = get_active_workers(state)
    if not workers:
        return "active_worker: NONE (ready to dispatch next batch)"
    blocks: list[str] = []
    for lane_key in sorted(workers, key=lambda k: int(k) if k.isdigit() else 999):
        aw = workers[lane_key]
        did = aw.get("dispatch_id")
        rc, out = run_cmd(
            [ORCA_BIN, "orchestration", "worker-show", "--dispatch", did, "--json"],
            timeout=15,
        )
        live_info = "unknown"
        if rc == 0:
            try:
                res = json.loads(out).get("result", {})
                live_info = (
                    f"state={res.get('state')} liveness={res.get('liveness')} "
                    f"activity={res.get('activity')} last={res.get('lastActivity')}"
                )
            except Exception:
                live_info = out[:160]
        elapsed_m = 0.0
        try:
            t0 = dt.datetime.fromisoformat(aw["started_utc"].replace("Z", "+00:00"))
            elapsed_m = (now_utc() - t0).total_seconds() / 60.0
        except Exception:
            pass
        blocks.append(
            f"active_worker[lane={lane_key}]: {aw.get('batch_id')} ({aw.get('agent')}/{aw.get('model')} {aw.get('effort')})\n"
            f"  dispatch={did} task={aw.get('task_id')} started={aw.get('started_utc')} ({elapsed_m:.1f}m ago)\n"
            f"  live: {live_info}\n"
            f"  spec={aw.get('spec_file')} result={aw.get('result_file')}"
        )
    return "\n".join(blocks)


def ensure_broker_alive() -> str:
    """Checks env_broker.py --status and restarts via --install if dead."""
    broker = str(REPO / "tools" / "parity_lab" / "env_broker.py")
    rc, out = run_cmd([sys.executable, "-I", broker, "--status"], timeout=15)
    if rc == 0 and "broker: alive" in out:
        return "BROKER: alive"
    irc, iout = run_cmd([sys.executable, "-I", broker, "--install"], timeout=30)
    if irc == 0:
        return "BROKER: restarted via env_broker.py --install"
    tail = (iout or "").strip().splitlines()[-1] if (iout or "").strip() else f"exit={irc}"
    return f"BROKER: restart failed ({tail[:120]})"


def tools_behind_lines() -> list[str]:
    """Warns when HEAD trails origin/desktop-rs only by commits that touch tools/ (stale director tooling)."""
    git = ["git", "-C", str(REPO)]
    run_cmd(git + ["fetch", "--quiet", "origin", "desktop-rs"], timeout=25)  # best effort; stale ref still works
    rc, out = run_cmd(git + ["rev-list", "--count", "HEAD..origin/desktop-rs"], timeout=10)
    if rc or not out.strip().isdigit() or int(out.strip()) == 0:
        return []
    count = int(out.strip())
    rc, names = run_cmd(git + ["log", "HEAD..origin/desktop-rs", "--name-only", "--format="], timeout=15)
    files = {line.strip() for line in names.splitlines() if line.strip()}
    if rc or not files or any(not name.startswith("tools/") for name in files):
        return []
    lines = [f"TOOLS BEHIND: {count} commits (tools/ only: {len(files)} files) on origin/desktop-rs not in this checkout"]
    _, dirty = run_cmd(git + ["status", "--porcelain", "--untracked-files=no"], timeout=10)
    _, branch = run_cmd(git + ["rev-parse", "--abbrev-ref", "HEAD"], timeout=10)
    pull = "git pull --ff-only" if branch.strip() == "desktop-rs" else "git merge --ff-only origin/desktop-rs"
    if dirty.strip():
        lines.append(f"  working tree is dirty: commit/stash first, then `{pull}` (tracked changes: {len(dirty.splitlines())})")
    else:
        lines.append(f"  working tree is clean: run `{pull}`")
    return lines


def runner_dir() -> Path:
    return REPO / "target" / "parity-tmp" / "runner"


def read_autopilot_stop() -> dict | None:
    """Last autopilot stop record ({code, reason, next, utc}) written by run_autopilot's stop()."""
    try:
        data = json.loads((runner_dir() / "autopilot_stop.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return data if isinstance(data, dict) else None


def write_autopilot_stop(code: int, reason: str, next_id: str) -> None:
    path = runner_dir() / "autopilot_stop.json"
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"code": code, "reason": reason, "next": next_id, "utc": iso_utc()},
                                   ensure_ascii=False, indent=2) + chr(10), encoding="utf-8")
    except OSError:
        pass  # a stop record is advisory; never mask the autopilot exit code


def autopilot_lock_held() -> bool:
    """True while an autopilot process owns the coordinator lock (the one run_autopilot holds)."""
    sys.path.insert(0, str(Path(__file__).resolve().parent))  # Python -I excludes the script directory.
    from coordinator_runner import DEFAULT_LOCK_PATH, ExclusiveFileLock, RunnerError
    try:
        with ExclusiveFileLock(STATE_PATH.with_name(DEFAULT_LOCK_PATH.name)):
            return False
    except RunnerError:
        return True


def terminal_alive(handle: str) -> bool:
    rc, out = run_cmd([ORCA_BIN, "terminal", "show", "--terminal", handle, "--json"], timeout=20)
    return rc == 0 and '"ok":true' in out.replace(" ", "")


def stop_after_start(stop: dict | None, state: dict) -> bool:
    """True when the recorded stop belongs to the current autopilot run (written after it started)."""
    if not stop:
        return False
    started = parse_iso(state.get("autopilot_started_utc"))
    stopped = parse_iso(stop.get("utc"))
    return started is None or stopped is None or stopped >= started


def autopilot_terminal_status(state: dict) -> str:
    """If autopilot runs in its own Orca terminal, warn the new director not to steal the Run binding."""
    handle = state.get("autopilot_terminal")
    if not handle:
        return ""
    log = runner_dir() / "autopilot_run.log"
    run_use = f"orca orchestration run-use --environment local --id {state.get('orca_run_id')} --json"
    stop = read_autopilot_stop()
    if stop_after_start(stop, state):
        return (f"AUTOPILOT STOPPED ({handle}) code={stop.get('code')} at {stop.get('utc')}: "
                f"{str(stop.get('reason') or '')[:300]} | NEXT {stop.get('next') or '-'} -> now run: {run_use}")
    if not autopilot_lock_held():
        try:
            text = log.read_text(encoding="utf-8", errors="replace") if log.is_file() else ""
        except OSError:
            text = ""
        tail = " / ".join(text.strip().splitlines()[-2:]) if text.strip() else "no log"
        return f"AUTOPILOT NOT RUNNING ({handle}, no stop record; log tail: {tail[:200]}) -> run: {run_use}"
    if not terminal_alive(handle):
        return (f"AUTOPILOT TERMINAL GONE ({handle}) but its lock is held (process alive?) -> check the process before run-use: {run_use}")
    return (f"AUTOPILOT RUNNING in Orca terminal {handle} (log {log.relative_to(REPO)}). "
            "DO NOT run run-use / check / finish / start: the Run is bound to that terminal. "
            "Wait for autopilot_stop.json (Monitor) and only then run-use and intervene.")


def chat_tabs_to_close(state: dict) -> list[str]:
    """Settled chat-type agent tabs (structured-agent-session) in the Run worktree.

    `orca terminal close` only takes terminal handles; a chat pane key answers terminal_handle_stale
    and `orca agent` has no close command (checked 2026-12-02), so these are listed for the user.
    """
    wt = (state.get("worktree_id") or "").removeprefix("id:")
    if not wt:
        return []
    rc, out = run_cmd([ORCA_BIN, "agent", "list", "--json"], timeout=30)
    if rc != 0:
        return []
    try:
        res = json.loads(out)["result"]
        items = res if isinstance(res, list) else next(v for v in res.values() if isinstance(v, list))
    except Exception:
        return []
    mine = (state.get("current_director") or {}).get("session") or os.environ.get("ORCA_AGENT_SESSION_ID") or ""
    return [
        f"{a.get('title') or '?'} ({str(a.get('orcaSessionId') or '')[:8]})" for a in items
        if a.get("worktreeId") == wt and a.get("kind") == "chat" and a.get("state") == "done"
        and a.get("orcaSessionId") not in (mine, mine.removeprefix("orca_session_id:"))
    ]


def cmd_boot(_args: argparse.Namespace) -> int:
    state = load_state()
    print("=== DIRECTOR BOOT DASHBOARD (compact <4KB) ===")
    print(take_over_director(state))
    print(ensure_broker_alive())
    for line in tools_behind_lines():
        print(line)
    print(f"ORCA RUN: {state.get('orca_run_id')}")
    ap = autopilot_terminal_status(state)
    if ap:
        print(ap)
    else:
        print(
            f"IF NEW SESSION, RUN FIRST: orca orchestration run-use --environment local --id {state.get('orca_run_id')} --json"
        )
    print(check_active_worker(state))

    _, u = parse_usage()
    print(f"\n=== CREDITS ===\n{recommend_agent(u)}")
    print(f"Claude: 5h={u.get('claude_5h', '?')}% (reset {u.get('claude_5h_reset', '?')}), week={u.get('claude_week', '?')}% (reset {u.get('claude_week_reset', '?')})")

    pp = state.get("pre_pipelined") or {}
    if pp:
        sp = REPO / pp.get("spec_file", "")
        cp = REPO / pp.get("coords_file", "")
        print(
            f"\n=== PRE-PIPELINED NEXT BATCH ({pp.get('batch_id')}) ===\n"
            f"  spec: {pp.get('spec_file')} (exists={sp.exists()}, {sp.stat().st_size if sp.exists() else 0}B)\n"
            f"  coords: {pp.get('coords_file')} (exists={cp.exists()}, {cp.stat().st_size if cp.exists() else 0}B)\n"
            f"  summary: {pp.get('summary')}"
        )

    directives = state.get("user_directives") or []
    if directives:
        print("\n=== USER DIRECTIVES (must apply; full text in Logs/handoff/DIRECTOR_HANDOFF.md) ===")
        for d in directives:
            print(f"  - {d}")

    pending = state.get("pending") or []
    if pending:
        print("\n=== PENDING WORK (in-flight T0 / queued batches / tracks) ===")
        for p in pending:
            f = p.get("file")
            ex = f" exists={(REPO / f).exists()}" if f else ""
            print(f"  - [{p.get('track', '-')}] {p.get('id')}: {p.get('note')} ({f or '-'}{ex})")

    if state.get("blocker"):
        print(f"\n=== BLOCKER ===\n  {state['blocker']}")

    b_cnt = state.get("batches_in_current_session", 0)
    b_max = state.get("rotate_session_after_batches", 4)
    p_cnt = state.get("batches_since_progress_sync", 0)
    p_max = state.get("progress_sync_every_n_batches", 2)
    print("\n=== HYGIENE FLAGS ===")
    print(f"  session_batches: {b_cnt}/{b_max}" + (" -> ROTATE / /compact RECOMMENDED!" if b_cnt >= b_max else ""))
    print(f"  since_progress_sync: {p_cnt}/{p_max}" + (" -> SYNC progress.json + progress_svg.py DUE!" if p_cnt >= p_max else ""))

    if RETRO_PATH.exists():
        lines = [ln for ln in RETRO_PATH.read_text(encoding="utf-8").splitlines() if ln.startswith("| 202")]
        print("\n=== LAST 3 RETRO ROWS ===")
        for ln in lines[-3:]:
            print(" ", ln[:220])

    return 0


def cmd_credits(_args: argparse.Namespace) -> int:
    raw, u = parse_usage()
    print(raw)
    print("\n" + recommend_agent(u))
    return 0


def _load_lanes():
    sys.path.insert(0, str(REPO / "tools" / "parity_lab"))
    import lanes as _lanes  # noqa: PLC0415

    return _lanes


def _prepare_lane_spec(spec_path: Path, lane: int, lane_spec) -> Path:
    """Prepends lane workspace/env header to a copy of the spec file when lane > 0."""
    if lane == 0:
        return spec_path
    header = (
        f"> **[LANE {lane}]** 작업 경로: `{lane_spec.worktree}` (브랜치 `{lane_spec.branch}`, "
        f"target `{lane_spec.target_dir}`, CDP `{lane_spec.cdp_port}`, "
        f"계정 `{lane_spec.rust_account}/{lane_spec.official_account}`).\n"
        f"> 모든 명령 실행 전에 `$env:FLUXER_LANE=\"{lane}\"`을 설정하고 위 워크트리에서 작업한 뒤 "
        f"`desktop-rs`로 rebase 후 push한다.\n\n"
    )
    body = spec_path.read_text(encoding="utf-8")
    if f"**[LANE {lane}]**" in body[:400]:
        return spec_path
    out_dir = REPO / "target" / "parity-tmp" / "runner"
    out_dir.mkdir(parents=True, exist_ok=True)
    wrapped = out_dir / f"lane{lane}_{spec_path.name}"
    wrapped.write_text(header + body, encoding="utf-8")
    return wrapped


def cmd_start(args: argparse.Namespace) -> int:
    state = load_state()
    lane = int(getattr(args, "lane", 0) or 0)
    workers = get_active_workers(state)
    if str(lane) in workers:
        print(f"ERROR: active_worker already set for lane {lane} ({workers[str(lane)].get('batch_id')}); run finish --id <batch_id> first.")
        return 2
    lanes_mod = _load_lanes()
    lane_spec = lanes_mod.get_lane(lane, main_repo=REPO)
    if lane > 0 and not lane_spec.worktree.is_dir():
        lanes_mod.ensure_worktree(lane, main_repo=REPO)
    git_cmd = ["git", "status", "--short"] if lane == 0 else ["git", "-C", str(lane_spec.worktree), "status", "--short"]
    rc_git, git_out = run_cmd(git_cmd, timeout=10)
    if rc_git == 0 and git_out.strip():
        if getattr(args, "resume_wip", False):
            print("NOTE: dirty tree allowed (--resume-wip); worker must review and finish the WIP:\n" + git_out)
        else:
            print("ERROR: working tree is dirty before worker-start (use --resume-wip to hand WIP to the worker):\n" + git_out)
            return 2
    spec_path = REPO / args.spec
    if not spec_path.exists():
        print(f"ERROR: spec file missing: {spec_path}")
        return 2

    if not getattr(args, "skip_precheck", False):
        broker_line = ensure_broker_alive()
        if "alive" not in broker_line:
            print(broker_line)
        precheck_cmd = [sys.executable, "-I", "tools/parity_lab/verify_all.py", "--only", "precheck"]
        if lane > 0:
            precheck_cmd += ["--lane", str(lane)]
        rc, output = run_cmd(precheck_cmd, timeout=300)
        if rc:
            last = output.splitlines()[-1] if output.splitlines() else f"exit {rc}"
            state["blocker"] = f"precheck(lane={lane}): {last}"
            save_state(state)
            print(f"ERROR: {state['blocker']}")
            return 4

    u = getattr(args, "usage", None)
    if u is None:
        _, u = parse_usage()
    print(recommend_agent(u))
    scores = provider_scores(u)
    if scores.get(args.agent, -1) <= WORKER_FLOOR.get(args.agent, CREDIT_FLOOR):
        print(f"ERROR: {args.agent} has no headroom ({scores.get(args.agent)}%). "
              "Pick the recommended agent, or run `director_ctl.py pause` when none is left.")
        return 3

    spec_to_send = _prepare_lane_spec(spec_path, lane, lane_spec)
    try:
        spec_arg = str(spec_to_send.relative_to(REPO))
    except ValueError:
        spec_arg = str(spec_to_send)

    started = iso_utc()
    cmd = [
        ORCA_BIN, "orchestration", "worker-start",
        "--environment", "local",
        "--worktree", "current",
        "--agent", args.agent,
        "--model", args.model,
        "--effort", args.effort,
        "--task-title", args.title,
        "--spec-file", spec_arg,
        "--json",
    ]
    if state.get("orca_run_id"):
        cmd.extend(["--run", state["orca_run_id"]])
    rc, out = run_cmd(cmd, timeout=45)
    if rc != 0:
        print(f"ERROR: worker-start failed (rc={rc}):\n{out[:1000]}")
        return rc
    data = json.loads(out)
    res = data.get("result", {})
    if res.get("model") != args.model or res.get("effort") != args.effort:
        print(f"WARN: model/effort mismatch! expected={args.model}/{args.effort} got={res.get('model')}/{res.get('effort')}")

    state["orca_run_id"] = res.get("runId") or state.get("orca_run_id")
    workers[str(lane)] = {
        "batch_id": args.id,
        "lane": lane,
        "worktree": str(lane_spec.worktree),
        "title": args.title,
        "dispatch_id": res.get("dispatchId"),
        "task_id": res.get("taskId"),
        "agent": args.agent,
        "model": res.get("model"),
        "effort": res.get("effort"),
        "started_utc": started,
        "spec_file": spec_arg,
        "result_file": args.result,
    }
    set_active_workers(state, workers)
    state["batches_in_current_session"] = state.get("batches_in_current_session", 0) + 1
    save_state(state)
    print(f"STARTED: {args.id} lane={lane} dispatch={res.get('dispatchId')} run={state['orca_run_id']} utc={started}")
    return 0


def latest_verify_summary(since_dt: dt.datetime) -> dict | None:
    if not VERIFY_ROOT.exists():
        return None
    dirs = sorted(VERIFY_ROOT.iterdir(), key=lambda p: p.name, reverse=True)
    for d in dirs[:5]:
        sj = d / "summary.json"
        if sj.exists():
            try:
                mtime = dt.datetime.fromtimestamp(sj.stat().st_mtime, dt.timezone.utc)
                if mtime >= since_dt - dt.timedelta(minutes=2):
                    return json.loads(sj.read_text(encoding="utf-8"))
            except Exception:
                pass
    return None


def _select_active_worker(workers: dict[str, dict], batch_id: str = "", lane: int | None = None) -> tuple[str | None, dict | None, str | None]:
    if not workers:
        return None, None, "No active_worker in DIRECTOR_STATE.json."
    if batch_id:
        for k, v in workers.items():
            if v.get("batch_id") == batch_id:
                return k, v, None
        return None, None, f"No active worker with batch_id={batch_id!r} (active: {sorted(v.get('batch_id') for v in workers.values())})."
    if lane is not None:
        key = str(lane)
        if key in workers:
            return key, workers[key], None
        return None, None, f"No active worker on lane {lane} (active lanes: {sorted(workers)})."
    if len(workers) == 1:
        k, v = next(iter(workers.items()))
        return k, v, None
    summary = ", ".join(f"lane={k}:{v.get('batch_id')}" for k, v in sorted(workers.items()))
    return None, None, f"Multiple active workers ({summary}); pass --id <batch_id> or --lane <N>."


def lane_down_cmd(lane: int, dry_run: bool = False) -> list[str] | None:
    """Command that stops only lane N's official app, Rust client and voice worker (never lane 0)."""
    if lane < 1:
        return None
    cmd = [sys.executable, "-I", str(REPO / "tools" / "parity_lab" / "env.py"), "down", "--lane", str(lane)]
    if dry_run:
        cmd.append("--dry-run")
    return cmd


def cmd_finish(args: argparse.Namespace) -> int:
    state = load_state()
    workers = get_active_workers(state)
    lane_key, aw, err = _select_active_worker(workers, getattr(args, "id", "") or "", getattr(args, "lane", None))
    if err or aw is None or lane_key is None:
        print(err or "No active_worker in DIRECTOR_STATE.json.")
        return 1

    started_str = aw["started_utc"]
    started_dt = dt.datetime.fromisoformat(started_str.replace("Z", "+00:00"))
    elapsed_min = (now_utc() - started_dt).total_seconds() / 60.0

    res_rel = args.result or aw.get("result_file", "")
    res_path = REPO / res_rel
    lane_tree = aw.get("worktree")
    if not res_path.is_file() and lane_tree and Path(lane_tree).resolve() != REPO.resolve():
        # Lane workers write the result JSON in their own worktree (same relative path).
        lane_path = Path(lane_tree) / res_rel
        if lane_path.is_file():
            res_path = lane_path
            print(f"NOTE: result JSON read from lane worktree {lane_path}")
    res_data = {}
    if res_path.is_file():
        res_data = json.loads(res_path.read_text(encoding="utf-8-sig"))
        if not isinstance(res_data, dict):
            raise ValueError("결과 JSON은 객체여야 합니다.")

    timing = res_data.get("verify_timing_sec")
    vsum = None if timing else latest_verify_summary(started_dt)

    # Audit KPIs (agy_audit.py --since, plus --codex if supported)
    audit_cmd = [sys.executable, "-I", str(REPO / "tools/agents/agy_audit.py"), "--since", started_str, "--json"]
    if aw.get("agent") == "codex":
        rc_h, help_out = run_cmd([sys.executable, "-I", str(REPO / "tools/agents/agy_audit.py"), "--help"], timeout=10)
        if "--codex" in help_out:
            audit_cmd.append("--codex")
    rc_a, out_a = run_cmd(audit_cmd, timeout=25)
    kpi_str = "- / - / - / -"
    if rc_a == 0:
        try:
            ad = json.loads(out_a)
            rep = sum(len(s.get("repeated_reads", [])) for s in ad.get("sessions", []))
            gt8 = sum(
                sum(1 for r in s.get("top_results", []) if r.get("bytes", 0) > 8192)
                for s in ad.get("sessions", [])
            )
            err = sum(s.get("errors", 0) for s in ad.get("sessions", []))
            flags = list(ad.get("flags", {}).keys())
            kpi_str = f"rep={rep} >8KB={gt8} err={err} flags={flags}"
        except Exception:
            kpi_str = "audit-parse-err"

    print(f"=== FINISH AUDIT: {aw.get('batch_id')} ===")
    print(f"Elapsed: {elapsed_min:.1f} min (threshold 25.0m -> {'EXCEEDED!' if elapsed_min > 25 else 'OK'})")
    commits = result_commits(res_data)
    shas = ", ".join(commit.partition(" ")[0] for commit in commits) or "-"
    print(f"Commits ({len(commits)}): {shas} | Gates: {gate_summary(res_data)} | Status: {res_data.get('status') or '-'}")
    print(f"Audit KPI: {kpi_str}")
    if timing:
        steps = {
            step: seconds for step, seconds in timing.items()
            if step != "total" and type(seconds) in (int, float)
        }
        longest = max(steps, key=steps.get, default=None)
        print(f"Verify timing: total={timing.get('total')}s longest={longest} ({steps.get(longest)}s)")
    elif vsum:
        print(f"Verify summary.json: total={vsum.get('total_sec')}s longest={vsum.get('longest_step')}")
    print(f"Friction: {res_data.get('friction')}")

    alerts = []
    if elapsed_min > 25:
        alerts.append("TIME >25m: evaluate bottleneck automation promotion")
    if res_data.get("failed_gate"):
        alerts.append(f"GATE FAILED ({res_data.get('failed_gate')}): check 2x stop rule")
    # Reset the sync counter when the batch itself committed docs/progress/progress.json.
    rc_pg, pg_ct = run_cmd(["git", "-C", str(REPO), "log", "-1", "--format=%ct", "--", "docs/progress/progress.json"])
    progress_synced = rc_pg == 0 and pg_ct.strip().isdigit() and int(pg_ct.strip()) >= started_dt.timestamp()
    if progress_synced:
        state["batches_since_progress_sync"] = -1  # incremented to 0 below
    elif state.get("batches_since_progress_sync", 0) + 1 >= state.get("progress_sync_every_n_batches", 2):
        alerts.append("PROGRESS SYNC DUE: update docs/progress/progress.json + scripts/progress_svg.py")
    if state.get("batches_in_current_session", 0) >= state.get("rotate_session_after_batches", 4):
        alerts.append("SESSION ROTATION DUE: run `python -I tools/agents/director_ctl.py rotate` to hand off to a new Claude Director!")
    _, u = parse_usage()
    rot, rot_why = should_rotate(state, u)
    if rot:
        alerts.append(f"AUTO-ROTATE TRIGGERED ({', '.join(rot_why)}) -> run `python -I tools/agents/director_ctl.py rotate` and stop this session!")
    if alerts:
        print("ALERTS:")
        for a in alerts:
            print(" -", a)

    report = getattr(args, "report", None)
    if report is not None:
        report.update(result=res_data, elapsed_min=elapsed_min, kpi=kpi_str, alerts=alerts)
    if not args.dry_run:
        if report is None:  # manual finish: autopilot appends its own row (with the worker_done outcome)
            row = dict(result=res_data, elapsed_min=elapsed_min, kpi=kpi_str, alerts=alerts)
            added = append_autopilot_retro(aw, row, "수동 finish")
            print("retro row " + ("appended to worker_retro.md" if added else "already present (skipped)"))
        if not getattr(args, "paused", False):  # a paused batch is not finished: no audit record, so it can restart
            state.setdefault("completed_batches", []).append({
                "batch_id": aw.get("batch_id"),
                "commit": "; ".join(commit.partition(" ")[0] for commit in result_commits(res_data)) or None,
                "agent": f"{aw.get('agent')}/{aw.get('model')}-{aw.get('effort')}",
                "duration_min": round(elapsed_min, 1),
                "result": (res_data.get("summary") or "")[:160],
                "failed_gates": failed_gates(res_data),
            })
        down_cmd = lane_down_cmd(int(lane_key) if str(lane_key).isdigit() else 0)
        if down_cmd:
            rc_dn, dn = run_cmd(down_cmd, timeout=90)
            print(f"lane {lane_key} apps stopped: {'ok' if rc_dn == 0 else 'FAILED'} | {' / '.join(dn.splitlines()[-3:])[:200]}")
        if aw.get("dispatch_id"):
            rc_rel, rel = run_cmd([ORCA_BIN, "orchestration", "worker-release", "--environment", "local",
                                   "--dispatch", aw["dispatch_id"], "--json"], timeout=30)
            print(f"worker-release {aw['dispatch_id']}: {'ok' if rc_rel == 0 else rel[:160]}")
        workers.pop(lane_key, None)
        set_active_workers(state, workers)
        state["batches_since_progress_sync"] = state.get("batches_since_progress_sync", 0) + 1
        save_state(state)
        print(f"State updated (lane {lane_key} worker cleared; remaining={len(workers)}).")
    return 0


def load_queue(path: Path) -> list[dict]:
    queue = json.loads(path.read_text(encoding="utf-8-sig"))
    if not isinstance(queue, list):
        raise ValueError("큐는 JSON 배열이어야 합니다.")
    ids = set()
    for index, item in enumerate(queue, 1):
        if not isinstance(item, dict) or any(
            not isinstance(item.get(key), str) or not item[key].strip()
            for key in ("id", "title", "spec", "result")
        ):
            raise ValueError(f"큐 {index}번 항목에 id, title, spec, result가 필요합니다.")
        batch_id = item["id"]
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", batch_id) or batch_id in ids:
            raise ValueError(f"큐 ID가 잘못되었거나 중복되었습니다 ({batch_id}).")
        ids.add(batch_id)
        if type(item.get("lane", 0)) is not int or item.get("lane", 0) not in (0, 1, 2):
            raise ValueError(f"{batch_id}의 lane은 0, 1, 2 중 하나여야 합니다.")
        if any(type(item.get(key, False)) is not bool for key in ("t3", "done")):
            raise ValueError(f"{batch_id}의 t3와 done은 bool이어야 합니다.")
        if "agent" in item and item["agent"] not in ALLOWED_AGENTS:
            raise ValueError(f"{batch_id}의 agent가 지원되지 않습니다.")
        if any(key in item and (not isinstance(item[key], str) or not item[key].strip())
               for key in ("model", "effort")):
            raise ValueError(f"{batch_id}의 model과 effort는 비어 있지 않은 문자열이어야 합니다.")
        if "pack" in item:
            pack = item["pack"]
            if not isinstance(pack, dict) or any(
                not isinstance(pack.get(key), str) or not pack[key].strip() for key in ("out", "prompt")
            ):
                raise ValueError(f"{batch_id}의 pack에 out과 prompt가 필요합니다.")
        if not item.get("done") and not (REPO / item["spec"]).is_file():
            raise ValueError(f"{batch_id}의 브리프를 찾을 수 없습니다 ({item['spec']}).")
    return queue


def save_queue(path: Path, queue: list[dict]) -> None:
    tmp = NamedTemporaryFile("w", encoding="utf-8", dir=path.parent, delete=False)
    pending = Path(tmp.name)
    try:
        with tmp:
            json.dump(queue, tmp, ensure_ascii=False, indent=2)
            tmp.write("\n")
        pending.replace(path)
    finally:
        pending.unlink(missing_ok=True)


def failed_gates(result: dict) -> list[str]:
    def failures(value, name):
        if isinstance(value, dict):
            if isinstance(value.get("name"), str) and "status" in value:
                return failures(value["status"], value["name"])
            return {gate for key, verdict in value.items() for gate in failures(verdict, key)}
        if isinstance(value, list):
            return {gate for verdict in value for gate in failures(verdict, name)}
        if isinstance(value, str):
            if re.match(r"\s*(PASS|OK|SKIP)\b", value, re.I):
                return set()
            verdict = re.sub(r"\b0\s+(?:failed|fail)\b", "", value, flags=re.I)
            verdict = re.sub(r"/\s*0\s+fail\b", "", verdict, flags=re.I)
            match = re.search(r"\bFAIL(?:ED)?\b", verdict, re.I)
            if match:
                return {name if name != "gate" else verdict[:match.start()].strip(" :") or name}
        return set()

    if result.get("failed_gate"):
        return [str(result["failed_gate"])]
    tests = result.get("tests") or {}
    return sorted(failures(result_gate_values(result), "gate"))


def result_gate_values(result: dict) -> list:
    """Gate verdicts from the result JSON: top-level and tests.* `gates`/`gate`/`fast_gate` variants."""
    keys = ("gates", "gate", "fast_gate")
    tests = result.get("tests") or {}
    nested = [tests.get(key) for key in keys] if isinstance(tests, dict) else []
    return [value for value in (*(result.get(key) for key in keys), *nested) if value]


def result_commits(result: dict) -> list[str]:
    """Commit lines from `commits` (list or str) or legacy `commit`."""
    raw = result.get("commits") or result.get("commit")
    if not raw:
        return []
    if isinstance(raw, str):
        raw = [raw]
    return [" ".join(str(commit).split()) for commit in raw if commit]


def gate_summary(result: dict) -> str:
    """One-line gate verdict (`PASS ...`, `FAIL (names)` or `-`) for the finish audit."""
    failed = failed_gates(result)
    if failed:
        return f"FAIL ({', '.join(failed)})"

    def flatten(value, name=""):
        if isinstance(value, dict):
            return [text for key, item in value.items() for text in flatten(item, key)]
        if isinstance(value, list):
            return [text for item in value for text in flatten(item, name)]
        return [f"{name}={value}" if name else str(value)]

    texts = [" ".join(text.split()) for value in result_gate_values(result) for text in flatten(value)]
    if not texts:
        return "-"
    verdict = "PASS" if any(re.search(r"\bPASS(?:ED)?\b", text, re.I) for text in texts) else "?"
    return f"{verdict} {texts[0][:100]}"


def start_ctxpack(item: dict) -> None:
    pack = item.get("pack")
    if not pack or (REPO / pack["out"]).exists():
        return
    log = REPO / "target" / "parity-tmp" / "runner" / f"ds_ctxpack_{item['id']}.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    title = f"director-helper-ctxpack-{item['id']}"
    cmd = ["opencode", "run", "-m", "deepseek/deepseek-flash", "--archived", "--title", title, pack["prompt"]]
    options = {"start_new_session": True}
    if os.name == "nt":
        # npm on Windows exposes opencode as a PowerShell shim.
        pwsh = Path(os.environ["LOCALAPPDATA"]) / "Programs" / "PowerShell" / "7" / "pwsh.exe"
        cmd = [
            str(pwsh) if pwsh.is_file() else "powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
            "& opencode run -m deepseek/deepseek-flash --archived --title "
            "$env:FLUXER_CTXPACK_TITLE $env:FLUXER_CTXPACK_PROMPT; exit $LASTEXITCODE",
        ]
        options = {
            "creationflags": subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP,
            "env": {**os.environ, "FLUXER_CTXPACK_TITLE": title, "FLUXER_CTXPACK_PROMPT": pack["prompt"]},
        }
    with log.open("wb") as stream:
        subprocess.Popen(
            cmd, cwd=REPO, stdin=subprocess.DEVNULL, stdout=stream, stderr=subprocess.STDOUT, **options
        )


def append_autopilot_retro(worker: dict, report: dict, outcome: str) -> bool:
    """Appends one worker_retro.md row; skips (returns False) when today's row for this batch already exists."""
    result = report["result"]
    parked = result.get("parked")
    if parked is None:
        items = result.get("items") or {}
        if isinstance(items, list):
            items = {item.get("id", "?"): item for item in items if isinstance(item, dict)}
        parked = [
            key for key, item in items.items()
            if isinstance(item, dict) and item.get("status") == "parked"
        ] if isinstance(items, dict) else []
    def cell(value, limit=500):
        return " ".join(str(value or "-").replace("|", "/").split())[:limit]

    commits = result_commits(result)
    slow = any(str(alert).startswith("TIME >25m") for alert in report.get("alerts", ()))
    values = [
        dt.date.today().isoformat(),
        worker.get("batch_id"),
        f"{worker.get('agent')}/{worker.get('model')}-{worker.get('effort')}",
        f"{report['elapsed_min']:.1f}분",
        report["kpi"],
        (f"{outcome} · {cell(result.get('summary') or result.get('status'), 160)} · "
         f"커밋 {cell(', '.join(commits), 105)} · 테스트 {cell(result.get('tests'), 105)} · parked {cell(parked, 80)}"
         + (" · 25분 초과(병목 자동화 후보)" if slow else "")),
        result.get("friction"),
        "-",
    ]
    cells = [cell(value) for value in values]
    RETRO_PATH.parent.mkdir(parents=True, exist_ok=True)
    row_prefix = f"| {cells[0]} | {cells[1]}"
    if RETRO_PATH.is_file() and any(
        line == row_prefix or line.startswith(row_prefix + " ")
        for line in RETRO_PATH.read_text(encoding="utf-8").splitlines()
    ):
        return False
    with RETRO_PATH.open("a", encoding="utf-8") as retro:
        if retro.tell() == 0:
            retro.write(
                "# 워커 회고\n\n"
                "| 날짜 | 작업 | brain / 모델 | 시간 · 스텝 · 토큰 | KPI | 결과 | Friction | 반영한 개선 |\n"
                "|---|---|---|---|---|---|---|---|\n"
            )
        retro.write("| " + " | ".join(cells) + " |\n")
    return True


def autopilot_messages(run_id: str, *, history: bool = False) -> list[dict]:
    cmd = [ORCA_BIN, "orchestration", "check", "--environment", "local", "--run", run_id,
           "--types", "worker_done,escalation", "--json", "--full"]
    cmd += ["--all"] if history else ["--wait", "--timeout-ms", "3600000"]
    rc, output = run_cmd(cmd, timeout=30 if history else 3630)
    if rc:
        raise ValueError(f"Orca check 실패 (종료 코드 {rc})")
    # run_cmd appends the wait's stderr keepalives after stdout.
    data, _ = json.JSONDecoder().raw_decode(output)
    messages = (data.get("result") or {}).get("messages") or []
    if not data.get("ok") or not isinstance(messages, list):
        raise ValueError("Orca check 응답 형식 오류")
    return messages


def _msg_payload(message: dict) -> dict:
    """Orca may deliver payload as a JSON string; normalize to dict."""
    payload = message.get("payload") or {}
    if isinstance(payload, str):
        try:
            payload = json.loads(payload)
        except ValueError:
            return {}
    return payload if isinstance(payload, dict) else {}


def run_autopilot(path: Path, queue: list[dict], limit: int | None) -> int:
    """Lane-parallel loop: every free lane starts its next queue item at once; each worker_done finishes only its lane."""
    processed = 0
    summaries = deque(maxlen=26)
    messages = []
    history = True
    progress_due = False

    def stop(code, reason):
        if processed > len(summaries):
            print(f"이전 처리 기록 {processed - len(summaries)}건 생략")
        for line in summaries:
            print(line)
        print(f"STOP ({code}) {' '.join(reason.split())[:400]}")
        next_item = next((item for item in queue if not item.get("done")), None)
        print(f"NEXT {next_item['id'] if next_item else '-'}")
        write_autopilot_stop(code, ' '.join(reason.split())[:400], next_item['id'] if next_item else '-')
        return code

    try:
        while True:
            if limit is not None and processed >= limit:
                return stop(0, f"--max-batches {limit} 도달")
            pending = [item for item in queue if not item.get("done")]
            state = load_state()
            workers = get_active_workers(state)

            # 1) Start the head item of every free lane (one per pass; the state is reloaded after each start).
            blocked_t3 = []
            no_headroom = ""
            started = False
            if limit is None or processed + len(workers) < limit:
                seen_lanes = set()
                for item in pending:
                    lane = item.get("lane", 0)
                    if lane in seen_lanes:
                        continue
                    seen_lanes.add(lane)
                    if str(lane) in workers:
                        continue
                    if any(batch.get("batch_id") == item["id"] for batch in state.get("completed_batches", [])):
                        return stop(2, f"{item['id']} 감사 기록이 이미 있습니다. 큐의 done 상태를 확인하십시오.")
                    if item.get("t3"):
                        blocked_t3.append(item["id"])
                        continue
                    _, usage = parse_usage()
                    recommended, _, _, reason = pick_best_director(usage)
                    if not recommended:
                        no_headroom = reason
                        break
                    agent = item.get("agent", recommended)
                    model, effort, _ = AGENT_MODELS[agent]
                    start = argparse.Namespace(
                        id=item["id"], title=item["title"], lane=lane,
                        spec=item["spec"], result=item["result"], agent=agent,
                        model=item.get("model", model), effort=item.get("effort", effort), usage=usage,
                        resume_wip=bool(item.get("resume_wip")),
                    )
                    if progress_due or state.get("batches_since_progress_sync", 0) >= state.get("progress_sync_every_n_batches", 2):
                        brief = REPO / item["spec"]
                        copy = REPO / "target" / "parity-tmp" / "runner" / f"autopilot_sync_{item['id']}.md"
                        copy.parent.mkdir(parents=True, exist_ok=True)
                        copy.write_text(
                            brief.read_text(encoding="utf-8").rstrip()
                            + "\n\n- 완료 배치를 docs/progress/progress.json에 반영하고 scripts/progress_svg.py로 SVG를 갱신한다."
                            + "\n- 진행도 변경은 별도 docs(progress) 커밋으로 push하고 결과 JSON에 기록한다.\n",
                            encoding="utf-8",
                        )
                        start.spec = str(copy)
                    log = StringIO()
                    with redirect_stdout(log):
                        rc = cmd_start(start)
                    if rc:
                        error = log.getvalue().splitlines()
                        detail = next((line for line in reversed(error) if line.startswith("ERROR:")), "")
                        return stop(rc, f"{item['id']} start 실패 {detail}")
                    progress_due = False
                    following = [other for other in pending if other.get("lane", 0) == lane and other is not item]
                    if following:
                        start_ctxpack(following[0])
                    started = True
                    break
            if started:
                continue

            if not workers:
                if not pending:
                    return stop(0, "큐 소진")
                if blocked_t3:
                    return stop(4, f"{blocked_t3[0]} T3는 지시 세션에서 직접 시작해야 합니다.")
                if no_headroom:
                    with redirect_stdout(StringIO()):
                        rc = cmd_pause(argparse.Namespace(dry_run=False, reason="quota"))
                    return stop(rc or 3, no_headroom)
                return stop(2, "시작할 큐 항목이 없습니다.")

            # 2) Wait for a worker_done of one active worker and finish only that lane.
            run_id = state.get("orca_run_id")
            if not run_id:
                return stop(2, "활성 워커의 Orca Run ID가 없습니다.")
            if history:
                messages = autopilot_messages(run_id, history=True)
                history = False
            worker, message = None, None
            while message is None:
                for candidate in messages:
                    payload = _msg_payload(candidate)
                    dispatch = candidate.get("dispatchId") or payload.get("dispatchId")
                    task = candidate.get("taskId") or payload.get("taskId")
                    sender = candidate.get("from")
                    matched = next((
                        active for active in workers.values()
                        if (dispatch and active.get("dispatch_id") == dispatch)
                        or (task and active.get("task_id") == task)
                        or (active.get("dispatch_id") and sender == f"dispatch:{active['dispatch_id']}")
                    ), None)
                    if candidate.get("type") == "escalation" and matched is not None:
                        return stop(4, f"escalation ({matched['batch_id']}) {candidate.get('subject') or ''}")
                    if candidate.get("type") == "worker_done" and matched is not None and message is None:
                        worker, message = matched, candidate
                if message is not None:
                    messages.remove(message)
                    break
                messages = autopilot_messages(run_id)
                if not messages:
                    return stop(4, "Orca 워커 대기 시간 초과")

            batch_id = worker["batch_id"]
            queued = next((item for item in queue if item["id"] == batch_id), None)
            if queued is None or queued.get("t3"):
                kind = "큐 밖 워커" if queued is None else "T3 워커"
                return stop(4, f"{batch_id} worker_done ({kind}): 지시 세션이 finish·검토해야 합니다.")
            outcome = _msg_payload(message).get("outcome")
            paused = outcome == "paused"
            report = {}
            with redirect_stdout(StringIO()):
                rc = cmd_finish(argparse.Namespace(id=batch_id, result="", dry_run=False, report=report, paused=paused))
            if rc:
                return stop(rc, f"{batch_id} finish 실패")

            result = report["result"]
            append_autopilot_retro(worker, report, outcome)
            if paused:
                # Normal interruption: keep the item pending (no audit record) and let the next start resume its WIP.
                queued["resume_wip"] = True
                save_queue(path, queue)
                return stop(0, f"{batch_id} 워커가 paused로 정상 중단했습니다. 큐 항목은 resume_wip로 남겨 두었습니다.")
            queued["done"] = True
            save_queue(path, queue)

            processed += 1
            commit_line = ", ".join(commit.partition(" ")[0] for commit in result_commits(result))[:160] or "-"
            summary = " ".join(str(result.get("summary") or result.get("status") or outcome).split())
            summaries.append(f"{batch_id} {report['elapsed_min']:.1f}분 {commit_line} {summary[:160]}")
            if outcome != "succeeded":
                return stop(4, f"{batch_id} worker_done outcome={outcome!r}")
            if not result:
                return stop(4, f"{batch_id} 결과 JSON이 비어 있거나 없습니다.")
            gates = failed_gates(result)
            previous = state.get("completed_batches") or []
            repeated = set(gates).intersection(previous[-1].get("failed_gates", [])) if previous else set()
            if repeated:
                return stop(4, f"같은 게이트 2회 연속 실패 ({', '.join(sorted(repeated))})")
            if gates:
                return stop(4, f"{batch_id} 게이트 FAIL ({', '.join(gates)})")
            # PROGRESS SYNC DUE only schedules a docs step; TIME >25m is recorded in the retro row, not a stop reason.
            blocking = [alert for alert in report["alerts"] if not alert.startswith(("PROGRESS SYNC DUE", "TIME >25m", "SESSION ROTATION DUE", "AUTO-ROTATE TRIGGERED"))]
            if blocking:
                return stop(4, "finish ALERTS " + " / ".join(blocking))
            progress_due = any(alert.startswith("PROGRESS SYNC DUE") for alert in report["alerts"])
    except (OSError, ValueError) as exc:
        return stop(2, str(exc))


def cmd_autopilot(args: argparse.Namespace) -> int:
    path = Path(args.queue).resolve()
    try:
        if args.max_batches is not None and args.max_batches < 1:
            raise ValueError("--max-batches는 1 이상이어야 합니다.")
        if args.dry_run:
            queue = load_queue(path)
            item = next((item for item in queue if not item.get("done")), None)
            print(f"DRY RUN 큐 {len(queue)}건 검증")
            if item is None:
                print("NEXT 큐 소진")
            elif item.get("t3"):
                print(f"NEXT {item['id']} T3 수동 시작")
            else:
                print(f"NEXT {item['id']} lane={item.get('lane', 0)} agent={item.get('agent', 'WORKER RECOMMEND')}")
                print("레인별로 병렬 시작합니다. 같은 레인의 활성 워커가 있으면 그 레인만 완료를 기다립니다.")
            return 0

        if not STATE_PATH.is_file():
            raise ValueError("지시 세션 상태가 없습니다. 먼저 director_ctl.py boot를 실행하십시오.")
        sys.path.insert(0, str(Path(__file__).resolve().parent))  # Python -I excludes the script directory.
        from coordinator_runner import DEFAULT_LOCK_PATH, ExclusiveFileLock, RunnerError
        try:
            with ExclusiveFileLock(STATE_PATH.with_name(DEFAULT_LOCK_PATH.name)):
                if getattr(args, "use_run", False):
                    return run_supervised(path, args.max_batches)
                return run_autopilot(path, load_queue(path), args.max_batches)
        except RunnerError as exc:
            print(f"STOP ({exc.exit_code}) {exc}")
            return exc.exit_code
    except (OSError, ValueError) as exc:
        print(f"STOP (2) {exc}")
        if not args.dry_run:
            write_autopilot_stop(2, str(exc), "-")
        return 2


class _Tee:
    """Mirror stdout into the autopilot log so boot and a new Director can read the tail."""

    def __init__(self, *streams) -> None:
        self.streams = streams

    def write(self, text: str) -> int:
        for stream in self.streams:
            stream.write(text)
            stream.flush()
        return len(text)

    def flush(self) -> None:
        for stream in self.streams:
            stream.flush()


def run_supervised(path: Path, limit: int | None) -> int:
    """Autopilot in its own Orca terminal: bind the Run to this terminal first, log to autopilot_run.log."""
    log = runner_dir() / "autopilot_run.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    (runner_dir() / "autopilot_stop.json").unlink(missing_ok=True)
    with log.open("w", encoding="utf-8") as handle, redirect_stdout(_Tee(sys.stdout, handle)):
        run_id = load_state().get("orca_run_id")
        if not run_id:
            print("STOP (2) DIRECTOR_STATE.json에 orca_run_id가 없습니다.")
            write_autopilot_stop(2, "orca_run_id 없음", "-")
            return 2
        rc, out = run_cmd([ORCA_BIN, "orchestration", "run-use", "--environment", "local", "--id", run_id, "--json"], timeout=60)
        print(f"run-use {run_id}: {'ok' if rc == 0 else out[:200]}")
        if rc:
            print("STOP (2) run-use 실패")
            write_autopilot_stop(2, f"run-use 실패: {out[:200]}", "-")
            return 2
        return run_autopilot(path, load_queue(path), limit)


def autopilot_command(path: Path) -> str:
    """Command typed into the autopilot terminal (PowerShell; cwd is the main repository)."""
    try:
        queue_arg = path.relative_to(REPO).as_posix()
    except ValueError:
        queue_arg = str(path)
    return f'python -I tools/agents/director_ctl.py autopilot --queue "{queue_arg}" --use-run'


def cmd_autopilot_start(args: argparse.Namespace) -> int:
    """Launch (or reuse) the standing autopilot in a separate Orca terminal of the main repository."""
    path = Path(args.queue).resolve()
    try:
        queue = load_queue(path)
    except (OSError, ValueError) as exc:
        print(f"ERROR: {exc}")
        return 2
    state = load_state()
    if not state.get("orca_run_id"):
        print("ERROR: DIRECTOR_STATE.json has no orca_run_id (run boot / start a batch first).")
        return 2
    next_item = next((item for item in queue if not item.get("done")), None)
    if next_item is None:
        print("ERROR: queue is exhausted; nothing to run.")
        return 2
    handle = state.get("autopilot_terminal") or ""
    if autopilot_lock_held():
        print(f"AUTOPILOT already running (lock held, terminal {handle or '?'}); reuse it, do not start another.")
        return 0
    command = autopilot_command(path)
    if args.dry_run:
        print(f"DRY RUN NEXT {next_item['id']} -> terminal {'reuse ' + handle if handle else 'new'}: {command}")
        return 0
    (runner_dir() / "autopilot_stop.json").unlink(missing_ok=True)
    if handle and terminal_alive(handle):
        # The previous autopilot stopped but its tab is still open: type the command again.
        rc, out = run_cmd([ORCA_BIN, "terminal", "send", "--terminal", handle, "--text", command, "--enter", "--json"], timeout=30)
        mode = "reused"
    else:
        rc, out = run_cmd([ORCA_BIN, "terminal", "create", "--worktree", f"path:{REPO.as_posix()}",
                           "--title", "AUTOPILOT", "--keep-open", "--command", command, "--json"], timeout=45)
        mode = "created"
        if rc == 0:
            try:
                handle = json.loads(out)["result"]["terminal"]["handle"]
            except (ValueError, KeyError, TypeError):
                print(f"ERROR: could not read the terminal handle from: {out[:200]}")
                return 2
    if rc != 0:
        print(f"ERROR: terminal {mode} failed (rc={rc}): {out[:300]}")
        return rc
    state["autopilot_terminal"] = handle
    state["autopilot_started_utc"] = iso_utc()
    save_state(state)
    print(f"AUTOPILOT {mode.upper()}: terminal {handle} NEXT {next_item['id']} (stop record: target/parity-tmp/runner/autopilot_stop.json)")
    return 0


def cmd_rotate(args: argparse.Namespace) -> int:
    state = load_state()
    last_rot = state.get("last_rotation_utc")
    if last_rot and not args.force:
        try:
            t_last = dt.datetime.fromisoformat(last_rot.replace("Z", "+00:00"))
            age_s = (now_utc() - t_last).total_seconds()
            if age_s < 300:
                print(f"GUARD: rotated {age_s:.0f}s ago (<300s). Pass --force to override.")
                return 2
        except Exception:
            pass

    _, u = parse_usage()
    worker_ag, _, _, why = pick_best_director(u)
    if claude_score(u) <= CREDIT_FLOOR:
        return cmd_pause(argparse.Namespace(reason=f"Claude quota unavailable ({claude_score(u)}%)", dry_run=args.dry_run))
    if not worker_ag:
        print(f"NO WORKER PROVIDER: {why}")
        return cmd_pause(argparse.Namespace(reason=why, dry_run=args.dry_run))
    ag, mod, eff, _ = DIRECTOR
    why = f"Director fixed to Claude; workers -> {worker_ag}"
    run_id = state.get("orca_run_id", "")
    worktree = state.get("worktree_id") or "current"
    if not ROTATION_PROMPT.is_file():
        print(f"ERROR: missing rotation prompt template {ROTATION_PROMPT}")
        return 2
    prompt = ROTATION_PROMPT.read_text(encoding="utf-8").strip().replace("{run_id}", run_id)
    if not prompt:
        print("ERROR: rotation prompt template is empty")
        return 2
    cmd = [
        ORCA_BIN, "agent", "launch",
        "--environment", "local",
        "--worktree", worktree,
        "--agent", ag,
        "--model", mod,
        "--effort", eff,
        "--surface", "terminal",
        "--prompt", prompt,
        "--json",
    ]
    print(f"ROTATE TARGET: {ag} / {mod} {eff} ({why})")
    if args.dry_run:
        print("DRY-RUN CMD:", " ".join(cmd[:-2]), "--prompt <...> --json")
        return 0

    rc, out = run_cmd(cmd, timeout=45)
    if rc != 0:
        print(f"ERROR: agent launch failed (rc={rc}):\n{out[:1000]}")
        return rc
    res = json.loads(out).get("result", {})
    launch = res.get("launch") or res
    outcome = launch.get("outcome") or {}
    p_out = (launch.get("prompt") or {}).get("outcome")
    handle = (
        outcome.get("handle")
        or res.get("handle")
        or res.get("orcaSessionId")
        or res.get("agentTerminalHandle")
    )
    kind = outcome.get("kind") or res.get("kind")

    state["batches_in_current_session"] = 0
    state["last_rotation_utc"] = iso_utc()
    state["previous_director"] = state.get("current_director")
    state["current_director"] = {
        "agent": ag,
        "model": mod,
        "effort": eff,
        "handle": handle,
        "kind": kind,
        "rotated_utc": state["last_rotation_utc"],
        "reason": why,
    }
    save_state(state)
    print(f"ROTATED OK: agent={ag} model={mod} effort={eff} kind={kind} handle={handle} prompt={p_out}")
    print("HANDOFF COMPLETE — STOP THIS SESSION NOW (the new Director closes this tab on boot).")
    return 0


def close_director(d: dict | None) -> str:
    if not d:
        return "none"
    handle = d.get("handle") or ""
    pane = d.get("pane_key") or ""
    if pane:
        # Terminal handles are re-issued (seen: recorded term_3452.. vs live term_5b9a..);
        # the pane key (tabId:leafId) is stable.
        handle = handle_for_pane(load_state(), pane) or handle
    if d.get("kind") != "terminal" or not handle:
        return f"cannot auto-close {d.get('kind') or '?'} session {handle or '?'} (close its tab manually)"
    rc, out = run_cmd([ORCA_BIN, "terminal", "close", "--terminal", handle, "--tab", "--json"], timeout=30)
    if rc == 0:
        return f"closed {handle}"
    if "terminal_handle_stale" in out:
        return f"already gone {handle}"
    return f"close failed for {handle}: {out[:160]}"


def worktree_terminals(state: dict) -> list[dict]:
    """[{handle, pane, agent}] for live terminals in the Run worktree."""
    wt = (state.get("worktree_id") or "").removeprefix("id:")
    if not wt:
        return []
    rc, out = run_cmd([ORCA_BIN, "terminal", "list", "--worktree", f"id:{wt}", "--json"], timeout=30)
    if rc != 0:
        return []
    try:
        res = json.loads(out)["result"]
        terms = res if isinstance(res, list) else next(v for v in res.values() if isinstance(v, list))
    except Exception:
        return []
    found = []
    for t in terms:
        handle = t.get("handle") or ""
        if not handle:
            continue
        rc, shown = run_cmd([ORCA_BIN, "terminal", "show", "--terminal", handle, "--json"], timeout=20)
        if rc != 0:
            continue
        try:
            info = json.loads(shown)["result"]
            info = info.get("terminal", info)
        except Exception:
            continue
        found.append({"handle": handle, "pane": f"{info.get('tabId')}:{info.get('leafId')}",
                      "agent": info.get("agentIdentity")})
    return found


def handle_for_pane(state: dict, pane: str) -> str:
    for t in worktree_terminals(state):
        if t["pane"] == pane:
            return t["handle"]
    return ""


def sweep_idle_tabs(state: dict, keep_handle: str = "") -> list[str]:
    """Close finished Codex/Gemini terminal tabs in this worktree (old Directors, settled workers).

    Only terminals whose agent session is idle ("done") are closed; working agents,
    plain shells and chat sessions (not closable from the CLI) are left alone.
    """
    wt = (state.get("worktree_id") or "").removeprefix("id:")
    if not wt:
        return []
    rc, out = run_cmd([ORCA_BIN, "agent", "list", "--json"], timeout=30)
    if rc != 0:
        return [f"sweep skipped: agent list failed ({out[:120]})"]
    try:
        res = json.loads(out)["result"]
        items = res if isinstance(res, list) else next(v for v in res.values() if isinstance(v, list))
    except Exception:
        return ["sweep skipped: agent list unreadable"]
    idle_panes = {
        a.get("paneKey") for a in items
        if a.get("worktreeId") == wt and a.get("kind") == "terminal"
        and a.get("agent") in ALLOWED_AGENTS and a.get("state") == "done"
    }
    if not idle_panes:
        return []
    msgs = []
    for t in worktree_terminals(state):
        if t["handle"] == keep_handle or t["pane"] not in idle_panes:
            continue
        rc, closed = run_cmd([ORCA_BIN, "terminal", "close", "--terminal", t["handle"], "--tab", "--json"], timeout=30)
        msgs.append(f"closed idle {t['agent']} tab {t['handle']}" if rc == 0
                    else f"close failed {t['handle']}: {closed[:120]}")
    return msgs


def take_over_director(state: dict) -> str:
    """Called on boot: record this session, close the previous Director tab, clear pause."""
    me_handle = os.environ.get("ORCA_TERMINAL_HANDLE") or ""
    me_session = os.environ.get("ORCA_AGENT_SESSION_ID") or ""
    me_pane = os.environ.get("ORCA_PANE_KEY") or ""
    cur = dict(state.get("current_director") or {})
    prev = state.get("previous_director")
    is_me = bool((me_handle and cur.get("handle") == me_handle) or (me_session and cur.get("session") == me_session)
                 or (me_pane and cur.get("pane_key") == me_pane))
    if cur.get("booted_utc") and not is_me:
        # The recorded director already booted in another session: it is the old one.
        prev = cur
        cur = {k: v for k, v in cur.items() if k in ("agent", "model", "effort")}
    lines = []
    if prev and not ((me_handle and prev.get("handle") == me_handle) or (me_session and prev.get("session") == me_session)):
        lines.append(f"PREVIOUS DIRECTOR: {close_director(prev)}")
    state["previous_director"] = None
    if me_handle:
        cur["handle"] = me_handle
        cur["kind"] = "terminal"
    if me_session:
        cur["session"] = me_session
    if me_pane:
        cur["pane_key"] = me_pane
    cur["booted_utc"] = iso_utc()
    state["current_director"] = cur
    if state.get("paused"):
        lines.append(f"RESUMED FROM PAUSE: {state['paused'].get('reason')}")
        state["paused"] = None
    save_state(state)
    lines.extend(sweep_idle_tabs(state, keep_handle=me_handle))
    agent = cur.get("agent") or "?"
    if agent != DIRECTOR[0]:
        lines.append(f"WARN: director agent {agent!r} is not Claude -> finish the current step, then `rotate`.")
    return "\n".join(lines) if lines else "DIRECTOR: takeover recorded"


def ensure_watchdogs(dry_run: bool = False) -> list[str]:
    """One recurring automation that starts the next Claude Director once a worker provider has quota."""
    rc, out = run_cmd([ORCA_BIN, "automations", "list", "--json"], timeout=30)
    autos = []
    if rc == 0:
        try:
            autos = json.loads(out)["result"]["automations"]
        except Exception:
            pass
    msgs = []
    for a in autos:
        if a.get("name") in OLD_WATCHDOG_NAMES:
            if dry_run:
                msgs.append(f"DRY-RUN: remove {a.get('name')}")
                continue
            rc_rm, rm = run_cmd([ORCA_BIN, "automations", "remove", "--id", a["id"], "--json"], timeout=30)
            msgs.append(f"watchdog removed: {a.get('name')}" if rc_rm == 0 else f"remove FAILED {a.get('name')}: {rm[:160]}")
    if any(a.get("name") == WATCHDOG_NAME for a in autos):
        msgs.append(f"watchdog exists: {WATCHDOG_NAME}")
        return msgs
    state = load_state()
    prompt = ROTATION_PROMPT.read_text(encoding="utf-8").strip().replace("{run_id}", state.get("orca_run_id", ""))
    worktree = state.get("worktree_id") or "current"
    script = str(Path(__file__).resolve()).replace("\\", "/")
    python = sys.executable.replace("\\", "/")
    cmd = [
        ORCA_BIN, "automations", "create",
        "--name", WATCHDOG_NAME,
        "--trigger", WATCHDOG_CRON,
        "--provider", DIRECTOR[0],
        "--workspace", worktree,
        "--workspace-mode", "existing",
        f"--extra-agent-args={DIRECTOR[3]}",
        "--precheck", f'"{python}" -I "{script}" resume-check',
        "--precheck-timeout", "90",
        "--prompt", prompt,
        "--json",
    ]
    if dry_run:
        msgs.append("DRY-RUN: " + " ".join(cmd[:14]))
        return msgs
    rc, out = run_cmd(cmd, timeout=45)
    msgs.append(f"watchdog {'created' if rc == 0 else 'FAILED'}: {WATCHDOG_NAME}" + ("" if rc == 0 else f" {out[:300]}"))
    return msgs


def cmd_pause(args: argparse.Namespace) -> int:
    state = load_state()
    _, u = parse_usage()
    worker = parse_iso(earliest_reset(u)) if not pick_best_director(u)[0] else now_utc()
    fallback = now_utc() + dt.timedelta(hours=1)
    claude = [parse_iso(u.get(f"claude_{period}_reset")) or fallback
              for period in ("week", "5h") if u.get(f"claude_{period}", -1) <= CREDIT_FLOOR]
    if "claude" in u.get("uncertain", []):
        claude.append(fallback)
    resume = iso_utc(max([worker or fallback, *claude]))
    state["paused"] = {"since": iso_utc(), "resume_after": resume, "reason": getattr(args, "reason", "") or "quota"}
    if not args.dry_run:
        save_state(state)
    for m in ensure_watchdogs(args.dry_run):
        print(m)
    print(f"PAUSED until >= {resume}. The watchdog starts the next Claude Director once Claude and Codex or Gemini have quota,")
    print("which closes this tab on boot when it is a terminal. STOP THIS SESSION NOW.")
    return 0


def director_working(state: dict) -> bool:
    """True only while the recorded Director session is actively running a turn."""
    cur = state.get("current_director") or {}
    sid, pane = cur.get("session") or "", cur.get("pane_key") or ""
    handle = cur.get("handle") or ""
    if handle and not pane:
        pane = next((t["pane"] for t in worktree_terminals(state) if t["handle"] == handle), "")
    rc, out = run_cmd([ORCA_BIN, "agent", "list", "--json"], timeout=30)
    if rc != 0:
        return True
    try:
        res = json.loads(out)["result"]
        items = res if isinstance(res, list) else next(v for v in res.values() if isinstance(v, list))
    except Exception:
        return True
    for a in items:
        if (sid and a.get("orcaSessionId") == sid) or (pane and a.get("paneKey") == pane):
            return a.get("state") in ("working", "waiting")
    return False


def director_alive(state: dict) -> bool:
    cur = state.get("current_director") or {}
    sid = cur.get("session") or ""
    pane = cur.get("pane_key") or ""
    rc, out = run_cmd([ORCA_BIN, "agent", "list", "--json"], timeout=30)
    if rc != 0:
        return True  # unknown -> do not risk a second director
    try:
        res = json.loads(out)["result"]
        items = res if isinstance(res, list) else next(v for v in res.values() if isinstance(v, list))
    except Exception:
        return True
    for a in items:
        if (sid and a.get("orcaSessionId") == sid) or (pane and a.get("paneKey") == pane):
            if a.get("state") in ("working", "waiting", "ready"):
                return True
            # A Claude Director waiting on a background task shows "done" between turns;
            # its background waits re-invoke it at least hourly, so recent activity = alive.
            try:
                idle_min = (now_utc().timestamp() * 1000 - float(a.get("updatedAt") or 0)) / 60000.0
            except (TypeError, ValueError):
                return True
            return idle_min < STALE_DIRECTOR_MIN
    return False


def cmd_resume_check(args: argparse.Namespace) -> int:
    """Automation precheck: exit 0 only when this provider should start the next Director."""
    state = load_state()
    paused = dict(state.get("paused") or {})
    age = (now_utc() - (parse_iso(state.get("updated_utc")) or now_utc())).total_seconds() / 60.0
    if not paused and (age < STALE_DIRECTOR_MIN or director_alive(state)):
        print(f"skip: director active (state age {age:.0f}m)")
        return 1
    if paused:
        for m in sweep_idle_tabs(state):
            print(m)
        cur = state.get("current_director") or {}
        if cur.get("kind") == "terminal" and not cur.get("closed_utc") and not director_working(state):
            # The paused Director has stopped; close its tab now instead of at the next boot.
            print(f"paused director: {close_director(cur)}")
            cur["closed_utc"] = iso_utc()
            state["current_director"] = cur
            save_state(state)
    launching = parse_iso(paused.get("launching_utc"))
    if launching and (now_utc() - launching).total_seconds() < LAUNCH_GUARD_MIN * 60:
        print("skip: a resume launch is already in progress")
        return 1
    resume_after = parse_iso(paused.get("resume_after"))
    if resume_after and now_utc() < resume_after:
        print(f"skip: waiting for reset {paused.get('resume_after')}")
        return 1
    _, u = parse_usage()
    best = pick_best_director(u)[0]
    if not best:
        print("skip: no worker provider (Codex/Gemini) has quota")
        return 1
    if claude_score(u) <= CREDIT_FLOOR:
        print(f"skip: Claude weekly/5h quota unavailable or uncertain ({claude_score(u)}%)")
        return 1
    agent, model, effort, _ = DIRECTOR
    if not paused:
        paused = {"since": iso_utc(), "reason": f"stale director state ({age:.0f}m)"}
    paused["launching_utc"] = iso_utc()
    state["paused"] = paused
    state["previous_director"] = state.get("current_director")
    state["current_director"] = {"agent": agent, "model": model, "effort": effort,
                                 "rotated_utc": iso_utc(), "reason": f"quota-resume watchdog (workers -> {best})"}
    state["batches_in_current_session"] = 0
    save_state(state)
    print(f"go: {agent} director, workers -> {best}")
    return 0


def cmd_selftest(_args: argparse.Namespace) -> int:
    from contextlib import redirect_stdout
    from io import StringIO
    from tempfile import TemporaryDirectory
    from unittest.mock import patch

    with TemporaryDirectory() as directory:
        root = Path(directory)
        summary = root / "latest" / "summary.json"
        summary.parent.mkdir()
        summary.write_text('{"total_sec":0.096,"longest_step":"precheck"}', encoding="utf-8")
        result = root / "batch.json"
        result.write_text(
            '{"verify_timing_sec":{"total":110.262,"longest_step":"build","build":59.76}}',
            encoding="utf-8",
        )
        state = {"active_worker": {"started_utc": iso_utc(), "result_file": str(result)}}
        output = StringIO()
        with (
            patch.object(sys.modules[__name__], "VERIFY_ROOT", root),
            patch.object(sys.modules[__name__], "load_state", return_value=state),
            patch.object(sys.modules[__name__], "run_cmd", return_value=(1, "")),
            patch.object(sys.modules[__name__], "parse_usage", return_value=("", {})),
            redirect_stdout(output),
        ):
            assert cmd_finish(argparse.Namespace(result="", dry_run=True)) == 0
            result.unlink()
            assert cmd_finish(argparse.Namespace(result="", dry_run=True)) == 0
        verification = [line for line in output.getvalue().splitlines() if line.startswith("Verify ")]
        assert verification == [
            "Verify timing: total=110.262s longest=build (59.76s)",
            "Verify summary.json: total=0.096s longest=precheck",
        ], verification
    assert pick_best_director({"codex_week": 94, "codex_5h": 86, "gemini_week": 19, "gemini_5h": 20}, {})[0] == "codex"
    assert pick_best_director({"codex_week": 94, "codex_5h": 86, "gemini_week": 19, "gemini_5h": 20}, {"codex": "x"})[0] == "antigravity"
    assert pick_best_director({"codex_week": 3, "codex_5h": 3, "gemini_week": 80, "gemini_5h": 80}, {})[0] == "antigravity"
    assert pick_best_director({"codex_week": 5, "codex_5h": 5, "gemini_week": 3, "gemini_5h": 3}, {})[0] == "antigravity"
    assert pick_best_director({"codex_week": 5, "codex_5h": 5, "gemini_week": 0, "gemini_5h": 3}, {})[0] == ""
    assert pick_best_director({"codex_week": 5, "codex_5h": 5, "gemini_week": 0, "gemini_5h": 3, "claude_week": 90, "claude_5h": 90}, {})[0] == "claude"
    assert pick_best_director({"codex_week": 5, "codex_5h": 5, "gemini_week": 3, "gemini_5h": 3, "claude_week": 90, "claude_5h": 90}, {})[0] == "antigravity"
    soon = iso_utc(now_utc() + dt.timedelta(hours=2))
    later = iso_utc(now_utc() + dt.timedelta(days=3))
    assert earliest_reset({"codex_week": 90, "codex_5h": 90, "gemini_week": 0, "gemini_week_reset": later, "gemini_5h": 90}, {"codex": soon}) == soon
    assert earliest_reset({"codex_week": 90, "codex_5h": 90, "gemini_week": 0, "gemini_week_reset": soon, "gemini_5h": 90}, {"codex": later}) == soon
    past = (dt.datetime.now().astimezone() - dt.timedelta(hours=2)).strftime("%m-%d %H:%M")
    fut = (dt.datetime.now().astimezone() + dt.timedelta(days=3)).strftime("%m-%d %H:%M")
    with patch.object(sys.modules[__name__], "run_cmd",
                      return_value=(0, f"Codex   : 5h 2% left (reset {past}), week 40% left (reset {fut}) [as of 0m ago]\nClaude  : five_hour 3% left (reset {past}), seven_day 9% left (reset {fut}) [as of 0m ago]")), \
            patch.object(USAGE_SCRIPT.__class__, "exists", return_value=True):
        _, cu = parse_usage()
    assert cu["codex_5h"] == 100 and cu["codex_week"] == 40, cu
    assert cu["claude_5h"] == 100 and cu["claude_week"] == 9, cu
    stale = f"Codex   : 5h 100% left (reset ?), week 40% left (reset {fut}) [as of 31m ago]\nClaude  : five_hour 90% left (reset {fut}), seven_day 90% left (reset {fut}) [as of 0m ago]"
    with patch.object(sys.modules[__name__], "run_cmd", return_value=(0, stale)) as run, \
            patch.object(USAGE_SCRIPT.__class__, "exists", return_value=True):
        _, cu = parse_usage()
    assert run.call_count == 2 and "codex" in cu["uncertain"] and "codex_5h" not in cu
    with patch.object(sys.modules[__name__], "run_cmd", return_value=(0, "broker: alive")):
        assert ensure_broker_alive() == "BROKER: alive"
    with patch.object(sys.modules[__name__], "run_cmd", side_effect=[(1, "broker: stopped"), (0, "installed")]) as brun:
        assert "restarted" in ensure_broker_alive() and brun.call_count == 2
    with patch.object(sys.modules[__name__], "load_state", return_value={}), \
            patch.object(sys.modules[__name__], "save_state") as save, \
            patch.object(sys.modules[__name__], "ensure_broker_alive", return_value="BROKER: alive") as bchk, \
            patch.object(sys.modules[__name__], "run_cmd", side_effect=[(0, ""), (1, "precheck FAIL: offline")]) as run, \
            redirect_stdout(StringIO()):
        assert cmd_start(argparse.Namespace(spec="tools/agents/director_ctl.py")) == 4
        assert bchk.call_count == 1
        assert run.call_count == 2 and "offline" in save.call_args.args[0]["blocker"]
    exhausted = {"codex_week": 90, "codex_5h": 90, "claude_week": 3, "claude_5h": 90}
    with patch.object(sys.modules[__name__], "load_state", return_value={"paused": {"reason": "quota"}}), \
            patch.object(sys.modules[__name__], "sweep_idle_tabs", return_value=[]), \
            patch.object(sys.modules[__name__], "parse_usage", return_value=("", exhausted)), \
            patch.object(sys.modules[__name__], "load_blocked_providers", return_value={}), \
            patch.object(sys.modules[__name__], "save_state") as save, redirect_stdout(StringIO()):
        assert cmd_resume_check(argparse.Namespace()) == 1
        save.assert_not_called()
    with patch.object(sys.modules[__name__], "load_state", return_value={}), \
            patch.object(sys.modules[__name__], "parse_usage", return_value=("", exhausted)), \
            patch.object(sys.modules[__name__], "load_blocked_providers", return_value={}), \
            patch.object(sys.modules[__name__], "cmd_pause", return_value=0) as pause, redirect_stdout(StringIO()):
        assert cmd_rotate(argparse.Namespace(force=True, dry_run=True)) == 0
        pause.assert_called_once()
    both = {"codex_week": 5, "codex_5h": 5, "codex_week_reset": later, "codex_5h_reset": soon,
            "gemini_week": 0, "gemini_5h": 90, "gemini_week_reset": later}
    assert earliest_reset(both, {}) == later
    rot3, _ = should_rotate({"batches_in_current_session": 0, "current_director": {"agent": "claude"}}, {})
    assert rot3 is False
    rot4, _ = should_rotate({"batches_in_current_session": 0, "current_director": {"agent": "codex"}}, {})
    assert rot4 is True
    rot, _ = should_rotate({"batches_in_current_session": 4, "rotate_session_after_batches": 4, "current_director": {"agent": "claude"}}, {"gemini_5h": 50, "gemini_week": 50})
    assert rot is True
    rot2, _ = should_rotate({"batches_in_current_session": 1, "rotate_session_after_batches": 4, "current_director": {"agent": "claude"}}, {"gemini_5h": 10, "gemini_week": 16})
    assert rot2 is False  # worker quota does not rotate the Claude Director
    # Multi-lane active_workers + finish --id selection
    multi = {
        "active_workers": {
            "0": {"batch_id": "b0", "lane": 0, "started_utc": iso_utc()},
            "1": {"batch_id": "b1", "lane": 1, "started_utc": iso_utc()},
        }
    }
    wmap = get_active_workers(multi)
    assert sorted(wmap) == ["0", "1"]
    assert _select_active_worker(wmap)[2] is not None  # ambiguous without --id/--lane
    k1, aw1, e1 = _select_active_worker(wmap, batch_id="b1")
    assert e1 is None and k1 == "1" and aw1["batch_id"] == "b1"
    assert lane_down_cmd(0) is None  # lane 0 official app and dist client are never stopped
    dn1 = lane_down_cmd(1, dry_run=True)
    assert dn1 and dn1[-4:] == ["down", "--lane", "1", "--dry-run"]
    wmap.pop(k1)
    set_active_workers(multi, wmap)
    assert list(multi["active_workers"]) == ["0"] and multi["active_worker"]["batch_id"] == "b0"
    selftest_finish_boot()
    selftest_autopilot()
    print("SELFTEST PASS (batch timing + credit router + rotate guard + multi-lane + finish/boot + autopilot verified)")
    return 0


def selftest_finish_boot() -> None:
    from tempfile import TemporaryDirectory
    from unittest.mock import patch

    module = sys.modules[__name__]
    # core83 형식: commits 리스트 + tests.gate 문자열(top-level gates 없음).
    core83 = {
        "summary": "상대 입장 효과", "status": None,
        "commits": ["6db5f3823 feat(client): a", "c704bfe4b feat(client): b", "d3af73b64 docs(progress): c"],
        "tests": {"app": "760 passed / 0 failed", "gate": "verify_all.py --build --only build,colors PASS (colors 신규 리터럴 0)"},
    }
    assert [c.partition(" ")[0] for c in result_commits(core83)] == ["6db5f3823", "c704bfe4b", "d3af73b64"]
    assert result_commits({"commit": "abc def"}) == ["abc def"] and result_commits({}) == []
    assert gate_summary(core83).startswith("PASS verify_all.py") and failed_gates(core83) == []
    assert gate_summary({"fast_gate": "build,colors FAIL"}).startswith("FAIL") and gate_summary({}) == "-"
    assert gate_summary({"gates": {"build": "PASS", "colors": "PASS"}}) == "PASS build=PASS"
    with TemporaryDirectory() as directory:
        root = Path(directory)
        result = root / "core83.json"
        result.write_text(json.dumps(core83, ensure_ascii=False), encoding="utf-8")
        worker = {"batch_id": "core83", "started_utc": iso_utc(), "result_file": str(result)}
        output = StringIO()
        with (
            patch.object(module, "load_state", return_value={"active_workers": {"0": dict(worker)}}),
            patch.object(module, "run_cmd", return_value=(1, "")),
            patch.object(module, "parse_usage", return_value=("", {})),
            redirect_stdout(output),
        ):
            assert cmd_finish(argparse.Namespace(result="", dry_run=True)) == 0
        line = next(row for row in output.getvalue().splitlines() if row.startswith("Commits"))
        assert line.startswith("Commits (3): 6db5f3823, c704bfe4b, d3af73b64 | Gates: PASS "), line
        # 수동 finish(리포트 없음)는 retro 1행을 자동 추가하고, 이미 있으면 건너뛴다.
        retro = root / "retro.md"
        for _ in range(2):
            with (
                patch.object(module, "RETRO_PATH", retro),
                patch.object(module, "load_state", return_value={"active_workers": {"0": dict(worker)}}),
                patch.object(module, "save_state"),
                patch.object(module, "run_cmd", return_value=(1, "")),
                patch.object(module, "parse_usage", return_value=("", {})),
                patch.object(module, "lane_down_cmd", return_value=None),
                redirect_stdout(StringIO()),
            ):
                assert cmd_finish(argparse.Namespace(result="", dry_run=False)) == 0
        text = retro.read_text(encoding="utf-8")
        assert text.count("| core83 |") == 1 and "6db5f3823" in text and "수동 finish" in text, text

    # 부트 경고: tools/ 만 뒤처졌을 때만 TOOLS BEHIND, 작업 트리 상태로 안내가 갈린다.
    def fake_git(files, dirty, branch="desktop-rs"):
        def run(cmd, timeout=30):
            sub = cmd[3] if cmd[:3] == ["git", "-C", str(REPO)] else ""
            if sub == "rev-list":
                return 0, "2"
            if sub == "log":
                return 0, "\n".join(files)
            if sub == "status":
                return 0, dirty
            if sub == "rev-parse":
                return 0, branch
            return 0, ""
        return run

    with patch.object(module, "run_cmd", side_effect=fake_git(["tools/agents/a.py", "tools/parity_lab/b.py"], "")):
        lines = tools_behind_lines()
    assert lines[0].startswith("TOOLS BEHIND: 2 commits") and "git pull --ff-only" in lines[1], lines
    with patch.object(module, "run_cmd", side_effect=fake_git(["tools/a.py"], " M fluxer_client/x.rs")):
        assert "dirty" in tools_behind_lines()[1]
    with patch.object(module, "run_cmd", side_effect=fake_git(["tools/a.py", "fluxer_client/x.rs"], "")):
        assert tools_behind_lines() == []
    with patch.object(module, "run_cmd", return_value=(0, "0")):
        assert tools_behind_lines() == []


def selftest_autopilot() -> None:
    from tempfile import TemporaryDirectory
    from unittest.mock import patch

    module = sys.modules[__name__]
    with TemporaryDirectory() as directory:
        root = Path(directory)
        state_path = root / "state.json"
        retro_path = root / "worker_retro.md"
        queue_path = root / "queue.json"
        spec = root / "brief.md"
        spec.write_text("먼저 WORKER_RULES.md를 읽어라.\n", encoding="utf-8")
        entries = [
            {"id": batch_id, "title": batch_id, "spec": str(spec), "result": f"{batch_id}.json"}
            for batch_id in ("alpha", "beta")
        ]
        entries[1]["pack"] = {"out": "beta.md", "prompt": "beta 팩 작성"}

        def scenario(*, active=False, t3=False, empty=False, limit=None, alerts=(), gate="PASS",
                     outcome="succeeded", escalate=False, headroom=True, repeated=False,
                     already_finished=False, extra=(), active_lanes=None, done_order=None):
            actions = []
            briefs = []
            active_worker = {"batch_id": "alpha", "dispatch_id": "d-alpha", "task_id": "t-alpha"}
            state = {"orca_run_id": "fake-run"}
            if active:
                state["active_workers"] = {"0": active_worker}
            if active_lanes:  # {"lane": "batch id"}: pre-existing workers (the id may be missing from the queue)
                state["active_workers"] = {
                    lane: {"batch_id": batch, "dispatch_id": f"d-{batch}", "task_id": f"t-{batch}"}
                    for lane, batch in active_lanes.items()
                }
            order = list(done_order or [])
            if repeated:
                state["completed_batches"] = [{"failed_gates": ["build"]}]
            if already_finished:
                state["completed_batches"] = [{"batch_id": "alpha"}]

            def fake_orca(cmd, timeout):
                assert cmd[1:3] == ["orchestration", "check"]
                assert cmd[cmd.index("--run") + 1] == "fake-run"
                assert cmd[cmd.index("--types") + 1] == "worker_done,escalation"
                if "--all" in cmd:
                    return 0, '{"ok":true,"result":{"messages":[]}}'
                assert cmd[cmd.index("--timeout-ms") + 1] == "3600000" and timeout > 3600
                current = get_active_workers(load_state())
                if order:
                    wanted = order.pop(0)
                    worker = next(w for w in current.values() if w["batch_id"] == wanted)
                else:
                    worker = next(iter(current.values()))
                messages = [{"type": "worker_done", "dispatchId": "stale"}]
                messages.append({
                    "type": "escalation" if escalate else "worker_done",
                    "taskId": worker["task_id"], "payload": {"outcome": outcome},
                })
                return 0, json.dumps({"ok": True, "result": {"messages": messages}}) + '\n{"_keepalive":true}'

            def fake_start(args):
                actions.append(f"start {args.id}")
                assert (args.agent, args.model, args.effort) == ("codex", *AGENT_MODELS["codex"][:2])
                briefs.append(Path(args.spec).read_text(encoding="utf-8"))
                state = load_state()
                workers = get_active_workers(state)
                assert str(args.lane) not in workers, "lane already busy"
                workers[str(args.lane)] = {"batch_id": args.id, "dispatch_id": f"d-{args.id}", "task_id": f"t-{args.id}"}
                set_active_workers(state, workers)
                save_state(state)
                return 0

            def fake_finish(args):
                actions.append(f"finish {args.id}")
                assert args.id in [w["batch_id"] for w in get_active_workers(load_state()).values()]
                result = {
                    "summary": "검증 결과", "gates": {"build": gate}, "commits": ["abcdef 작업"],
                    "tests": {"selftest": "PASS"}, "parked": ["미검증"], "friction": ["지연"],
                }
                args.report.update(
                    result=result, elapsed_min=1.2, kpi="-",
                    alerts=list(alerts) if args.id == "alpha" else [],
                )
                state = load_state()
                set_active_workers(state, {
                    lane: w for lane, w in get_active_workers(state).items() if w["batch_id"] != args.id
                })
                state.setdefault("completed_batches", []).append({
                    "batch_id": args.id, "failed_gates": failed_gates(result),
                })
                save_state(state)
                return 0

            queue = [] if empty else [dict(item) for item in entries] + [dict(item) for item in extra]
            if t3:
                queue[0]["t3"] = True
            queue_path.write_text(json.dumps(queue), encoding="utf-8")
            state_path.write_text(json.dumps(state), encoding="utf-8")
            retro_path.unlink(missing_ok=True)
            usage = {"codex_5h": 80, "codex_week": 70} if headroom else {}
            with (
                patch.object(module, "REPO", root),
                patch.object(module, "STATE_PATH", state_path),
                patch.object(module, "RETRO_PATH", retro_path),
                patch.object(module, "run_cmd", side_effect=fake_orca),
                patch.object(module, "cmd_start", side_effect=fake_start),
                patch.object(module, "cmd_finish", side_effect=fake_finish),
                patch.object(module, "parse_usage", return_value=("", usage)),
                patch.object(module, "cmd_pause", return_value=0) as pause,
                patch.object(module, "start_ctxpack", side_effect=lambda item: actions.append(f"pack {item['id']}")),
                redirect_stdout(StringIO()) as out,
            ):
                rc = cmd_autopilot(argparse.Namespace(queue=queue_path, max_batches=limit, dry_run=False))
                assert pause.called == (not headroom)
            assert len(out.getvalue().splitlines()) <= 30
            saved = json.loads(queue_path.read_text(encoding="utf-8"))
            return rc, out.getvalue(), actions, briefs, [item["id"] for item in saved if item.get("done")]

        progress = ("PROGRESS SYNC DUE: update",)
        rc, out, actions, briefs, done = scenario(alerts=progress)
        assert rc == 0 and "큐 소진" in out and done == ["alpha", "beta"], out
        assert actions == ["start alpha", "pack beta", "finish alpha", "start beta", "finish beta"], actions
        assert "docs/progress/progress.json" not in briefs[0] and "docs/progress/progress.json" in briefs[1]
        assert "docs(progress)" in briefs[1] and spec.read_text(encoding="utf-8") == briefs[0]
        retro = retro_path.read_text(encoding="utf-8")
        assert all(term in retro for term in ("abcdef", "selftest", "미검증", "지연", "검증 결과"))
        for options, code, reason, done in (
            ({"empty": True}, 0, "큐 소진", []),
            ({"active": True, "escalate": True}, 4, "escalation", []),
            ({"active": True, "outcome": "failed"}, 4, "outcome='failed'", ["alpha"]),
            ({"active": True, "gate": "FAIL"}, 4, "게이트 FAIL", ["alpha"]),
            ({"active": True, "gate": "FAIL", "repeated": True}, 4, "2회 연속", ["alpha"]),
            ({"t3": True}, 4, "T3", []),
            ({"headroom": False}, 3, "exhausted", []),
            ({"limit": 1}, 0, "--max-batches", ["alpha"]),
            ({"active": True, "alerts": (*progress, "BUDGET LOW")}, 4, "finish ALERTS", ["alpha"]),
            ({"already_finished": True}, 2, "감사 기록이 이미 있습니다", []),
            ({"active": True, "t3": True}, 4, "T3 워커", []),
            ({"active_lanes": {"0": "zeta"}}, 4, "큐 밖 워커", []),
        ):
            actual, out, actions, _, saved = scenario(**options)
            assert actual == code and reason in out and done == saved, (options, out, actions, saved)
            assert "start beta" not in actions, (options, actions)

        # 레인0 활성 + 레인1 빈 큐 항목 -> 레인1이 즉시 start되고 각 레인은 자기 worker_done에만 finish한다.
        gamma = {"id": "gamma", "title": "gamma", "spec": str(spec), "result": "gamma.json", "lane": 1}
        rc, out, actions, _, done = scenario(active=True, extra=[gamma], done_order=["gamma", "alpha"])
        assert rc == 0 and "큐 소진" in out, out
        assert actions[0] == "start gamma" and actions.index("finish gamma") < actions.index("finish alpha"), actions
        assert "start beta" in actions and actions.index("finish alpha") < actions.index("start beta"), actions
        assert sorted(done) == ["alpha", "beta", "gamma"], done
        # TIME >25m은 멈춤 사유가 아니라 retro에만 남는다.
        rc, out, actions, _, done = scenario(active=True, alerts=("TIME >25m: evaluate bottleneck",))
        assert rc == 0 and "큐 소진" in out and done == ["alpha", "beta"], out
        assert "25분 초과" in retro_path.read_text(encoding="utf-8")
        # retro는 같은 날 같은 배치를 두 번 쓰지 않는다(수동 finish 중복 방지).
        probe = {"result": {"summary": "x", "commits": ["abc12345 c"]}, "elapsed_min": 1.0, "kpi": "-", "alerts": []}
        with patch.object(module, "RETRO_PATH", root / "dedupe_retro.md"):
            assert append_autopilot_retro({"batch_id": "dup"}, probe, "수동 finish") is True
            assert append_autopilot_retro({"batch_id": "dup"}, probe, "수동 finish") is False
            assert append_autopilot_retro({"batch_id": "dup2"}, probe, "수동 finish") is True
            assert (root / "dedupe_retro.md").read_text(encoding="utf-8").count("abc12345") == 2

        # worker_done outcome=paused: 정상 중단(코드 0), 큐 항목은 미완료 + resume_wip, 중단 사유 파일 기록.
        rc, out, actions, _, done = scenario(active=True, outcome="paused")
        assert rc == 0 and "paused" in out and done == [] and "start beta" not in actions, (out, actions)
        saved = json.loads(queue_path.read_text(encoding="utf-8"))
        assert saved[0].get("resume_wip") is True and not saved[1].get("resume_wip"), saved
        stop = json.loads((root / "target" / "parity-tmp" / "runner" / "autopilot_stop.json").read_text(encoding="utf-8"))
        assert stop["code"] == 0 and stop["next"] == "alpha" and "paused" in stop["reason"] and stop["utc"].endswith("Z"), stop

        # boot 표시: 멈춤 사유·NEXT, 실행 중, 터미널 소실, 채팅 탭 목록.
        boot_state = {"autopilot_terminal": "term_x", "orca_run_id": "run-1", "autopilot_started_utc": "2020-01-01T00:00:00Z",
                      "worktree_id": "id:wt1", "current_director": {"session": "me"}}
        with patch.object(module, "REPO", root), patch.object(module, "run_cmd", return_value=(0, '{"ok": true}')),                 patch.object(module, "autopilot_lock_held", return_value=False):
            line = autopilot_terminal_status(boot_state)
            assert line.startswith("AUTOPILOT STOPPED (term_x) code=0") and "NEXT alpha" in line and "paused" in line, line
            (root / "target" / "parity-tmp" / "runner" / "autopilot_stop.json").unlink()
            assert autopilot_terminal_status(boot_state).startswith("AUTOPILOT NOT RUNNING"), line
        with patch.object(module, "REPO", root), patch.object(module, "run_cmd", return_value=(0, '{"ok": true}')),                 patch.object(module, "autopilot_lock_held", return_value=True):
            assert autopilot_terminal_status(boot_state).startswith("AUTOPILOT RUNNING in Orca terminal term_x")
        with patch.object(module, "REPO", root), patch.object(module, "run_cmd", return_value=(1, "gone")),                 patch.object(module, "autopilot_lock_held", return_value=True):
            assert "TERMINAL GONE" in autopilot_terminal_status(boot_state)
        assert autopilot_terminal_status({}) == ""
        agents = {"result": [
            {"orcaSessionId": "aaaa1111-x", "kind": "chat", "state": "done", "worktreeId": "wt1", "title": "parity-batch-old"},
            {"orcaSessionId": "bbbb2222-x", "kind": "chat", "state": "working", "worktreeId": "wt1", "title": "parity-batch-live"},
            {"orcaSessionId": "me", "kind": "chat", "state": "done", "worktreeId": "wt1", "title": "director"},
            {"orcaSessionId": "cccc3333-x", "kind": "terminal", "state": "done", "worktreeId": "wt1", "title": "term"},
            {"orcaSessionId": "dddd4444-x", "kind": "chat", "state": "done", "worktreeId": "other", "title": "elsewhere"},
        ]}
        with patch.object(module, "run_cmd", return_value=(0, json.dumps(agents))):
            assert chat_tabs_to_close(boot_state) == ["parity-batch-old (aaaa1111)"], chat_tabs_to_close(boot_state)

        # finish: 메인 경로에 결과 JSON이 없으면 레인 워크트리의 같은 상대 경로를 읽는다.
        lane_tree = root / "lane1"
        rel = "target/parity-tmp/selftest_lane_missing/res.json"
        (lane_tree / rel).parent.mkdir(parents=True)
        (lane_tree / rel).write_text(json.dumps({"summary": "레인 결과", "commits": ["1234567 lane"]}), encoding="utf-8")
        lane_worker = {"batch_id": "lane1b", "started_utc": iso_utc(), "result_file": rel, "worktree": str(lane_tree)}
        with patch.object(module, "load_state", return_value={"active_workers": {"1": lane_worker}}),                 patch.object(module, "run_cmd", return_value=(1, "")), patch.object(module, "parse_usage", return_value=("", {})),                 redirect_stdout(StringIO()) as lane_out:
            assert cmd_finish(argparse.Namespace(result="", dry_run=True)) == 0
        assert "read from lane worktree" in lane_out.getvalue() and "Commits (1): 1234567" in lane_out.getvalue(), lane_out.getvalue()

        # autopilot-start: 큐 검증 후 새 터미널 생성·핸들 기록, 락이 잡혀 있으면 재사용(생성 없음).
        queue_path.write_text(json.dumps(entries), encoding="utf-8")
        saved_states: list[dict] = []
        calls: list[list[str]] = []

        def fake_terminal(cmd, timeout=30):
            calls.append(cmd)
            if cmd[1:3] == ["terminal", "create"]:
                return 0, json.dumps({"ok": True, "result": {"terminal": {"handle": "term_new"}}})
            return 0, '{"ok": true}'

        start_state = {"orca_run_id": "run-1"}
        with patch.object(module, "REPO", root), patch.object(module, "load_state", return_value=start_state),                 patch.object(module, "save_state", side_effect=lambda st: saved_states.append(dict(st))),                 patch.object(module, "run_cmd", side_effect=fake_terminal),                 patch.object(module, "autopilot_lock_held", return_value=False), redirect_stdout(StringIO()) as start_out:
            assert cmd_autopilot_start(argparse.Namespace(queue=queue_path, dry_run=False)) == 0
        create = next(c for c in calls if c[1:3] == ["terminal", "create"])
        assert "--keep-open" in create and create[create.index("--command") + 1].endswith("--use-run"), create
        assert "autopilot --queue" in create[create.index("--command") + 1]
        assert saved_states[-1]["autopilot_terminal"] == "term_new" and "AUTOPILOT CREATED" in start_out.getvalue()
        calls.clear()
        with patch.object(module, "REPO", root), patch.object(module, "load_state", return_value={**start_state, "autopilot_terminal": "term_new"}),                 patch.object(module, "save_state"), patch.object(module, "run_cmd", side_effect=fake_terminal),                 patch.object(module, "autopilot_lock_held", return_value=True), redirect_stdout(StringIO()) as reuse_out:
            assert cmd_autopilot_start(argparse.Namespace(queue=queue_path, dry_run=False)) == 0
        assert calls == [] and "already running" in reuse_out.getvalue(), (calls, reuse_out.getvalue())
        calls.clear()
        with patch.object(module, "REPO", root), patch.object(module, "load_state", return_value={**start_state, "autopilot_terminal": "term_new"}),                 patch.object(module, "save_state"), patch.object(module, "run_cmd", side_effect=fake_terminal),                 patch.object(module, "autopilot_lock_held", return_value=False), redirect_stdout(StringIO()) as send_out:
            assert cmd_autopilot_start(argparse.Namespace(queue=queue_path, dry_run=False)) == 0
        assert any(c[1:3] == ["terminal", "send"] for c in calls) and not any(c[1:3] == ["terminal", "create"] for c in calls)
        assert "AUTOPILOT REUSED" in send_out.getvalue()

        queue_path.write_text(json.dumps(entries), encoding="utf-8")
        original = queue_path.read_bytes()
        with patch.object(module, "load_state", side_effect=AssertionError("dry-run read state")), \
                patch.object(module, "run_cmd", side_effect=AssertionError("dry-run called Orca")), \
                redirect_stdout(StringIO()) as out:
            assert cmd_autopilot(argparse.Namespace(queue=queue_path, max_batches=None, dry_run=True)) == 0
        assert "DRY RUN" in out.getvalue() and "NEXT alpha" in out.getvalue() and queue_path.read_bytes() == original
        assert failed_gates({"tests": {"gate": "build,colors: FAIL"}}) == ["build,colors"]
        assert failed_gates({"gates": {"check": "23 passed / 0 failed (PASS)"}}) == []


def main() -> int:
    ap = argparse.ArgumentParser(description="Fluxer Director Session Controller")
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("boot", help="Print compact startup dashboard for a new Director session")
    sub.add_parser("credits", help="Run full usage.py and recommend agent/model")
    p_st = sub.add_parser("start", help="Start next worker and persist DIRECTOR_STATE.json")
    p_st.add_argument("--id", required=True)
    p_st.add_argument("--title", required=True)
    p_st.add_argument("--agent", required=True, choices=list(ALLOWED_AGENTS))
    p_st.add_argument("--model", required=True)
    p_st.add_argument("--effort", default="medium")
    p_st.add_argument("--spec", required=True)
    p_st.add_argument("--result", required=True)
    p_st.add_argument("--resume-wip", action="store_true", help="allow a dirty tree when the spec resumes uncommitted WIP")
    p_st.add_argument("--skip-precheck", action="store_true", help="skip precheck only for tool/environment recovery batches")
    p_st.add_argument("--lane", type=int, default=0, help="parallel lane index (0=main, 1..2=isolated worktree/clients)")
    p_fn = sub.add_parser("finish", help="Audit completed worker and output retro/alerts")
    p_fn.add_argument("--id", default="", help="batch_id to finish when multiple lane workers are active")
    p_fn.add_argument("--lane", type=int, default=None, help="lane index to finish")
    p_fn.add_argument("--result", default="")
    p_fn.add_argument("--dry-run", action="store_true")
    p_ap = sub.add_parser("autopilot", help="Run the batch queue through start and finish")
    p_ap.add_argument("--queue", required=True)
    p_ap.add_argument("--max-batches", type=int)
    p_ap.add_argument("--dry-run", action="store_true")
    p_ap.add_argument("--use-run", action="store_true", help="run-use the Orca Run first and log to autopilot_run.log (set by autopilot-start)")
    p_as = sub.add_parser("autopilot-start", help="Start (or reuse) the standing autopilot in its own Orca terminal")
    p_as.add_argument("--queue", required=True)
    p_as.add_argument("--dry-run", action="store_true")
    p_rt = sub.add_parser("rotate", help="Hand off to a new Claude Director terminal (pauses if no Codex/Gemini worker quota)")
    p_rt.add_argument("--dry-run", action="store_true")
    p_rt.add_argument("--force", action="store_true")
    p_pa = sub.add_parser("pause", help="Codex/Gemini exhausted: record pause and ensure quota-resume watchdogs")
    p_pa.add_argument("--reason", default="")
    p_pa.add_argument("--dry-run", action="store_true")
    p_rc = sub.add_parser("resume-check", help="Automation precheck: exit 0 if this provider should start the next Director")
    p_rc.add_argument("--agent", default="", help="ignored (kept for old automations)")
    sub.add_parser("watchdogs", help="Create missing quota-resume watchdog automations")
    sub.add_parser("selftest", help="Run self-test")
    args = ap.parse_args()
    return {
        "boot": cmd_boot,
        "credits": cmd_credits,
        "start": cmd_start,
        "finish": cmd_finish,
        "autopilot": cmd_autopilot,
        "autopilot-start": cmd_autopilot_start,
        "rotate": cmd_rotate,
        "pause": cmd_pause,
        "resume-check": cmd_resume_check,
        "watchdogs": lambda _a: (print("\n".join(ensure_watchdogs())), 0)[1],
        "selftest": cmd_selftest,
    }[args.cmd](args)


if __name__ == "__main__":
    raise SystemExit(main())
