#!/usr/bin/env python3
"""Lightweight, self-improving autonomous dev loop for fluxer_client (GPUI).

Design principles:
  - Fresh bounded CLI session per task -> zero context bloat, automatic session rotation.
  - Deterministic preflight & post-task verification (`dev.py check`) outside the LLM.
  - Continuous self-improvement: logs 1-line retro per task (`Logs/auto/retro.jsonl`) and
    automatically runs a small `meta-improve` task every N tasks or on repeated friction.
  - Safe by default: single-instance lock, T3 cross-family review gate, 2-failure breaker,
    clean working tree check, optional `--push`.

Usage:
  python -I tools/client/auto.py --dry-run
  python -I tools/client/auto.py --once [--provider auto|codex|claude] [--push]
  python -I tools/client/auto.py --max-tasks 5 [--push]
  python -I tools/client/auto.py --selftest
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

REPO = Path(__file__).resolve().parents[2]
BACKLOG_PATH = REPO / "tools" / "client" / "backlog.json"
AUTO_LOG_DIR = REPO / "Logs" / "auto"
RETRO_PATH = AUTO_LOG_DIR / "retro.jsonl"
STATE_PATH = AUTO_LOG_DIR / "state.json"
LOCK_PATH = AUTO_LOG_DIR / "auto.lock"
RESULT_PATH = AUTO_LOG_DIR / "last_result.json"
PY = sys.executable

META_IMPROVE_EVERY = 5
MAX_TASK_RETRIES = 2
MAX_CONSECUTIVE_FAILURES = 2
DEFAULT_TASK_TIMEOUT_S = 1500  # 25 minutes hard cap per fresh session


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def clean_path_env() -> dict[str, str]:
    """Return environment with Store (MSIX) WindowsApps removed from PATH (required for codex exec)."""
    env = dict(os.environ)
    path_parts = [p for p in env.get("PATH", "").split(os.pathsep) if "WindowsApps" not in p]
    env["PATH"] = os.pathsep.join(path_parts)
    env["CARGO_TARGET_DIR"] = str(REPO / "target" / "fc-root")
    env["RUST_MIN_STACK"] = "16777216"
    return env


def run_cmd(cmd: list[str], *, cwd: Path = REPO, timeout: int = 300, stdin_text: str | None = None) -> tuple[int, str, str]:
    res = subprocess.run(
        cmd,
        cwd=str(cwd),
        env=clean_path_env(),
        input=stdin_text,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    return res.returncode, res.stdout, res.stderr


def load_json(path: Path, default: Any) -> Any:
    if not path.is_file():
        return default
    return json.loads(path.read_text(encoding="utf-8"))


def save_json(path: Path, data: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")


def append_retro(entry: dict[str, Any]) -> None:
    RETRO_PATH.parent.mkdir(parents=True, exist_ok=True)
    with open(RETRO_PATH, "a", encoding="utf-8", newline="\n") as fh:
        fh.write(json.dumps(entry, ensure_ascii=False) + "\n")


def read_retro(limit: int = 10) -> list[dict[str, Any]]:
    if not RETRO_PATH.is_file():
        return []
    lines = [l.strip() for l in RETRO_PATH.read_text(encoding="utf-8").splitlines() if l.strip()]
    out: list[dict[str, Any]] = []
    for line in lines[-limit:]:
        try:
            out.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return out


def detect_providers() -> list[str]:
    """Return available local CLI worker providers in preferred order."""
    found: list[str] = []
    env = clean_path_env()
    if shutil.which("codex", path=env["PATH"]):
        found.append("codex")
    if shutil.which("claude", path=env["PATH"]):
        found.append("claude")
    return found


def choose_provider(requested: str, exclude: set[str] | None = None) -> str | None:
    excluded = exclude or set()
    available = [p for p in detect_providers() if p not in excluded]
    if not available:
        return None
    if requested != "auto":
        return requested if requested in available else None
    # Check usage.py hint when available; default to codex -> claude fallback.
    usage_script = Path.home() / ".agent-rules" / "usage.py"
    if usage_script.is_file():
        try:
            rc, out, _ = run_cmd([PY, "-I", str(usage_script), "--no-agy"], timeout=15)
            if rc == 0 and "Codex" in out and "week 0%" in out and "claude" in available:
                return "claude"
        except Exception:
            pass
    return available[0]


def should_run_meta_improve(state: dict[str, Any], recent_retro: list[dict[str, Any]]) -> str | None:
    """Return reason to run a lightweight meta-improvement task, or None."""
    completed = int(state.get("completed_since_meta", 0))
    if completed >= META_IMPROVE_EVERY:
        return f"{completed} tasks completed since last pipeline review"
    # Trigger early if the same non-empty friction tag repeats 2+ times in last 4 tasks.
    tags = [str(r.get("friction", "")).strip() for r in recent_retro[-4:] if str(r.get("friction", "")).strip()]
    if len(tags) >= 2:
        counts: dict[str, int] = {}
        for t in tags:
            key = t.lower()[:60]
            counts[key] = counts.get(key, 0) + 1
            if counts[key] >= 2:
                return f"repeated friction ({counts[key]}x): {t[:80]}"
    return None


def pick_next_item(backlog: dict[str, Any], state: dict[str, Any], recent_retro: list[dict[str, Any]]) -> dict[str, Any] | None:
    reason = should_run_meta_improve(state, recent_retro)
    if reason:
        return {
            "id": f"meta-improve-{int(state.get('total_completed', 0))}",
            "title": f"Pipeline self-improvement: {reason}",
            "tier": "META",
            "status": "pending",
            "scope": ["tools/client/", "fluxer_client/app/src/ui/primitives.rs", "AGENTS.md"],
            "acceptance": (
                "Inspect Logs/auto/retro.jsonl and `codegen_css.py --report-unsupported`. "
                "Apply ONE small, high-ROI improvement to codegen/primitives/dev workflow that directly "
                "reduces friction or context cost. Keep diff small, pass `dev.py check`, and commit."
            ),
            "meta_reason": reason,
        }
    for item in backlog.get("items", []):
        if item.get("status") == "pending":
            return item
    return None


def build_task_prompt(item: dict[str, Any], retry_error: str | None = None) -> str:
    scope = ", ".join(item.get("scope", [])) or "(minimal required files)"
    tier = item.get("tier", "T1")
    lines = [
        "Autonomous single-task session for E:\\orca\\projects\\fluxer (branch: desktop-rs).",
        "1. First run `python -I tools/client/dev.py status` and read `AGENTS.md`.",
        "2. Complete ONLY this single task cleanly, keeping changes minimal and source-driven:",
        f"   - ID: {item['id']} (Tier: {tier})",
        f"   - Title: {item['title']}",
        f"   - Scope: {scope}",
        f"   - Acceptance: {item.get('acceptance', 'dev.py check and relevant tests pass')}",
        "3. Prefer `fluxer_client_theme::css_generated` apply_* functions and `ui::primitives` over raw px() literals.",
        "4. Run `python -I tools/client/dev.py check` and targeted `dev.py test` until all pass.",
        "5. Update `PROGRESS.md` (strictly <= 45 lines) with the completed commit and current Next Steps.",
    ]
    if tier == "T3":
        lines.append("6. T3 task: do NOT commit yet; leave clean staged/unstaged diff for independent cross-model review.")
    else:
        lines.append("6. Commit your verified changes on `desktop-rs` with a concise message (do NOT push; runner handles push).")
    lines.extend([
        f"7. Write a small JSON report to `{RESULT_PATH.relative_to(REPO).as_posix()}` with keys:",
        '   {"ok": true/false, "summary": "<1-2 Korean sentences>", "commit": "<sha or empty>", "friction": "<1 short friction or empty>", "improvement_idea": "<1 short idea or empty>"}',
    ])
    if retry_error:
        lines.append(f"\nPrevious attempt failed verification with:\n{retry_error[-1200:]}")
    return "\n".join(lines)


def build_review_prompt(item: dict[str, Any]) -> str:
    return "\n".join([
        "Read-only T3 independent cross-model review for E:\\orca\\projects\\fluxer.",
        f"Task: {item['id']} — {item['title']}",
        "Inspect `git diff` (do not modify any files). Check data safety, auth/permission invariants, persistence format, rollback safety, and error handling.",
        'End your reply with a single line starting with either `VERDICT: PASS` or `VERDICT: BLOCK - <reason>`.',
    ])


def invoke_worker(provider: str, prompt: str, *, read_only: bool = False, timeout: int = DEFAULT_TASK_TIMEOUT_S) -> tuple[int, str]:
    out_file = AUTO_LOG_DIR / f"worker_{provider}_{'ro' if read_only else 'rw'}.log"
    out_file.parent.mkdir(parents=True, exist_ok=True)
    if provider == "codex":
        sandbox = "read-only" if read_only else "workspace-write"
        cmd = ["codex", "exec", "-C", str(REPO), "-s", sandbox, "-o", str(out_file), "-"]
        rc, stdout, stderr = run_cmd(cmd, timeout=timeout, stdin_text=prompt)
        body = out_file.read_text(encoding="utf-8", errors="replace") if out_file.is_file() else (stdout + "\n" + stderr)
        return rc, body
    if provider == "claude":
        mode = "plan" if read_only else "acceptEdits"
        cmd = ["claude", "-p", "--permission-mode", mode, "--output-format", "text"]
        rc, stdout, stderr = run_cmd(cmd, timeout=timeout, stdin_text=prompt)
        combined = (stdout + "\n" + stderr).strip()
        out_file.write_text(combined, encoding="utf-8", newline="\n")
        return rc, combined
    raise ValueError(f"Unsupported provider: {provider}")


def is_auth_or_quota_error(output: str) -> bool:
    low = output.lower()
    markers = (
        "failed to authenticate",
        "oauth session expired",
        "rate limit",
        "usage limit",
        "quota exceeded",
        "too many requests",
        "429",
    )
    return any(m in low for m in markers)


def preflight_check() -> tuple[bool, str]:
    rc, out, _ = run_cmd(["git", "branch", "--show-current"], timeout=15)
    if rc != 0 or out.strip() != "desktop-rs":
        return False, f"expected branch desktop-rs, got '{out.strip()}'"
    rc, status_out, _ = run_cmd(["git", "status", "--porcelain"], timeout=15)
    if rc != 0:
        return False, "git status failed"
    if status_out.strip():
        return False, f"working tree is dirty ({len(status_out.splitlines())} files); commit or stash first"
    rc, out, err = run_cmd([PY, "-I", str(REPO / "tools/client/dev.py"), "codegen", "--check"], timeout=60)
    if rc != 0:
        return False, f"codegen out of sync:\n{(out + err)[-600:]}"
    return True, "ok"


def acquire_lock() -> bool:
    AUTO_LOG_DIR.mkdir(parents=True, exist_ok=True)
    if LOCK_PATH.is_file():
        try:
            pid = int(LOCK_PATH.read_text(encoding="utf-8").strip())
            # Check if PID is still alive on Windows/POSIX
            if os.name == "nt":
                rc, out, _ = run_cmd(["tasklist", "/FI", f"PID eq {pid}"], timeout=10)
                if rc == 0 and str(pid) in out:
                    return False
            else:
                os.kill(pid, 0)
                return False
        except Exception:
            pass
    LOCK_PATH.write_text(str(os.getpid()), encoding="utf-8")
    return True


def release_lock() -> None:
    try:
        if LOCK_PATH.is_file() and LOCK_PATH.read_text(encoding="utf-8").strip() == str(os.getpid()):
            LOCK_PATH.unlink()
    except OSError:
        pass


def run_selftest() -> int:
    # 1. Meta-improve triggers every N tasks
    assert should_run_meta_improve({"completed_since_meta": 4}, []) is None
    assert should_run_meta_improve({"completed_since_meta": 5}, []) is not None
    # 2. Meta-improve triggers early on repeated friction
    retro = [{"friction": "unmapped button color"}, {"friction": "unmapped button color"}]
    assert should_run_meta_improve({"completed_since_meta": 1}, retro) is not None
    # 3. Pick next pending item vs meta
    bl = {"items": [{"id": "a", "status": "done"}, {"id": "b", "status": "pending", "title": "T", "tier": "T1"}]}
    picked = pick_next_item(bl, {"completed_since_meta": 0}, [])
    assert picked is not None and picked["id"] == "b"
    picked_meta = pick_next_item(bl, {"completed_since_meta": 5, "total_completed": 5}, [])
    assert picked_meta is not None and picked_meta["tier"] == "META"
    # 4. Prompt builder includes T3 guard
    p_t3 = build_task_prompt({"id": "x", "title": "Auth", "tier": "T3", "scope": []})
    assert "do NOT commit yet" in p_t3
    # 5. Auth/quota detection
    assert is_auth_or_quota_error("Failed to authenticate: OAuth session expired")
    assert not is_auth_or_quota_error("PASS: all checks passed")
    # 6. Backlog JSON valid
    real_bl = load_json(BACKLOG_PATH, {})
    assert isinstance(real_bl.get("items"), list) and len(real_bl["items"]) > 0
    print(f"auto.py selftest ok ({len(real_bl['items'])} backlog items, providers={detect_providers()})")
    return 0


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description="Autonomous self-improving Fluxer GPUI dev runner")
    parser.add_argument("--dry-run", action="store_true", help="Run preflight and print next task + prompt without launching LLM")
    parser.add_argument("--once", action="store_true", help="Execute at most 1 task and exit")
    parser.add_argument("--max-tasks", type=int, default=5, help="Maximum tasks per run (default: 5)")
    parser.add_argument("--provider", choices=("auto", "codex", "claude"), default="auto", help="Worker CLI provider")
    parser.add_argument("--push", action="store_true", help="Push desktop-rs after each verified commit")
    parser.add_argument("--timeout", type=int, default=DEFAULT_TASK_TIMEOUT_S, help="Timeout per task in seconds")
    parser.add_argument("--selftest", action="store_true", help="Run internal unit self-tests")
    args = parser.parse_args(argv)

    if args.selftest:
        return run_selftest()

    ok, msg = preflight_check()
    backlog = load_json(BACKLOG_PATH, {"version": 1, "items": []})
    state = load_json(STATE_PATH, {"total_completed": 0, "completed_since_meta": 0, "consecutive_failures": 0})
    recent_retro = read_retro(10)
    next_item = pick_next_item(backlog, state, recent_retro)
    provider = choose_provider(args.provider)

    if args.dry_run:
        print(f"[dry-run] preflight: {'PASS' if ok else 'FAIL'} ({msg})")
        print(f"[dry-run] provider: {provider} (available={detect_providers()})")
        if not next_item:
            print("[dry-run] backlog empty — nothing to run.")
            return 0
        print(f"[dry-run] next task: {next_item['id']} [{next_item.get('tier', 'T1')}] {next_item['title']}")
        print("--- prompt preview ---")
        print(build_task_prompt(next_item))
        return 0 if ok else 1

    if not ok:
        print(f"STOP: preflight failed: {msg}", file=sys.stderr)
        return 1
    if not acquire_lock():
        print("STOP: another auto.py instance is already running.", file=sys.stderr)
        return 1

    limit = 1 if args.once else max(1, args.max_tasks)
    ran = 0
    try:
        while ran < limit:
            ok, msg = preflight_check()
            if not ok:
                print(f"STOP: preflight failed before task: {msg}", file=sys.stderr)
                return 1
            backlog = load_json(BACKLOG_PATH, {"version": 1, "items": []})
            state = load_json(STATE_PATH, {"total_completed": 0, "completed_since_meta": 0, "consecutive_failures": 0})
            if int(state.get("consecutive_failures", 0)) >= MAX_CONSECUTIVE_FAILURES:
                print(f"STOP: {MAX_CONSECUTIVE_FAILURES} consecutive failures reached. Inspect Logs/auto/retro.jsonl.", file=sys.stderr)
                return 2

            recent_retro = read_retro(10)
            item = pick_next_item(backlog, state, recent_retro)
            if item is None:
                print("DONE: all backlog items completed.")
                return 0

            excluded: set[str] = set()
            retry_err: str | None = None
            task_passed = False
            used_provider = ""
            started = time.time()

            for attempt in range(1, MAX_TASK_RETRIES + 1):
                prov = choose_provider(args.provider, exclude=excluded)
                if not prov:
                    print("PAUSE: no available/authenticated CLI provider remaining.", file=sys.stderr)
                    return 3
                used_provider = prov
                if RESULT_PATH.is_file():
                    RESULT_PATH.unlink()
                print(f"=== [{ran + 1}/{limit}] {item['id']} ({item.get('tier', 'T1')}) via {prov} (attempt {attempt}) ===", flush=True)
                rc, output = invoke_worker(prov, build_task_prompt(item, retry_err), timeout=args.timeout)
                if rc != 0 and is_auth_or_quota_error(output):
                    print(f"WARN: {prov} auth/quota error; trying fallback provider.", file=sys.stderr)
                    excluded.add(prov)
                    continue

                # Independent deterministic verification
                chk_rc, chk_out, chk_err = run_cmd([PY, "-I", str(REPO / "tools/client/dev.py"), "check"], timeout=300)
                if chk_rc != 0:
                    retry_err = (chk_out + "\n" + chk_err)[-1200:]
                    print(f"FAIL: dev.py check failed on attempt {attempt}", file=sys.stderr)
                    continue

                # T3 cross-family independent review gate
                if item.get("tier") == "T3":
                    reviewer = choose_provider("auto", exclude={prov})
                    if not reviewer:
                        print("STOP: T3 task requires a second provider family for independent review.", file=sys.stderr)
                        return 4
                    r_rc, r_out = invoke_worker(reviewer, build_review_prompt(item), read_only=True, timeout=600)
                    if r_rc != 0 or "VERDICT: PASS" not in r_out:
                        retry_err = f"Cross-model review ({reviewer}) did not pass:\n{r_out[-800:]}"
                        print(f"BLOCK: T3 review failed via {reviewer}", file=sys.stderr)
                        continue
                    # Commit T3 changes after independent review PASS
                    run_cmd(["git", "add", "-A"], timeout=30)
                    run_cmd(["git", "commit", "-m", f"feat(client): {item['title']} ({item['id']})"], timeout=30)

                task_passed = True
                break

            elapsed = round(time.time() - started, 1)
            result = load_json(RESULT_PATH, {})
            if task_passed:
                if item.get("tier") == "META":
                    state["completed_since_meta"] = 0
                else:
                    for b in backlog.get("items", []):
                        if b.get("id") == item["id"]:
                            b["status"] = "done"
                    save_json(BACKLOG_PATH, backlog)
                    state["completed_since_meta"] = int(state.get("completed_since_meta", 0)) + 1
                state["total_completed"] = int(state.get("total_completed", 0)) + 1
                state["consecutive_failures"] = 0
                if args.push:
                    run_cmd(["git", "push", "origin", "desktop-rs"], timeout=60)
            else:
                for b in backlog.get("items", []):
                    if b.get("id") == item["id"]:
                        b["status"] = "parked"
                        b["park_reason"] = (retry_err or "worker failed")[:200]
                save_json(BACKLOG_PATH, backlog)
                state["consecutive_failures"] = int(state.get("consecutive_failures", 0)) + 1

            save_json(STATE_PATH, state)
            append_retro({
                "ts": utc_now(),
                "task_id": item["id"],
                "tier": item.get("tier", "T1"),
                "provider": used_provider,
                "ok": task_passed,
                "duration_s": elapsed,
                "summary": result.get("summary", ""),
                "friction": result.get("friction", "") if task_passed else (retry_err or "failed")[:120],
                "improvement_idea": result.get("improvement_idea", ""),
            })
            ran += 1
    finally:
        release_lock()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
