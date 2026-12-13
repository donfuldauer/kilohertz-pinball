# Windows GPU check on Sky Deck

Run this in PowerShell at the root of a clean source checkout on the target PC.

```powershell
py -3 scripts/windows_gpu/run.py
```

Use an interactive Windows 10/11 x64 desktop, the NVIDIA display driver, Git,
Python 3.10+, Rust 1.97.0 (MSVC), CMake and Visual Studio C++ Build Tools with
a Windows SDK. Cargo builds the release benchmark and the Sky Deck assets.
Leave time for the first build. Set the primary display to at least 1920×1080,
100% scale and the desired refresh (at least nominal 60 Hz). For comparable
runs use AC power, fixed refresh, no overlays or driver frame caps and close
background workloads. Record these choices and the monitor model alongside
the results. Keep the benchmark window focused, unobstructed and on that display.

The default uses DX12, FIFO, a 1920×1080 borderless window, requested maximum
frame latency 1, and three repeats per preset. It checks the selected GPU for
a discrete adapter whose name contains `RTX 4070` and matches its Windows
driver record. For another GPU or a separate throughput experiment, for example,

```powershell
py -3 scripts/windows_gpu/run.py --adapter "RTX 4080" --size 2560x1440 --backend vulkan --sync immediate --repeats 3
```

`--adapter` checks the name. Use Windows graphics settings to select the GPU.
Immediate presentation may tear and the compositor may still limit throughput.
An unsupported swapchain mode, missing timestamp support, wrong device, lost
focus or incomplete trace stops the run. Inspect the printed folder and
`cargo.log` before retrying. Keep different backends and sync modes separate.

## What to share

Review the ZIP beside `target/windows-gpu/<UTC>/` before sharing it. Logs
may include local paths and display identifiers. Nothing uploads automatically.

* `run.json` and `device.tsv` record revision, dirty flag, OS, driver, backend,
  mode, desktop and surface sizes, refresh, display and scene scales, replay
  hash and timestamp period. Check for a clean revision and matching hash,
  refresh and clipping interval across comparisons.
* Each CSV contains one row per measured frame. `summary.json` gives elapsed
  seconds, mean FPS and nearest-rank p50/p95/p99 in milliseconds for each
  repeat. `high_over_low_gpu_p50` divides High median GPU time by Low for
  each pair. A value above 1 means Low used less GPU time.
* `Low.png`, `Medium.png` and `High.png` come from separate untimed passes
  through the first sampled tick at or after 16900. Compare the ball edges,
  shadows, reflections, deck visibility and display text at native size.

## Reading the traces

The renderer uses the Standard camera and identical precomputed snapshots
and display commands from the 319-tick Sky Deck input sequence. At rounded
display frequency H it samples tick `14000 + floor(1000 × frame / H)`, warms
up for 2H frames and measures 20H frames. Wall time varies with throughput.
Low uses half scene resolution on each axis. Medium and High use full scale.
The log lists exact preset settings. The timed path excludes simulation,
audio, input processing, menus, extra displays and capture readback.

Host timestamps are monotonic nanoseconds relative to each pass. The interval
between consecutive present returns includes event handling, acquisition wait,
encoding and submission, and the present call. Those last three stages have
separate distributions. GPU time sums timestamp pairs bracketing the reflection
and main command submissions. Probe time is included in GPU time. Query results
are read after the pass. Marker overhead can affect timing, and idle gaps
between GPU submissions are excluded. CPU and GPU work overlap.

`budgets_hz` counts GPU and present intervals strictly above each period for
60, 120, 144 Hz (16.67, 8.33, 6.94 ms) and the reported display rate. Small
FIFO timing variations can cross a period. Inspect the tails and repeats.
These diagnostics do not certify refresh, scanout, input latency or hardware
acceptance. Keep the existing REQ-VIS-005 and REQ-LAT requirements.

For a separate live check, from the unpacked Windows release use a fresh CSV path.
Play for a minute after warmup, press F1 for Standard, alternate the flippers
and quit normally. Save the terminal profiler lines and CSV separately.

```powershell
.\kilohertz-pinball.exe --table .\tables\sky_deck.pinbundle --profiler-hud --latency-trace "$PWD\input-4070.csv"
```

For matched flipper presses, `present_ns - sdl_ts_ns` measures SDL event to
return from presenting the responding frame. Physical switch-to-photon delay
requires external sensors. See [trace definitions](../../crates/pin_app/src/orchestrator/trace.rs).

## Checking the tool

Use `--dry-run` to print the plan without writes. `--smoke` runs a tiny Vulkan
check on Windows or Linux (640×360, two warmup and four measured frames per
preset, software allowed). These checks cannot supply hardware evidence.

```sh
python3 -I -m unittest discover -s scripts/tests -p windows_gpu_test.py
xvfb-run -a -s "-screen 0 1920x1080x24 -noreset" python3 scripts/windows_gpu/run.py --smoke
```
