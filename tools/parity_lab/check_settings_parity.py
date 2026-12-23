"""Check that official settings CompactComboboxRow widgets exist in the Rust client.

Scans `fluxer_app/src/features/user/components/modals/tabs/**/*.tsx` for every
`<CompactComboboxRow ... dataFlx="...">` tag and verifies each tag appears in
`fluxer_client/app/src/ui/settings/**/*.rs` (or is listed in ALLOWED_OMISSIONS).
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TSX_ROOT = REPO / "fluxer_app/src/features/user/components/modals/tabs"
RS_ROOT = REPO / "fluxer_client/app/src/ui/settings"

COMBO_RE = re.compile(r"<CompactComboboxRow\b(?:(?!/>).)*?\bdataFlx=\"([^\"]+)\"", re.DOTALL)
ALLOWED_OMISSIONS: dict[str, str] = {}


def collect_official() -> dict[str, str]:
    found: dict[str, str] = {}
    for path in sorted(TSX_ROOT.rglob("*.tsx")):
        text = path.read_text(encoding="utf-8")
        for m in COMBO_RE.finditer(text):
            tag = m.group(1)
            line = text.count("\n", 0, m.start()) + 1
            rel = path.relative_to(REPO).as_posix()
            found.setdefault(tag, f"{rel}:{line}")
    return found


def collect_rust_text() -> str:
    parts: list[str] = []
    for path in sorted(RS_ROOT.rglob("*.rs")):
        parts.append(path.read_text(encoding="utf-8"))
    return "\n".join(parts)


def main() -> int:
    official = collect_official()
    rust_blob = collect_rust_text()
    missing: list[tuple[str, str]] = []
    for tag, loc in sorted(official.items()):
        if tag in ALLOWED_OMISSIONS:
            continue
        if f'"{tag}"' not in rust_blob:
            missing.append((tag, loc))
    matched = len(official) - len(missing)
    if missing:
        print(f"settings parity FAIL: {matched}/{len(official)} matched, {len(missing)} missing:")
        for tag, loc in missing:
            print(f"  MISSING {tag}  (official: {loc})")
        return 1
    print(f"settings parity: {matched}/{len(official)} official combobox rows matched")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
