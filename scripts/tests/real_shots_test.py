"""Analytical controls for the shot comparator. No machine footage is used."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


CLI = Path(__file__).resolve().parents[1] / "real_shots" / "compare.py"
HEADER = ("tick x_mm y_mm z_mm vx_m_s vy_m_s vz_m_s left_bat_angle_rad "
          "left_bat_angular_velocity_rad_s").replace(" ", "\t")


class RealShots(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.cfg = dict(source="synthetic 90 degree rotation", fps=400, fps_error=0,
                        event_error_frames=0.5, origin_px=[100, 100], right_px=[100, 120],
                        origin_mm=[50, 0], mm_per_px=0.5, scale_error_pct=0,
                        axis_error_deg=0, position_error_mm=0.2,
                        trigger=dict(name="press", frame=106, tick=40),
                        check=dict(name="stop", frame=114, tick=60))
        # Constant XY velocity, including fractional sample ticks. Bat direction
        # and Z are separate quantities that must not affect this projection.
        self.trace = [HEADER] + [
            f"{t}\t{50+t}\t{2*t}\t{14+t/100}\t1\t2\t0.01\t0\t0"
            for t in range(101)]
        self.track = ["frame,x_px,y_px"] + [
            f"{f},{100+4*t},{100+2*t}" for f in (99, 103, 107, 112, 117, 120)
            for t in [40 + 2.5 * (f - 106)]]

    def run_cli(self, code):
        (self.root / "shot.json").write_text(json.dumps(self.cfg))
        (self.root / "ball.csv").write_text("\n".join(self.track))
        (self.root / "ball.tsv").write_text("\n".join(self.trace))
        proc = subprocess.run([sys.executable, "-I", str(CLI), "shot.json", "ball.csv",
                               "ball.tsv"], cwd=self.root, capture_output=True, text=True)
        self.assertEqual(proc.returncode, code, proc.stderr or proc.stdout)
        if code == 2:
            self.assertIn("invalid comparison", proc.stderr)
            self.assertEqual(proc.stdout, "")
            return None
        return json.loads(proc.stdout)

    def test_rotated_sensor_scale_and_fractional_ticks(self):
        data = self.run_cli(0)
        self.assertTrue(data["consistent"])
        self.assertEqual(data["rms_mm"], 0)
        self.assertEqual(data["trace_height_range_mm"], [14, 15])
        self.assertEqual(data["samples"][0]["time_ms"], -17.5)
        for phase in ("before", "after"):
            self.assertEqual(data[phase]["measured_xy_m_s"], [1, 2])
            self.assertEqual(data[phase]["simulated_xy_m_s"], [1, 2])
            low, high = data[phase]["measured_bounds_m_s"]
            self.assertLess(low, 5**0.5)
            self.assertGreater(high, 5**0.5)

    def test_missed_contact_and_wrong_axis_disagree(self):
        self.track[3] = "107,310,185"
        self.assertEqual(self.run_cli(1)["outside_frames"], [107])
        self.cfg["right_px"] = [100, 80]
        self.assertEqual(len(self.run_cli(1)["outside_frames"]), 6)

    def test_independent_clock_drift_does_not_warp_trajectory(self):
        self.cfg["check"]["tick"] = 53
        result = self.run_cli(1)
        self.assertEqual(result["drift_ms"], 7)
        self.assertEqual(result["drift_error_ms"], 4.5)
        self.assertEqual(result["outside_frames"], [])
        self.assertFalse(result["consistent"])

    def test_interval_includes_between_tick_positions_and_calibration_error(self):
        # Frame 107 nominal t=42.5; the observed position is at t=43.25.
        self.track[3] = "107,273,186.5"
        row = self.run_cli(0)["samples"][2]
        self.assertEqual(row["nearest_mm"], 0)
        self.assertEqual(row["dx_mm"], 0.75)
        self.cfg.update(scale_error_pct=1, axis_error_deg=0.5, fps_error=0.1)
        row = self.run_cli(0)["samples"][2]
        self.assertGreater(row["position_error_mm"], 1.8)
        self.assertGreater(row["time_error_ms"], 2.25)

    def test_unresolved_check_interval_is_not_agreement(self):
        self.cfg["check"].update(frame=108, tick=45)
        self.cfg["fps_error"] = 50
        self.run_cli(2)

    def test_rejects_bad_calibration_or_unresolved_motion(self):
        for key, value in (("fps", 0), ("fps_error", 400), ("axis_error_deg", -1),
                           ("event_error_frames", 0), ("right_px", [100, 100]),
                           ("mm_per_px", -1), ("position_error_mm", 1000),
                           ("scale_error_pct", float("nan")), ("source", "")):
            with self.subTest(key=key):
                original = self.cfg[key]
                self.cfg[key] = value
                self.run_cli(2)
                self.cfg[key] = original

    def test_rejects_units_gaps_short_or_nonfinite_data(self):
        for rows, index, wrong in ((self.trace, 0, HEADER.replace("x_mm", "x_m")),
                                   (self.trace, 2, self.trace[3]),
                                   (self.track, 1, "99,nan,100"),
                                   (self.track, 2, self.track[1]),
                                   (self.track, -1, "150,200,300")):
            with self.subTest(wrong=wrong):
                original = rows[index]
                rows[index] = wrong
                self.run_cli(2)
                rows[index] = original
        self.track.pop()
        self.run_cli(2)
