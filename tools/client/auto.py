#!/usr/bin/env python3
"""Lightweight, self-improving autonomous dev loop routing across CLI toolchains:
  - claude (DeepSeek):   T0 pre-scout, context extraction, log/retro summarization (`~/.claude/settings.json`)
  - codex:               T1/T2/T3 implementation & cross-family review
  - agy (Gemini 4):      T1 (hydrogen-medium), T2 (neon-medium), T3/review (neon-high)

Design principles:
  - Fresh CLI session per task with a bounded task prompt.
  - Read-only DeepSeek scouting for integration, high-risk, and unscoped tasks.
  - Quota-aware routing via `~/.agent-rules/usage.py` with automatic fallback across CLIs.
  - Deterministic preflight & post-task verification (`dev.py check`) outside the LLM.
  - Continuous self-improvement: logs 1-line retro per task (`Logs/auto/retro.jsonl`) and
    inserts a small `META` improvement task every 5 tasks or on repeated friction.
  - Safe by default: single-instance lock, T3 cross-family review gate (codex <-> agy),
    2-failure circuit breaker, clean working tree check, optional `--push`.

Usage:
  python -I tools/client/auto.py --dry-run
  python -I tools/client/auto.py --once [--provider auto|codex|agy] [--no-scout] [--push]
  python -I tools/client/auto.py --max-tasks 5 [--push]
  python -I tools/client/auto.py --selftest
"""

from __future__ import annotations

import argparse
import json
import os
import re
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
SCOUT_TIMEOUT_S = 180

# Exact model routing per (tier, provider). Never use Gemini Flash or Orchestrator modes.
TIER_MODELS: dict[str, dict[str, str | None]] = {
    "T0": {
        "claude": "deepseek-flash",
        "codex": "gpt-6-luna",
        "agy": "gemini-4-hydrogen-low",
    },
    "T1": {
        "codex": None,  # Use the configured Codex model.
        "agy": "gemini-4-hydrogen-medium",
    },
    "T2": {
        "agy": "gemini-4-neon-medium",
        "codex": None,
    },
    "META": {
        "agy": "gemini-4-neon-medium",
        "codex": None,
    },
    "T3": {
        "codex": None,
        "agy": "gemini-4-neon-high",
    },
    "T3_REVIEW": {
        "agy": "gemini-4-neon-high",
        "codex": None,
    },
}

# Base preference order per tier before applying live quota adjustments.
TIER_ORDER: dict[str, list[str]] = {
    "T0": ["claude", "codex", "agy"],
    "T1": ["codex", "agy"],
    "T2": ["agy", "codex"],
    "META": ["agy", "codex"],
    "T3": ["codex", "agy"],
    "T3_REVIEW": ["agy", "codex"],
}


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


def find_cli(name: str) -> str | None:
    path = clean_path_env()["PATH"]
    candidates = [f"{name}.cmd", f"{name}.exe", name] if os.name == "nt" else [name]
    for cand in candidates:
        found = shutil.which(cand, path=path)
        if found:
            return found
    return None


def detect_providers() -> list[str]:
    return [p for p in ("claude", "codex", "agy") if find_cli(p)]


def parse_usage_quotas(text: str) -> dict[str, int]:
    """Parse weekly remaining percentages from `~/.agent-rules/usage.py` output."""
    quotas: dict[str, int] = {}
    m_codex = re.search(r"Codex\s*:.*?week\s+(\d+)%\s+left", text)
    if m_codex:
        quotas["codex"] = int(m_codex.group(1))
    m_gem = re.search(r"Gemini Models Weekly Limit Remaining\s+(\d+)%", text)
    if m_gem:
        quotas["agy"] = int(m_gem.group(1))
    m_claude = re.search(r"Claude\s*:.*?week\s+(\d+)%\s+left", text)
    if m_claude:
        quotas["claude"] = int(m_claude.group(1))
    return quotas


def read_live_quotas() -> dict[str, int]:
    usage_script = Path.home() / ".agent-rules" / "usage.py"
    if not usage_script.is_file():
        return {}
    try:
        rc, out, _ = run_cmd([PY, "-I", str(usage_script)], timeout=15)
        if rc == 0:
            return parse_usage_quotas(out)
    except Exception:
        pass
    return {}


def choose_provider(
    tier: str,
    requested: str = "auto",
    *,
    exclude: set[str] | None = None,
    quotas: dict[str, int] | None = None,
    available_override: list[str] | None = None,
) -> tuple[str, str | None] | None:
    """Return `(provider, model)` best suited for `tier`, respecting quotas & exclusions."""
    excluded = exclude or set()
    avail = set(available_override if available_override is not None else detect_providers()) - excluded
    tier_key = tier if tier in TIER_ORDER else "T1"
    models = TIER_MODELS[tier_key]

    if requested != "auto":
        if requested in avail and requested in models:
            return requested, models[requested]
        return None

    candidates = [p for p in TIER_ORDER[tier_key] if p in avail]
    if not candidates:
        return None

    q = quotas if quotas is not None else read_live_quotas()
    # Filter out providers known to be at 0% weekly quota (unless none remain).
    non_empty = [p for p in candidates if q.get(p, 100) > 0]
    pool = non_empty or candidates

    # For T1 implementation, balance Codex and AGY by higher remaining weekly quota.
    if tier_key == "T1" and "codex" in pool and "agy" in pool:
        if q.get("agy", -1) > q.get("codex", -1) + 15:
            # Prefer AGY hydrogen-medium ahead of Codex when AGY has substantially more weekly headroom.
            pool = sorted(pool, key=lambda p: (0 if p == "agy" else (1 if p == "codex" else 2)))

    chosen = pool[0]
    return chosen, models.get(chosen)


def should_run_meta_improve(state: dict[str, Any], recent_retro: list[dict[str, Any]]) -> str | None:
    """Return reason to run a lightweight meta-improvement task, or None."""
    completed = int(state.get("completed_since_meta", 0))
    if completed >= META_IMPROVE_EVERY:
        return f"{completed} tasks completed since last pipeline review"
    # Only consider entries recorded AFTER the most recent META run.
    since_meta: list[dict[str, Any]] = []
    for entry in reversed(recent_retro):
        if entry.get("tier") == "META":
            break
        since_meta.append(entry)
    tags = [str(r.get("friction", "")).strip() for r in since_meta[:4] if str(r.get("friction", "")).strip()]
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


def needs_scout(item: dict[str, Any]) -> bool:
    tier = item.get("tier", "T1")
    return tier in {"T2", "META", "T3"} or (tier == "T1" and not item.get("scope"))


def build_scout_prompt(item: dict[str, Any]) -> str:
    scope = ", ".join(item.get("scope", [])) or "fluxer_client/"
    return "\n".join([
        "Read-only T0 context scout for E:\\orca\\projects\\fluxer. Do NOT modify any files.",
        f"Task: {item['id']} — {item['title']}",
        f"Scope paths: {scope}",
        f"Acceptance: {item.get('acceptance', '')}",
        "Return at most 5 Korean lines with file:line, existing tests, and any unresolved invariant.",
        "Inspect generated styles only for UI work.",
    ])


def collect_blueprints(item: dict[str, Any]) -> str | None:
    """Run extract_blueprint.py for any upstream TSX paths attached to a backlog item."""
    paths = item.get("blueprints") or []
    if not paths:
        return None
    chunks: list[str] = []
    per_limit = 65 if len(paths) == 1 else 45
    for rel in paths[:3]:
        rc, out, _ = run_cmd(
            [PY, "-I", str(REPO / "tools/client/extract_blueprint.py"), str(rel), "--max-lines", str(per_limit)],
            timeout=30,
        )
        if rc == 0 and out.strip():
            chunks.append(out.strip())
    return "\n\n".join(chunks) if chunks else None


def build_task_prompt(
    item: dict[str, Any],
    *,
    scout_notes: str | None = None,
    blueprints: str | None = None,
    retry_error: str | None = None,
) -> str:
    scope = ", ".join(item.get("scope", [])) or "(minimal required files)"
    tier = item.get("tier", "T1")
    lines = [
        "Autonomous single-task session for E:\\orca\\projects\\fluxer (branch: desktop-rs).",
        "1. Run `python -I tools/client/dev.py status`. Read `AGENTS.md` if your harness has not loaded it.",
        "2. Complete ONLY this single task cleanly, keeping changes minimal and source-driven:",
        f"   - ID: {item['id']} (Tier: {tier})",
        f"   - Title: {item['title']}",
        f"   - Scope: {scope}",
        f"   - Acceptance: {item.get('acceptance', 'dev.py check and relevant tests pass')}",
        "3. Use any attached TSX blueprints to align layout while preserving Rust state and event handlers.",
        "4. Run relevant tests. The runner runs `python -I tools/client/dev.py check` after your changes.",
        "5. Update `PROGRESS.md` (at most 45 lines) with the changes and current Next Steps.",
        "6. Do NOT run `git commit` or `git push`, do NOT edit `Logs/auto/retro.jsonl`, and for T3 do NOT invoke external reviewers yourself (the runner handles verification, T3 cross-review, commit, and retro).",
        f"7. Write a small JSON report to `{RESULT_PATH.relative_to(REPO).as_posix()}` with keys:",
        '   {"ok": true/false, "summary": "<1-2 Korean sentences>", "friction": "<1 short friction or empty>", "improvement_idea": "<1 short idea or empty>"}',
    ]
    if blueprints:
        lines.append("\n## Official TSX Blueprint(s)\n" + blueprints[:4500])
    if scout_notes:
        lines.append("\n## T0 Scout Notes (claude/DeepSeek)\n" + scout_notes[:1800])
    if retry_error:
        lines.append(f"\nPrevious attempt failed verification with:\n{retry_error[-1200:]}")
    return "\n".join(lines)


def build_review_prompt(item: dict[str, Any], diff_text: str) -> str:
    clipped = diff_text[:18000]
    if len(diff_text) > 18000:
        clipped += f"\n... (truncated {len(diff_text) - 18000} chars)"
    return "\n".join([
        "Read-only T3 independent cross-model review for E:\\orca\\projects\\fluxer.",
        f"Task: {item['id']} — {item['title']}",
        "Do NOT run shell commands or modify any files. Review the git diff provided inline below.",
        "Check data safety, auth/permission invariants, persistence format/backwards-compat, rollback safety, and error handling.",
        "End your reply with a single line starting with either `VERDICT: PASS` or `VERDICT: BLOCK - <reason>`.",
        "",
        "```diff",
        clipped or "(empty diff)",
        "```",
    ])


def claude_effort_for_tier(tier: str, read_only: bool = False) -> str:
    """Map task tier to Claude Code `--effort` for DeepSeek V4.1 Flash 1214."""
    if read_only or tier == "T0":
        return "low"
    if tier == "T1":
        return "high"
    return "max"


def invoke_worker(
    provider: str,
    model: str | None,
    prompt: str,
    *,
    tier: str,
    read_only: bool = False,
    title: str = "task",
    timeout: int = DEFAULT_TASK_TIMEOUT_S,
) -> tuple[int, str]:
    out_file = AUTO_LOG_DIR / f"worker_{provider}_{'ro' if read_only else 'rw'}.log"
    out_file.parent.mkdir(parents=True, exist_ok=True)
    exe = find_cli(provider)
    if not exe:
        return 127, f"CLI binary not found: {provider}"

    if provider == "claude":
        mode = "plan" if read_only else "acceptEdits"
        mdl = model or "deepseek-flash"
        effort = claude_effort_for_tier(tier, read_only=read_only)
        cmd = [
            exe,
            "-p",
            "--permission-mode",
            mode,
            "--effort",
            effort,
            "--no-session-persistence",
            "--output-format",
            "text",
            "--model",
            mdl,
        ]
        if read_only:
            cmd += ["--tools", "Bash,Read,Glob,Grep", "--strict-mcp-config"]
        rc, stdout, stderr = run_cmd(cmd, timeout=timeout, stdin_text=prompt)
        combined = (stdout + "\n" + stderr).strip()
        out_file.write_text(combined, encoding="utf-8", newline="\n")
        return rc, combined

    if provider == "codex":
        sandbox = "read-only" if read_only else "workspace-write"
        effort = {"T0": "low", "T3": "high", "T3_REVIEW": "high"}.get(tier, "medium")
        cmd = [
            exe, "exec", "-C", str(REPO), "-s", sandbox, "-o", str(out_file),
            "-c", f"model_reasoning_effort={effort}",
        ]
        if model:
            cmd += ["-m", model]
        cmd.append("-")
        rc, stdout, stderr = run_cmd(cmd, timeout=timeout, stdin_text=prompt)
        body = out_file.read_text(encoding="utf-8", errors="replace") if out_file.is_file() else (stdout + "\n" + stderr)
        return rc, body

    if provider == "agy":
        mode = "plan" if read_only else "auto"
        mdl = model or "gemini-4-hydrogen-medium"
        # `--print` must immediately precede the prompt argument in agy.exe.
        cmd = [exe, "--mode", mode, "--model", mdl, "--output-format", "text", "--print", prompt]
        rc, stdout, stderr = run_cmd(cmd, timeout=timeout, stdin_text="")
        combined = (stdout + "\n" + stderr).strip()
        out_file.write_text(combined, encoding="utf-8", newline="\n")
        return rc, combined

    raise ValueError(f"Unsupported provider: {provider}")


def is_auth_or_quota_error(output: str) -> bool:
    low = output.lower()
    markers = (
        "failed to authenticate",
        "oauth session expired",
        "not logged in",
        "rate limit",
        "usage limit",
        "quota exceeded",
        "too many requests",
        "429",
        "insufficient_quota",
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
    # 1. Quota parser
    sample = (
        "Codex   : 5h 99% left, week 34% left\n"
        "Gemini  : Gemini Models Weekly Limit Remaining 60% 2026-12-13\n"
    )
    q = parse_usage_quotas(sample)
    assert q == {"codex": 34, "agy": 60}, f"unexpected quotas: {q}"

    # 2. Tier routing across configured toolchains (claude=DeepSeek T0, codex, agy)
    all_3 = ["claude", "codex", "agy"]
    assert choose_provider("T0", quotas=q, available_override=all_3) == ("claude", "deepseek-flash")
    assert claude_effort_for_tier("T0", read_only=True) == "low"
    assert claude_effort_for_tier("T1", read_only=True) == "low"
    assert claude_effort_for_tier("T1", read_only=False) == "high"
    assert claude_effort_for_tier("T2", read_only=False) == "max"
    # T1 balances toward agy when agy has >15% more weekly headroom than codex
    assert choose_provider("T1", quotas={"codex": 20, "agy": 60}, available_override=all_3) == ("agy", "gemini-4-hydrogen-medium")
    assert choose_provider("T1", quotas={"codex": 50, "agy": 45}, available_override=all_3) == ("codex", None)
    assert choose_provider("T2", quotas=q, available_override=all_3) == ("agy", "gemini-4-neon-medium")
    assert choose_provider("T2", exclude={"agy"}, quotas=q, available_override=all_3) == ("codex", None)
    # T3 independent cross-family review must exclude implementer
    assert choose_provider("T3_REVIEW", exclude={"codex"}, quotas=q, available_override=all_3) == ("agy", "gemini-4-neon-high")
    assert choose_provider("T3_REVIEW", exclude={"agy"}, quotas=q, available_override=all_3) == ("codex", None)
    # 0% quota provider skipped automatically
    assert choose_provider("T1", quotas={"codex": 0, "agy": 40}, available_override=["codex", "agy"]) == ("agy", "gemini-4-hydrogen-medium")

    # 3. Meta-improve triggers
    assert should_run_meta_improve({"completed_since_meta": 4}, []) is None
    assert should_run_meta_improve({"completed_since_meta": 5}, []) is not None
    assert should_run_meta_improve({"completed_since_meta": 1}, [{"friction": "dup"}, {"friction": "dup"}]) is not None

    # 4. Prompt builder + auth detection + backlog validity
    p_t3 = build_task_prompt({"id": "x", "title": "Auth", "tier": "T3", "scope": []})
    assert "Do NOT run `git commit`" in p_t3
    assert not needs_scout({"tier": "T0"})
    assert not needs_scout({"tier": "T1", "scope": ["fluxer_client/app/src/profile.rs"]})
    assert needs_scout({"tier": "T1"})
    assert all(needs_scout({"tier": tier}) for tier in ("T2", "META", "T3"))
    assert is_auth_or_quota_error("Failed to authenticate: OAuth session expired")
    real_bl = load_json(BACKLOG_PATH, {})
    assert isinstance(real_bl.get("items"), list) and len(real_bl["items"]) > 0
    print(f"auto.py selftest ok ({len(real_bl['items'])} backlog items, providers={detect_providers()})")
    return 0


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description="Multi-toolchain autonomous self-improving Fluxer GPUI runner")
    parser.add_argument("--dry-run", action="store_true", help="Print preflight, routing, and next prompt without running LLM")
    parser.add_argument("--once", action="store_true", help="Execute at most 1 task and exit")
    parser.add_argument("--max-tasks", type=int, default=5, help="Maximum tasks per run (default: 5)")
    parser.add_argument("--provider", choices=("auto", "codex", "agy"), default="auto", help="Worker CLI provider")
    parser.add_argument("--no-scout", action="store_true", help="Skip T0 claude/DeepSeek pre-scout")
    parser.add_argument("--push", action="store_true", help="Push desktop-rs after each verified commit")
    parser.add_argument("--timeout", type=int, default=DEFAULT_TASK_TIMEOUT_S, help="Timeout per task in seconds")
    parser.add_argument("--selftest", action="store_true", help="Run internal unit self-tests")
    args = parser.parse_args(argv)

    if args.selftest:
        return run_selftest()

    ok, msg = preflight_check()
    if args.dry_run:
        backlog = load_json(BACKLOG_PATH, {"version": 1, "items": []})
        state = load_json(STATE_PATH, {"total_completed": 0, "completed_since_meta": 0, "consecutive_failures": 0})
        next_item = pick_next_item(backlog, state, read_retro(10))
        quotas = read_live_quotas()
        tier = next_item.get("tier", "T1") if next_item else "T1"
        worker_choice = choose_provider(tier, args.provider, quotas=quotas)
        scout_choice = None
        if next_item and not args.no_scout and needs_scout(next_item):
            scout_choice = choose_provider("T0", quotas=quotas)
            if scout_choice and scout_choice[0] != "claude":
                scout_choice = None
        print(f"[dry-run] preflight: {'PASS' if ok else 'FAIL'} ({msg})")
        print(f"[dry-run] available CLIs: {detect_providers()} | quotas: {quotas}")
        print(f"[dry-run] T0 scout: {scout_choice} | {tier} worker: {worker_choice}")
        if not next_item:
            print("[dry-run] backlog empty — nothing to run.")
            return 0
        print(f"[dry-run] next task: {next_item['id']} [{tier}] {next_item['title']}")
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
    dead_providers: set[str] = set()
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

            quotas = read_live_quotas()
            tier = item.get("tier", "T1")
            blueprints = collect_blueprints(item)

            # Optional T0 pre-scout via claude (DeepSeek) to shrink expensive worker context.
            scout_notes: str | None = None
            if not args.no_scout and needs_scout(item) and "claude" not in dead_providers:
                sc = choose_provider("T0", quotas=quotas)
                if sc and sc[0] == "claude":
                    print(f"=== T0 scout ({sc[0]}:{sc[1]}) for {item['id']} ===", flush=True)
                    try:
                        s_rc, s_out = invoke_worker(
                            sc[0], sc[1], build_scout_prompt(item),
                            tier="T0", read_only=True, title=f"scout-{item['id']}", timeout=SCOUT_TIMEOUT_S,
                        )
                        if is_auth_or_quota_error(s_out):
                            dead_providers.add("claude")
                        elif s_rc == 0 and s_out.strip():
                            scout_notes = s_out.strip()
                            (AUTO_LOG_DIR / f"scout_{item['id']}.md").write_text(scout_notes, encoding="utf-8", newline="\n")
                    except Exception as exc:
                        print(f"WARN: T0 scout skipped ({exc})", file=sys.stderr)

            excluded: set[str] = set(dead_providers)
            retry_err: str | None = None
            task_passed = False
            used_provider = ""
            started = time.time()
            work_attempts = 0

            while work_attempts < MAX_TASK_RETRIES:
                choice = choose_provider(tier, args.provider, exclude=excluded, quotas=quotas)
                if not choice:
                    print("PAUSE: no available/authenticated CLI provider remaining.", file=sys.stderr)
                    return 3
                prov, mdl = choice
                used_provider = f"{prov}:{mdl or 'default'}"
                if RESULT_PATH.is_file():
                    RESULT_PATH.unlink()
                print(f"=== [{ran + 1}/{limit}] {item['id']} ({tier}) via {used_provider} (attempt {work_attempts + 1}) ===", flush=True)
                rc, output = invoke_worker(
                    prov, mdl, build_task_prompt(item, scout_notes=scout_notes, blueprints=blueprints, retry_error=retry_err),
                    tier=tier, title=item["id"], timeout=args.timeout,
                )
                if rc != 0 and is_auth_or_quota_error(output):
                    print(f"WARN: {prov} auth/quota error; disabling for this run and falling back.", file=sys.stderr)
                    dead_providers.add(prov)
                    excluded.add(prov)
                    continue
                work_attempts += 1
                if rc != 0:
                    retry_err = f"{prov} exited with code {rc}:\n{output[-800:]}"
                    print(f"WARN: {prov} exited {rc}; falling back / retrying.", file=sys.stderr)
                    excluded.add(prov)
                    continue

                # Guard against silent no-op worker runs (must have either file edits or explicit ok result).
                rc_dirty, dirty_out, _ = run_cmd(["git", "status", "--porcelain"], timeout=15)
                res_obj = load_json(RESULT_PATH, {})
                if rc_dirty == 0 and not dirty_out.strip() and res_obj.get("ok") is not True:
                    retry_err = f"{prov} made no edits and did not write ok=true in last_result.json:\n{output[-600:]}"
                    print(f"FAIL: {prov} produced no changes on attempt {work_attempts}", file=sys.stderr)
                    continue

                chk_rc, chk_out, chk_err = run_cmd([PY, "-I", str(REPO / "tools/client/dev.py"), "check"], timeout=300)
                if chk_rc != 0:
                    retry_err = (chk_out + "\n" + chk_err)[-1200:]
                    print(f"FAIL: dev.py check failed on attempt {work_attempts}", file=sys.stderr)
                    continue

                if tier == "T3":
                    _, diff_text, _ = run_cmd(["git", "diff"], timeout=30)
                    rev_excluded = set(dead_providers) | {prov}
                    reviewed = False
                    while True:
                        rev_choice = choose_provider("T3_REVIEW", exclude=rev_excluded, quotas=quotas)
                        if not rev_choice:
                            print("STOP: T3 task requires a working second provider family for independent review.", file=sys.stderr)
                            return 4
                        r_prov, r_mdl = rev_choice
                        print(f"=== T3 cross-review via {r_prov}:{r_mdl or 'default'} ===", flush=True)
                        r_rc, r_out = invoke_worker(
                            r_prov, r_mdl, build_review_prompt(item, diff_text),
                            tier="T3_REVIEW", read_only=True, title=f"review-{item['id']}", timeout=600,
                        )
                        if r_rc != 0 and is_auth_or_quota_error(r_out):
                            dead_providers.add(r_prov)
                            rev_excluded.add(r_prov)
                            continue
                        if r_rc != 0 or not re.search(r"VERDICT\*{0,2}:\s*\*{0,2}PASS\b", r_out):
                            retry_err = f"Cross-model review ({r_prov}) did not pass:\n{r_out[-800:]}"
                            print(f"BLOCK: T3 review failed via {r_prov}", file=sys.stderr)
                            break
                        reviewed = True
                        break
                    if not reviewed:
                        continue

                task_passed = True
                break

            elapsed = round(time.time() - started, 1)
            result = load_json(RESULT_PATH, {})
            commit_sha = ""
            if task_passed:
                if tier == "META":
                    state["completed_since_meta"] = 0
                else:
                    for b in backlog.get("items", []):
                        if b.get("id") == item["id"]:
                            b["status"] = "done"
                    save_json(BACKLOG_PATH, backlog)
                    state["completed_since_meta"] = int(state.get("completed_since_meta", 0)) + 1
                state["total_completed"] = int(state.get("total_completed", 0)) + 1
                state["consecutive_failures"] = 0

                # Runner owns git commit (sandboxed workers cannot write .git/index.lock)
                rc_st, st_out, _ = run_cmd(["git", "status", "--porcelain"], timeout=15)
                if rc_st == 0 and st_out.strip():
                    prefix = "chore(client)" if tier == "META" else "feat(client)"
                    run_cmd(["git", "add", "-A"], timeout=30)
                    c_rc, _, c_err = run_cmd(
                        ["git", "commit", "-m", f"{prefix}: {item['title']} ({item['id']})"],
                        timeout=30,
                    )
                    if c_rc == 0:
                        _, commit_sha, _ = run_cmd(["git", "rev-parse", "--short", "HEAD"], timeout=15)
                        commit_sha = commit_sha.strip()
                    else:
                        print(f"WARN: git commit failed: {c_err}", file=sys.stderr)
                if args.push:
                    run_cmd(["git", "push", "origin", "desktop-rs"], timeout=60)
            else:
                # Save failed diff as a patch and restore a clean tree so subsequent tasks can proceed.
                _, patch_out, _ = run_cmd(["git", "diff"], timeout=30)
                if patch_out.strip():
                    (AUTO_LOG_DIR / f"parked_{item['id']}.patch").write_text(patch_out, encoding="utf-8", newline="\n")
                run_cmd(["git", "checkout", "--", "."], timeout=30)
                run_cmd(["git", "clean", "-fd"], timeout=30)
                for b in backlog.get("items", []):
                    if b.get("id") == item["id"]:
                        b["status"] = "parked"
                        b["park_reason"] = (retry_err or "worker failed")[:200]
                save_json(BACKLOG_PATH, backlog)
                # Commit backlog park update so preflight sees a clean tree on next iteration.
                run_cmd(["git", "add", "tools/client/backlog.json"], timeout=15)
                run_cmd(["git", "commit", "-m", f"chore(client): park failed auto task {item['id']}"], timeout=15)
                state["consecutive_failures"] = int(state.get("consecutive_failures", 0)) + 1

            save_json(STATE_PATH, state)
            append_retro({
                "ts": utc_now(),
                "task_id": item["id"],
                "tier": tier,
                "provider": used_provider,
                "scout": bool(scout_notes),
                "ok": task_passed,
                "commit": commit_sha,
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
