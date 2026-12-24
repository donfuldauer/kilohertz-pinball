"""Tests of the evaluation driver on synthetic records (#648). No build and no GPU is used."""

import contextlib
import copy
import hashlib
import io
import json
from pathlib import Path
import runpy
import struct
import tempfile
import unittest
from unittest import mock
import zlib

TOOL = runpy.run_path(str(Path(__file__).resolve().parent / "run.py"))
Refused = TOOL["Refused"]
SIZE = (4, 2)


def spread(value, noise=0.1):
    return {"median": value, "spread": noise}


def timing(value):
    return {"repeats": [{"over_3x_median": 0}] * 3, **{p: spread(value) for p in ("p50", "p95", "p99")}}


def side(p99):
    count = {"mean": 10, "min": 10, "max": 10}
    return {"frame_ms": timing(p99), "cpu_encode_submit_ms": timing(1),
            "gpu_ms": {"value": None, "reason": "no timestamp queries"},
            "scene_draws": count, "textured_scene_draws": count}


def scenario(table, name):
    energy = {"qualifying_ball_ticks": 0, "ticks_above_noise": 0,
              "largest_gain_j_per_kg": {"value": None, "reason": "no tick qualified"}}
    telemetry = {
        "fixed_steps": 10, "balls_max": 1, "escapes_engine": 0, "escapes_independent": 0,
        "non_finite_states": 0, "layer_errors": 0, "unaccounted_removals": 0, "max_speed_m_s": 1.5,
        "max_penetration_mm": 0.0, "passive_energy": energy, "passive_energy_uv_globall": energy,
        "solver_limits": {"body_solves_max": 1, "body_solve_cap_ticks": 0,
                          "assembly_saturated_ticks": 0,
                          "impulse_clamps": {"value": None, "reason": "no counter"}}}
    return {"table": table, "scenario": name, "trials": 1, "definition": [f"{name} trial"],
            "replay_hash": "aa", "replay_hash_second_run": "aa", "trials_with_different_hashes": [],
            "telemetry": telemetry}


def record(run_id="base", p99=5.0):
    render = [{"table": t, "warmup_frames": 1, "frames_per_repeat": 2, "repeats": 3,
               "balls_drawn": {"min": 5}, "shadows_on": side(p99), "shadows_off": side(p99),
               "shadow_cost_p50_ms": {"frame": {"median": 1, "per_repeat": [1, 1.2]},
                                      "gpu": {"value": None, "reason": "no timestamp queries"}},
               "gpu_draw_calls": {"value": None, "reason": "not counted"},
               "pipeline_stalls": {"value": None, "reason": "not reported"}}
              for t in TOOL["TABLES"]]
    r = {"schema": TOOL["SCHEMA"], "run_id": run_id, "seed": 7, "run_seconds": 1.0,
         "git": {"sha": "0" * 40, "dirty": False},
         "device": {"adapter": "Synthetic", "backend": "Vulkan", "driver": "d", "driver_info": "1",
                    "software": False, "resolution": [1920, 1080], "quality_preset": "High",
                    "profile": "release"},
         "physics": [scenario(t, n) for t in TOOL["TABLES"] for n in TOOL["SCENARIOS"]],
         "render": render,
         "images": [{"table": t, "file": f"{t}_{n}.png"} for t in TOOL["TABLES"]
                    for n in TOOL["IMAGES"]]}
    return seal(r)


def seal(r):
    r["targets"] = TOOL["lock_targets"](r)
    r["gates"] = TOOL["evaluate_gates"](r, r["targets"])
    return r


def failed(gates):
    return {g["gate"] for g in gates if not g["ok"]}


class Records(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.records = Path(temp.name) / "eval"
        self.records.mkdir()
        # Functions of a runpy module read their globals from its own dictionary.
        patch = mock.patch.dict(TOOL["run_dir"].__globals__, RECORDS=self.records)
        patch.start()
        self.addCleanup(patch.stop)

    def save(self, r, pixels=bytes(3 * SIZE[0] * SIZE[1])):
        path = self.records / r["run_id"]
        (path / "images").mkdir(parents=True)
        for i in r["images"]:
            file = path / "images" / i["file"]
            TOOL["write_png"](file, *SIZE, pixels)
            i["sha256"] = hashlib.sha256(file.read_bytes()).hexdigest()
        (path / "record.json").write_text(json.dumps(r), encoding="utf-8")

    def main(self, *args):
        self.out, self.err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(self.out), contextlib.redirect_stderr(self.err):
            return TOOL["main"](list(args))

    # Requirement 2: records.

    def test_req2_an_existing_run_is_never_overwritten(self):
        self.save(record())
        before = (self.records / "base" / "record.json").read_bytes()
        with mock.patch("subprocess.run") as process:
            self.assertEqual(self.main("run", "base"), 2)
            process.assert_not_called()
        self.assertIn("never overwritten", self.err.getvalue())
        self.assertEqual((self.records / "base" / "record.json").read_bytes(), before)

    def test_req2_a_run_id_cannot_leave_the_record_directory(self):
        for bad in ("", ".", "..", "../x", "a/b", "a\\b", "/tmp/x", "C:x", "a..", "x.", "comparisons",
                    "Comparisons", "a b", "-x", "a\n", "x" * 65):
            with self.subTest(bad), self.assertRaises(Refused):
                TOOL["run_dir"](bad)
        self.assertEqual(TOOL["run_dir"]("cycle-1.b_2"), self.records / "cycle-1.b_2")

    def test_req2_dry_run_writes_nothing(self):
        with mock.patch("subprocess.run") as process:
            self.assertEqual(self.main("run", "new", "--dry-run"), 0)
            process.assert_not_called()
        self.assertEqual(list(self.records.iterdir()), [])

    def test_req1_cargo_environment(self):
        dirty = {"CC": "gcc", "Cxx": "g++", "CMAKE_C_COMPILER": "gcc", "CMAKE_CXX_COMPILER": "g++",
                 "WGPU_BACKEND": "gl", "PATH": "p"}
        with mock.patch.dict("os.environ", dirty, clear=True):
            env = TOOL["cargo_env"]("out", windows=True)
            self.assertEqual(env.pop("PATH"), "p")
            self.assertEqual(env, {"PIN_EVAL_DIR": "out"})
            self.assertEqual(TOOL["cargo_env"](windows=False)["CC"], "gcc")

    # Requirement 5: values that could not be measured.

    def test_req5_unavailable_metrics_keep_their_reason(self):
        gone = {"value": None, "reason": "no timestamp queries"}
        self.assertEqual(TOOL["number"](gone), (None, "no timestamp queries"))
        self.assertEqual(TOOL["dig"]({"gpu_ms": gone}, "gpu_ms", "p99", "median"), gone)
        self.assertEqual(TOOL["number"](None), (None, "not recorded"))
        self.assertEqual(TOOL["number"]("non-finite: NaN"), (None, "non-finite: NaN"))
        self.assertEqual(TOOL["number"](0), (0, None))
        rows = TOOL["render_rows"](record(), record())
        gpu = [r for r in rows if "gpu_ms" in r["metric"]]
        self.assertEqual(len(gpu), 12)
        for row in gpu:
            self.assertIsNone(row["delta"])
            self.assertEqual(row["note"], "unavailable: no timestamp queries")
        self.assertIn("no timestamp queries", TOOL["run_md"](record()))
        gain = [r for r in TOOL["physics_rows"](record(), record()) if "largest_gain" in r["metric"]]
        self.assertEqual({r["note"] for r in gain}, {"unavailable: no tick qualified"})

    def test_req5_deltas_are_compared_with_the_repeat_spread(self):
        row = TOOL["delta_row"]
        self.assertEqual(row("t", "m", 1.0, 1.05, 0.1)["note"], "within noise")
        self.assertEqual(row("t", "m", 1.0, 1.5, 0.1)["note"], "beyond the measured noise")

    def test_req5_a_second_base_run_widens_the_noise(self):
        for run in (record(), record("again", 5.4), record("new", 5.3), record("slow", 5.5)):
            self.save(run)

        def note(*args):
            self.assertEqual(self.main("compare", "base", *args), 0)
            card = self.records / "comparisons" / f"base__{args[0]}" / "scorecard.json"
            rows = json.loads(card.read_text(encoding="utf-8"))["rendering"]
            return next(r["note"] for r in rows if r["metric"] == "shadows_on frame_ms p99")
        self.assertEqual(note("new"), "beyond the measured noise")
        self.assertEqual(note("new", "--base-repeat", "again"), "within noise")
        self.assertEqual(note("slow", "--base-repeat", "again"), "beyond the measured noise")
        self.assertEqual(self.main("compare", "base", "new", "--base-repeat", "base"), 2)

    # Requirement 7: the locked target and every hard gate.

    def test_req7_the_target_is_the_tightest_budget_the_base_meets(self):
        for p99, target in ((5, 1000 / 144), (1000 / 144, 1000 / 144), (7, 1000 / 120),
                            (9, 1000 / 60), (20, 22)):
            self.assertAlmostEqual(TOOL["lock_target"](p99)["target_ms"], target)

    def test_req7_each_failure_fails_its_gate_and_the_comparison(self):
        def telemetry(key, value):
            return lambda r: r["physics"][7]["telemetry"].update({key: value})

        def p99(value):
            return lambda r: r["render"][1]["shadows_on"]["frame_ms"].update(p99=value)

        cases = {
            "engine escape": ("escapes", telemetry("escapes_engine", 1)),
            "independent escape": ("escapes", telemetry("escapes_independent", 1)),
            "non-finite": ("non-finite", telemetry("non_finite_states", 1)),
            "hash": ("replay hash", lambda r: r["physics"][3].update(replay_hash_second_run="bb")),
            "one trial": ("replay hash",
                          lambda r: r["physics"][3].update(trials_with_different_hashes=["x"])),
            "slow": ("frame p99", p99(spread(6.95))),
            "no p99": ("frame p99", p99({"value": None, "reason": "lost"})),
            "missing image": ("complete", lambda r: r["images"].pop()),
        }
        self.save(record())
        for index, (name, (gate, damage)) in enumerate(cases.items()):
            with self.subTest(name):
                bad = record(f"new{index}")
                damage(bad)
                seal(bad)
                if name == "missing image":
                    self.assertEqual(failed(bad["gates"]), {gate})
                    continue
                self.save(bad)
                self.assertEqual(self.main("compare", "base", bad["run_id"]), 1)
                card = json.loads((self.records / "comparisons" / f"base__{bad['run_id']}" /
                                   "scorecard.json").read_text(encoding="utf-8"))
                self.assertEqual(failed(card["gates"]), {gate})
                self.assertIn("FAIL", self.out.getvalue())

    def test_req7_the_base_target_binds_a_slower_new_run(self):
        # 8 ms meets 120 Hz on its own but not the base's 144 Hz.
        new = record("new", 8.0)
        self.assertEqual(failed(new["gates"]), set())
        self.save(record())
        self.save(new)
        self.assertEqual(self.main("compare", "base", "new"), 1)

    def test_req7_a_missing_scenario_fails(self):
        r = record()
        del r["physics"][0]
        self.assertEqual(failed(TOOL["evaluate_gates"](r, r["targets"])), {"complete"})

    # Requirement 6: comparing.

    def test_req6_equal_runs_pass_with_a_scorecard_and_images(self):
        self.save(record())
        self.save(record("again"))
        self.assertEqual(self.main("compare", "base", "again"), 0)
        out = self.records / "comparisons" / "base__again"
        card = json.loads((out / "scorecard.json").read_text(encoding="utf-8"))
        self.assertEqual(card["notices"], [])
        self.assertEqual([i["changed_pixels"] for i in card["images"]], [0] * 12)
        self.assertIn("all hard gates pass", (out / "scorecard.md").read_text(encoding="utf-8"))
        self.assertEqual(len(list(out.glob("*_before_after.png"))), 12)
        self.assertEqual(len(list(out.glob("*_diff.png"))), 12)

    def test_req6_pixel_differences_are_counted_and_drawn(self):
        a = bytearray(3 * SIZE[0] * SIZE[1])
        b = bytearray(a)
        a[0], b[1], b[23] = 9, 4, 200  # Pixel 0 in two channels, and the last pixel.
        for name, data in (("a", a), ("b", b)):
            TOOL["write_png"](self.records / name, *SIZE, bytes(data))
        got = TOOL["compare_images"](self.records / "a", self.records / "b", self.records, "x")
        self.assertEqual((got["changed_pixels"], got["max_channel_difference"], got["pixels"]),
                         (2, 200, 8))
        w, h, pair = TOOL["read_png"](self.records / "x_before_after.png")
        self.assertEqual((w, h), (8, 2))
        self.assertEqual(pair[:12] + pair[24:36], bytes(a[:24]))
        self.assertEqual(pair[12:24] + pair[36:], bytes(b))
        _, _, diff = TOOL["read_png"](self.records / "x_diff.png")
        self.assertEqual((diff[0], diff[1], diff[23]), (72, 32, 255))

    def test_req6_changed_hashes_and_layer_errors_are_reported_not_gated(self):
        new = record("new")
        new["physics"][2].update(replay_hash="bb", replay_hash_second_run="bb")
        new["physics"][2]["telemetry"]["layer_errors"] = 3
        self.save(record())
        self.save(new)
        self.assertEqual(self.main("compare", "base", "new"), 0)
        self.assertIn("replay hash changed from aa to bb", self.out.getvalue())
        self.assertIn("LAYER ERRORS, 0 ball-ticks in the base, 3", self.out.getvalue())

    def test_req6_runs_of_another_definition_are_refused(self):
        changes = {
            "schema": lambda r: r.update(schema=99),
            "seed": lambda r: r.update(seed=8),
            "resolution": lambda r: r["device"].update(resolution=[1280, 720]),
            "preset": lambda r: r["device"].update(quality_preset="Low"),
            "definition": lambda r: r["physics"][4].update(definition=["other"]),
            "scenario": lambda r: r["physics"].pop(),
            "clip": lambda r: r["render"][0].update(frames_per_repeat=3),
        }
        self.save(record())
        for name, change in changes.items():
            with self.subTest(name):
                new = copy.deepcopy(record(name))
                change(new)
                self.save(new)
                self.assertEqual(self.main("compare", "base", name), 2)
                self.assertIn("refused", self.err.getvalue())
        self.assertFalse((self.records / "comparisons").exists())

    def test_req6_an_altered_image_is_refused(self):
        self.save(record())
        self.save(record("new"))
        TOOL["write_png"](self.records / "new" / "images" / "sky_deck_overview.png", *SIZE,
                          b"\1" * 24)
        self.assertEqual(self.main("compare", "base", "new"), 2)

    def test_damaged_png_files_are_refused(self):
        path = self.records / "p.png"
        TOOL["write_png"](path, *SIZE, bytes(24))
        good = path.read_bytes()

        def chunk(kind, body):
            return (struct.pack(">I", len(body)) + kind + body
                    + struct.pack(">I", zlib.crc32(kind + body)))
        head = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 4, 2, 8, 2, 0, 0, 0))
        bad = [b"", good[:20], head + chunk(b"IDAT", b"not zlib") + chunk(b"IEND", b""), good[:60], good.replace(b"IDAT", b"IDAX"),
               head + chunk(b"IDAT", zlib.compress(b"\1" + bytes(25))) + chunk(b"IEND", b""),
               head + chunk(b"IDAT", zlib.compress(bytes(1000))) + chunk(b"IEND", b"")]
        for data in bad:
            path.write_bytes(data)
            with self.subTest(data[:70]), self.assertRaises(Refused):
                TOOL["read_png"](path)


if __name__ == "__main__":
    unittest.main()
