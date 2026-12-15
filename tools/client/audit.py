#!/usr/bin/env python3
"""Screenshot-free 5-grade UI screen parity & layout audit (`dev.py audit`).

Combines:
  1. Static Rust UI metrics (generated CSS / primitive adoption, raw `px()` count, `TODO(backlog)` count, `.flx` tags).
  2. Official TSX AST structural comparison via `tools/client/codegen_tsx.mjs --format json` for mapped screens.
  3. Unsupported CSS risk signals from `tools/client/codegen_css.py`.
  4. Optional headless GPUI layout invariant tests (`--run-headless` -> `tests_layout_audit`).

5-Grade Classification (never overclaims `Complete` without a passing headless contract):
  - Broken Layout         : confirmed headless geometry/layout test failure
  - Structurally Diverged : mapped screen with severe TSX/CSS gap (0 generated CSS or <35% class coverage)
  - Minor Gap             : passing contract or strong CSS adoption with remaining raw px()/TODO/minor gaps
  - Complete (contract)   : mapped TSX + passing headless layout contract + strong CSS adoption + 0 TODOs
  - Unassessed            : no headless contract registered yet (ranked by rewrite risk: LOC + raw px())

Usage:
  python -I tools/client/audit.py                   # compact scorecard table
  python -I tools/client/audit.py --run-headless    # run headless GPUI layout tests + scorecard
  python -I tools/client/audit.py --json            # machine-readable JSON output
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
UI_DIR = REPO / "fluxer_client" / "app" / "src" / "ui"
CLIENT_DIR = REPO / "fluxer_client"
TARGET_ROOT = REPO / "target" / "fc-root"
TSX_TOOL = REPO / "tools" / "client" / "codegen_tsx.mjs"

sys.path.insert(0, str(Path(__file__).resolve().parent))
import codegen_css  # noqa: E402

# Explicit screen contracts: Rust UI file (relative to ui/) -> (Official TSX rel path, headless test name)
SCREEN_CONTRACTS: dict[str, tuple[str, str | None]] = {
    "header.rs": ("features/channel/components/ChannelHeader.tsx", "layout_audit_main_chat_shell_invariants"),
    "composer.rs": ("features/channel/components/textarea/TextareaInput.tsx", "layout_audit_main_chat_shell_invariants"),
    "user_panel.rs": ("features/app/components/layout/UserArea.tsx", "layout_audit_main_chat_shell_invariants"),
    "member_list.rs": ("features/channel/components/MemberListContainer.tsx", "layout_audit_main_chat_shell_invariants"),
    "channel_list.rs": ("features/app/components/layout/ChannelListContent.tsx", "layout_audit_main_chat_shell_invariants"),
    "settings/account.rs": ("features/user/components/modals/tabs/account_security_tab/AccountTab.tsx", "layout_audit_settings_tabs_invariants"),
    "settings/privacy.rs": ("features/user/components/modals/tabs/PrivacySafetyTab.tsx", "layout_audit_settings_tabs_invariants"),
    "settings/appearance.rs": ("features/user/components/modals/tabs/AppearanceTab.tsx", "layout_audit_settings_tabs_invariants"),
    "settings/voice_video.rs": ("features/user/components/modals/tabs/UserVoiceTab.tsx", "layout_audit_settings_tabs_invariants"),
    "settings/notifications.rs": ("features/user/components/modals/tabs/NotificationsTab.tsx", "layout_audit_settings_tabs_invariants"),
    "settings/sidebar.rs": ("features/app/components/dialogs/shared/SettingsModalLayout.tsx", "layout_audit_settings_tabs_invariants"),
    "profile_popout.rs": ("features/user/components/popouts/UserProfilePopout.tsx", "layout_audit_profile_popout_golden_invariants"),
    "emoji_picker/view.rs": ("features/expressions/components/popouts/ExpressionPickerPopout.tsx", "layout_audit_emoji_picker_golden_invariants"),
    "friends.rs": ("features/channel/components/friends/views/FriendsList.tsx", "layout_audit_search_open_then_home_friends_no_collapse"),
    "screen_share_modal.rs": ("features/voice/components/modals/ScreenSharePickerModal.tsx", "layout_audit_screen_share_modal_invariants"),
    "voice_stage.rs": ("features/voice/components/VoiceCallView.tsx", "layout_audit_voice_stage_invariants"),
    "stream_popout.rs": ("features/voice/components/popout/VoiceTilePopoutContent.tsx", "layout_audit_stream_popout_invariants"),
    "media_viewer.rs": ("features/messaging/components/modals/MediaModal.tsx", "layout_audit_media_viewer_invariants"),
    "search_panel.rs": ("features/channel/components/ChannelSearchResults.tsx", "layout_audit_search_panel_invariants"),
}

HIGH_RISK_CSS_PROPS = {"grid-area", "grid-template-areas", "transform", "position"}


def run_headless_tests() -> dict[str, bool]:
    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(TARGET_ROOT)
    proc = subprocess.run(
        [
            "cargo",
            "test",
            "-p",
            "fluxer_client_app",
            "-j",
            "4",
            "--",
            "--test-threads=2",
            "tests_layout_audit::",
        ],
        cwd=CLIENT_DIR,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    outcomes: dict[str, bool] = {}
    for line in (proc.stdout + "\n" + proc.stderr).splitlines():
        m = re.match(r"^test\s+(?:[\w:]+::)?(layout_audit_\w+)\s+\.\.\.\s+(ok|FAILED)", line.strip())
        if m:
            outcomes[m.group(1)] = m.group(2) == "ok"
    expected = {test for _, test in SCREEN_CONTRACTS.values() if test}
    missing = expected - outcomes.keys()
    if proc.returncode or missing or not outcomes or not all(outcomes.values()):
        diagnostic = proc.stdout if outcomes else proc.stderr
        print("\n".join(diagnostic.splitlines()[-30:]), file=sys.stderr)
    if missing or not outcomes:
        raise SystemExit(f"Incomplete layout audit (cargo exit {proc.returncode}), missing: {', '.join(sorted(missing)) or 'all tests'}")
    if proc.returncode and all(outcomes.values()):
        raise SystemExit(f"Layout audit failed (cargo exit {proc.returncode})")
    failed_unmapped = {name for name, passed in outcomes.items() if not passed} - expected
    if failed_unmapped:
        raise SystemExit(f"Failed unregistered tests: {', '.join(sorted(failed_unmapped))}")
    return outcomes


def inspect_tsx_ast(tsx_rel: str) -> dict | None:
    tsx_path = REPO / "fluxer_app" / "src" / tsx_rel
    if not tsx_path.is_file():
        return None
    proc = subprocess.run(
        ["node", str(TSX_TOOL), str(tsx_path), "--format", "json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=15,
    )
    if proc.returncode != 0:
        return None
    return json.loads(proc.stdout)


def collect_unsupported_by_mod() -> dict[str, list[str]]:
    _, unsupported = codegen_css.generate()
    risky: dict[str, list[str]] = {}
    for mod, items in unsupported.items():
        hits = sorted({prop for _sel, prop, _reason in items if prop in HIGH_RISK_CSS_PROPS})
        if hits:
            risky[mod] = hits
    return risky


def analyze_rust_file(path: Path) -> dict:
    txt = path.read_text(encoding="utf-8", errors="ignore")
    lines = len(txt.splitlines())
    css_calls = len(re.findall(r"\.css\(|::apply_[a-z0-9_]+\(|primitives::", txt))
    raw_px = len(re.findall(r"\bpx\(", txt))
    raw_rgb = len(re.findall(r"\brgb\(|\brgba\(", txt))
    todos = len(re.findall(r"TODO\(backlog\)", txt))
    flx_tags = set(re.findall(r'\.flx(?:_text)?\(\s*"([^"]+)"', txt))
    used_apply_fns = set(re.findall(r"\b(apply_[a-z0-9_]+)\b", txt))
    css_ratio = css_calls / max(1, css_calls + raw_px)
    return {
        "lines": lines,
        "css_calls": css_calls,
        "raw_px": raw_px,
        "raw_rgb": raw_rgb,
        "todos": todos,
        "flx_count": len(flx_tags),
        "flx_tags": flx_tags,
        "used_apply_fns": used_apply_fns,
        "css_ratio": round(css_ratio, 3),
    }


def audit_screens(run_headless: bool = False) -> list[dict]:
    headless_results = run_headless_tests() if run_headless else {}
    risky_css = collect_unsupported_by_mod()
    rows: list[dict] = []

    for rs_path in sorted(UI_DIR.rglob("*.rs")):
        rel = rs_path.relative_to(UI_DIR).as_posix()
        if rel.endswith("mod.rs") and rs_path.stat().st_size < 4000:
            continue
        metrics = analyze_rust_file(rs_path)
        contract = SCREEN_CONTRACTS.get(rel)

        tsx_rel = contract[0] if contract else None
        headless_test = contract[1] if contract else None
        headless_status: str = "not-run"
        if headless_test:
            if headless_test in headless_results:
                headless_status = "pass" if headless_results[headless_test] else "fail"
            elif not run_headless:
                headless_status = "registered"

        tsx_css_total = 0
        tsx_css_used = 0
        risk_flags: list[str] = []
        reasons: list[str] = []

        if tsx_rel:
            spec = inspect_tsx_ast(tsx_rel)
            if spec:
                for u in spec.get("cssUsage", []):
                    if u.get("fnExists") and u.get("rustFn"):
                        tsx_css_total += 1
                        fn_short = u["rustFn"].split("::")[-1]
                        if fn_short in metrics["used_apply_fns"]:
                            tsx_css_used += 1
                for m in spec.get("cssModules", []):
                    mod_name = m.get("modName")
                    if mod_name and mod_name in risky_css:
                        risk_flags.extend(f"{mod_name}:{p}" for p in risky_css[mod_name])

        # 5-grade classification
        if headless_status == "fail":
            grade = "Broken Layout"
            reasons.append(f"headless test `{headless_test}` FAILED")
        elif contract is None:
            grade = "Unassessed"
            if metrics["css_calls"] == 0 and metrics["lines"] >= 400:
                reasons.append(f"legacy rewrite candidate ({metrics['lines']}L, {metrics['raw_px']} raw px, 0 css)")
            elif metrics["raw_px"] >= 50:
                reasons.append(f"unmapped ({metrics['raw_px']} raw px)")
        else:
            css_cov = (tsx_css_used / tsx_css_total) if tsx_css_total > 0 else metrics["css_ratio"]
            if metrics["css_calls"] == 0:
                grade = "Structurally Diverged"
                reasons.append("0 generated CSS / primitives on mapped screen")
            elif headless_status == "pass":
                if metrics["todos"] == 0 and (metrics["css_ratio"] >= 0.45 or metrics["raw_px"] <= 20):
                    grade = "Complete (contract)"
                    reasons.append(f"headless PASS ({headless_test})")
                else:
                    grade = "Minor Gap"
                    reasons.append(f"headless PASS; remaining raw_px={metrics['raw_px']} todos={metrics['todos']}")
            else:
                if css_cov < 0.25 and metrics["css_ratio"] < 0.15:
                    grade = "Structurally Diverged"
                    reasons.append(f"low CSS adoption ({metrics['css_calls']} css vs {metrics['raw_px']} raw px)")
                else:
                    grade = "Minor Gap"
                    reasons.append(
                        f"static ok ({metrics['css_calls']} css, {metrics['raw_px']} px); headless={headless_status}"
                    )

        rows.append(
            {
                "screen": rel,
                "grade": grade,
                "lines": metrics["lines"],
                "css_calls": metrics["css_calls"],
                "raw_px": metrics["raw_px"],
                "todos": metrics["todos"],
                "flx_count": metrics["flx_count"],
                "tsx": tsx_rel,
                "tsx_css_matched": f"{tsx_css_used}/{tsx_css_total}" if tsx_css_total else "-",
                "headless_test": headless_test,
                "headless_status": headless_status,
                "risk_flags": sorted(set(risk_flags)),
                "reasons": reasons,
            }
        )
    return rows


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description="5-grade screenshot-free UI parity & layout audit")
    p.add_argument("--run-headless", action="store_true", help="Run headless GPUI layout invariant tests")
    p.add_argument("--json", action="store_true", help="Output JSON report")
    p.add_argument("--all", action="store_true", help="Print all unassessed files (default: mapped + top 15 legacy)")
    args = p.parse_args(argv)

    rows = audit_screens(run_headless=args.run_headless)
    if args.json:
        print(json.dumps(rows, indent=2, ensure_ascii=False))
        return 1 if any(r["grade"] == "Broken Layout" for r in rows) else 0

    order = ["Broken Layout", "Structurally Diverged", "Minor Gap", "Complete (contract)", "Unassessed"]
    counts = {g: sum(1 for r in rows if r["grade"] == g) for g in order}
    print("=== UI Parity Audit Scorecard (Screenshot-Free) ===")
    print(" | ".join(f"{g}: {counts[g]}" for g in order))
    print()

    mapped = [r for r in rows if r["grade"] != "Unassessed"]
    mapped.sort(key=lambda r: (order.index(r["grade"]), -r["raw_px"]))
    print(f"{'Screen':28s} | {'Grade':21s} | {'CSS/px':9s} | {'TSX CSS':7s} | {'Headless':10s} | Notes")
    print("-" * 112)
    for r in mapped:
        note = "; ".join(r["reasons"])
        if r["risk_flags"]:
            note += f" [risk: {', '.join(r['risk_flags'][:3])}]"
        print(
            f"{r['screen']:28s} | {r['grade']:21s} | "
            f"{r['css_calls']:3d}/{r['raw_px']:<5d} | {r['tsx_css_matched']:7s} | "
            f"{r['headless_status']:10s} | {note}"
        )

    unassessed = sorted([r for r in rows if r["grade"] == "Unassessed"], key=lambda r: (-r["raw_px"], -r["lines"]))
    shown = unassessed if args.all else unassessed[:12]
    print()
    print(f"Top Unassessed / Legacy Rewrite Candidates (showing {len(shown)} of {len(unassessed)}):")
    for r in shown:
        print(
            f"  {r['screen']:32s} {r['lines']:4d}L | css={r['css_calls']:2d} | raw_px={r['raw_px']:3d} | flx={r['flx_count']:2d} | todos={r['todos']}"
        )

    return 1 if counts["Broken Layout"] > 0 else 0


if __name__ == "__main__":
    raise SystemExit(main())
