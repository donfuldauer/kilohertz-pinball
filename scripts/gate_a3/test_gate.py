"""REQ-GATE-001. Fail-closed evidence checks independent of a GPU or a long soak."""
from io import StringIO
import json
import os
from pathlib import Path
import runpy
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

from run import (A2_REQUIRED, Gate, PNG, ROOT, TABLES, SOAK_TABLES, check_latency, check_set,
                 check_readiness, collect, complete_sky, shard, soak_parameters, table_builder, verify_partial)


class Evidence(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.out = Path(temp.name)

    def test_readiness_surfaces_failed_test_tails_without_dumping_passes(self):
        logs = self.out / "logs"
        logs.mkdir()
        keys = ("r6c", "c6a", "c6c_recorded", "c6c_sampled")
        rows = self.out / "readiness.tsv"
        passed = "test result: ok. 1 passed; 0 failed"
        for key in keys:
            (logs / f"readiness_{key}.log").write_text(passed)
        rows.write_text("".join(f"{key}\tPASS\tok\n" for key in keys).replace("r6c\tPASS", "r6c\tFAIL"))
        (logs / "readiness_r6c.log").write_text("old output\n" * 50 + "X" * 9000 + "\nExpert game 156 hit the cap")
        (logs / "readiness_c6c_sampled.log").write_text("missing replay hash")
        with patch("sys.stderr", new_callable=StringIO) as stderr:
            with self.assertRaisesRegex(ValueError, "r6c: FAIL; c6c_sampled: missing test result"):
                check_readiness(self.out)
        output = stderr.getvalue()
        self.assertIn("[readiness r6c] Expert game 156 hit the cap", output)
        self.assertIn("[readiness c6c_sampled] missing replay hash", output)
        self.assertNotIn("old output", output)
        self.assertNotIn(passed, output)
        self.assertLess(len(output), 8500)

    def test_readiness_requires_exact_rows_and_log_evidence(self):
        logs = self.out / "logs"
        logs.mkdir()
        keys = ["r6c", "c6a", "c6c_recorded", "c6c_sampled"]
        for key in keys:
            (logs / f"readiness_{key}.log").write_text("test result: ok. 1 passed; 0 failed")
        for items, error in [(keys[1:], "r6c: missing"), (keys + keys[:1], "r6c: duplicate"),
                             (keys[::-1], "order"), (keys + ["unexpected"], "unexpected")]:
            with self.subTest(items=items), patch("sys.stderr", new_callable=StringIO):
                (self.out / "readiness.tsv").write_text("".join(f"{key}\tPASS\n" for key in items))
                with self.assertRaisesRegex(ValueError, error):
                    check_readiness(self.out)

    def test_sky_shard_logs_raw_findings_without_readiness_or_a_verdict(self):
        out = self.out / "target/gate_a3_partial/sky_deck"

        def collect_only(*args, **kwargs):
            expert = out / "soak_expert"
            expert.mkdir(parents=True)
            report = {"summary": {"passed": False}, "distributions": {"game_score": {"median": 500}},
                      "continuations": [{"game": 119, "checkpoint_tick": 600000}],
                      "findings": [{"kind": "LongBall"}] * 7 +
                      [{"kind": "StuckBall", "game": 42, "tick": 12345, "detail": "right rail"}]}
            (expert / "soak_report.json").write_text(json.dumps(report))
            standard = out / "soak_standard"
            standard.mkdir()
            (standard / "soak_report.json").write_text("truncated")
            return type("Child", (), {"returncode": 3})

        with patch("run.ROOT", self.out), patch("run.subprocess.check_output", return_value="rev"), \
             patch("run.subprocess.run", side_effect=collect_only), \
             patch("run.verify_identity") as identity, patch("sys.stdout", new_callable=StringIO) as log:
            shard("sky_deck")
        identity.assert_called_once_with(out.parent, "sky_deck", "rev")
        text = log.getvalue()
        self.assertIn("combined A2 verdict is still required", text)
        self.assertIn('[sky_deck expert] summary {"passed": false}', text)
        self.assertIn('"median": 500', text)
        self.assertIn('continuations [{"game": 119, "checkpoint_tick": 600000}]', text)
        self.assertIn("2 more 'LongBall'", text)
        self.assertIn('"game": 42, "tick": 12345, "detail": "right rail"', text)
        self.assertEqual(text.count("raw report unavailable"), 2)
        self.assertFalse((out.parent / "gate_a2_verdict.txt").exists())

    def test_failed_child_cannot_leave_a_pass(self):
        gate = Gate(self.out)
        with self.assertRaisesRegex(ValueError, "exit 37"):
            gate.run("broken", [sys.executable, "-I", "-c", "raise SystemExit(37)"])
        status = json.loads((self.out / "verdict.json").read_text())
        self.assertEqual(status["verdict"], "FAIL")
        self.assertEqual(status["steps"][-1]["exit"], 37)

    def test_all_shipped_views_and_independent_soak_roster(self):
        self.assertEqual(SOAK_TABLES, ("apex_circuit", "deep_current", "feature_lab", "sky_deck"))
        self.assertCountEqual(TABLES, ("greybox", *SOAK_TABLES, "penny_fair", "bell_garden",
                                      "solar_relay", "night_post"))
        self.write_views(self.out)
        self.assertEqual(check_set(self.out), 117)
        extra = self.out / "extra.png"
        extra.touch()
        with self.assertRaisesRegex(ValueError, "unexpected screenshot set"):
            check_set(self.out)
        (self.out / "deep_current/01-1080x1920.png").unlink()
        with self.assertRaises(FileNotFoundError):
            check_set(self.out)  # 117 files, but one wrong path.

    def write_views(self, out):
        for table in TABLES:
            self.assertTrue((ROOT / table_builder(table)).is_file(), table)
            folder = out / table
            folder.mkdir()
            # Synthetic IHDR/IEND markers for the manifest check. Rendered
            # content and analytic criteria are tested by pin_app on the GPU.
            for width, height, count in ((1920, 1080, 12), (1080, 1920, 1)):
                header = PNG + struct.pack(">I4sII", 13, b"IHDR", width, height)
                for preset in range(1, count + 1):
                    (folder / f"{preset:02}-{width}x{height}.png").write_bytes(
                        header + bytes(4) + b"IEND" + bytes(4))

    def test_split_capture_revalidates_checks_and_revision(self):
        gate = Gate(self.out)
        shots = self.out / "screenshots"
        shots.mkdir()
        self.write_views(shots)
        win = self.out / "windowed"
        win.mkdir()
        for name in ("latency_trace.csv", "pin_app_stderr.log"):
            (win / name).write_text("data")
        (win / "summary.txt").write_text("| sim ticks / dropped | 60000 / 0 |\nverdict: PASS")
        ready = self.out / "readiness"
        (ready / "logs").mkdir(parents=True)
        keys = ("r6c", "c6a", "c6c_recorded", "c6c_sampled")
        rows = "".join(f"{key}\tPASS\t1 passed\n" for key in keys)
        (ready / "readiness.tsv").write_text(rows)
        result = "test result: ok. 1 passed; 0 failed"
        for key in keys:
            (ready / "logs" / f"readiness_{key}.log").write_text(result)
        # Exercise the actual command sequence, stubbing only the external processes.
        def stub(command, stdout, **kwargs):
            stdout.write(("sha" if command[0] == "git" else result).encode())
            return type("Child", (), {"returncode": 0})
        with patch("run.subprocess.run", side_effect=stub):
            gate.capture()
            gate.readiness()
        resumed = Gate(self.out)
        resumed.resume("sha")
        self.assertEqual(resumed.status["verdict"], "FAIL")  # pending combined verdict
        with self.assertRaisesRegex(ValueError, "wrong revision"):
            resumed.resume("old")
        (ready / "readiness.tsv").write_text(rows.replace("PASS", "FAIL", 1))
        with self.assertRaisesRegex(ValueError, "readiness"):
            resumed.resume("sha")
        (ready / "readiness.tsv").write_text(rows)
        marker = self.out / "capture.json"
        bad = json.loads(marker.read_text())
        bad["steps"].pop()
        marker.write_text(json.dumps(bad))
        with self.assertRaisesRegex(ValueError, "incomplete play"):
            resumed.resume("sha")
        (shots / "sky_deck/01-1080x1920.png").unlink()
        with self.assertRaises(FileNotFoundError):
            resumed.resume("sha")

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
            missing = ", ".join(t for t in A2_REQUIRED if t != table)
            partial = "GATE A2 INCOMPLETE: tables not run: " + missing
            (path / "gate_a2_verdict.txt").write_text(partial)
            run = ("dry=0\ngames=1000\nreplays=20\nseed=1\nthreads=3\nreplay_threads=1\n"
                   "pattern_ticks=60000\nreadiness=1\ntables=" + table + "\nrecord_games=1\n")
            (path / "gate_a2_run.txt").write_text(run)
        ready = self.out / "readiness"
        (ready / "logs").mkdir(parents=True)
        (ready / "readiness.tsv").write_text("r6c\tFAIL\tstuck\n")
        with self.assertRaisesRegex(ValueError, "readiness"):
            complete_sky(path, ready, "sha")
        with self.assertRaisesRegex(ValueError, "wrong revision"):
            complete_sky(path, ready, "old")
        out = self.out / "assembled"
        collect(self.out, out, "sha")
        self.assertEqual((out / "readiness.tsv").read_text(), "sky_deck")
        self.assertIn("tables=apex_circuit deep_current feature_lab sky_deck",
                      (out / "gate_a2_run.txt").read_text())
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

    def test_sky_rejoin_recomputes_replays_with_actual_a2_verdict(self):
        helpers = runpy.run_path(str(ROOT / "scripts/tests/gate_a2_verdict_test.py"))
        case = helpers["Out"](tables=["sky_deck"])
        self.addCleanup(case.close)
        shard = Path(case.dir)
        (shard / "revision").write_text("sha")
        (shard / "gate_a2_run.txt").write_text("".join(
            f"{k}={v}\n" for k, v in soak_parameters("sky_deck").items()))
        (shard / "readiness.tsv").rename(self.out / "readiness.tsv")
        (self.out / "logs").mkdir()
        for key in helpers["READY"]:
            (self.out / "logs" / f"readiness_{key}.log").write_text("test result: ok. 1 passed; 0 failed")
        for skill in helpers["SKILLS"]:
            case.reports[("sky_deck", skill)]["timing"]["threads"] = 3
        case.flush()
        complete_sky(shard, self.out, "sha")
        case.replay_games["sky_deck"][0][2] = "0000000000000000"
        case.flush()
        with self.assertRaisesRegex(ValueError, "soak failed"):
            complete_sky(shard, self.out, "sha")

    def test_workflow(self):
        workflow = (ROOT / ".github/workflows/gate-a3.yml").read_text()
        for needle in ("push:\n    branches: [main]", "workflow_dispatch:", "run: scripts/gate_a3.sh --from-matrix",
                       "types: [ready_for_review, labeled]", "github.event.label.name == 'gate-a3'",
                       "table: [apex_circuit, feature_lab, sky_deck]", "needs: [soak, play]",
                       "if: always()", "target/gate_a3/verdict.json", "target/gate_a3/screenshots",
                       "if-no-files-found: error"):
            self.assertIn(needle, workflow)
        self.assertNotIn("continue-on-error", workflow)
        self.assertTrue(os.access(ROOT / "scripts/gate_a3.sh", os.X_OK))
