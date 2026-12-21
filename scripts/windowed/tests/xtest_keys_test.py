"""Unit tests of the shared XTest key helper (#582): key-name and keycode
resolution, and structure guards over the windowed scripts. No X server, no
libX11, no xdotool, no sleeping."""
import glob
import importlib.util
import os
import re
import shutil
import subprocess
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
WIN = os.path.dirname(HERE)
FIVE = ["kp033_presets.sh", "kp115_backbox.sh", "kp223_pause.sh",
        "kp237_trails.sh", "kp259_score_devices.sh"]

spec = importlib.util.spec_from_file_location("xtest_keys", os.path.join(WIN, "xtest_keys.py"))
xk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(xk)


def text(name):
    with open(os.path.join(WIN, name)) as f:
        return f.read()


class ParseKey(unittest.TestCase):
    def test_code_forms(self):
        self.assertEqual(xk.parse_key("code:50"), ("code", 50))
        self.assertEqual(xk.parse_key("code:8"), ("code", 8))
        self.assertEqual(xk.parse_key("code:255"), ("code", 255))

    def test_bad_codes_rejected(self):
        for bad in ("code:7", "code:256", "code:", "code:x", "code:-1", "code:5 0"):
            with self.assertRaises(ValueError, msg=bad):
                xk.parse_key(bad)

    def test_names_are_keysyms(self):
        for n in ("Control_R", "Shift_R", "F1", "space"):
            self.assertEqual(xk.parse_key(n), ("sym", n))

    def test_empty_rejected(self):
        with self.assertRaises(ValueError):
            xk.parse_key("")


class ResolveKeycode(unittest.TestCase):
    def fakes(self, table):
        calls = {"s": [], "k": []}

        def s2k(b):
            calls["s"].append(b)
            return b if b in table else 0

        def k2c(ks):
            calls["k"].append(ks)
            return table.get(ks, 0)

        return s2k, k2c, calls

    def test_name_goes_through_both_lookups_once(self):
        s2k, k2c, calls = self.fakes({b"F1": 67})
        self.assertEqual(xk.resolve_keycode("F1", s2k, k2c), 67)
        self.assertEqual(calls, {"s": [b"F1"], "k": [b"F1"]})

    def test_code_never_uses_a_keysym_lookup(self):
        # Regression: `code:50` was read as a keysym name by `xdotool keydown 50`.
        s2k, k2c, calls = self.fakes({})
        self.assertEqual(xk.resolve_keycode("code:50", s2k, k2c), 50)
        self.assertEqual(calls, {"s": [], "k": []})

    def test_right_hand_modifiers_are_one_keycode(self):
        s2k, k2c, _ = self.fakes({b"Control_R": 105, b"Shift_R": 62})
        for name, code in (("Control_R", 105), ("Shift_R", 62)):
            got = xk.resolve_keycode(name, s2k, k2c)
            self.assertIsInstance(got, int)
            self.assertEqual(got, code)

    def test_nosymbol_never_reaches_keycode_lookup(self):
        # An unknown name is keysym 0; the keycode lookup must not run for it.
        s2k, k2c, calls = self.fakes({0: 204})
        with self.assertRaisesRegex(ValueError, "unknown key"):
            xk.resolve_keycode("NoSuchKey", s2k, k2c)
        self.assertEqual(calls["k"], [])

    def test_unknown_name_reported(self):
        s2k, k2c, _ = self.fakes({})
        with self.assertRaisesRegex(ValueError, "unknown key"):
            xk.resolve_keycode("NoSuchKey", s2k, k2c)


def scripts_with_keys():
    out = []
    for p in sorted(glob.glob(os.path.join(WIN, "*.sh"))):
        if re.search(r"^\s*(\S.*[;&|]\s*)?key (down|up|tap) ", open(p).read(), re.M):
            out.append(os.path.basename(p))
    return out


class ScriptStructure(unittest.TestCase):
    def test_no_xdotool_key_commands(self):
        for p in glob.glob(os.path.join(WIN, "*.sh")):
            t = open(p).read()
            code = "\n".join(l for l in t.splitlines() if not l.lstrip().startswith("#"))
            for bad in ("xdotool key", "xdotool keydown", "xdotool keyup"):
                self.assertNotIn(bad, code, p)

    def test_only_search_and_windowactivate(self):
        for p in glob.glob(os.path.join(WIN, "*.sh")):
            for l in open(p).read().splitlines():
                if l.lstrip().startswith("#"):
                    continue
                for sub in re.findall(r"(?:^|[;&|(]\s*|\$\(\s*)xdotool\s+([a-z]+)", l):
                    self.assertIn(sub, ("search", "windowactivate"), p)

    def test_no_copied_helper(self):
        for p in glob.glob(os.path.join(WIN, "*.sh")):
            t = open(p).read()
            self.assertNotIn("xtest.py", t, p)
            self.assertNotIn("XTestFakeKeyEvent", t, p)
            self.assertNotIn("xtest_py", t, p)

    def test_key_users_source_the_library(self):
        users = scripts_with_keys()
        for n in FIVE:
            self.assertIn(n, users)
        for n in users:
            self.assertIn("xtest_keys.sh", text(n), n)

    def test_files_and_modes(self):
        self.assertTrue(os.path.isfile(os.path.join(WIN, "xtest_keys.sh")))
        self.assertTrue(os.path.isfile(os.path.join(WIN, "xtest_keys.py")))
        for n in FIVE:
            self.assertTrue(os.access(os.path.join(WIN, n), os.X_OK), n)

    def test_syntax(self):
        files = ["xtest_keys.sh"] + FIVE
        for shell in ("sh", "bash"):
            if shutil.which(shell) is None:
                continue
            for n in files:
                r = subprocess.run([shell, "-n", os.path.join(WIN, n)], capture_output=True)
                self.assertEqual(r.returncode, 0, (shell, n, r.stderr))

    def test_library_defines_key_from_any_cwd(self):
        # The library locates xtest_keys.py from KP_WINDOWED_DIR, whatever the cwd.
        r = subprocess.run(
            ["sh", "-c", 'KP_WINDOWED_DIR="$1"; . "$1/xtest_keys.sh"; cd /; '
             'type key >/dev/null && printf %s "$KP_XTEST_KEYS_PY"', "sh", WIN],
            capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout, os.path.join(WIN, "xtest_keys.py"))


if __name__ == "__main__":
    unittest.main()
