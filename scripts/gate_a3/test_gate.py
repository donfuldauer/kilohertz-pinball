"""REQ-GATE-001. Fail-closed evidence checks independent of a GPU or a long soak."""
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest

from run import (Gate, PNG, ROOT, TABLES, SOAK_TABLES, check_latency, check_set,
                 collect, table_builder, verify_partial)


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

    def test_all_shipped_views_and_independent_soak_roster(self):
        self.assertEqual(SOAK_TABLES, ("apex_circuit", "feature_lab", "sky_deck"))
        self.assertCountEqual(TABLES, ("greybox", *SOAK_TABLES, "penny_fair", "bell_garden",
                                      "solar_relay", "night_post", "deep_current"))
        for table in TABLES:
            self.assertTrue((ROOT / table_builder(table)).is_file(), table)
            folder = self.out / table
            folder.mkdir()
            # Synthetic IHDR/IEND markers for the manifest check. Rendered
            # content and analytic criteria are tested by pin_app on the GPU.
            for width, height, count in ((1920, 1080, 12), (1080, 1920, 1)):
                header = PNG + struct.pack(">I4sII", 13, b"IHDR", width, height)
                for preset in range(1, count + 1):
                    (folder / f"{preset:02}-{width}x{height}.png").write_bytes(
                        header + bytes(4) + b"IEND" + bytes(4))
        self.assertEqual(check_set(self.out), 117)
        extra = self.out / "extra.png"
        extra.touch()
        with self.assertRaisesRegex(ValueError, "unexpected screenshot set"):
            check_set(self.out)
        (self.out / "deep_current/01-1080x1920.png").unlink()
        with self.assertRaises(FileNotFoundError):
            check_set(self.out)  # 117 files, but one wrong path.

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

    def test_matrix_rejects_wrong_revision_short_runs_and_failed_shards(self):
        for table in SOAK_TABLES:
            path = self.out / ("gate-a3-soak-" + table)
            (path / table).mkdir(parents=True)
            (path / table / "build.rc").write_text("0\n")
            (path / "revision").write_text("sha")
            (path / "readiness.tsv").write_text(table)
            missing = ", ".join(t for t in SOAK_TABLES if t != table)
            partial = "GATE A2 INCOMPLETE: tables not run: " + missing
            (path / "gate_a2_verdict.txt").write_text(partial)
            run = ("dry=0\ngames=1000\nreplays=20\nseed=1\nthreads=3\nreplay_threads=1\n"
                   "pattern_ticks=60000\nreadiness=1\ntables=" + table + "\nrecord_games=1\n")
            (path / "gate_a2_run.txt").write_text(run)
        out = self.out / "assembled"
        collect(self.out, out, "sha")
        self.assertEqual((out / "readiness.tsv").read_text(), "sky_deck")
        self.assertIn("tables=apex_circuit feature_lab sky_deck", (out / "gate_a2_run.txt").read_text())
        with self.assertRaisesRegex(ValueError, "wrong revision"):
            verify_partial(path, table, "stale")
        self.assertIn("record_games=1", (out / "gate_a2_run.txt").read_text().splitlines())
        for bad in (run.replace("games=1000", "games=1"),
                    run.replace("record_games=1", "record_games=0"),
                    run.replace("record_games=1\n", ""),
                    run + "record_games=1\n", run + "unknown=1\n"):
            (path / "gate_a2_run.txt").write_text(bad)
            with self.assertRaisesRegex(ValueError, "wrong soak parameters"):
                verify_partial(path, table, "sha")
        (path / "gate_a2_verdict.txt").write_text(partial + "; 1 criteria failed")
        with self.assertRaisesRegex(ValueError, "soak failed"):
            verify_partial(path, table, "sha")
        with self.assertRaises(FileNotFoundError):
            verify_partial(self.out / "missing", table, "sha")

    def test_workflow(self):
        workflow = (ROOT / ".github/workflows/gate-a3.yml").read_text()
        for needle in ("push:\n    branches: [main]", "workflow_dispatch:", "run: scripts/gate_a3.sh --from-matrix",
                       "types: [ready_for_review, labeled]", "github.event.label.name == 'gate-a3'",
                       "table: [apex_circuit, feature_lab, sky_deck]", "needs: soak",
                       "if: always()", "target/gate_a3/verdict.json", "target/gate_a3/screenshots",
                       "if-no-files-found: error"):
            self.assertIn(needle, workflow)
        self.assertNotIn("continue-on-error", workflow)
        self.assertTrue(os.access(ROOT / "scripts/gate_a3.sh", os.X_OK))
