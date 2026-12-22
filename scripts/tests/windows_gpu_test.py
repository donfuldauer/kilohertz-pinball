"""Synthetic report controls. No adapter or Windows host is required."""

import argparse
import hashlib
import json
from pathlib import Path
import runpy
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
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
        self.args = argparse.Namespace(platform="windows", adapter="Synthetic", size=(64, 64), backend="dx12",
                                       smoke=False, sync="fifo", repeats=2)
        self.device = dict(sdl="windows", kind="DiscreteGpu", adapter="Synthetic", samples=1200,
                           width=64, height=64, hz=60, warm=120, sync="Fifo", backend="Dx12",
                           latency=1, format="Bgra8Unorm", refresh_hz=59.94, scale=1, period_ns=1,
                           display="Panel", desktop="1920x1080", desktop_pixels="1920x1080",
                           desktop_units="1920x1080", window_units="64x64", pixel_density=1, focus="verified", driver="",
                           driver_info="", vendor=123, device=1, state_hash="0000000000000abc", capture_tick=16900, **bench["PRESETS"])
        for preset in bench["PRESETS"]:
            (self.path / f"{preset}.png").write_bytes(capture(len(preset)))
            records = [bench["COLUMNS"]]
            for i in range(1200):
                previous = (i + 1) * 20000000
                tick = 14000 + (120 + i) * 1000 // 60
                probe = 0 if preset in ("Minimum", "Low") else 3000000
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
        for host, backend, adapter in [("windows", "dx12", "RTX 4070"), ("linux", "vulkan", ""),
                                       ("macos", "metal", "")]:
            with self.subTest(host=host):
                options = json.loads(subprocess.check_output(
                    cmd + ["--platform", host], cwd=self.path, text=True))["options"]
                self.assertEqual((options["platform"], options["backend"], options["adapter"]),
                                 (host, backend, adapter))
                if sys.platform in bench["HOSTS"] and bench["HOSTS"][sys.platform] == host:
                    self.assertEqual(options, data["options"])
        for bad in (["--dry-run", "--platform", "linux", "--backend", "dx12"],
                    ["--dry-run", "--platform", "macos", "--backend", "vulkan"],
                    ["--dry-run", "--platform", "windows", "--adapter", " "],
                    ["--platform", "windows"]):
            result = subprocess.run(cmd[:3] + bad, cwd=self.path, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.path / "target").exists())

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

    def test_smoke_is_distinct_from_hardware(self):
        self.args.platform, self.args.backend = "linux", "vulkan"
        self.args.smoke, self.args.repeats = True, 1
        self.device.update(sdl="x11", backend="Vulkan", kind="Cpu", adapter="llvmpipe",
                           warm=2, samples=4, capture_tick=16933, focus="unchecked", refresh_hz=0)
        for preset in bench["PRESETS"]:
            (self.path / f"{preset}-2.csv").unlink()
            file = self.path / f"{preset}-1.csv"
            header, *rows = file.read_text().splitlines()
            rows = [f"{16900 + i * 1000 // 60}," + row.split(",", 1)[1]
                    for i, row in enumerate(rows[:4], 2)]
            file.write_text("\n".join([header] + rows))
        self.assertEqual(self.summary()["device"]["kind"], "Cpu")
        self.args.smoke = False
        with self.assertRaises(ValueError):
            self.summary()

    def test_platform_hardware_checks(self):
        for host, backend, video in [("macos", "metal", "cocoa"), ("linux", "vulkan", "wayland"),
                                     ("linux", "vulkan", "x11")]:
            self.args.platform, self.args.backend, self.args.adapter = host, backend, ""
            self.device.update(sdl=video, backend=backend.title(), kind="IntegratedGpu",
                               pixel_density=2, desktop_pixels="3840x2160", window_units="32x32")
            self.assertTrue(self.summary()["gpu_timestamps"])
            for bad in [dict(adapter="SwiftShader (synthetic)"), dict(driver="llvmpipe"),
                        dict(backend="Dx12"), dict(kind="Cpu"), dict(sdl="windows"),
                        dict(focus="unchecked"), dict(window_units="64x64"),
                        dict(desktop_pixels="1920x1080"), dict(refresh_hz="nan"),
                        dict(period_ns="0"), dict(state_hash="abc"), dict(capture_tick=16901)]:
                with self.subTest(host=host, bad=bad), self.assertRaises(ValueError):
                    self.summary(**bad)

    def test_unavailable_gpu_times_are_not_zero(self):
        with self.assertRaises(ValueError):
            self.summary(period_ns="unavailable")
        self.args.platform, self.args.backend = "linux", "vulkan"
        self.device.update(sdl="x11", backend="Vulkan", period_ns="unavailable")
        with self.assertRaises(ValueError):
            self.summary()
        for file in self.path.glob("*.csv"):
            header, *rows = file.read_text().splitlines()
            file.write_text("\n".join([header] + [row.rsplit(",", 2)[0] + ",," for row in rows]))
        result = self.summary()
        high = result["repeats"]["High"][0]
        self.assertFalse(result["gpu_timestamps"])
        self.assertIsNone(high["gpu_ms"])
        self.assertIsNone(high["probe_ms"])
        self.assertIsNone(high["budgets_hz"]["60"]["gpu_over"])
        self.assertIsNone(result["high_over_low_gpu_p50"])
        self.assertEqual(high["mean_fps"], 50)
        file = self.path / "Low-1.csv"
        file.write_text(file.read_text().replace(",,", ",1,", 1))
        with self.assertRaises(ValueError):
            self.summary()

    def test_macos_metal_host_only_report_and_partial_counters(self):
        self.args.platform, self.args.backend, self.args.adapter = "macos", "metal", "Apple"
        self.device.update(sdl="cocoa", backend="Metal", adapter="Apple Synthetic",
                           kind="IntegratedGpu", pixel_density=2, scale=2,
                           desktop_pixels="3840x2160", window_units="32x32")
        measured = self.summary()
        self.assertTrue(measured["gpu_timestamps"])
        file = self.path / "Medium-1.csv"
        valid = file.read_text()
        for pair in (",3000000", "10000000,", ","):
            file.write_text(valid.replace("10000000,3000000", pair, 1))
            with self.subTest(pair=pair), self.assertRaises(ValueError):
                self.summary()
        file.write_text(valid)
        for file in self.path.glob("*.csv"):
            header, *rows = file.read_text().splitlines()
            file.write_text("\n".join([header] + [row.rsplit(",", 2)[0] + ",," for row in rows]))
        host = self.summary(period_ns="unavailable")
        self.assertFalse(host["gpu_timestamps"])
        self.assertIsNone(host["high_over_low_gpu_p50"])
        for preset in bench["PRESETS"]:
            for i, frame in enumerate(host["repeats"][preset]):
                original = measured["repeats"][preset][i]
                self.assertIsNone(frame["gpu_ms"])
                self.assertIsNone(frame["probe_ms"])
                for key in ("frames", "duration_s", "mean_fps", "present_interval_ms",
                            "acquire_ms", "encode_submit_ms", "present_call_ms"):
                    self.assertEqual(frame[key], original[key])
                for rate, budget in original["budgets_hz"].items():
                    self.assertEqual(frame["budgets_hz"][rate], dict(budget, gpu_over=None))

    def test_rejects_missing_extra_duplicate_or_partial_evidence(self):
        file = self.path / "Medium-1.csv"
        valid = file.read_text()
        for data in (valid.replace("10000000,3000000", ",3000000", 1),
                     valid.replace("20000001", "19999999", 1),
                     valid.replace("40000000,40000001", "39999999,40000001", 1),
                     valid + "\n" + valid.splitlines()[-1], valid.rsplit("\n", 1)[0]):
            file.write_text(data)
            with self.assertRaises(ValueError):
                self.summary()
        file.unlink()
        with self.assertRaises(ValueError):
            self.summary()
        file.write_text(valid)
        extra = self.path / "Medium-3.csv"
        extra.write_text(valid)
        with self.assertRaises(ValueError):
            self.summary()
        extra.unlink()
        (self.path / "device.tsv").write_text("focus\tverified\n" * 2)
        with self.assertRaises(ValueError):
            bench["summarize"](self.path, self.args, [])
        png = bytearray(capture())
        png[25] = 6  # RGBA instead of the native RGB format.
        (self.path / "High.png").write_bytes(png)
        with self.assertRaises(ValueError):
            self.summary()

    def test_archive_contains_only_evidence_and_verified_digests(self):
        run = self.path / "run"
        run.mkdir()
        self.path = run
        for name in ["run.json", "summary.json", "cargo.log", "device.tsv", "Low-1.csv", "High.png",
                     "unrelated.txt"]:
            (run / name).write_bytes(name.encode())
        with zipfile.ZipFile(bench["package"](run)) as z:
            self.assertNotIn("unrelated.txt", z.namelist())
            manifest = json.loads(z.read("sha256.json"))
            self.assertEqual(set(manifest), set(z.namelist()) - {"sha256.json"})
            for name, digest in manifest.items():
                self.assertEqual(hashlib.sha256(z.read(name)).hexdigest(), digest)
