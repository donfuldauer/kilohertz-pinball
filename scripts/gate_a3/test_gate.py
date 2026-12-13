"""Fail-closed evidence checks independent of a GPU or a long soak."""
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

from run import Gate, ROOT, TABLES, check_latency, check_set


class Evidence(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.out = Path(temp.name)

    def test_failed_child_cannot_leave_a_pass(self):
        gate = Gate(self.out)
        with self.assertRaisesRegex(ValueError, "exit 37"):
            gate.run("broken", [sys.executable, "-I", "-c", "raise SystemExit(37)"])
        status = json.loads((self.out / "verdict.json").read_text())
        self.assertEqual(status["verdict"], "FAIL")
        self.assertEqual(status["steps"][-1]["exit"], 37)

    def test_missing_and_truncated_screenshots(self):
        with self.assertRaises(FileNotFoundError):
            check_set(self.out)
        folder = self.out / TABLES[0]
        folder.mkdir()
        (folder / "01-1920x1080.png").write_bytes(bytes(40))
        with self.assertRaisesRegex(ValueError, "incomplete PNG"):
            check_set(self.out)

    def test_missing_and_failed_latency_evidence(self):
        for file in ("latency_trace.csv", "pin_app_stderr.log"):
            (self.out / file).write_text("data")
        summary = self.out / "summary.txt"
        for dropped, verdict in [(0, "FAIL"), (61, "PASS"), (60, "PASS")]:
            summary.write_text(f"| sim ticks / dropped | {60000-dropped} / {dropped} |\nverdict: {verdict}\n")
            if dropped == 60:
                check_latency(self.out)
            else:
                with self.assertRaises(ValueError):
                    check_latency(self.out)
        (self.out / "latency_trace.csv").unlink()
        with self.assertRaises(FileNotFoundError):
            check_latency(self.out)

    def test_workflow(self):
        workflow = (ROOT / ".github/workflows/gate-a3.yml").read_text()
        for needle in ("push:\n    branches: [main]", "workflow_dispatch:", "run: scripts/gate_a3.sh",
                       "if: always()", "target/gate_a3/verdict.json", "target/gate_a3/screenshots",
                       "if-no-files-found: error"):
            self.assertIn(needle, workflow)
        self.assertNotIn("continue-on-error", workflow)
        self.assertTrue(os.access(ROOT / "scripts/gate_a3.sh", os.X_OK))
