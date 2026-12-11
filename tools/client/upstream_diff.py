#!/usr/bin/env python3
"""Summarize upstream fluxer_app CSS/token/UI/protocol changes since a base Git ref.

Gives a compact 1-page report after merging `upstream/main` so an agent or developer
only inspects affected generated tokens, managed CSS modules, and UI primitives.

Usage:
  python -I tools/client/upstream_diff.py                    # diff upstream/main..HEAD
  python -I tools/client/upstream_diff.py --base main        # diff main..HEAD
  python -I tools/client/upstream_diff.py --base HEAD~5      # diff recent commits
"""

from __future__ import annotations

import argparse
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
    "packages/fonts/css/variables.css",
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


def changed_files(base_ref: str) -> list[tuple[str, str]]:
    rc, out = git("diff", "--name-status", f"{base_ref}..HEAD", "--", "fluxer_app", "packages")
    if rc != 0:
        raise RuntimeError(f"git diff failed for base '{base_ref}'")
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
    args = parser.parse_args(argv)

    base_ref = resolve_base(args.base)
    _, base_sha = git("rev-parse", "--short", base_ref)
    _, head_sha = git("rev-parse", "--short", "HEAD")
    changes = changed_files(base_ref)

    managed_css = {f"fluxer_app/src/{rel}": mod for mod, rel in codegen_css.MODULES.items()}

    token_hits = [(st, p) for st, p in changes if p in TOKEN_SOURCE_FILES]
    managed_css_hits = [(st, p, managed_css[p]) for st, p in changes if p in managed_css]
    other_css_hits = [(st, p) for st, p in changes if p.endswith(".css") and p not in managed_css and p not in TOKEN_SOURCE_FILES]
    ui_hits = [(st, p) for st, p in changes if p.startswith("fluxer_app/src/features/ui/") and p.endswith((".ts", ".tsx"))]
    i18n_hits = [(st, p) for st, p in changes if p.startswith("fluxer_app/src/features/i18n/")]
    schema_hits = [(st, p) for st, p in changes if p.startswith(("packages/constants/", "packages/schema/"))]

    print(f"# Upstream Drift Report ({base_ref} `{base_sha}` -> HEAD `{head_sha}`)")
    print()
    print("## 1. Codegen Sync Status")
    print(f"- Theme tokens (`codegen_tokens.py`): **{check_codegen_status('codegen_tokens.py')}**")
    print(f"- Managed CSS (`codegen_css.py`, {len(codegen_css.MODULES)} modules): **{check_codegen_status('codegen_css.py')}**")
    print()
    print("## 2. Upstream Changes Affecting `fluxer_client`")
    print(f"- Theme/token sources changed: **{len(token_hits)}**")
    for st, p in token_hits[:10]:
        print(f"  - `{st}` {p}")
    print(f"- Managed CSS modules changed: **{len(managed_css_hits)}**")
    for st, p, mod in managed_css_hits:
        print(f"  - `{st}` [{mod}] {p}")
    print(f"- Other CSS files changed: **{len(other_css_hits)}**")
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
