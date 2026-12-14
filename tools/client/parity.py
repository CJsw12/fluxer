"""Offline difference reports. Exit 1 for gaps, 2 for invalid or incomplete input."""

import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[2]
CONTROLS = ROOT / "fluxer_app/src/features/user/components/modals/tabs/AdvancedSettingDirectControls.tsx"
ROWS = ROOT / "fluxer_client/app/src/ui/settings/advanced_rows.rs"


def matches(lang, pattern, source):
    proc = subprocess.run(
        ["ast-grep", "run", "-l", lang, "-p", pattern, "--json=compact", "--stdin"],
        input=source, capture_output=True, encoding="utf-8",
    )
    if proc.returncode not in (0, 1) or proc.stderr.strip():
        raise ValueError(proc.stderr.strip() or f"ast-grep failed for {lang}")
    return json.loads(proc.stdout)


def actions(tsx, rust):
    switches = matches("tsx", "switch (item.id) { $$$CASES }", tsx)
    if len(switches) != 1:
        raise ValueError("Expected one switch on item.id in AdvancedSettingDirectControls.tsx")
    official = {}
    for case in switches[0]["metaVariables"]["multi"]["CASES"]:
        if case["text"].startswith(("default:", "//", "/*")):
            continue
        key = re.match(r"""case\s+['"]([^'"]+)['"]\s*:""", case["text"])
        if not key or key[1] in official:
            raise ValueError("Unrecognized or duplicate advanced setting case")
        official[key[1]] = case["range"]["start"]["line"] + 1

    # Rust macros expose token trees. Parse vec! contents as arrays, preserving lines.
    source = rust.replace("vec![", "[")
    rows = matches("rust", "AdvRow::$KIND($ID, $$$ARGS)", source)
    if not rows or not official:
        raise ValueError("No comparable advanced settings")
    native = {}
    for row in rows:
        variables = row["metaVariables"]
        key = json.loads(variables["single"]["ID"]["text"])
        if key in native:
            raise ValueError(f"Duplicate Rust setting {key}")
        kind = variables["single"]["KIND"]["text"]
        status = "unverified"
        if kind == "switch":
            args = [arg["text"] for arg in variables["multi"]["ARGS"] if not arg["text"].startswith((",", "//", "/*"))]
            if len(args) != 4:
                raise ValueError(f"Unexpected switch arguments for {key}")
            if re.fullmatch(r"(?:move\s+)?\|[^|]*\|\s*\{\s*\}", args[-1]):
                status = "empty"
        native[key] = {"rust": row["range"]["start"]["line"] + 1, "kind": kind, "status": status}
    for row in matches("rust", "AdvRow::$KIND($ID, $$$ARGS).hidden()", source):
        native[json.loads(row["metaVariables"]["single"]["ID"]["text"])]["hidden"] = True
    result = []
    for key in sorted(official.keys() | native.keys()):
        item = {"id": key, "tsx": official.get(key), **native.get(key, {"status": "tsx-only"})}
        if key not in official:
            item["status"] = "rust-only"
        result.append(item)
    return result


def dimensions(values, count):
    if not isinstance(values, list) or len(values) != count or not all(
        type(v) in (int, float) and math.isfinite(v) for v in values
    ) or min(values[-2:]) <= 0:
        raise ValueError(f"Invalid {count}-value geometry")
    return values


def layout(official, native, tags, titlebar):
    width, height = dimensions(official["viewport"], 2)
    if not tags or any(not tag.strip() for tag in tags):
        raise ValueError("At least one FLX tag is required")
    if titlebar < 0 or dimensions(native["viewport"], 2) != [width, height + titlebar]:
        raise ValueError("Content viewports differ. Check the measured native title bar height.")
    groups = []
    for dump, offset in ((official, 0), (native, titlebar)):
        rects = defaultdict(list)
        for element in dump["elements"]:
            if element["flx"] in tags:
                x, y, w, h = dimensions(element["rect"], 4)
                rects[element["flx"]].append([x, y - offset, w, h])
        groups.append(rects)
    result = []
    for tag in sorted(set(tags)):
        left, right = (rects[tag] for rects in groups)
        if len(left) != 1 or len(right) != 1:
            result.append({"id": tag, "status": "missing" if not left or not right else "ambiguous",
                           "counts": [len(left), len(right)]})
            continue
        delta = [b - a for a, b in zip(left[0], right[0])]
        result.append({"id": tag, "status": "shift" if any(delta) else "equal", "delta_xywh": delta})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    controls = commands.add_parser("actions", help="Compare TSX cases to AdvRow handlers using ast-grep")
    bounds = commands.add_parser("layout", help="Compare unique FLX rects from DOM_DUMP and probe_inspect")
    bounds.add_argument("official", type=Path, help="JSON object with viewport [w,h] and elements from DOM_DUMP")
    bounds.add_argument("rust", type=Path, help="GPUI probe_inspect JSON")
    bounds.add_argument("tags", nargs="+", help="Exact non-text FLX tags")
    bounds.add_argument("--titlebar", type=float, default=0, help="Native top inset in logical pixels")
    for command in (controls, bounds):
        command.add_argument("--json", action="store_true", help="Include all rows, including unverified handlers")
    args = parser.parse_args()
    try:
        if args.command == "actions":
            rows = actions(CONTROLS.read_text(encoding="utf-8"), ROWS.read_text(encoding="utf-8"))
        else:
            rows = layout(json.loads(args.official.read_text(encoding="utf-8-sig")),
                          json.loads(args.rust.read_text(encoding="utf-8-sig")), args.tags, args.titlebar)
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.error(str(error))
    gaps = [row for row in rows if row["status"] not in ("equal", "unverified")]
    if args.json:
        print(json.dumps(rows, indent=2))
    else:
        print("  ".join(f"{key}={count}" for key, count in Counter(r["status"] for r in rows).items()))
        for row in gaps:
            print(" ".join(f"{key}={value}" for key, value in row.items()))
    return int(bool(gaps))


if __name__ == "__main__":
    raise SystemExit(main())
