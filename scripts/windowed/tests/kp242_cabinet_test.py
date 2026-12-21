"""#539 KP-242 windowed evidence checks on synthetic roots, without a display or app."""

from contextlib import redirect_stdout
from functools import lru_cache
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


WINDOWED = Path(__file__).resolve().parents[1]
IMPL = (WINDOWED / "kp242_impl_cabinet.sh").read_text()
SPEC = (WINDOWED / "kp242_spec_cabinet.sh").read_text()


def section(script, start, end):
    first = script.index(start)
    return script[first:script.index(end, first)]


def convert(*args):
    return subprocess.check_output(["convert", *args], timeout=30)


class CabinetTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.out = Path(temp.name)
        self.summary = self.out / "summary.txt"

    def shell(self, script, expected_status):
        result = subprocess.run(
            ["sh", "-ec", 'out=$PWD; summary=$out/summary.txt\n' + script],
            cwd=self.out, capture_output=True, text=True, timeout=180,
            env=dict(os.environ, GITHUB_STEP_SUMMARY="", TMPDIR=str(self.out)),
        )
        self.assertEqual(result.returncode, expected_status, result.stdout + result.stderr)

    def test_menu_full_height_clean_and_reused_output(self):
        # Exercise the actual check and its helpers independently of app startup.
        check = (
            'work=$out; b=$out/b.png; c=$out/c.png\n'
            + section(IMPL, "pf_geo=", "bg_geo=")
            + section(IMPL, "fail() {", "dispfile=")
            + section(IMPL, "region() {", "start_app() {")
            + section(IMPL, "# 6. The menu", 'note "result: PASS"')
        )
        b, c = self.out / "b.png", self.out / "c.png"
        convert("-size", "1280x1024", "xc:black", b)
        # Difference only below the 540x540 camera square.
        convert(b, "-fill", "white", "-draw", "rectangle 0,800 539,959", c)
        self.shell(check, 0)
        crop = self.out / "pf_b.png"
        self.assertEqual(convert(crop, "-format", "%wx%h", "info:"), b"540x960")
        # The previous black crop would make this identical pair pass.
        b.write_bytes(c.read_bytes())
        self.shell(check, 1)
        self.assertIn("the menu capture equals the game capture", self.summary.read_text())
        self.assertEqual(convert(crop, "-depth", "8", "rgb:-"),
                         convert(c, "-crop", "540x960+0+0", "-depth", "8", "rgb:-"))

    @staticmethod
    @lru_cache(maxsize=8)
    def frame(rotated=False, mirror=False, fade=False, blink_off=False):
        # A tall playfield and asymmetric backglass. Only the prompt is
        # asymmetric in the score, so omitting it would break control (e).
        field, glass = (("160,180 959,479", "1500,160 1699,439") if rotated else
                        ("180,120 479,919", "1100,40 1299,319"))
        prompt = "1320,572 1539,599" if mirror else "1100,572 1319,599"
        return convert("-size", "1920x1080", "xc:black", "-fill", "white",
                       "-draw", f"rectangle {field} rectangle {glass}",
                       "-fill", "#fd8000" if fade else "#fe8000",
                       "-draw", "rectangle 1200,490 1439,519",
                       "-fill", "black" if blink_off else "#ff8000",
                       "-draw", f"rectangle {prompt}", "png:-")

    def capture(self, name, frames, *, alive=None, decoded=None, clock=None):
        """Run the embedded poller with simulated time, liveness and import."""
        poller = section(SPEC, "capture_ready() {", "\nPY\n").split("<<'PY'\n")[1]
        argv = ["-", "123", str(self.out), name, str(self.summary)]
        shots = iter(frames)
        real_output = subprocess.check_output

        def command(args, *, timeout, **kwargs):
            self.assertTrue(0 < timeout <= 24)
            if args[0] == "import":
                self.assertEqual(args[1:], ["-window", "root", "png:-"])
                root = next(shots)  # Any extra capture fails the test.
                if isinstance(root, Exception):
                    raise root
                return root
            self.assertEqual(args[0], "convert")
            if decoded is not None:
                return decoded
            return real_output(args, timeout=timeout, stderr=subprocess.PIPE, **kwargs)

        with patch.object(sys, "argv", argv), patch("os.kill", side_effect=alive), \
             patch("subprocess.check_output", side_effect=command), patch("time.sleep"), \
             patch("time.monotonic", return_value=0, side_effect=clock), redirect_stdout(io.StringIO()):
            exec(poller, {})

    def analyse(self, status):
        # Run the script's complete (a)-(e) analysis, including its real crops.
        self.shell('tol_const=2\n' + section(SPEC, "note() {", "fail() {")
                   + SPEC[SPEC.index("for r in A1 A2 B; do"):], status)

    def test_independent_phases_keep_first_ready_roots_and_all_controls(self):
        ready = self.frame()
        off = self.frame(blink_off=True)
        mirrored = self.frame(rotated=True, mirror=True)
        self.capture("A1", [self.frame(fade=True), off, ready])
        self.capture("A2", [ready])
        self.capture("B", [self.frame(rotated=True, mirror=True, blink_off=True), mirrored])
        for name, original in (("A1", ready), ("A2", ready), ("B", mirrored)):
            self.assertEqual((self.out / (name + ".png")).read_bytes(), original)
        self.assertEqual((self.out / "A1.rejected.png").read_bytes(), off)
        self.analyse(0)
        log = self.summary.read_text()
        self.assertIn("run A1: attempt 1: lit pixels title=0 prompt=6160", log)
        self.assertIn("run A1: attempt 2: lit pixels title=7200 prompt=0", log)
        self.assertIn("ok: (c)", log)
        self.assertEqual(log.count("ok: (e)"), 3)
        self.assertIn("verdict: PASS", log)

    def test_ready_wrong_mirror_is_measured_and_fails_only_c(self):
        ready = self.frame()
        wrong = self.frame(rotated=True)
        self.capture("A1", [ready])
        self.capture("A2", [ready])
        self.capture("B", [wrong])
        self.assertEqual((self.out / "B.png").read_bytes(), wrong)
        self.analyse(1)
        log = self.summary.read_text()
        self.assertIn("FAIL: (c) B score flipped horizontally", log)
        self.assertEqual(log.count("ok: (e)"), 3)
        self.assertIn("verdict: FAIL (1 checks)", log)

    def test_no_ready_score_exhausts_attempts_without_reusing_old_root(self):
        stale = self.out / "B.png"
        stale.write_bytes(self.frame())
        # A few highlights in the title band do not establish full drive.
        red = b"\xfe\x00\x00"
        almost = b"1920x1080\n" + red * 31 + bytes((480 * 120 - 63) * 3) + red * 32
        with self.assertRaises(SystemExit) as result:
            self.capture("B", [b"unlit"] * 100, decoded=almost)
        self.assertEqual(result.exception.code, 1)
        self.assertIn("attempt 100: lit pixels title=31 prompt=32", self.summary.read_text())
        self.assertIn("not ready after 100 attempts", self.summary.read_text())
        self.assertFalse(stale.exists())
        self.assertEqual((self.out / "B.rejected.png").read_bytes(), b"unlit")

    def test_failed_or_late_capture_stops_immediately(self):
        ready = self.frame()
        for reason, frames, options in (
            ("app ended", [], dict(alive=[ProcessLookupError()])),
            ("app ended", [ready], dict(alive=[None, ProcessLookupError()])),
            ("exit status 7", [subprocess.CalledProcessError(7, ["import"])], {}),
            ("empty root", [b""], {}),
            ("convert", [b"bad PNG"], {}),
            ("invalid root size", [convert("-size", "1920x900", "xc:white", "png:-")], {}),
            ("timed out", [ready], dict(clock=[0, 1, 25])),
            ("timed out", [ready], dict(clock=[0, 1, 2, 25])),
        ):
            with self.subTest(reason=reason, options=options):
                self.summary.write_text("")
                with self.assertRaises(SystemExit) as result:
                    self.capture("B", frames, **options)
                self.assertEqual(result.exception.code, 1)
                self.assertFalse((self.out / "B.png").exists())
                self.assertIn(reason, self.summary.read_text())


if __name__ == "__main__":
    unittest.main()
