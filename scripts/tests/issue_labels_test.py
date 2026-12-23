"""Tests for the command line of scripts/issue_labels.py. No test contacts GitHub.

Run: python3 -I -m unittest discover -s scripts/tests -p '*_test.py'
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "issue_labels.py"
HOLD = "status:blocked-failure"


def load_module():
    """Import scripts/issue_labels.py by path (the tests run under `python3 -I`)."""
    spec = importlib.util.spec_from_file_location("issue_labels_under_test", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


MOD = load_module()


class CommandLine(unittest.TestCase):
    def run_main(self, *argv: str) -> tuple[object, list[list[str]]]:
        """Run the script on an issue labelled `HOLD`; return (exit status, label lists written)."""
        writes: list[list[str]] = []

        def fake_api(args, stdin=None):
            if "PUT" in args:
                writes.append(json.loads(stdin)["labels"])
                return [{"name": name} for name in writes[-1]]
            return [{"name": HOLD}]

        sink = io.StringIO()
        with (
            mock.patch.object(MOD, "gh_api", fake_api),
            contextlib.redirect_stdout(sink),
            contextlib.redirect_stderr(sink),
        ):
            try:
                status: object = MOD.main(list(argv))
            except SystemExit as error:
                status = error.code
        return status, writes

    def test_unknown_options_are_rejected_without_a_write(self):
        for argv in (
            ("100", "+x", "--dry-run"),
            ("100", "+x", f"--skip-if={HOLD}"),
            ("100", "+x", "--repo=o/r"),
            ("100", "+x", "--skip-if", "other", "--dry-run"),
        ):
            with self.subTest(argv=argv):
                self.assertEqual(self.run_main(*argv), (2, []))

    def test_skip_if_without_a_label_is_rejected_without_a_write(self):
        for argv in (
            ("100", "+x", "--skip-if"),
            ("100", "+x", "--skip-if", ""),
            ("100", "+x", "--skip-if", "--repo", "o/r"),
            ("100", "+x", "--skip-if", "other", "--skip-if"),
        ):
            with self.subTest(argv=argv):
                self.assertEqual(self.run_main(*argv), (2, []))

    def test_documented_forms_still_work(self):
        self.assertEqual(self.run_main("100", "+x", f"-{HOLD}"), (0, [["x"]]))
        self.assertEqual(self.run_main("100", "+x", "--skip-if", HOLD), (0, []))
        self.assertEqual(
            self.run_main("100", "+x", "--skip-if", "other", "--repo", "o/r"), (0, [[HOLD, "x"]])
        )


if __name__ == "__main__":
    unittest.main()
