#!/usr/bin/env python3
"""Generate fluxer_client/theme/src/theme_tokens_generated.rs directly from fluxer_app source.

Zero Electron / CDP dependency. Reads:
  - packages/fonts/css/variables.css
  - fluxer_app/src/app/globals.css
  - fluxer_app/src/features/theme/styles/generated/color-system.css
  - fluxer_app/src/features/theme/styles/generated/message-layout.css

Usage:
  python -I tools/client/codegen_tokens.py              # refresh upstream CSS & write .rs
  python -I tools/client/codegen_tokens.py --check      # verify .rs matches upstream source
  python -I tools/client/codegen_tokens.py --compare    # diff RGBA values vs existing .rs
"""

from __future__ import annotations

import argparse
import math
import os
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
APP_DIR = REPO / "fluxer_app"
OUTPUT = REPO / "fluxer_client" / "theme" / "src" / "theme_tokens_generated.rs"

CSS_SOURCES = [
    REPO / "fluxer_common/js/fluxer-fonts/css/variables.css",
    APP_DIR / "src/app/globals.css",
    APP_DIR / "src/features/theme/styles/generated/color-system.css",
    APP_DIR / "src/features/theme/styles/generated/message-layout.css",
]

THEMES: list[tuple[str, set[str]]] = [
    ("dark", {":root", ".theme-dark"}),
    ("light", {":root", ".theme-light"}),
    ("coal", {":root", ".theme-coal"}),
    ("dark_legacy", {":root", ".theme-dark_legacy"}),
]

NAMED_COLORS: dict[str, tuple[float, float, float, float]] = {
    "transparent": (0.0, 0.0, 0.0, 0.0),
    "black": (0.0, 0.0, 0.0, 1.0),
    "white": (255.0, 255.0, 255.0, 1.0),
}

HEX_RE = re.compile(r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$")
NON_ALNUM_RE = re.compile(r"[^0-9A-Za-z]+")
UNDERSCORES_RE = re.compile(r"_+")
TOKEN_SCAN_RE = re.compile(r""" "(?:\\.|[^"\\])*" | '(?:\\.|[^'\\])*' | [()[\]{};,] """, re.X)


def const_name(raw: str) -> str:
    name = raw[2:] if raw.startswith("--") else raw
    name = NON_ALNUM_RE.sub("_", name).strip("_")
    name = UNDERSCORES_RE.sub("_", name).upper() or "TOKEN"
    if name[0].isdigit():
        name = f"_{name}"
    return name


def rust_str(value: str) -> str:
    out: list[str] = []
    for ch in value:
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\r":
            out.append("\\r")
        elif ch == "\t":
            out.append("\\t")
        elif ord(ch) < 0x20 or ord(ch) == 0x7F:
            out.append(f"\\u{{{ord(ch):x}}}")
        else:
            out.append(ch)
    return "".join(out)


def byte(value: float) -> int:
    return max(0, min(255, int(math.floor(value + 0.5))))


def rgba_to_u32(rgba: tuple[float, float, float, float]) -> int:
    r, g, b, a = rgba
    return (byte(r) << 24) | (byte(g) << 16) | (byte(b) << 8) | byte(a * 255.0)


def refresh_upstream_css() -> None:
    tsx = APP_DIR / "node_modules" / ".bin" / ("tsx.CMD" if os.name == "nt" else "tsx")
    if not tsx.is_file():
        missing = [p for p in CSS_SOURCES if not p.is_file()]
        if missing:
            raise RuntimeError(f"tsx not found at {tsx} and generated CSS missing: {missing}")
        return
    for script in ("scripts/GenerateColorSystem.ts", "scripts/GenerateMessageLayoutCss.ts"):
        res = subprocess.run([str(tsx), script], cwd=str(APP_DIR), capture_output=True, text=True)
        if res.returncode != 0:
            raise RuntimeError(f"{script} failed:\n{res.stdout}\n{res.stderr}")


def split_top_level(text: str, sep: str) -> list[str]:
    parts: list[str] = []
    depth = 0
    start = 0
    for m in TOKEN_SCAN_RE.finditer(text):
        tok = m.group(0)
        if tok in ("(", "["):
            depth += 1
        elif tok in (")", "]"):
            depth = max(0, depth - 1)
        elif depth == 0 and tok == sep:
            parts.append(text[start:m.start()].strip())
            start = m.end()
    parts.append(text[start:].strip())
    return parts


def parse_css_rules(css_text: str) -> list[tuple[list[str], dict[str, str]]]:
    """Return top-level (selectors, custom_properties) blocks, ignoring @media/@supports/nested."""
    text = re.sub(r"/\*.*?\*/", "", css_text, flags=re.S)
    results: list[tuple[list[str], dict[str, str]]] = []
    stack: list[tuple[str, int]] = []
    start = 0
    for m in TOKEN_SCAN_RE.finditer(text):
        tok = m.group(0)
        if tok == "{":
            header = " ".join(text[start:m.start()].split())
            stack.append((header, m.end()))
            start = m.end()
        elif tok == ";" and not stack:
            start = m.end()
        elif tok == "}":
            if not stack:
                continue
            header, body_start = stack.pop()
            if not stack and not header.startswith("@"):
                body = text[body_start:m.start()]
                props: dict[str, str] = {}
                for decl in split_top_level(body, ";"):
                    if not decl or ":" not in decl:
                        continue
                    k, _, v = decl.partition(":")
                    k = k.strip()
                    if k.startswith("--"):
                        props[k] = " ".join(v.split())
                if props:
                    sels = [" ".join(s.split()) for s in split_top_level(header, ",") if s.strip()]
                    results.append((sels, props))
            start = m.end()
    return results


def resolve_vars(value: str, env: dict[str, str], stack: tuple[str, ...] = ()) -> str:
    """Recursively resolve var(--name[, fallback]) with cycle detection."""
    out: list[str] = []
    i = 0
    n = len(value)
    while i < n:
        idx = value.find("var(", i)
        if idx == -1:
            out.append(value[i:])
            break
        out.append(value[i:idx])
        depth = 1
        j = idx + 4
        while j < n and depth > 0:
            if value[j] == "(":
                depth += 1
            elif value[j] == ")":
                depth -= 1
            j += 1
        if depth != 0:
            out.append(value[idx:])
            break
        inner = value[idx + 4 : j - 1].strip()
        parts = split_top_level(inner, ",")
        name = parts[0].strip()
        fallback = ",".join(parts[1:]).strip() if len(parts) > 1 else None
        if name in stack:
            raise ValueError(f"Circular CSS custom property reference: {' -> '.join((*stack, name))}")
        if name in env and env[name] != "":
            resolved = resolve_vars(env[name], env, (*stack, name))
            out.append(resolved)
        elif fallback is not None:
            out.append(resolve_vars(fallback, env, (*stack, name)))
        else:
            out.append(f"var({inner})")
        i = j
    return "".join(out)


def _eval_simple_calc(expr: str) -> str:
    """Evaluate simple numeric/percent calc() expressions like `calc(10% * 1)`."""
    e = expr.strip()
    m = re.fullmatch(r"([+-]?\d+(?:\.\d+)?)(%?)\s*\*\s*([+-]?\d+(?:\.\d+)?)(%?)", e)
    if m:
        a, ua, b, ub = float(m.group(1)), m.group(2), float(m.group(3)), m.group(4)
        unit = ua or ub
        return f"{a * b:g}{unit}"
    m = re.fullmatch(r"([+-]?\d+(?:\.\d+)?)(%?)\s*/\s*([+-]?\d+(?:\.\d+)?)", e)
    if m and float(m.group(3)) != 0.0:
        a, ua, b = float(m.group(1)), m.group(2), float(m.group(3))
        return f"{a / b:g}{ua}"
    return f"calc({expr})"


def resolve_calcs(value: str) -> str:
    """Iteratively collapse innermost simple calc(...) expressions."""
    pattern = re.compile(r"calc\(([^()]+)\)")
    prev = None
    cur = value
    while cur != prev:
        prev = cur
        cur = pattern.sub(lambda m: _eval_simple_calc(m.group(1)), cur)
    return cur


def _float(text: str) -> float:
    t = text.strip().lower()
    if t.endswith("deg"):
        t = t[:-3]
    return float(t)


def _percent(text: str, scale: float) -> float:
    t = text.strip()
    if t.endswith("%"):
        return _float(t[:-1]) / 100.0 * scale
    return _float(t)


def _hsl_to_rgb(hue: str, sat: str, light: str) -> tuple[float, float, float]:
    h = math.fmod(_float(hue), 360.0)
    if h < 0:
        h += 360.0
    s = max(0.0, min(1.0, _percent(sat, 1.0)))
    l = max(0.0, min(1.0, _percent(light, 1.0)))
    c = (1.0 - abs(2.0 * l - 1.0)) * s
    hp = h / 60.0
    x = c * (1.0 - abs(math.fmod(hp, 2.0) - 1.0))
    m = l - c / 2.0
    sector = int(hp) % 6
    rgb = [
        (c, x, 0.0),
        (x, c, 0.0),
        (0.0, c, x),
        (0.0, x, c),
        (x, 0.0, c),
        (c, 0.0, x),
    ][sector]
    return tuple((ch + m) * 255.0 for ch in rgb)


def _split_color_args(inner: str) -> tuple[list[str], str | None]:
    alpha = None
    if "/" in inner:
        inner, alpha = inner.split("/", 1)
        alpha = alpha.strip()
    parts = [p.strip() for p in (split_top_level(inner, ",") if "," in inner else inner.split()) if p.strip()]
    if alpha is None and len(parts) == 4:
        alpha = parts.pop()
    return parts, alpha


def _parse_color_mix_arg(arg: str) -> tuple[tuple[float, float, float, float], float | None] | None:
    """Parse `<color> [<percentage>]` or `<percentage> <color>` inside color-mix()."""
    tokens: list[str] = []
    depth = 0
    start = 0
    for idx, ch in enumerate(arg):
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth = max(0, depth - 1)
        elif ch.isspace() and depth == 0:
            if idx > start:
                tokens.append(arg[start:idx])
            start = idx + 1
    if start < len(arg):
        tokens.append(arg[start:])
    if not tokens:
        return None
    pct: float | None = None
    if len(tokens) == 2 and tokens[-1].endswith("%"):
        pct = float(tokens[-1][:-1])
        color_str = tokens[0]
    elif len(tokens) == 2 and tokens[0].endswith("%"):
        pct = float(tokens[0][:-1])
        color_str = tokens[1]
    elif len(tokens) == 1:
        color_str = tokens[0]
    else:
        return None
    rgba = parse_color_rgba(color_str)
    if rgba is None:
        return None
    return rgba, pct


def parse_color_rgba(value: str) -> tuple[float, float, float, float] | None:
    """Resolve a CSS color expression (including nested color-mix(in srgb, ...)) to (r, g, b, a)."""
    t = resolve_calcs(value.strip())
    low = t.lower()
    if low in NAMED_COLORS:
        return NAMED_COLORS[low]
    hm = HEX_RE.match(t)
    if hm:
        d = hm.group(1)
        if len(d) in (3, 4):
            d = "".join(ch * 2 for ch in d)
        if len(d) == 6:
            d += "FF"
        v = int(d, 16)
        return (
            float((v >> 24) & 0xFF),
            float((v >> 16) & 0xFF),
            float((v >> 8) & 0xFF),
            ((v & 0xFF) / 255.0),
        )
    if low.startswith("color-mix(") and t.endswith(")"):
        inner = t[len("color-mix(") : -1].strip()
        args = split_top_level(inner, ",")
        if len(args) != 3 or args[0].lower() != "in srgb":
            return None
        left = _parse_color_mix_arg(args[1])
        right = _parse_color_mix_arg(args[2])
        if left is None or right is None:
            return None
        (r1, g1, b1, a1), p1 = left
        (r2, g2, b2, a2), p2 = right
        if p1 is None and p2 is None:
            p1, p2 = 50.0, 50.0
        elif p1 is None:
            p1 = 100.0 - p2  # type: ignore[operator]
        elif p2 is None:
            p2 = 100.0 - p1
        total = p1 + p2
        if total <= 0.0:
            return None
        alpha_mult = 1.0 if total >= 100.0 else total / 100.0
        w1 = p1 / total
        w2 = p2 / total
        # CSS Color 5 premultiplied sRGB interpolation
        a_interp = a1 * w1 + a2 * w2
        if a_interp <= 1e-9:
            return (0.0, 0.0, 0.0, 0.0)
        r_out = (r1 * a1 * w1 + r2 * a2 * w2) / a_interp
        g_out = (g1 * a1 * w1 + g2 * a2 * w2) / a_interp
        b_out = (b1 * a1 * w1 + b2 * a2 * w2) / a_interp
        a_out = max(0.0, min(1.0, a_interp * alpha_mult))
        return (r_out, g_out, b_out, a_out)
    m = re.match(r"^(rgba?|hsla?)\((.*)\)$", t, re.IGNORECASE)
    if m:
        kind = m.group(1).lower()
        parts, alpha = _split_color_args(m.group(2))
        if len(parts) != 3:
            return None
        try:
            a = 1.0 if alpha is None else max(0.0, min(1.0, _percent(alpha, 1.0)))
            if kind.startswith("rgb"):
                r, g, b = (_percent(c, 255.0) for c in parts)
            else:
                r, g, b = _hsl_to_rgb(parts[0], parts[1], parts[2])
            return (r, g, b, a)
        except ValueError:
            return None
    m_srgb = re.match(r"^color\(\s*srgb\s+([^()]+)\)$", t, re.IGNORECASE)
    if m_srgb:
        parts, alpha = _split_color_args(m_srgb.group(1))
        if len(parts) != 3:
            return None
        try:
            a = 1.0 if alpha is None else max(0.0, min(1.0, _percent(alpha, 1.0)))
            r, g, b = (_percent(c, 1.0) * 255.0 for c in parts)
            return (r, g, b, a)
        except ValueError:
            return None
    return None


def collect_theme_tokens() -> dict[str, dict[str, tuple[str, int | None]]]:
    parsed_files = [(p, parse_css_rules(p.read_text(encoding="utf-8"))) for p in CSS_SOURCES]
    out: dict[str, dict[str, tuple[str, int | None]]] = {}
    for theme_name, active_selectors in THEMES:
        raw_env: dict[str, str] = {}
        # Apply matching `:root` / `.theme-*` blocks in stylesheet order (same (0,1,0) specificity).
        for _path, rules in parsed_files:
            for sels, props in rules:
                if any(s in active_selectors for s in sels):
                    raw_env.update(props)
        resolved_map: dict[str, tuple[str, int | None]] = {}
        for var_name in sorted(raw_env):
            resolved = resolve_calcs(resolve_vars(raw_env[var_name], raw_env))
            rgba = parse_color_rgba(resolved)
            resolved_map[var_name] = (resolved, rgba_to_u32(rgba) if rgba is not None else None)
        out[theme_name] = resolved_map
    return out


def render_rust(themes: dict[str, dict[str, tuple[str, int | None]]]) -> str:
    summary = ", ".join(f"{name} ({len(tokens)} tokens)" for name, tokens in themes.items())
    lines = [
        "// @generated by tools/client/codegen_tokens.py from fluxer_app source. Do not edit by hand.",
        f"// Modules: {summary}",
        "#![allow(dead_code)]",
        "",
        'pub const SOURCE_BUILD: &str = "source:fluxer_app";',
        "",
    ]
    for theme_name, tokens in themes.items():
        lines.append(f"pub mod {theme_name} {{")
        seen: dict[str, str] = {}
        for var_name, (val, rgba) in tokens.items():
            cname = const_name(var_name)
            if cname in seen and seen[cname] != var_name:
                raise ValueError(f"Constant name collision in {theme_name}: {cname} ({seen[cname]} vs {var_name})")
            seen[cname] = var_name
            lines.append(f'    pub const {cname}: &str = "{rust_str(val)}";')
            if rgba is not None:
                lines.append(f"    pub const {cname}_RGBA: u32 = 0x{rgba:08X};")
            lines.append("")
        lines.append("}")
        lines.append("")
    return "\n".join(lines)


def compare_with_existing(themes: dict[str, dict[str, tuple[str, int | None]]]) -> int:
    if not OUTPUT.is_file():
        print("No existing theme_tokens_generated.rs to compare against.")
        return 0
    text = OUTPUT.read_text(encoding="utf-8")
    existing: dict[str, dict[str, int]] = {}
    cur_mod: str | None = None
    for line in text.splitlines():
        m_mod = re.match(r"^pub mod (\w+) \{", line)
        if m_mod:
            cur_mod = m_mod.group(1)
            existing[cur_mod] = {}
        elif line.startswith("}"):
            cur_mod = None
        elif cur_mod:
            m_c = re.match(r"^\s+pub const ([A-Z0-9_]+)_RGBA: u32 = 0x([0-9A-Fa-f]{8});", line)
            if m_c:
                existing[cur_mod][m_c.group(1)] = int(m_c.group(2), 16)
    for mod in ("dark", "light"):
        if mod not in existing:
            continue
        gen_rgba = {const_name(k): v for k, (_, v) in themes[mod].items() if v is not None}
        exact = near = diff = missing = 0
        diffs: list[str] = []
        for k, old_v in sorted(existing[mod].items()):
            if k not in gen_rgba:
                missing += 1
                continue
            new_v = gen_rgba[k]
            if new_v == old_v:
                exact += 1
            else:
                deltas = [abs(((new_v >> s) & 0xFF) - ((old_v >> s) & 0xFF)) for s in (24, 16, 8, 0)]
                if max(deltas) <= 2:
                    near += 1
                else:
                    diff += 1
                    diffs.append(f"  {mod}::{k}: old=0x{old_v:08X} new=0x{new_v:08X} delta={deltas}")
        print(f"[{mod}] exact={exact} near(<=2)={near} diff(>2)={diff} only_in_old={missing} new_total={len(gen_rgba)}")
        for d in diffs[:25]:
            print(d)
    return 0


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Exit non-zero if generated file differs")
    parser.add_argument("--compare", action="store_true", help="Compare RGBA values against existing generated file")
    parser.add_argument("--no-refresh", action="store_true", help="Do not re-run fluxer_app tsx CSS generators")
    args = parser.parse_args(argv)

    if not args.no_refresh:
        refresh_upstream_css()
    themes = collect_theme_tokens()
    if args.compare:
        return compare_with_existing(themes)
    rendered = render_rust(themes)
    if args.check:
        if not OUTPUT.is_file() or OUTPUT.read_text(encoding="utf-8") != rendered:
            print(f"{OUTPUT.relative_to(REPO).as_posix()} is out of date. Run: python -I tools/client/codegen_tokens.py", file=sys.stderr)
            return 1
        print(f"tokens ok: {OUTPUT.relative_to(REPO).as_posix()}")
        return 0
    OUTPUT.write_text(rendered, encoding="utf-8", newline="\n")
    counts = ", ".join(f"{k}={len(v)}" for k, v in themes.items())
    print(f"wrote {OUTPUT.relative_to(REPO).as_posix()} ({counts})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
