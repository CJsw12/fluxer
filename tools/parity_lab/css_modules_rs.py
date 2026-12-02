"""Generate Rust dimensions from the official shared component CSS modules."""

import argparse
from decimal import Decimal
from pathlib import Path
import re
import sys


REPO = Path(__file__).resolve().parents[2]
APP = REPO / "fluxer_app/src"
OUTPUT = REPO / "fluxer_client/theme/src/css_generated.rs"
MODULES = {
    "tooltip": "features/ui/tooltip/Tooltip.module.css",
    "button": "features/ui/button/Button.module.css",
    "modal": "features/app/components/dialogs/Modal.module.css",
    "form_switch": "features/ui/components/form/FormSwitch.module.css",
    "checkbox": "features/ui/checkbox/Checkbox.module.css",
    "radio_group": "features/ui/radio_group/RadioGroup.module.css",
    "slider": "features/ui/components/Slider.module.css",
    "form_combobox": "features/ui/components/form/FormCombobox.module.css",
}
INHERITED_SELECTORS = {
    "tooltip": ".tooltip",
    "radio_group": ".group",
    "slider": ".slider",
    "form_combobox": ".listScroller",
}
NUMBER = r"[+-]?(?:\d+(?:\.\d+)?|\.\d+)"
PROPERTY = re.compile(
    r"(?:(?:(?:min|max)-)?(?:width|height)|(?:padding|margin)(?:-[a-z-]+)?|"
    r"(?:row-|column-)?gap|border(?:-[a-z-]+)?-(?:width|radius)|"
    r"font-size|font-weight|line-height|letter-spacing)"
)
BORDER = re.compile(r"border(?:-(?:top|right|bottom|left|block|inline)(?:-(?:start|end))?)?")
TOKEN = re.compile(r""" "(?:\\.|[^"\\])*" | '(?:\\.|[^'\\])*' | [()[\]{};,]|\s+ """, re.X)


def separators(source, delimiters):
    """Find separators outside CSS functions, attribute selectors and strings."""
    depth = 0
    for match in TOKEN.finditer(source):
        token = match[0]
        if token in ("(", "["):
            depth += 1
        elif token in (")", "]"):
            depth -= 1
        elif depth == 0 and (token in delimiters or (token.isspace() and " " in delimiters)):
            yield match


def split(source, delimiters):
    start = 0
    for match in separators(source, delimiters):
        yield source[start:match.start()].strip()
        start = match.end()
    yield source[start:].strip()


def rules(source):
    """Read flat class rules and grouping at-rules used by the pilot modules."""
    # shortcut: flat style rules only, add nesting support before expanding to nested modules.
    source = re.sub(r"/\*.*?\*/", "", source, flags=re.S)
    stack = []
    start = 0
    for match in separators(source, "{};"):
        token = match[0]
        if token == "{" or (token == ";" and not stack):
            if token == "{":
                stack.append((" ".join(source[start:match.start()].split()), match.end()))
            start = match.end()
        elif token == "}":
            selector, body = stack.pop()
            if not selector.startswith("@"):
                context = tuple(header for header, _ in stack)
                decls = dict(
                    (key.strip(), " ".join(value.split()))
                    for item in split(source[body:match.start()], ";")
                    for key, colon, value in [item.partition(":")]
                    if colon
                )
                yield context, selector, decls
            start = match.end()
    if stack:
        raise ValueError("unclosed CSS rule")


def custom_properties(declarations):
    return {prop: value for prop, value in declarations.items() if prop.startswith("--")}


def substitute(value, tokens, active=()):
    """Resolve var() recursively, using its CSS fallback if the variable is missing."""
    pattern = re.compile(r"var\(\s*(--[\w-]+)\s*(?:,\s*((?:[^()]|\([^()]*\))*))?\)")

    def replace(match):
        name, fallback = match.groups()
        if name in tokens and name not in active:
            resolved = substitute(tokens[name], tokens, (*active, name))
            if "var(" not in resolved:
                return resolved
        return substitute(fallback, tokens, active) if fallback is not None else match[0]

    return pattern.sub(replace, value)


def scalar(value, prop):
    match = re.fullmatch(rf"({NUMBER})(px|rem)?", value)
    if match:
        number, unit = match.groups()
        result = Decimal(number)
        if unit == "rem":
            return result * 16
        if unit == "px" or result == 0 or prop == "font-weight":
            return result
    # Only scale absolute lengths with a unitless factor. Preserve viewport math below.
    calc = re.fullmatch(rf"calc\(\s*({NUMBER})\s*\*\s*(.*?)\s*\)", value)
    if calc and (length := scalar(calc[2], prop)) is not None:
        return Decimal(calc[1]) * length
    calc = re.fullmatch(rf"calc\(\s*(.*?)\s*/\s*({NUMBER})\s*\)", value)
    if calc and Decimal(calc[2]) and (length := scalar(calc[1], prop)) is not None:
        return length / Decimal(calc[2])
    return None


def dimensions(prop, value):
    parts = list(split(value, " "))
    if BORDER.fullmatch(prop):
        for part in parts:
            if (width := scalar(part, prop)) is not None:
                return {f"{prop}-width": width}
        return {}
    values = [scalar(part, prop) for part in parts]
    if any(n is None for n in values):
        return {}
    if len(values) == 1:
        return {prop: values[0]}
    if prop in ("padding", "margin", "border-width", "border-radius") and 2 <= len(values) <= 4:
        if len(values) == 2:
            values *= 2
        if len(values) == 3:
            values.append(values[1])
        names = {
            "border-radius": [f"border-{corner}-radius" for corner in
                              ("top-left", "top-right", "bottom-right", "bottom-left")],
            "border-width": [f"border-{side}-width" for side in ("top", "right", "bottom", "left")],
        }
        sides = names.get(prop, [f"{prop}-{side}" for side in ("top", "right", "bottom", "left")])
        return dict(zip(sides, values))
    if len(values) == 2 and prop.endswith(("-block", "-inline")):
        return dict(zip((f"{prop}-start", f"{prop}-end"), values))
    if prop == "gap" and len(values) == 2:
        return dict(zip(("row-gap", "column-gap"), values))
    return {}


def identifier(text):
    text = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", text)
    return re.sub(r"[^a-zA-Z0-9]+", "_", text).strip("_").upper()


def generate_module(source, root_tokens, inherited_selector=None):
    stylesheet = list(rules(source))
    inherited = {
        prop: value
        for context, selector, declarations in stylesheet
        if not context and selector == inherited_selector
        for prop, value in custom_properties(declarations).items()
    }
    constants = {}
    unresolved = set()
    for context, selectors, declarations in stylesheet:
        tokens = root_tokens | inherited | custom_properties(declarations)
        for selector in split(selectors, ","):
            if not selector or "." not in selector:
                continue
            origin = " ".join((*context, selector))
            for prop, raw in declarations.items():
                if not (PROPERTY.fullmatch(prop) or BORDER.fullmatch(prop)):
                    continue
                value = substitute(raw.removesuffix("!important").strip(), tokens)
                resolved = dimensions(prop, value)
                if not resolved:
                    unresolved.add(f"{origin} {{ {prop}: {raw}; }}")
                for name, number in resolved.items():
                    key = identifier(f"{origin} {name}")
                    owner = (origin, name)
                    if key in constants and constants[key][0] != owner:
                        raise ValueError(f"CSS name collision for {key}: {constants[key][0]} and {owner}")
                    constants[key] = owner, number
    return constants, unresolved


def generate():
    root = {
        prop: value
        for context, selector, declarations in rules((APP / "app/globals.css").read_text(encoding="utf-8"))
        if not context and selector == ":root"
        for prop, value in custom_properties(declarations).items()
    }
    lines = [
        "// @generated by tools/parity_lab/css_modules_rs.py. Do not edit.",
        "// Absolute lengths use CSS pixels at the default 16px root font size.",
        "// Dynamic or unsupported values are listed under their source selectors.",
        "#![allow(dead_code)]",
    ]
    for module, path in MODULES.items():
        constants, unresolved = generate_module(
            (APP / path).read_text(encoding="utf-8"), root, INHERITED_SELECTORS.get(module),
        )
        if not constants:
            raise ValueError(f"No dimensions found in {path}")
        lines.extend(("", f"// {path}", f"pub mod {module} {{"))
        for key, (_, number) in sorted(constants.items()):
            literal = format(number.normalize(), "f")
            if "." not in literal:
                literal += ".0"
            lines.append(f"    pub const {key}: f32 = {literal};")
        for item in sorted(unresolved):
            lines.append(f"    // Unresolved: {item}")
        lines.append("}")
    return "\n".join(lines) + "\n"


def selftest():
    sample = """
    /* width: 99px; */
    .tip { --size: 0.5rem; --half: calc(var(--size) / 2); width: var(--size); }
    .tip:not(.left, .right), .other {
        padding: var(--size) var(--space);
        margin-left: calc(-1 * var(--half));
        border: var(--size) solid var(--color);
        min-width: var(--missing, var(--space));
        max-width: min(20rem, 100%);
    }
    @media (min-width: 800px) { .tip { width: 2rem; } }
    """
    constants, unresolved = generate_module(sample, {"--space": "2px"}, ".tip")
    assert constants["TIP_WIDTH"][1] == 8
    assert constants["TIP_NOT_LEFT_RIGHT_PADDING_TOP"][1] == 8
    assert constants["OTHER_PADDING_RIGHT"][1] == 2
    assert constants["OTHER_MARGIN_LEFT"][1] == -4
    assert constants["OTHER_BORDER_WIDTH"][1] == 8
    assert constants["OTHER_MIN_WIDTH"][1] == 2
    assert constants["MEDIA_MIN_WIDTH_800PX_TIP_WIDTH"][1] == 32
    assert ".other { max-width: min(20rem, 100%); }" in unresolved
    assert substitute("var(--cycle, 4px)", {"--cycle": "var(--cycle)"}) == "4px"
    assert generate() == generate()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="fail if the generated Rust file differs")
    mode.add_argument("--selftest", action="store_true", help="run parser and determinism checks")
    args = parser.parse_args()
    if args.selftest:
        selftest()
        print("CSS module generator selftest passed")
        return 0
    output = generate().encode("utf-8")
    if args.check:
        if not OUTPUT.is_file() or OUTPUT.read_bytes().replace(b"\r\n", b"\n") != output:
            print("CSS dimensions changed. Run python -I tools/parity_lab/css_modules_rs.py", file=sys.stderr)
            return 1
        print("CSS module dimensions are current")
    else:
        OUTPUT.write_bytes(output)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
