#!/usr/bin/env python3
"""Simple single-entry developer CLI for fluxer_client (GPUI).

Usage:
  python -I tools/client/dev.py status              # compact session boot / handoff snapshot (<2KB)
  python -I tools/client/dev.py codegen [--check]
  python -I tools/client/dev.py check
  python -I tools/client/dev.py parity actions [--json]
  python -I tools/client/dev.py parity layout official.json rust.json <flx>... [--titlebar px]
  python -I tools/client/dev.py test [-p <crate>] [filter...]
  python -I tools/client/dev.py test-worker
  python -I tools/client/dev.py upstream-diff [base_ref]
  python -I tools/client/dev.py blueprint <tsx_path|--search name>
  python -I tools/client/dev.py smoke
  python -I tools/client/dev.py auto [--dry-run|--once|--max-tasks N|--push]
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CLIENT_DIR = REPO / "fluxer_client"
WORKER_DIR = CLIENT_DIR / "voice_worker"
TARGET_ROOT = REPO / "target" / "fc-root"
TARGET_WORKER = REPO / "target" / "vw"
PY = sys.executable


def run(cmd: list[str], *, cwd: Path = REPO, env: dict[str, str] | None = None) -> int:
    merged = dict(os.environ)
    if env:
        merged.update(env)
    print("+", " ".join(cmd), flush=True)
    return subprocess.run(cmd, cwd=str(cwd), env=merged).returncode


def cargo_env(target: Path) -> dict[str, str]:
    return {
        "CARGO_TARGET_DIR": str(target),
        "RUST_MIN_STACK": "16777216",
    }


def _capture(cmd: list[str], *, cwd: Path = REPO) -> tuple[int, str]:
    res = subprocess.run(cmd, cwd=str(cwd), capture_output=True, text=True)
    return res.returncode, res.stdout.strip()


def cmd_status(_args: argparse.Namespace) -> int:
    """Print a compact (<2KB) session start/handoff snapshot."""
    _, branch_line = _capture(["git", "status", "--short", "--branch"])
    status_lines = branch_line.splitlines()
    head_line = status_lines[0] if status_lines else "(unknown branch)"
    dirty = status_lines[1:]

    _, log_out = _capture(["git", "log", "-n", "5", "--oneline"])
    _, wt_out = _capture(["git", "worktree", "list"])

    tok_rc, _ = _capture([PY, "-I", str(REPO / "tools/client/codegen_tokens.py"), "--check", "--no-refresh"])
    css_rc, _ = _capture([PY, "-I", str(REPO / "tools/client/codegen_css.py"), "--check"])

    print("# Fluxer Session Status")
    print(f"- Git: `{head_line}` | dirty={len(dirty)}")
    for line in dirty[:10]:
        print(f"  {line}")
    if len(dirty) > 10:
        print(f"  ... (+{len(dirty) - 10} more)")
    print(f"- Codegen: tokens={'ok' if tok_rc == 0 else 'STALE'}, css={'ok' if css_rc == 0 else 'STALE'}")
    print("- Worktrees:")
    for line in wt_out.splitlines():
        print(f"  {line}")
    print("- Recent commits:")
    for line in log_out.splitlines():
        print(f"  {line}")

    progress = REPO / "PROGRESS.md"
    if progress.is_file():
        print()
        print(progress.read_text(encoding="utf-8").strip())
    return 0


def cmd_codegen(args: argparse.Namespace) -> int:
    extra = ["--check"] if args.check else []
    for script in ("codegen_tokens.py", "codegen_css.py"):
        rc = run([PY, "-I", str(REPO / "tools" / "client" / script), *extra])
        if rc != 0:
            return rc
    return 0


def cmd_check(args: argparse.Namespace) -> int:
    steps = [
        ("tokens --check", [PY, "-I", str(REPO / "tools/client/codegen_tokens.py"), "--check"], REPO, None),
        ("css --check", [PY, "-I", str(REPO / "tools/client/codegen_css.py"), "--check"], REPO, None),
        ("colors", [PY, "-I", str(REPO / "tools/parity_lab/check_colors.py")], REPO, None),
        ("icons", [PY, "-I", str(REPO / "tools/parity_lab/check_icons.py")], REPO, None),
        ("settings parity", [PY, "-I", str(REPO / "tools/parity_lab/check_settings_parity.py")], REPO, None),
        ("protocol parity", [PY, "-I", str(REPO / "tools/parity_lab/check_protocol_parity.py")], REPO, None),
        (
            "cargo check",
            ["cargo", "check", "--workspace", "-j", "4"],
            CLIENT_DIR,
            cargo_env(TARGET_ROOT),
        ),
    ]
    for label, cmd, cwd, env in steps:
        print(f"=== {label} ===", flush=True)
        rc = run(cmd, cwd=cwd, env=env)
        if rc != 0:
            print(f"FAIL: {label} (exit {rc})", file=sys.stderr)
            return rc
    print("PASS: all checks passed")
    return 0


def cmd_test(args: argparse.Namespace) -> int:
    cmd = ["cargo", "test", "-j", "4"]
    if args.package:
        cmd += ["-p", args.package]
    else:
        cmd += ["--workspace"]
    cmd += ["--", "--test-threads=2", "-q"]
    if args.filter:
        cmd += args.filter
    return run(cmd, cwd=CLIENT_DIR, env=cargo_env(TARGET_ROOT))


def cmd_test_worker(_args: argparse.Namespace) -> int:
    return run(
        ["cargo", "test", "-j", "4", "--", "--test-threads=2", "-q"],
        cwd=WORKER_DIR,
        env=cargo_env(TARGET_WORKER),
    )


def cmd_upstream_diff(args: argparse.Namespace) -> int:
    cmd = [PY, "-I", str(REPO / "tools/client/upstream_diff.py")]
    if args.base_ref:
        cmd += ["--base", args.base_ref]
    return run(cmd)


def cmd_smoke(_args: argparse.Namespace) -> int:
    return run([PY, "-I", str(REPO / "tools/parity_lab/scenario.py"), "run", "--suite", "smoke"])


def cmd_auto(args: argparse.Namespace) -> int:
    return run([PY, "-I", str(REPO / "tools/client/auto.py"), *args.auto_args])


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    raw_argv = list(sys.argv[1:] if argv is None else argv)
    if raw_argv and raw_argv[0] == "auto":
        return run([PY, "-I", str(REPO / "tools/client/auto.py"), *raw_argv[1:]])
    if raw_argv and raw_argv[0] == "blueprint":
        return run([PY, "-I", str(REPO / "tools/client/extract_blueprint.py"), *raw_argv[1:]])
    if raw_argv and raw_argv[0] == "tsx":
        return run(["node", str(REPO / "tools/client/codegen_tsx.mjs"), *raw_argv[1:]])
    if raw_argv and raw_argv[0] == "audit":
        return run([PY, "-I", str(REPO / "tools/client/audit.py"), *raw_argv[1:]])
    if raw_argv and raw_argv[0] == "parity":
        return subprocess.call([PY, "-I", str(REPO / "tools/client/parity.py"), *raw_argv[1:]])
    parser = argparse.ArgumentParser(description="Fluxer GPUI client dev CLI")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("parity", help="Compare advanced setting handlers or measured UI bounds (parity --help)")

    p_st = sub.add_parser("status", help="Print compact session boot/handoff snapshot")
    p_st.set_defaults(func=cmd_status)

    p_cg = sub.add_parser("codegen", help="Generate Rust tokens and GPUI styles from fluxer_app source")
    p_cg.add_argument("--check", action="store_true", help="Fail if generated files are out of date")
    p_cg.set_defaults(func=cmd_codegen)

    p_chk = sub.add_parser("check", help="Run codegen --check, color/icon linters, and cargo check")
    p_chk.set_defaults(func=cmd_check)

    p_t = sub.add_parser("test", help="Run fluxer_client workspace or package tests")
    p_t.add_argument("-p", "--package", help="Cargo package name (e.g. fluxer_client_theme, fluxer_client_app)")
    p_t.add_argument("filter", nargs="*", help="Optional test name filter")
    p_t.set_defaults(func=cmd_test)

    p_tw = sub.add_parser("test-worker", help="Run fluxer_voice_worker tests")
    p_tw.set_defaults(func=cmd_test_worker)

    p_ud = sub.add_parser("upstream-diff", help="Summarize upstream fluxer_app CSS/token/component changes")
    p_ud.add_argument("base_ref", nargs="?", default=None, help="Git ref to diff from (default: upstream/main)")
    p_ud.set_defaults(func=cmd_upstream_diff)

    p_sm = sub.add_parser("smoke", help="Run live smoke suite (voice, message, screen-share)")
    p_sm.set_defaults(func=cmd_smoke)

    p_au = sub.add_parser("auto", help="Run autonomous self-improving dev loop (forwards args to auto.py)")
    p_au.add_argument("auto_args", nargs=argparse.REMAINDER, help="Flags forwarded to tools/client/auto.py")
    p_au.set_defaults(func=cmd_auto)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
