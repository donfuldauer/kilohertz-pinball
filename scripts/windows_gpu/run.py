"""Benchmark Sky Deck on Windows, Linux or macOS. See README.md for metric definitions."""

import argparse
import csv
import datetime
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import struct
import subprocess
import sys
import zipfile
import zlib

ROOT = Path(__file__).resolve().parents[2]
HOSTS = {"win32": "windows", "linux": "linux", "darwin": "macos"}
BACKENDS = {"windows": ("dx12", "vulkan"), "linux": ("vulkan",), "macos": ("metal",)}
VIDEO = {"windows": ("windows",), "linux": ("x11", "wayland"), "macos": ("cocoa",)}
PRESETS = {"Minimum": 0.7, "Low": 0.85, "Medium": 1, "High": 1, "Ultra": 1.25}
COLUMNS = "tick,previous_ns,start_ns,acquired_ns,submitted_ns,presented_ns,gpu_ns,probe_ns"
COMMAND = ["cargo", "test", "--locked", "--release", "-p", "pin_app", "--features", "gpu-tests",
           "--test", "windows_gpu", "--", "--ignored", "--exact", "standard_camera", "--nocapture"]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def distribution(values):
    ordered = sorted(values)
    return {f"p{p}": ordered[math.ceil(p * len(values) / 100) - 1] / 1e6 for p in (50, 95, 99)}


def trace(path, count, warm, hz, start_tick, refresh, probes, counters=True):
    intervals, gpu, acquire, submit, present, reflection = [], [], [], [], [], []
    prev = None
    with path.open(encoding="utf8", newline="") as f:
        rows = csv.reader(f)
        require(next(rows, []) == COLUMNS.split(","), f"{path}: unknown columns")
        for i, row in enumerate(rows):
            require(len(row) == 8 and i < count, f"{path}: unexpected row {i}")
            tick, previous, start, got, sent, end = map(int, row[:6])
            require(tick == start_tick + (warm + i) * 1000 // hz, f"{path}: wrong replay tick")
            require((prev is None or prev == previous) and 0 < previous <= start <= got <= sent <= end
                    and previous < end < 2**64, f"{path}: invalid frame {i}")
            prev = end
            intervals.append(end - previous)
            acquire.append(got - start)
            submit.append(sent - got)
            present.append(end - sent)
            if counters:
                total, probe = map(int, row[6:])
                require(0 <= probe < total < 2**64, f"{path}: invalid GPU times at {i}")
                gpu.append(total)
                reflection.append(probe)
            else:
                require(row[6:] == ["", ""], f"{path}: unexpected GPU data at {i}")
    require(len(intervals) == count, f"{path}: expected {count} frames")
    require(not counters or any(reflection) == probes, f"{path}: unexpected probe activity")
    budgets = {}
    for rate in sorted({60, 120, 144, refresh}):
        limit = 1e9 / rate
        budgets[f"{rate:g}"] = dict(budget_ms=limit/1e6,
                                    gpu_over=sum(x > limit for x in gpu) if counters else None,
                                    cadence_over=sum(x > limit for x in intervals))
    return dict(frames=count, duration_s=sum(intervals)/1e9, mean_fps=count * 1e9 / sum(intervals),
                present_interval_ms=distribution(intervals), acquire_ms=distribution(acquire),
                encode_submit_ms=distribution(submit), present_call_ms=distribution(present),
                gpu_ms=distribution(gpu) if counters else None,
                probe_ms=distribution(reflection) if counters else None,
                budgets_hz=budgets, sha256=hashlib.sha256(path.read_bytes()).hexdigest())


def capture_digest(path, size):
    png = path.read_bytes()
    require(png.startswith(b"\x89PNG\r\n\x1a\n") and png[12:16] == b"IHDR"
            and struct.unpack(">II", png[16:24]) == size, f"{path}: invalid PNG header")
    offset = 8
    # The native capture writer emits non-interlaced, 8-bit RGB.
    require(png[8:12] == struct.pack(">I", 13) and png[24:29] == bytes([8, 2, 0, 0, 0]),
            f"{path}: unsupported PNG encoding")
    image = bytearray()
    while offset + 12 <= len(png):
        length, tag = struct.unpack_from(">I4s", png, offset)
        end = offset + length + 8
        require(end + 4 <= len(png) and zlib.crc32(png[offset+4:end]) ==
                struct.unpack_from(">I", png, end)[0], f"{path}: corrupt PNG chunk")
        offset = end + 4
        if tag == b"IDAT" and length:
            image.extend(png[end-length:end])
        if tag == b"IEND":
            require(image and length == 0 and offset == len(png), f"{path}: invalid PNG end")
            stride = 1 + size[0] * 3
            decoded = zlib.decompressobj()
            rows = decoded.decompress(image, stride * size[1] + 1)
            require(decoded.eof and not decoded.unused_data and len(rows) == stride * size[1]
                    and max(rows[::stride]) <= 4, f"{path}: invalid PNG scanlines")
            return hashlib.sha256(png).hexdigest()
    raise ValueError(f"{path}: incomplete capture")


def dimensions(text):
    require(re.fullmatch(r"[1-9][0-9]*x[1-9][0-9]*", text), f"invalid dimensions {text!r}")
    return tuple(map(int, text.split("x")))


def summarize(folder, args, drivers):
    meta = {}
    with (folder / "device.tsv").open(encoding="utf8", newline="") as f:
        for key, value in csv.reader(f, delimiter="\t", quoting=csv.QUOTE_NONE):
            require(key and key not in meta, f"duplicate or empty field {key!r}")
            meta[key] = value
    host = args.platform
    windows = host == "windows"
    size = (int(meta["width"]), int(meta["height"]))
    require(size == args.size and meta["backend"].lower() == args.backend
            and args.backend in BACKENDS[host] and meta["sdl"] in VIDEO[host]
            and meta["sync"].lower() == args.sync, "wrong resolution, backend, SDL driver or sync")
    hz, warm, samples = (int(meta[key]) for key in ("hz", "warm", "samples"))
    refresh = float(meta["refresh_hz"])
    counters = meta["period_ns"] != "unavailable"
    require(not windows or counters, "Windows requires GPU timestamps")
    require(not counters or 0 < float(meta["period_ns"]) < math.inf, "invalid timestamp period")
    density = float(meta["pixel_density"])
    require(meta["latency"] == "1" and meta["format"] == "Bgra8Unorm"
            and 0 < float(meta["scale"]) < math.inf and 0 < density < math.inf
            and meta["display"].strip() and 0 <= refresh <= 1000,
            "missing or invalid display metadata")
    desktop = dimensions(meta["desktop_pixels"])
    dimensions(meta["desktop"])  # SDL mode may use different units than the window bounds.
    bounds = dimensions(meta["desktop_units"])
    for units, pixels in ((bounds, desktop),
                          (dimensions(meta["window_units"]), size)):
        require(all(abs(u * density - px) <= 1 for u, px in zip(units, pixels)),
                "inconsistent pixel density or dimensions")
    require(all(d >= w for d, w in zip(desktop, size)), "surface larger than display")
    require(meta["adapter"].strip() and meta["kind"].strip()
            and all(0 <= int(meta[k]) < 2**32 for k in ("vendor", "device"))
            and {"driver", "driver_info"} <= meta.keys(), "missing adapter metadata")
    require(re.fullmatch("[0-9a-f]{16}", meta["state_hash"]) and int(meta["state_hash"], 16),
            "invalid replay hash")
    if args.smoke:
        require((hz, warm, samples) == (60, 2, 4) and args.repeats == 1
                and meta["focus"] == "unchecked", "unexpected smoke clip")
    else:
        require(meta["focus"] == "verified" and 2 <= args.repeats <= 10,
                "unverified focus or invalid repeat count")
        kinds = {"DiscreteGpu"} if windows else {"DiscreteGpu", "IntegratedGpu"}
        description = " ".join(meta[k] for k in ("adapter", "driver", "driver_info"))
        require(args.adapter.casefold() in meta["adapter"].casefold() and meta["kind"] in kinds
                and not re.search("llvmpipe|lavapipe|swiftshader|software|basic render driver",
                                  description, re.I), "wrong adapter or software renderer")
        if windows:
            require(args.adapter.strip() and any(
                d["Name"].casefold() == meta["adapter"].casefold()
                and (d["DriverVersion"] or "").strip() for d in drivers),
                "cannot identify the selected display driver")
        require(60 <= hz <= 1000 and math.floor(refresh + 0.5) == hz
                and (warm, samples) == (2 * hz, 20 * hz), "missing refresh or short clip")
    start = 16900 if args.smoke else 14000
    capture_tick = int(meta["capture_tick"])
    require(16900 <= capture_tick < 17000 and any(
        start + i * 1000 // hz == capture_tick for i in range(warm, warm + samples)),
        "invalid multiball capture tick")
    expected = {f"{p}-{i}.csv" for p in PRESETS for i in range(1, args.repeats + 1)}
    require({f.name for f in folder.glob("*.csv")} == expected
            and {f.name for f in folder.glob("*.png")} == {f"{p}.png" for p in PRESETS},
            "missing or unexpected preset or repeat")
    results, captures = {}, {}
    for preset, scale in PRESETS.items():
        require(float(meta[preset]) == scale, f"unexpected {preset} scene scale")
        digest = capture_digest(folder / f"{preset}.png", size)
        require(digest not in captures.values(), f"{preset}: duplicate capture")
        captures[preset] = digest
        results[preset] = [trace(folder / f"{preset}-{i}.csv", samples, warm, hz,
                                  start, refresh or hz, preset not in ("Minimum", "Low"), counters)
                           for i in range(1, args.repeats + 1)]
    ratios = [hi["gpu_ms"]["p50"] / lo["gpu_ms"]["p50"]
              for hi, lo in zip(results["High"], results["Low"])] if counters else None
    return dict(device=meta, gpu_timestamps=counters, repeats=results,
                high_over_low_gpu_p50=ratios, capture_sha256=captures)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=BACKENDS, help="preview another OS with --dry-run only")
    parser.add_argument("--adapter", help="hardware runs only, required adapter name substring (Windows default RTX 4070)")
    parser.add_argument("--backend", choices=["dx12", "vulkan", "metal"])
    parser.add_argument("--sync", choices=["fifo", "immediate"], default="fifo")
    parser.add_argument("--size", help="physical pixels, e.g. 2560x1440")
    parser.add_argument("--repeats", type=int, choices=range(2, 11), default=3)
    parser.add_argument("--smoke", action="store_true", help="tiny functional run, permits software and ignores --adapter")
    parser.add_argument("--dry-run", action="store_true", help="print plan without writes or builds")
    args = parser.parse_args()
    require(args.platform is None or args.dry_run, "--platform requires --dry-run")
    args.platform = args.platform or HOSTS.get(sys.platform)
    require(args.platform in BACKENDS, "unsupported native host")
    if args.adapter is None:
        args.adapter = "RTX 4070" if args.platform == "windows" else ""
    else:
        require(args.adapter.strip(), "missing adapter check")
    args.adapter = args.adapter.strip()
    defaults = BACKENDS[args.platform]
    args.backend = args.backend or defaults[-1 if args.smoke else 0]
    require(args.backend in defaults, f"{args.backend} unsupported on {args.platform}")
    args.size = dimensions(args.size or ("640x360" if args.smoke else "1920x1080"))
    require(len(args.size) == 2 and all(64 <= x <= 8192 for x in args.size), "invalid size")
    if args.smoke:
        args.repeats = 1
    if args.dry_run:
        print(json.dumps(dict(options=vars(args), command=COMMAND, presets=PRESETS)))
        return
    utc = datetime.datetime.now(datetime.timezone.utc)
    folder = ROOT / "target" / "windows-gpu" / utc.strftime("%Y%m%dT%H%M%S%fZ")
    folder.mkdir(parents=True)
    print("Saving diagnostics in", folder, flush=True)

    def output(*cmd):
        return subprocess.check_output(cmd, cwd=ROOT, text=True).strip()

    drivers = []
    if sys.platform == "win32":
        values = output("powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
                        "Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion | "
                        "ConvertTo-Json -Compress")
        drivers = json.loads(values)
        if isinstance(drivers, dict):
            drivers = [drivers]
    run = dict(options=vars(args), utc=utc.isoformat(), os=platform.platform(), drivers=drivers,
               revision=output("git", "rev-parse", "HEAD"), dirty=bool(output("git", "status", "--porcelain")),
               command=COMMAND, scope="smoke only" if args.smoke else "windowed renderer only")
    require(re.fullmatch("[0-9a-f]{40}(?:[0-9a-f]{24})?", run["revision"]), "invalid source revision")
    (folder / "run.json").write_text(json.dumps(run, indent=2), encoding="utf8")
    env = dict(os.environ, WGPU_BACKEND=args.backend, PIN_BENCH_DIR=str(folder),
               PIN_BENCH_WIDTH=str(args.size[0]), PIN_BENCH_HEIGHT=str(args.size[1]),
               PIN_BENCH_SYNC=args.sync, PIN_BENCH_ADAPTER=args.adapter,
               PIN_BENCH_REPEATS=str(args.repeats), PIN_BENCH_SMOKE=str(int(args.smoke)))
    with (folder / "cargo.log").open("wb") as log:
        subprocess.run(COMMAND, cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    result = summarize(folder, args, drivers)
    (folder / "summary.json").write_text(json.dumps(dict(run=run, **result), indent=2,
                                                    allow_nan=False), encoding="utf8")
    archive = package(folder)
    print(run["scope"], archive)


def package(folder):
    archive = folder.with_suffix(".zip")
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED) as z:
        names = ["run.json", "summary.json", "device.tsv", "cargo.log"]
        names += sorted(p.name for p in folder.iterdir() if p.suffix in (".csv", ".png"))
        digests = {}
        for name in names:
            data = (folder / name).read_bytes()
            digests[name] = hashlib.sha256(data).hexdigest()
            z.writestr(name, data)
        z.writestr("sha256.json", json.dumps(digests, indent=2))
    with zipfile.ZipFile(archive) as z:
        require(json.loads(z.read("sha256.json")) == digests, "ZIP manifest mismatch")
        for name, digest in digests.items():
            require(hashlib.sha256(z.read(name)).hexdigest() == digest, f"ZIP mismatch {name}")
    return archive


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, csv.Error, struct.error, zlib.error, zipfile.BadZipFile,
            subprocess.CalledProcessError) as error:
        sys.exit(f"No hardware verdict. Inspect diagnostics if created. {error}")
