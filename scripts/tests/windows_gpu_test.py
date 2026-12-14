"""Synthetic report controls. No adapter or Windows host is required."""

import argparse
import json
from pathlib import Path
import runpy
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib

SCRIPT = Path(__file__).resolve().parents[1] / "windows_gpu" / "run.py"
bench = runpy.run_path(str(SCRIPT))


def capture(green=255):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    header = struct.pack(">IIBBBBB", 64, 64, 8, 2, 0, 0, 0)
    pixels = (b"\x00" + bytes([0, green, 0]) * 64) * 64
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(pixels))
            + chunk(b"IEND", b""))


class Benchmark(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name)
        self.args = argparse.Namespace(adapter="Synthetic", size=(64, 64), backend="dx12",
                                       smoke=False, sync="fifo", repeats=2)
        self.device = dict(sdl="windows", kind="DiscreteGpu", adapter="Synthetic", samples=1200,
                           width=64, height=64, hz=60, warm=120, sync="Fifo", backend="Dx12",
                           latency=1, format="Bgra8Unorm", refresh_hz=59.94, scale=1, period_ns=1,
                           state_hash="abc", capture_tick=16900, **bench["PRESETS"])
        for preset in bench["PRESETS"]:
            (self.path / f"{preset}.png").write_bytes(capture(len(preset)))
            records = [bench["COLUMNS"]]
            for i in range(1200):
                previous = (i + 1) * 20000000
                tick = 14000 + (120 + i) * 1000 // 60
                probe = 0 if preset == "Low" else 3000000
                records.append(f"{tick},{previous},{previous+1},{previous+2},{previous+3},"
                               f"{previous+20000000},{7000000+probe},{probe}")
            for repeat in (1, 2):
                (self.path / f"{preset}-{repeat}.csv").write_text("\n".join(records))

    def summary(self, **changes):
        fields = self.device | changes
        (self.path / "device.tsv").write_text("".join(f"{k}\t{v}\n" for k, v in fields.items()))
        drivers = [{"Name": "Synthetic", "DriverVersion": "123"}]
        return bench["summarize"](self.path, self.args, drivers)

    def test_cross_platform_dry_run(self):
        cmd = [sys.executable, "-I", str(SCRIPT), "--dry-run", "--sync", "immediate"]
        data = json.loads(subprocess.check_output(cmd, cwd=self.path, text=True))
        self.assertIn("--release", data["command"])
        self.assertEqual(data["options"]["sync"], "immediate")
        self.assertEqual(data["options"]["adapter"], "RTX 4070")

    def test_percentiles_and_refresh_thresholds(self):
        stats = bench["distribution"](list(reversed(range(1_000_000, 101_000_000, 1_000_000))))
        self.assertEqual(stats, {"p50": 50, "p95": 95, "p99": 99})
        report = self.summary()
        frame = report["repeats"]["High"][1]
        self.assertEqual(frame["gpu_ms"]["p95"], 10)
        self.assertEqual(frame["present_interval_ms"]["p99"], 20)
        self.assertEqual(frame["mean_fps"], 50)
        self.assertEqual(frame["budgets_hz"]["60"]["gpu_over"], 0)
        self.assertEqual(frame["budgets_hz"]["144"]["gpu_over"], 1200)
        self.assertEqual(frame["budgets_hz"]["59.94"]["cadence_over"], 1200)

    def test_rejects_wrong_hardware_or_short_run(self):
        for change in (dict(adapter="Other"), dict(adapter="Synthetic unmatched"),
                       dict(kind="Cpu"), dict(sync="Immediate"), dict(backend="Vulkan"),
                       dict(latency=2), dict(refresh_hz=0), dict(width=63), dict(Low=1),
                       dict(period_ns="nan"), dict(samples=1199), dict(capture_tick=1)):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.summary(**change)

    def test_rejects_corrupt_trace_or_incomplete_capture(self):
        file = self.path / "Low-1.csv"
        valid = file.read_text()
        for data in (valid.splitlines()[0], valid.replace("16000,", "16001,", 1),
                     valid.replace("7000000,0", "0,0", 1), valid.replace("7000000,0", "7000000,10", 1)):
            file.write_text(data)
            with self.assertRaises(ValueError):
                self.summary()
        file.write_text(valid)
        (self.path / "High.png").write_bytes(capture()[:-12])
        with self.assertRaises(ValueError):
            self.summary()

    def test_rejects_corrupt_or_duplicate_images(self):
        corrupt = bytearray(capture())
        corrupt[len(corrupt)//2] ^= 0xff
        for png in (corrupt, (self.path / "Low.png").read_bytes()):
            (self.path / "High.png").write_bytes(png)
            with self.assertRaises(ValueError):
                self.summary()
