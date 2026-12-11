#!/usr/bin/env python3
"""Standalone regression tests for tools/client/codegen_css.py."""

from __future__ import annotations

from decimal import Decimal
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import codegen_css as cg  # noqa: E402


class CodegenCssMathTests(unittest.TestCase):
    def test_unsupported_summary_counts_all_occurrences(self) -> None:
        items = {"a": [(".x", "color", "unsupported"), (".x", "color", "unsupported")],
                 "b": [(".y", "display", "unsupported")]}
        output = StringIO()
        with patch.object(cg, "generate", return_value=("", items)), redirect_stdout(output):
            self.assertEqual(cg.main(["--report-unsupported-summary"]), 0)
        self.assertIn("modules: 3\n  color: 2\n  display: 1\n", output.getvalue())

    def test_position_edges_and_ellipsis(self) -> None:
        def translate(prop: str, value: str) -> tuple[list[str], str | None]:
            return cg.translate_declaration(prop, value, value)

        self.assertEqual(translate("text-overflow", "ellipsis"), ([".text_ellipsis()"], None))
        self.assertEqual(translate("top", "-50%"), ([".top(gpui_kit::relative(-0.5))"], None))
        self.assertEqual(translate("inset-inline-start", "1rem"), ([".left(theme.rem(1.0))"], None))
        self.assertEqual(translate("inset-inline", "1px 2px"), ([".left(theme.scaled_px(1.0))", ".right(theme.scaled_px(2.0))"], None))
        for value, expected in (("1px", (1, 1, 1, 1)), ("1px 2px", (1, 2, 1, 2)),
                                ("1px 2px 3px", (1, 2, 3, 2)), ("1px 2px 3px 4px", (1, 2, 3, 4))):
            self.assertEqual(translate("inset", value), ([f".{edge}(theme.scaled_px({n}.0))" for edge, n in zip(("top", "right", "bottom", "left"), expected)], None))
        for prop, value in (("inset", "1px auto"), ("inset-inline", "1px 2px 3px"), ("right", "var(--x)"), ("text-overflow", "clip")):
            self.assertIsNotNone(translate(prop, value)[1])

    def test_flex_align_typography_auto_and_overflow(self) -> None:
        def translate(prop: str, value: str) -> tuple[list[str], str | None]:
            return cg.translate_declaration(prop, value, value)

        self.assertEqual(translate("align-items", "stretch"), ([".items_stretch()"], None))
        self.assertEqual(translate("align-self", "center"), ([".self_center()"], None))
        self.assertEqual(translate("align-self", "flex-start"), ([".self_start()"], None))
        self.assertEqual(translate("flex", "0 1 auto"), ([".flex_initial()"], None))
        self.assertEqual(translate("flex", "0 0 1.5rem"), ([".flex_none()", ".flex_basis(theme.rem(1.5))"], None))
        self.assertEqual(translate("line-height", "1.4"), ([".line_height(gpui_kit::relative(1.4))"], None))
        self.assertEqual(translate("font-style", "italic"), ([".italic()"], None))
        self.assertEqual(translate("font-style", "normal"), ([".not_italic()"], None))
        self.assertEqual(translate("width", "auto"), ([".w_auto()"], None))
        self.assertEqual(translate("height", "auto"), ([".h_auto()"], None))
        self.assertEqual(translate("min-width", "auto"), ([".min_w(gpui_kit::auto())"], None))
        self.assertEqual(translate("min-height", "auto"), ([".min_h(gpui_kit::auto())"], None))
        self.assertEqual(translate("margin-inline-start", "auto"), ([".ml_auto()"], None))
        self.assertEqual(translate("overflow-x", "hidden"), ([".overflow_x_hidden()"], None))
        self.assertEqual(translate("overflow-y", "hidden"), ([".overflow_y_hidden()"], None))
        for prop, value in (("padding-left", "auto"), ("max-width", "auto"), ("overflow-y", "auto"), ("flex", "0 0 auto 1px")):
            self.assertIsNotNone(translate(prop, value)[1])

    def test_eval_length_basic_and_units(self) -> None:
        self.assertEqual(cg.eval_length("0"), (Decimal("0"), None))
        self.assertEqual(cg.eval_length("0px"), (Decimal("0"), "px"))
        self.assertEqual(cg.eval_length("1.5rem"), (Decimal("1.5"), "rem"))
        self.assertEqual(cg.eval_length("-0.5rem"), (Decimal("-0.5"), "rem"))
        self.assertEqual(cg.eval_length("calc(0.5rem * -1)"), (Decimal("-0.5"), "rem"))
        self.assertEqual(cg.eval_length("calc((1.5rem - 1.25rem) / 2 - 0.0625rem)"), (Decimal("0.0625"), "rem"))

    def test_eval_length_min_max_and_mixed_units(self) -> None:
        self.assertEqual(cg.eval_length("max(0px, calc((2.5rem - 2rem) / 2))"), (Decimal("0.25"), "rem"))
        self.assertEqual(cg.eval_length("max(0px, calc(1rem - 0px))"), (Decimal("1"), "rem"))
        self.assertEqual(cg.eval_length("min(0.375rem, 1rem)"), (Decimal("0.375"), "rem"))
        self.assertEqual(cg.eval_length("calc(1rem - 4px)"), (Decimal("0.75"), "rem"))

    def test_eval_length_rejects_dynamic_or_invalid(self) -> None:
        for bad in ("50%", "100vw", "calc(100% - 1rem)", "min(14rem, 35vw)", "calc(1rem / 0)", "calc(1rem * 1rem)", "var(--x)"):
            self.assertIsNone(cg.eval_length(bad), msg=bad)

    def test_length_expr_and_scalar(self) -> None:
        self.assertEqual(cg.length_expr("calc(-1 * 0px)"), "gpui_kit::px(0.0)")
        self.assertEqual(cg.length_expr("max(0rem, calc((3.625rem - 2rem) / 2))"), "theme.rem(0.8125)")
        self.assertEqual(cg.scalar("calc(0.5rem + 4px)", "padding"), Decimal("12"))
        self.assertIsNone(cg.length_expr("2"))

    def test_global_dimension_tokens_resolve_computed_vars(self) -> None:
        tokens = cg.load_global_dimension_tokens()
        self.assertEqual(tokens.get("--user-area-padding-y"), "0.8125rem")
        self.assertEqual(tokens.get("--user-area-avatar-lead"), "0.875rem")
        self.assertEqual(tokens.get("--textarea-content-offset"), "0.3125rem")
        self.assertEqual(tokens.get("--textarea-side-button-padding"), "0.25rem")
        self.assertEqual(tokens.get("--composer-box-padding-inline"), "0.625rem")

    def test_palette_token_color_mapping(self) -> None:
        self.assertEqual(cg.color_expr("var(--guild-list-foreground)"), "theme.guild_list_foreground")
        selected = cg.color_expr("var(--surface-interactive-selected-color)")
        self.assertIsNotNone(selected)
        self.assertIn("super::palette_rgba(theme,", selected or "")
        self.assertIn("dark::SURFACE_INTERACTIVE_SELECTED_COLOR_RGBA", selected or "")
        self.assertIn("light::SURFACE_INTERACTIVE_SELECTED_COLOR_RGBA", selected or "")
        self.assertIn("coal::SURFACE_INTERACTIVE_SELECTED_COLOR_RGBA", selected or "")
        self.assertIn("dark_legacy::SURFACE_INTERACTIVE_SELECTED_COLOR_RGBA", selected or "")
        mixed = cg.color_expr("color-mix(in srgb, var(--surface-interactive-selected-bg) 35%, transparent)")
        self.assertIsNotNone(mixed)
        self.assertTrue((mixed or "").endswith(".opacity(0.35)"))


if __name__ == "__main__":
    unittest.main()
