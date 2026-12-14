"""#365 KP-157 (D45, REQ-WEB-003): self-test of adv.py, run by scripts/web/run_engines.sh before
it builds the per-tick budget cases (`python3 -I adv_test.py`; exit 0 = every test passed).

Checks the recording bytes against pin_sim::replay::Recording's format (header, 24-byte events,
FNV-1a 64 trailer), the tilt-tick rule on hand-made digest texts (tilt, never, malformed, commands
after the tilt) and the bundle rewrite (script_entry, the rules entry swapped, other entries kept
byte for byte).
"""
import importlib.util
import io
import os
import struct
import tempfile
import unittest
import zipfile

_spec = importlib.util.spec_from_file_location(
    "adv", os.path.join(os.path.dirname(os.path.abspath(__file__)), "adv.py")
)
adv = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(adv)

EMPTY = "cbf29ce484222325"


def digests(queues):
    """A format_digests text whose tick k has queue digest queues[k] (other columns constant)."""
    return "".join(f"{k} 0000000000000001 0000000000000002 {q}\n" for k, q in enumerate(queues))


class RecordingTest(unittest.TestCase):
    def test_header_events_and_trailer(self):
        b = adv.recording()
        self.assertEqual(b[:8], b"KHZREPL\0")
        version, seed, table_hash, ticks, count = struct.unpack_from("<IQQQQ", b, 8)
        self.assertEqual((version, seed, table_hash), (1, 1, 0))
        self.assertEqual(ticks, adv.TICKS)
        self.assertEqual(count, len(adv.EDGES))
        self.assertEqual(len(b), 44 + 24 * count + 8)
        self.assertEqual(struct.unpack_from("<Q", b, len(b) - 8)[0], adv.fnv1a64(b[:-8]))
        last = 0
        for k in range(count):
            tick, ts, kind, code, p0, p1, value = struct.unpack_from("<QQBBBBI", b, 44 + 24 * k)
            self.assertTrue(1 <= tick <= ticks and tick >= last)
            last = tick
            self.assertEqual(ts, (tick - 1) * 1_000_000 + 500_000)
            self.assertEqual((kind, p0, p1), (0, 0, 0))
            self.assertIn(code, (2, 3, 4, 5))
            self.assertIn(value, (0, 1))

    def test_two_edges_only_on_the_fault_tick(self):
        per_tick = {}
        for tick, _, _ in adv.EDGES:
            per_tick[tick] = per_tick.get(tick, 0) + 1
        self.assertEqual([t for t, n in per_tick.items() if n == 2], [adv.TILT_TICK - 1])
        self.assertTrue(all(n <= 2 for n in per_tick.values()))

    def test_fnv1a64_known_values(self):
        self.assertEqual(adv.fnv1a64(b""), 0xCBF29CE484222325)
        self.assertEqual(adv.fnv1a64(b"a"), 0xAF63DC4C8601EC8C)


class TiltTickTest(unittest.TestCase):
    def test_tilt(self):
        self.assertEqual(adv.tilt_tick(digests([EMPTY, "a", "b", EMPTY, EMPTY])), 3)

    def test_never(self):
        self.assertIsNone(adv.tilt_tick(digests([EMPTY, "a", "b", "c"])))

    def test_commands_after_the_tilt(self):
        with self.assertRaises(ValueError):
            adv.tilt_tick(digests([EMPTY, "a", EMPTY, "b"]))

    def test_malformed(self):
        for text in ["", "0 1 2\n", "1 a b c\n", "0 a b c\n2 a b c\n"]:
            with self.assertRaises(ValueError):
                adv.tilt_tick(text)


class BundleTest(unittest.TestCase):
    def test_rewrite(self):
        with tempfile.TemporaryDirectory() as d:
            base = os.path.join(d, "base.zip")
            with zipfile.ZipFile(base, "w") as z:
                z.writestr("a.bin", b"\x00\x01")
                z.writestr("table.toml", 'x = 1\nscript_entry = "rules.lua"\ny = 2\n')
                z.writestr("rules.lua", "old")
            dest = os.path.join(d, "out.zip")
            adv.rewrite_bundle(base, dest, "rules.wasm", b"\x00asm")
            with zipfile.ZipFile(dest) as z:
                self.assertEqual([i.filename for i in z.infolist()], ["a.bin", "table.toml", "rules.wasm"])
                self.assertEqual(z.read("a.bin"), b"\x00\x01")
                self.assertEqual(z.read("table.toml"), b'x = 1\nscript_entry = "rules.wasm"\ny = 2\n')
                self.assertEqual(z.read("rules.wasm"), b"\x00asm")

    def test_rewrite_needs_one_script_entry(self):
        with tempfile.TemporaryDirectory() as d:
            base = os.path.join(d, "base.zip")
            with zipfile.ZipFile(base, "w") as z:
                z.writestr("table.toml", "x = 1\n")
            with self.assertRaises(SystemExit):
                adv.rewrite_bundle(base, os.path.join(d, "out.zip"), "rules.lua", b"")


if __name__ == "__main__":
    out = io.StringIO()
    r = unittest.TextTestRunner(stream=out, verbosity=1).run(
        unittest.defaultTestLoader.loadTestsFromModule(__import__("__main__"))
    )
    print(out.getvalue().strip().split("\n")[-1])
    raise SystemExit(0 if r.wasSuccessful() else 1)
