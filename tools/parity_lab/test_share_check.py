import contextlib
import io
import sys
import unittest
from pathlib import Path
from unittest.mock import call, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import share_check as share


class RustSourceSelectionTests(unittest.TestCase):
    def run_picker(self, title, card_titles, *, picker_open=True, tab_ok=True):
        picker = [{"flx": share.FLX_PICKER_MODAL}] if picker_open else []
        cards = [{"flx": share.FLX_PICKER_SOURCE, "text": text} for text in card_titles]
        with (
            patch.object(share, "inspect_elements", side_effect=[picker, cards]),
            patch.object(share.time, "sleep"),
            patch.object(share.rp, "send", side_effect=[{"ok": tab_ok}, {"ok": True}]) as send,
        ):
            result = share.pick_rust_source(title)
            return result["go_live"]["ok"], send.call_args_list

    def test_exact_window_clicks_the_matching_card(self):
        ok, clicks = self.run_picker("Test pattern", ["Other window", "Test pattern"])
        self.assertTrue(ok)
        self.assertEqual(clicks, [
            call("probe_click", flx=share.FLX_PICKER_APPLICATIONS_TAB),
            call("probe_click", flx=share.FLX_PICKER_SOURCE, index=1),
        ])

    def test_missing_or_ambiguous_title_never_clicks_a_source(self):
        for cards in (["Test pattern preview"], ["Test pattern", "Test pattern"]):
            with self.subTest(cards=cards):
                ok, clicks = self.run_picker("Test pattern", cards)
                self.assertFalse(ok)
                self.assertEqual(clicks, [call("probe_click", flx=share.FLX_PICKER_APPLICATIONS_TAB)])

    def test_picker_and_tab_must_open_before_clicking_a_source(self):
        ok, clicks = self.run_picker("Test pattern", ["Test pattern"], picker_open=False)
        self.assertFalse(ok)
        self.assertEqual(clicks, [])
        ok, clicks = self.run_picker("Test pattern", ["Test pattern"], tab_ok=False)
        self.assertFalse(ok)
        self.assertEqual(clicks, [call("probe_click", flx=share.FLX_PICKER_APPLICATIONS_TAB)])

    def test_default_selects_first_screen(self):
        ok, clicks = self.run_picker(None, ["Screen 1", "Screen 2"])
        self.assertTrue(ok)
        self.assertEqual(clicks, [
            call("probe_click", flx=share.FLX_PICKER_TAB, index=1),
            call("probe_click", flx=share.FLX_PICKER_SOURCE, index=0),
        ])

    def test_blank_window_title_is_invalid(self):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            share.parse_args(["--guild", "1", "--channel", "2", "--out", "out", "--rust-window", " "])


class RustShareStopTests(unittest.TestCase):
    def test_click_acknowledgment_without_confirmed_stop_does_not_pass(self):
        for state, expected in (
            ({"ok": True, "voice": {"stream": {"self_stream": False}}}, True),
            ({"ok": True, "voice": {"stream": {"self_stream": True}}}, False),
            ({"ok": False}, False),
            ({"ok": True}, False),
        ):
            with (
                self.subTest(state=state),
                patch.object(share, "click_share_button", return_value={"ok": True}),
                patch.object(share.time, "sleep"),
                patch.object(share.rp, "send", return_value=state),
            ):
                self.assertIs(share.stop_rust_share()["ok"], expected)


if __name__ == "__main__":
    unittest.main()
