#!/usr/bin/env python3
"""Summarize upstream fluxer_app CSS/token/UI/protocol changes since a base Git ref.

Gives a compact 1-page report after merging `upstream/main` so an agent or developer
only inspects affected generated tokens, managed CSS modules, and UI primitives.

Usage:
  python -I tools/client/upstream_diff.py                    # diff upstream/main..HEAD
  python -I tools/client/upstream_diff.py --incoming         # preview unmerged upstream/main changes
  python -I tools/client/upstream_diff.py --incoming --json  # machine-readable report
  python -I tools/client/upstream_diff.py --base main        # diff main..HEAD
  python -I tools/client/upstream_diff.py --base HEAD~5      # diff recent commits
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import codegen_css  # noqa: E402

TOKEN_SOURCE_FILES = {
    "fluxer_app/scripts/GenerateColorSystem.ts",
    "fluxer_app/scripts/GenerateMessageLayoutCss.ts",
    "fluxer_app/src/features/theme/utils/ColorSystemPalette.ts",
    "fluxer_app/src/app/globals.css",
    "fluxer_common/js/fluxer-fonts/css/variables.css",
}


def git(*args: str) -> tuple[int, str]:
    res = subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True)
    return res.returncode, res.stdout.strip()


def resolve_base(requested: str | None) -> str:
    if requested:
        return requested
    for candidate in ("upstream/main", "main", "HEAD~1"):
        rc, _ = git("rev-parse", "--verify", "--quiet", candidate)
        if rc == 0:
            return candidate
    return "HEAD"


def changed_files(from_ref: str, to_ref: str) -> list[tuple[str, str]]:
    rc, out = git("diff", "--name-status", f"{from_ref}..{to_ref}", "--", "fluxer_app", "fluxer_common")
    if rc != 0:
        raise RuntimeError(f"git diff failed for range '{from_ref}..{to_ref}'")
    items: list[tuple[str, str]] = []
    for line in out.splitlines():
        if not line.strip():
            continue
        parts = line.split("\t")
        status = parts[0]
        path = parts[-1].replace("\\", "/")
        items.append((status, path))
    return items


def check_codegen_status(script_name: str) -> str:
    res = subprocess.run(
        [sys.executable, "-I", str(REPO / "tools/client" / script_name), "--check"],
        cwd=str(REPO),
        capture_output=True,
        text=True,
    )
    if res.returncode == 0:
        return "in sync"
    return "OUT OF DATE (run `python -I tools/client/dev.py codegen`)"


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default=None, help="Base git ref (default: upstream/main or main)")
    parser.add_argument(
        "--incoming",
        action="store_true",
        help="Inspect unmerged changes in merge-base(HEAD, base)..base instead of base..HEAD",
    )
    parser.add_argument("--json", action="store_true", help="Emit JSON report")
    args = parser.parse_args(argv)

    base_ref = resolve_base(args.base)
    if args.incoming:
        rc, merge_base = git("merge-base", "HEAD", base_ref)
        from_ref = merge_base if rc == 0 and merge_base else base_ref
        to_ref = base_ref
    else:
        from_ref = base_ref
        to_ref = "HEAD"

    _, from_sha = git("rev-parse", "--short", from_ref)
    _, to_sha = git("rev-parse", "--short", to_ref)
    changes = changed_files(from_ref, to_ref)

    managed_css = {f"fluxer_app/src/{rel}": mod for mod, rel in codegen_css.MODULES.items()}

    token_hits = [(st, p) for st, p in changes if p in TOKEN_SOURCE_FILES]
    managed_css_hits = [(st, p, managed_css[p]) for st, p in changes if p in managed_css]
    other_css_hits = [(st, p) for st, p in changes if p.endswith(".css") and p not in managed_css and p not in TOKEN_SOURCE_FILES]
    ui_hits = [(st, p) for st, p in changes if p.startswith("fluxer_app/src/features/ui/") and p.endswith((".ts", ".tsx"))]
    protocol_hits = [
        (st, p)
        for st, p in changes
        if p.startswith((
            "fluxer_app/src/features/platform/transport/",
            "fluxer_app/src/features/gateway/",
            "fluxer_common/js/fluxer-constants/",
            "fluxer_common/js/fluxer-schema/",
            "fluxer_common/js/fluxer-types/",
            "fluxer_common/js/fluxer-instance-bootstrap/",
        ))
    ]
    voice_hits = [(st, p) for st, p in changes if p.startswith("fluxer_app/src/features/voice/")]
    settings_hits = [
        (st, p)
        for st, p in changes
        if p.startswith("fluxer_app/src/features/user/components/modals/tabs/")
    ]
    i18n_hits = [(st, p) for st, p in changes if p.startswith("fluxer_app/src/features/i18n/")]
    schema_hits = [(st, p) for st, p in changes if p.startswith(("fluxer_common/js/fluxer-constants/", "fluxer_common/js/fluxer-schema/"))]

    tokens_status = check_codegen_status("codegen_tokens.py")
    css_status = check_codegen_status("codegen_css.py")

    if args.json:
        report = {
            "mode": "incoming" if args.incoming else "divergence",
            "from_ref": from_ref,
            "from_sha": from_sha,
            "to_ref": to_ref,
            "to_sha": to_sha,
            "codegen": {
                "tokens": tokens_status,
                "css": css_status,
                "managed_css_modules": len(codegen_css.MODULES),
            },
            "categories": {
                "tokens": [{"status": st, "path": p} for st, p in token_hits],
                "managed_css": [{"status": st, "path": p, "module": mod} for st, p, mod in managed_css_hits],
                "other_css": [{"status": st, "path": p} for st, p in other_css_hits],
                "ui": [{"status": st, "path": p} for st, p in ui_hits],
                "protocol": [{"status": st, "path": p} for st, p in protocol_hits],
                "voice": [{"status": st, "path": p} for st, p in voice_hits],
                "settings_tabs": [{"status": st, "path": p} for st, p in settings_hits],
                "i18n": [{"status": st, "path": p} for st, p in i18n_hits],
                "schema": [{"status": st, "path": p} for st, p in schema_hits],
            },
        }
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return 0

    mode_label = "Incoming" if args.incoming else "Upstream Drift Report"
    print(f"# {mode_label} (`{from_sha}` -> `{to_sha}`, base={base_ref})")
    print()
    print("## 1. Codegen Sync Status")
    print(f"- Theme tokens (`codegen_tokens.py`): **{tokens_status}**")
    print(f"- Managed CSS (`codegen_css.py`, {len(codegen_css.MODULES)} modules): **{css_status}**")
    print()
    print("## 2. Upstream Changes Affecting `fluxer_client`")
    print(f"- Theme/token sources changed: **{len(token_hits)}**")
    for st, p in token_hits[:10]:
        print(f"  - `{st}` {p}")
    print(f"- Managed CSS modules changed: **{len(managed_css_hits)}**")
    for st, p, mod in managed_css_hits:
        print(f"  - `{st}` [{mod}] {p}")
    print(f"- Other CSS files changed: **{len(other_css_hits)}**")
    print(f"- Transport / Gateway / Protocol changed: **{len(protocol_hits)}**")
    for st, p in protocol_hits[:15]:
        print(f"  - `{st}` {p}")
    print(f"- Voice / ScreenShare changed: **{len(voice_hits)}**")
    for st, p in voice_hits[:10]:
        print(f"  - `{st}` {p}")
    print(f"- Settings tabs changed: **{len(settings_hits)}**")
    for st, p in settings_hits[:10]:
        print(f"  - `{st}` {p}")
    print(f"- Upstream `features/ui/` TS/TSX changed: **{len(ui_hits)}**")
    for st, p in ui_hits[:15]:
        print(f"  - `{st}` {p}")
    if len(ui_hits) > 15:
        print(f"  - ... and {len(ui_hits) - 15} more")
    print(f"- i18n catalog files changed: **{len(i18n_hits)}**")
    print(f"- `packages/constants` or `packages/schema` changed: **{len(schema_hits)}**")
    for st, p in schema_hits[:10]:
        print(f"  - `{st}` {p}")
    print()
    print("## 3. Next Commands")
    print("1. `python -I tools/client/dev.py codegen`")
    print("2. `python -I tools/client/codegen_css.py --report-unsupported`")
    print("3. `python -I tools/client/dev.py check`")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
