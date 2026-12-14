"""Regression tests for the offline parity reports and headless audit gate."""

from contextlib import redirect_stderr
from io import StringIO
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import audit
import parity


class ParityTests(unittest.TestCase):
    def test_incomplete_cargo_runs_never_pass(self):
        tests = {name for _, name in audit.SCREEN_CONTRACTS.values() if name}
        lines = [f"test tests_layout_audit::{name} ... ok\n" for name in sorted(tests)]
        with patch.object(audit.subprocess, "run") as run, redirect_stderr(StringIO()):
            for code, output in [(101, ""), (0, "running 0 tests"), (0, "".join(lines[1:])), (101, "".join(lines))]:
                run.return_value = subprocess.CompletedProcess([], code, output, "")
                with self.assertRaises(SystemExit):
                    audit.run_headless_tests()
            run.return_value = subprocess.CompletedProcess([], 101, "".join(lines).replace("... ok", "... FAILED", 1), "")
            self.assertEqual(list(audit.run_headless_tests().values()).count(False), 1)

    def test_direct_control_mapping(self):
        tsx = """switch (item.id) {
            case 'empty': return <Empty />;
            case 'active': return <Active />;
            case 'elsewhere': return <Other />;
            default: return null;
        }"""
        rust = """fn rows() { let rows = vec![
            AdvRow::switch("empty", "A", "B", false, |_, _, _, _| {}).hidden(),
            AdvRow::switch("active", "C", "D", enabled, |v, x, _, _| v.set(x)),
            AdvRow::configure("extra", "E", "F", "tag", Kind::Extra),
        ]; }"""
        rows = {row["id"]: row for row in parity.actions(tsx, rust)}
        self.assertTrue(rows["empty"]["hidden"])
        self.assertEqual({key: row["status"] for key, row in rows.items()}, {
            "empty": "empty", "active": "unverified", "elsewhere": "tsx-only", "extra": "rust-only",
        })

    def test_geometry_ignores_text_and_rejects_ambiguous_elements(self):
        web = {"viewport": [1280, 768], "elements": [{"flx": "panel", "rect": [1, 2, 30, 40], "text": "Web"}]}
        panel = {"flx": "panel", "rect": [1, 34, 30, 40], "text": "Rust"}
        native = {"viewport": [1280, 800], "elements": [panel]}
        with self.assertRaises(ValueError):
            parity.layout(web, native, ["panel"], 0)
        self.assertEqual(parity.layout(web, native, ["panel"], 32)[0]["status"], "equal")
        panel["rect"][1] += 1
        self.assertEqual(parity.layout(web, native, ["panel"], 32)[0]["delta_xywh"], [0, 1, 0, 0])
        native["elements"].append(panel)
        rows = parity.layout(web, native, ["panel", "absent"], 32)
        self.assertEqual([row["status"] for row in rows], ["missing", "ambiguous"])
        panel["rect"][2] = float("nan")
        with self.assertRaises(ValueError):
            parity.layout(web, native, ["panel"], 32)


if __name__ == "__main__":
    unittest.main()
