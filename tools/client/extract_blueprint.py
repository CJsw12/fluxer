#!/usr/bin/env python3
"""Extract compact structural UI blueprints from official fluxer_app TSX screens.

Reduces 1,000-2,000 line React/TypeScript files into ~40-80 line deterministic blueprints:
  - Imported `.module.css` files (cross-checked against `codegen_css.MODULES`)
  - Imported UI primitives (`features/ui/*`, `Modal`, etc.) & Phosphor icons
  - Local child component imports (`./...` or same feature directory)
  - Indented JSX element skeleton with `styles.<class>`, key props, and section headings

Usage:
  python -I tools/client/extract_blueprint.py <path/to/Screen.tsx> [--max-lines 90]
  python -I tools/client/extract_blueprint.py --search ScreenShare
  python -I tools/client/extract_blueprint.py --selftest
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
APP_SRC = REPO / "fluxer_app" / "src"

sys.path.insert(0, str(Path(__file__).resolve().parent))
import codegen_css  # noqa: E402

IMPORT_RE = re.compile(
    r"""import\s+(?:type\s+)?(?P<clause>[\s\S]*?)\s+from\s+['"](?P<spec>[^'"]+)['"]\s*;""",
    re.M,
)
STYLE_REF_RE = re.compile(r"\b(?:styles|s|css)\.([A-Za-z_][A-Za-z0-9_]*)")
KEY_PROP_RE = re.compile(
    r"""\b(variant|size|tone|orientation|direction|data-flx|title|label|description|placeholder|heading)\s*=\s*(?:"([^"]{1,60})"|'([^']{1,60})'|\{([^{}]{1,60})\})"""
)
TAG_OPEN_RE = re.compile(r"^<([A-Za-z][A-Za-z0-9_.]*)(?=[\s/>])")
TAG_CLOSE_RE = re.compile(r"^</([A-Za-z][A-Za-z0-9_.]*)\s*>")


def resolve_import_path(spec: str, source_file: Path) -> str:
    if spec.startswith("@app/"):
        return spec[len("@app/"):]
    if spec.startswith("."):
        resolved = (source_file.parent / spec).resolve()
        try:
            return resolved.relative_to(APP_SRC).as_posix()
        except ValueError:
            return spec
    return spec


def parse_imports(source: str, source_file: Path) -> dict[str, list[str]]:
    css_modules: list[str] = []
    ui_primitives: list[str] = []
    icons: list[str] = []
    child_components: list[str] = []

    for m in IMPORT_RE.finditer(source):
        clause = " ".join(m.group("clause").split())
        spec = m.group("spec")
        rel = resolve_import_path(spec, source_file)
        if spec.endswith(".css"):
            css_modules.append(rel)
        elif "@phosphor-icons" in spec:
            names = re.findall(r"\b([A-Z][A-Za-z0-9_]*Icon)\b", clause)
            icons.extend(names)
        elif "/features/ui/" in f"/{rel}" or "/components/dialogs/Modal" in f"/{rel}":
            names = [n for n in re.findall(r"\b([A-Z][A-Za-z0-9_]*)\b", clause) if n not in ("React",)]
            if names:
                ui_primitives.append(f"{', '.join(dict.fromkeys(names))} ({Path(rel).name})")
        elif spec.startswith("@app/features/") or spec.startswith("."):
            # Capture PascalCase child components (skip hooks/utils/state/constants)
            if not any(seg in rel for seg in ("/state/", "/hooks/", "/utils/", "/constants/", "/commands/", "/engine/")):
                names = [
                    n for n in re.findall(r"\b([A-Z][A-Za-z0-9_]*)\b", clause)
                    if not n.endswith(("Props", "State", "Type", "Config", "Descriptor", "Context", "Handle", "Tab"))
                ]
                if names:
                    child_components.append(f"{', '.join(dict.fromkeys(names))} ({rel})")

    return {
        "css_modules": list(dict.fromkeys(css_modules)),
        "ui_primitives": list(dict.fromkeys(ui_primitives)),
        "icons": list(dict.fromkeys(icons)),
        "child_components": list(dict.fromkeys(child_components)),
    }


def strip_comments(source: str) -> str:
    # Remove block comments and line comments outside strings (best-effort for JSX scanning).
    out: list[str] = []
    i, n = 0, len(source)
    while i < n:
        ch = source[i]
        if ch in ('"', "'", "`"):
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                c = source[i]
                out.append(c)
                if c == "\\" and i + 1 < n:
                    i += 1
                    out.append(source[i])
                elif c == quote:
                    i += 1
                    break
                i += 1
            continue
        if source.startswith("/*", i):
            end = source.find("*/", i + 2)
            i = n if end == -1 else end + 2
            continue
        if source.startswith("//", i):
            end = source.find("\n", i + 2)
            i = n if end == -1 else end
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def scan_jsx_tag_end(text: str, pos: int) -> tuple[int, bool] | None:
    """Given `<Tag...` at `pos`, find closing `>` respecting `{...}` and quotes. Returns (end_idx, self_closing)."""
    i = pos + 1
    n = len(text)
    brace_depth = 0
    while i < n:
        ch = text[i]
        if ch in ('"', "'", "`"):
            q = ch
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == q:
                    i += 1
                    break
                i += 1
            continue
        if ch == "{":
            brace_depth += 1
        elif ch == "}":
            if brace_depth > 0:
                brace_depth -= 1
        elif brace_depth == 0:
            if ch == ">" and (i == pos + 1 or text[i - 1] != "="):
                self_closing = text[i - 1] == "/"
                return i + 1, self_closing
            # Abort if we hit tokens impossible inside a JSX opening tag (TS generic false positive)
            if ch in (";",):
                return None
        i += 1
    return None


def looks_like_jsx_start(text: str, pos: int) -> bool:
    """Heuristic distinguishing JSX `<Tag` from TypeScript generics `foo<T>` or `<` comparison."""
    j = pos - 1
    while j >= 0 and text[j] in " \t\r\n":
        j -= 1
    if j < 0:
        return True
    prev = text[j]
    # Before a TS generic is an identifier or `)` or `]`; before JSX is `(`, `{`, `=>`, `?`, `:`, `,`, `>`, `return`, `&&`, `||`
    if prev in ("(", "{", "[", ",", "?", ":", ">", "=", "&", "|", "!"):
        return True
    # Check keyword `return`
    if text[max(0, j - 5) : j + 1] == "return":
        return True
    return False


def summarize_props(attrs: str) -> str:
    parts: list[str] = []
    classes = list(dict.fromkeys(STYLE_REF_RE.findall(attrs)))
    if classes:
        parts.append("." + ".".join(classes[:4]))
    for m in KEY_PROP_RE.finditer(attrs):
        k = m.group(1)
        val = (m.group(2) or m.group(3) or m.group(4) or "").strip()
        val = " ".join(val.split())
        if len(val) > 36:
            val = val[:33] + "..."
        if val:
            parts.append(f"{k}={val}")
    return " ".join(parts[:5])


def extract_jsx_skeleton(source: str, max_lines: int = 85) -> list[str]:
    clean = strip_comments(source)
    lines: list[str] = []
    stack: list[str] = []
    i, n = 0, len(clean)

    while i < n and len(lines) < max_lines:
        if clean[i] != "<":
            i += 1
            continue
        m_close = TAG_CLOSE_RE.match(clean[i : i + 80])
        if m_close:
            tag = m_close.group(1)
            if tag in stack:
                while stack and stack[-1] != tag:
                    stack.pop()
                if stack:
                    stack.pop()
            i += m_close.end()
            continue

        m_open = TAG_OPEN_RE.match(clean[i : i + 80])
        if not m_open or not looks_like_jsx_start(clean, i):
            i += 1
            continue

        tag = m_open.group(1)
        # Skip obvious TS generic uppercase single-letter type params like `<T>`
        if len(tag) == 1 and tag.isupper():
            i += 1
            continue

        end_info = scan_jsx_tag_end(clean, i)
        if end_info is None:
            i += 1
            continue
        end_idx, self_closing = end_info
        attrs = clean[i + m_open.end() : end_idx - (2 if self_closing else 1)]
        summary = summarize_props(attrs)

        # Keep meaningful nodes: any PascalCase component, semantic HTML tags, or tags with styles/key props.
        is_component = tag[0].isupper() or "." in tag
        is_semantic = tag in ("header", "footer", "nav", "main", "section", "form", "h1", "h2", "h3", "h4", "button", "input", "label")
        if is_component or is_semantic or summary:
            indent = "  " * min(len(stack), 10)
            suffix = " /" if self_closing else ""
            meta = f"  [{summary}]" if summary else ""
            lines.append(f"{indent}<{tag}{suffix}>{meta}")

        if not self_closing:
            stack.append(tag)
        i = end_idx

    if len(lines) >= max_lines:
        lines.append(f"... (truncated at {max_lines} nodes)")
    return lines


def extract_blueprint(tsx_path: Path, max_lines: int = 85) -> str:
    source = tsx_path.read_text(encoding="utf-8")
    rel = tsx_path.relative_to(REPO).as_posix()
    imports = parse_imports(source, tsx_path)
    managed_css = set(codegen_css.MODULES.values())
    tree = extract_jsx_skeleton(source, max_lines=max_lines)

    out = [
        f"# TSX Blueprint: `{rel}` ({len(source.splitlines())} lines)",
        "",
        "## 1. CSS Modules",
    ]
    if imports["css_modules"]:
        for mod in imports["css_modules"]:
            status = "managed in codegen_css.py" if mod in managed_css else "NOT YET in codegen_css.py"
            out.append(f"- `{mod}` ({status})")
    else:
        out.append("- (none)")

    out.append("")
    out.append("## 2. UI Primitives & Icons")
    for item in imports["ui_primitives"][:15]:
        out.append(f"- Primitive: {item}")
    if imports["icons"]:
        out.append(f"- Icons: {', '.join(imports['icons'][:20])}")
    if imports["child_components"]:
        out.append("")
        out.append("## 3. Local Child Components")
        for child in imports["child_components"][:15]:
            out.append(f"- {child}")

    out.append("")
    out.append("## 4. JSX Layout Tree")
    out.append("```text")
    out.extend(tree or ["(no JSX nodes detected)"])
    out.append("```")
    return "\n".join(out)


def search_tsx(query: str) -> int:
    q = query.lower()
    hits = [
        p.relative_to(REPO).as_posix()
        for p in sorted(APP_SRC.rglob("*.tsx"))
        if q in p.name.lower()
    ]
    for h in hits[:30]:
        print(h)
    print(f"({len(hits)} match(es))")
    return 0


def run_selftest() -> int:
    target = APP_SRC / "features/voice/components/modals/ScreenSharePickerModal.tsx"
    assert target.is_file(), f"missing {target}"
    bp = extract_blueprint(target, max_lines=50)
    assert "ScreenSharePickerModal.module.css" in bp
    assert "<Modal" in bp or "<Tabs" in bp
    assert "PickerGrid" in bp
    print(f"extract_blueprint.py selftest ok ({len(bp.splitlines())} lines for 1555-line TSX)")
    return 0


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", nargs="?", help="Path to a fluxer_app TSX file (repo-relative or absolute)")
    parser.add_argument("--max-lines", type=int, default=85, help="Maximum JSX skeleton nodes (default: 85)")
    parser.add_argument("--search", help="Search fluxer_app/src for TSX files matching substring")
    parser.add_argument("--selftest", action="store_true", help="Run internal self-test")
    args = parser.parse_args(argv)

    if args.selftest:
        return run_selftest()
    if args.search:
        return search_tsx(args.search)
    if not args.path:
        parser.error("provide a TSX file path, --search <name>, or --selftest")

    p = Path(args.path)
    if not p.is_absolute():
        p = (REPO / p).resolve()
    if not p.is_file():
        print(f"File not found: {p}", file=sys.stderr)
        return 1
    print(extract_blueprint(p, max_lines=args.max_lines))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
