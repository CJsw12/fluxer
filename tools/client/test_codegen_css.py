#!/usr/bin/env python3
"""Standalone regression tests for tools/client/codegen_css.py."""

from __future__ import annotations

from decimal import Decimal
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import codegen_css as cg  # noqa: E402


class CodegenCssMathTests(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
