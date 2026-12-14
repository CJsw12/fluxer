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

    def test_grid_shadow_logical_and_nested_var_rules(self) -> None:
        def translate(prop: str, value: str) -> tuple[list[str], str | None]:
            return cg.translate_declaration(prop, value, value)

        self.assertEqual(translate("display", "grid"), ([".grid()"], None))
        self.assertEqual(translate("grid-template-columns", "repeat(3, 1fr)"), ([".grid_cols(3)"], None))
        self.assertEqual(translate("grid-template-columns", "1fr auto"), ([".grid_cols(2)"], None))
        self.assertEqual(translate("grid-template-rows", "auto 1fr"), ([".grid_rows(2)"], None))
        self.assertEqual(translate("grid-column", "2"), ([".col_start(2)"], None))
        self.assertEqual(translate("grid-column", "1 / -1"), ([".col_span_full()"], None))
        self.assertEqual(translate("grid-column", "span 2"), ([".col_span(2)"], None))
        self.assertEqual(translate("visibility", "hidden"), ([".invisible()"], None))
        self.assertEqual(translate("min-inline-size", "10rem"), ([".min_w(theme.rem(10.0))"], None))
        self.assertEqual(translate("border-start-start-radius", "0.25rem"), ([".rounded_tl(theme.rem(0.25))"], None))
        self.assertEqual(translate("border-width", "0"), ([".border(gpui_kit::px(0.0))"], None))
        self.assertEqual(translate("border-inline-start", "none"), ([".border_l(gpui_kit::px(0.0))"], None))
        self.assertEqual(translate("margin", "0 auto"), ([".my(gpui_kit::px(0.0))", ".mx_auto()"], None))
        self.assertEqual(translate("margin-inline", "auto"), ([".mx_auto()"], None))
        self.assertEqual(translate("text-decoration-line", "underline"), ([".underline()"], None))
        self.assertEqual(translate("position", "fixed"), ([".absolute()"], None))
        self.assertEqual(translate("box-shadow", "none"), ([".shadow(vec![])"], None))
        sh_calls, sh_err = translate("box-shadow", "0 0.5rem 1rem rgba(0, 0, 0, 0.24)")
        self.assertIsNone(sh_err)
        self.assertEqual(len(sh_calls), 1)
        self.assertIn("gpui_kit::BoxShadow", sh_calls[0])
        self.assertIn("theme.rem(0.5)", sh_calls[0])
        self.assertIn("theme.rem(1.0)", sh_calls[0])
        self.assertEqual(cg.color_expr("var(--unknown-color, rgba(0, 0, 0, 0.5))"), "crate::rgba_u32(0x00000080)")
        resolved_env = cg.substitute("max(0.375rem, env(safe-area-inset-left, 0px))", {})
        self.assertEqual(cg.length_expr(resolved_env), "theme.rem(0.375)")

    def test_hsla_linear_gradient_grid_areas_and_defaults(self) -> None:
        self.assertEqual(cg.color_expr("hsl(0deg 0% 0%)"), "gpui_kit::hsla(0.0, 0.0, 0.0, 1.0)")
        self.assertEqual(cg.color_expr("hsla(180, 50%, 50%, 0.5)"), "gpui_kit::hsla(0.5, 0.5, 0.5, 0.5)")
        grad_calls, grad_err = cg.translate_declaration(
            "background",
            "linear-gradient(90deg, #5865f2, #ffffff)",
            "linear-gradient(90deg, #5865f2, #ffffff)",
        )
        self.assertIsNone(grad_err)
        self.assertIn("gpui_kit::linear_gradient(90.0", grad_calls[0])
        # Multi-layer backgrounds must remain unsupported so trailing layers are never silently dropped
        multi_calls, multi_err = cg.translate_declaration(
            "background",
            "linear-gradient(180deg, rgba(255, 255, 255, 0.96), rgba(245, 246, 248, 0.92)), #ffffff",
            "linear-gradient(180deg, rgba(255, 255, 255, 0.96), rgba(245, 246, 248, 0.92)), #ffffff",
        )
        self.assertEqual(multi_calls, [])
        self.assertIsNotNone(multi_err)
        self.assertIn("unsupported background:", multi_err)

        areas = cg._parse_grid_template_areas('"header header" "main sidebar" "footer footer"')
        self.assertEqual(areas["header"], (1, 2, 1, 1))
        self.assertEqual(areas["sidebar"], (2, 1, 2, 1))
        # Non-rectangular or jagged grid-template-areas must be rejected
        self.assertEqual(cg._parse_grid_template_areas('"a a" "a b"'), {})
        self.assertEqual(cg._parse_grid_template_areas('"a b" "a"'), {})
        self.assertEqual(
            cg.translate_declaration("grid-area", "header", "header", grid_areas=areas),
            ([".col_start(1)", ".row_start(1)", ".col_span(2)"], None),
        )
        self.assertEqual(
            cg.translate_declaration(
                "grid-area",
                "content",
                "content",
                grid_areas={},
                ambiguous_grid_areas={"content"},
            ),
            ([], "ambiguous grid-area:content"),
        )
        self.assertEqual(
            cg.translate_declaration("flex", "1 0 auto", "1 0 auto"),
            ([".flex_grow(1.0)", ".flex_shrink_0()", ".flex_basis(gpui_kit::auto())"], None),
        )
        self.assertEqual(cg.translate_declaration("overflow", "visible", "visible"), ([], None))
        self.assertEqual(cg.translate_declaration("color", "inherit", "inherit"), ([], None))
        self.assertEqual(
            cg.translate_declaration("max-width", "min(24rem, 100%)", "min(24rem, 100%)"),
            ([".max_w(theme.rem(24.0))"], None),
        )

    def test_line_height_inheritance_and_safe_area_tokens(self) -> None:
        tokens = cg.load_global_dimension_tokens()
        for key in (
            "--safe-area-inset-inline-start",
            "--safe-area-inset-inline-end",
            "--safe-area-inset-top",
            "--safe-area-inset-bottom",
        ):
            self.assertEqual(tokens.get(key), "0px")

        _, _, style_fns, _ = cg.process_module(
            "account_security_card",
            cg.MODULES["account_security_card"],
            tokens,
        )
        # `.rowLabel` sets font-size without line-height -> must NOT emit `.line_height(...)`
        # so an explicit parent line-height (or root 1.5) is preserved.
        self.assertIn(".text_size(theme.rem(0.875))", style_fns["apply_row_label"])
        self.assertFalse(any(c.startswith(".line_height(") for c in style_fns["apply_row_label"]))
        # `.title` sets explicit line-height: 1.3
        self.assertIn(".line_height(gpui_kit::relative(1.3))", style_fns["apply_title"])

        # Child font-size rules under explicit parent line-height must preserve parent line-height
        _, _, badge_fns, _ = cg.process_module("live_badge", cg.MODULES["live_badge"], tokens)
        self.assertIn(".line_height(gpui_kit::relative(1.0))", badge_fns["apply_live_badge"])
        self.assertFalse(any(c.startswith(".line_height(") for c in badge_fns["apply_live_badge_on_voice_tile"]))

        _, _, profile_fns, _ = cg.process_module(
            "profile_card_user_info",
            cg.MODULES["profile_card_user_info"],
            tokens,
        )
        self.assertIn(".line_height(theme.rem(1.125))", profile_fns["apply_username_row"])
        self.assertFalse(any(c.startswith(".line_height(") for c in profile_fns["apply_pronouns"]))

    def test_multilayer_backgrounds_and_ambiguous_grid_areas_stay_reported(self) -> None:
        tokens = cg.load_global_dimension_tokens()

        # Multi-layer backgrounds in slider and screen_share_picker_modal stay in unsupported report
        _, _, slider_fns, slider_unsup = cg.process_module("slider", cg.MODULES["slider"], tokens)
        self.assertFalse(any("linear_gradient(" in c for c in slider_fns.get("apply_grabber", [])))
        self.assertTrue(
            any(sel == ".grabber" and prop == "background" for sel, prop, _ in slider_unsup),
            f"Expected .grabber multi-layer background to remain unsupported: {slider_unsup}",
        )

        _, _, share_fns, share_unsup = cg.process_module(
            "screen_share_picker_modal",
            cg.MODULES["screen_share_picker_modal"],
            tokens,
        )
        self.assertFalse(any("linear_gradient(" in c for c in share_fns.get("apply_download_cta", [])))
        self.assertTrue(
            any(sel == ".downloadCta" and prop == "background" for sel, prop, _ in share_unsup),
            f"Expected .downloadCta multi-layer background to remain unsupported: {share_unsup}",
        )

        # Unique grid areas in voice_call_view still translate cleanly
        _, _, voice_fns, voice_unsup = cg.process_module(
            "voice_call_view",
            cg.MODULES["voice_call_view"],
            tokens,
        )
        self.assertIn(".col_start(1)", voice_fns["apply_voice_header"])
        self.assertIn(".row_start(1)", voice_fns["apply_voice_header"])
        self.assertFalse(any("ambiguous" in reason for _, _, reason in voice_unsup))

        # Ambiguous grid areas across message variants stay visible in the report and emit no wrong placement
        _, _, msg_fns, msg_unsup = cg.process_module("message", cg.MODULES["message"], tokens)
        self.assertFalse(any(c.startswith(".col_start(") for c in msg_fns.get("apply_message_avatar", [])))
        self.assertFalse(any(c.startswith(".row_start(") for c in msg_fns.get("apply_container", [])))
        self.assertTrue(
            any(sel == ".messageAvatar" and "ambiguous grid-area:avatar" in reason for sel, _, reason in msg_unsup),
            f"Expected ambiguous grid-area:avatar in message report: {msg_unsup}",
        )
        self.assertTrue(
            any(sel == ".container" and "ambiguous grid-area:container" in reason for sel, _, reason in msg_unsup),
            f"Expected ambiguous grid-area:container in message report: {msg_unsup}",
        )


if __name__ == "__main__":
    unittest.main()
