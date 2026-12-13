"""Benchmark Sky Deck on a Windows desktop. See README.md for metric definitions."""

import argparse
import csv
import datetime
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import struct
import subprocess
import sys
import zipfile
import zlib

ROOT = Path(__file__).resolve().parents[2]
PRESETS = {"Low": 0.5, "Medium": 1, "High": 1}
COLUMNS = "tick,previous_ns,start_ns,acquired_ns,submitted_ns,presented_ns,gpu_ns,probe_ns"
COMMAND = ["cargo", "test", "--locked", "--release", "-p", "pin_app", "--features", "gpu-tests",
           "--test", "windows_gpu", "--", "--ignored", "--exact", "standard_camera", "--nocapture"]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def distribution(values):
    ordered = sorted(values)
    return {f"p{p}": ordered[math.ceil(p * len(values) / 100) - 1] / 1e6 for p in (50, 95, 99)}


def trace(path, count, warm, hz, start_tick, refresh, probes):
    intervals, gpu, acquire, submit, present, reflection = [], [], [], [], [], []
    prev = None
    with path.open(encoding="utf8", newline="") as f:
        rows = csv.reader(f)
        require(next(rows, []) == COLUMNS.split(","), f"{path}: unknown columns")
        for i, row in enumerate(rows):
            tick, previous, start, got, sent, end, total, probe = map(int, row)
            require(tick == start_tick + (warm + i) * 1000 // hz, f"{path}: wrong replay tick")
            require((prev is None or prev == previous) and 0 < previous <= start <= got <= sent <= end
                    and end > previous and 0 <= probe < total, f"{path}: invalid frame {i}")
            prev = end
            intervals.append(end - previous)
            acquire.append(got - start)
            submit.append(sent - got)
            present.append(end - sent)
            gpu.append(total)
            reflection.append(probe)
    require(len(gpu) == count, f"{path}: expected {count} frames")
    require(any(reflection) == probes, f"{path}: unexpected probe activity")
    budgets = {}
    for rate in sorted({60, 120, 144, refresh}):
        limit = 1e9 / rate
        budgets[f"{rate:g}"] = dict(budget_ms=limit/1e6,
                                    gpu_over=sum(x > limit for x in gpu),
                                    cadence_over=sum(x > limit for x in intervals))
    return dict(frames=count, duration_s=sum(intervals)/1e9, mean_fps=count * 1e9 / sum(intervals),
                present_interval_ms=distribution(intervals), acquire_ms=distribution(acquire),
                encode_submit_ms=distribution(submit), present_call_ms=distribution(present),
                gpu_ms=distribution(gpu), probe_ms=distribution(reflection), budgets_hz=budgets)


def capture_digest(path, size):
    png = path.read_bytes()
    require(png.startswith(b"\x89PNG\r\n\x1a\n") and png[12:16] == b"IHDR"
            and struct.unpack(">II", png[16:24]) == size, f"{path}: invalid PNG header")
    offset = 8
    image = False
    while offset + 12 <= len(png):
        length, tag = struct.unpack_from(">I4s", png, offset)
        end = offset + length + 8
        require(end + 4 <= len(png) and zlib.crc32(png[offset+4:end]) ==
                struct.unpack_from(">I", png, end)[0], f"{path}: corrupt PNG chunk")
        offset = end + 4
        if tag == b"IDAT" and length:
            image = True
        if tag == b"IEND":
            require(image and length == 0 and offset == len(png), f"{path}: invalid PNG end")
            return hashlib.sha256(png).hexdigest()
    raise ValueError(f"{path}: incomplete capture")


def summarize(folder, args, drivers):
    with (folder / "device.tsv").open(encoding="utf8", newline="") as f:
        meta = dict(csv.reader(f, delimiter="\t", quoting=csv.QUOTE_NONE))
    size = (int(meta["width"]), int(meta["height"]))
    require(size == args.size and meta["backend"].lower() == args.backend
            and meta["sync"].lower() == args.sync, "wrong resolution, backend or sync")
    hz, warm, samples = (int(meta[key]) for key in ("hz", "warm", "samples"))
    refresh = float(meta["refresh_hz"])
    require(meta["latency"] == "1" and meta["format"] == "Bgra8Unorm"
            and all(0 < float(meta[k]) < math.inf for k in ("period_ns", "scale")),
            "missing timestamp or display metadata")
    require(meta["adapter"].strip() and int(meta["state_hash"], 16)
            and 16900 <= int(meta["capture_tick"]) < 17000, "missing adapter or multiball replay")
    if args.smoke:
        require((hz, warm, samples) == (60, 2, 4), "unexpected smoke clip")
    else:
        require(meta["sdl"] == "windows" and args.adapter.lower() in meta["adapter"].lower()
                and meta["kind"] == "DiscreteGpu",
                "wrong adapter or software renderer")
        require(any(d["Name"].casefold() == meta["adapter"].casefold() and d["DriverVersion"]
                    for d in drivers), "cannot identify the selected display driver")
        require(60 <= hz <= 1000 and abs(hz - refresh) <= 0.5
                and (warm, samples) == (2 * hz, 20 * hz), "missing refresh or short clip")
    results, captures = {}, {}
    for preset, scale in PRESETS.items():
        require(float(meta[preset]) == scale, f"unexpected {preset} scene scale")
        digest = capture_digest(folder / f"{preset}.png", size)
        require(digest not in captures.values(), f"{preset}: duplicate capture")
        captures[preset] = digest
        results[preset] = [trace(folder / f"{preset}-{i}.csv", samples, warm, hz,
                                  16900 if args.smoke else 14000, refresh or hz, preset != "Low")
                           for i in range(1, args.repeats + 1)]
    ratios = [hi["gpu_ms"]["p50"] / lo["gpu_ms"]["p50"]
              for hi, lo in zip(results["High"], results["Low"])]
    return dict(device=meta, repeats=results, high_over_low_gpu_p50=ratios, capture_sha256=captures)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adapter", default="RTX 4070", help="required discrete adapter name substring")
    parser.add_argument("--backend", choices=["dx12", "vulkan"])
    parser.add_argument("--sync", choices=["fifo", "immediate"], default="fifo")
    parser.add_argument("--size", help="physical pixels, e.g. 2560x1440")
    parser.add_argument("--repeats", type=int, choices=range(2, 11), default=3)
    parser.add_argument("--smoke", action="store_true", help="tiny functional run, permits software")
    parser.add_argument("--dry-run", action="store_true", help="print plan without writes or builds")
    args = parser.parse_args()
    require(args.adapter.strip(), "missing adapter check")
    args.backend = args.backend or ("vulkan" if args.smoke else "dx12")
    args.size = tuple(map(int, (args.size or ("640x360" if args.smoke else "1920x1080")).split("x")))
    require(len(args.size) == 2 and all(64 <= x <= 8192 for x in args.size), "invalid size")
    if args.smoke:
        args.repeats = 1
    if args.dry_run:
        print(json.dumps(dict(options=vars(args), command=COMMAND, presets=PRESETS)))
        return
    require(sys.platform == "win32" or (args.smoke and sys.platform == "linux"),
            "hardware report requires Windows; Linux supports --smoke only")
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
    archive = folder.with_suffix(".zip")
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED) as z:
        for file in folder.iterdir():
            z.write(file, file.name)
    print(run["scope"], archive)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, struct.error, subprocess.CalledProcessError) as error:
        sys.exit(f"No hardware verdict. Inspect diagnostics if created. {error}")
