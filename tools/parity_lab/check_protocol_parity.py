"""Verify Rust REST/discovery protocol constants stay aligned with upstream TypeScript."""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

UPSTREAM_REST = REPO / "fluxer_app/src/features/platform/transport/RestTransport.ts"
UPSTREAM_CONSTANTS = REPO / "fluxer_common/js/fluxer-constants/src/AppConstants.ts"
UPSTREAM_BOOTSTRAP = REPO / "fluxer_common/js/fluxer-instance-bootstrap/src/Types.ts"

RUST_REST = REPO / "fluxer_client/core/src/rest/client.rs"
RUST_DISCOVERY = REPO / "fluxer_client/core/src/rest/discovery.rs"


def extract(path: Path, pattern: str, label: str) -> str:
    text = path.read_text(encoding="utf-8")
    m = re.search(pattern, text)
    if not m:
        raise ValueError(f"could not find {label} in {path.relative_to(REPO).as_posix()}")
    return m.group(1)


def main() -> int:
    checks: list[tuple[str, str, str]] = [
        (
            "X-Fluxer-Features",
            extract(UPSTREAM_REST, r"X_FLUXER_FEATURES\]\s*=\s*'([^']+)'", "X_FLUXER_FEATURES"),
            extract(RUST_REST, r'const FEATURES:\s*&str\s*=\s*"([^"]+)"', "FEATURES"),
        ),
        (
            "X-Fluxer-Capabilities",
            extract(UPSTREAM_REST, r"X_FLUXER_CAPABILITIES\]\s*=\s*'([^']+)'", "X_FLUXER_CAPABILITIES"),
            extract(RUST_REST, r'const CAPABILITIES:\s*&str\s*=\s*"([^"]+)"', "CAPABILITIES"),
        ),
        (
            "SUPPORTED_CODENAME",
            extract(UPSTREAM_BOOTSTRAP, r"CURRENT_INSTANCE_CODENAME\s*=\s*'([^']+)'", "CURRENT_INSTANCE_CODENAME"),
            extract(RUST_DISCOVERY, r'const SUPPORTED_CODENAME:\s*&str\s*=\s*"([^"]+)"', "SUPPORTED_CODENAME"),
        ),
    ]

    api_ver = extract(UPSTREAM_CONSTANTS, r"export const API_CODE_VERSION\s*=\s*(\d+)", "API_CODE_VERSION")
    discovery_text = RUST_DISCOVERY.read_text(encoding="utf-8")
    if 'source\n        .get("api_code_version")' not in discovery_text and '.get("api_code_version")' not in discovery_text:
        print("protocol parity FAIL: discovery.rs no longer parses api_code_version", file=sys.stderr)
        return 1

    mismatches = [(name, up, rs) for name, up, rs in checks if up != rs]
    if mismatches:
        print(f"protocol parity FAIL: {len(checks) - len(mismatches)}/{len(checks)} matched:")
        for name, up, rs in mismatches:
            print(f"  MISMATCH {name}: upstream={up!r} rust={rs!r}")
        return 1

    print(f"protocol parity: {len(checks)}/{len(checks)} constants matched (API_CODE_VERSION={api_ver})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
