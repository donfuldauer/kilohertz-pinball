# Benchmark Sky Deck

Run from the root of a clean checkout. Native runs use the real windowed
renderer. The [browser companion](#browser-companion) measures a browser
session separately. Both save results locally. Neither uploads anything.

## Native setup

Install Git, Python 3.10 or later, Rust 1.97.0, CMake and a C/C++ toolchain.
Python uses only the standard library. Cargo builds the release benchmark and
Sky Deck assets on the first run. Use an interactive desktop on the test PC.

| Host | Additional prerequisites | Default hardware run |
|---|---|---|
| Windows 10/11 x64 | Visual Studio C++ Build Tools, Windows SDK, MSVC Rust, NVIDIA driver | DX12, discrete RTX 4070 |
| Linux | [SDL3 build headers](../../README.md#building-and-testing), X11 or Wayland, Vulkan loader and hardware driver | Vulkan, integrated or discrete GPU |
| macOS | Xcode Command Line Tools (`xcode-select --install`), Metal-capable Mac | Metal, integrated or discrete GPU |

Set the primary display to at least 1920×1080 physical pixels and nominal
60 Hz or higher. Use 100% scale for the Windows reference run. On a Retina
display use an even physical size at 2× density. If the requested window
cannot fit, pass a smaller `--size` and compare only matching resolutions.
Use AC power and fixed refresh. Close background workloads, disable overlays
and driver frame caps, and keep the window focused and unobstructed on one
display. Note monitor model, power mode and refresh settings alongside results.

### Windows (PowerShell)

```powershell
py -3 scripts/windows_gpu/run.py
```

The default uses DX12, FIFO, a 1920×1080 borderless window, requested maximum
frame latency 1, and three repeats per preset. It checks the selected GPU for
a discrete adapter whose name contains `RTX 4070` and matches its Windows
driver record. For another GPU or a separate throughput experiment, for example,

```powershell
py -3 scripts/windows_gpu/run.py --adapter "RTX 4080" --size 2560x1440 --backend vulkan --sync immediate --repeats 3
```

`--adapter` checks the name. Use Windows graphics settings to select the GPU.
### Linux and macOS

```sh
python3 scripts/windows_gpu/run.py
# Example Linux run on a smaller display
python3 scripts/windows_gpu/run.py --backend vulkan --size 1280x720 --repeats 2
# Example macOS run that also checks the selected adapter name
python3 scripts/windows_gpu/run.py --backend metal --adapter Apple --size 1920x1080
```

The defaults use FIFO, requested latency 1, 1920×1080 physical pixels and
three repeats per preset. Linux and macOS accept any supported hardware
adapter unless `--adapter` is specified. Use a case-insensitive substring.
Check the actual selection in `device.tsv`. The OS selects the device.

Immediate presentation may tear and the compositor may still limit throughput.
An unsupported swapchain mode, missing Windows GPU timestamp support, wrong device, lost
focus or incomplete trace stops the run. Inspect the printed folder and
`cargo.log` before retrying. Keep different backends and sync modes separate.

### Browser companion

Build the [web distribution](../../README.md#browser-version) following
the browser instructions in the project README. Serve the matching build
from the checkout using Node 22.

```sh
node scripts/browser_gpu/serve.cjs --dist target/web/dist --revision "$(git rev-parse HEAD)"
```

Open <http://127.0.0.1:8791/> on that machine. Choose WebGPU or WebGL2,
use **Run all** and save the JSON and preset PNGs. Keep the tab visible.
Read the [browser guide](../browser_gpu/README.md) for the exact test scope.
Animation-frame cadence includes browser scheduling. Compare like browser,
backend, display and device configurations. Browser times cannot establish
native GPU work or input latency.

## Native results and privacy

Review the ZIP beside `target/windows-gpu/<UTC>/` before sharing it. Logs
may include local paths and display identifiers. Hardware and OS details can
identify a system. Review browser downloads too. Each native ZIP includes
`sha256.json` for every evidence file. Its digests are checked during creation
and can detect accidental changes. They do not authenticate a remote result.

* `run.json` and `device.tsv` record revision, dirty flag, OS, driver, backend,
  mode, desktop and surface sizes, refresh, display and scene scales, replay
  hash and timestamp period. Check for a clean revision and matching hash,
  refresh and clipping interval across comparisons. The SDL desktop mode,
  display bounds, pixel density and window units describe scaling. On Windows
  the adapter must match a PowerShell video controller driver record. Linux
  and macOS report the driver's name and info as exposed by wgpu, which can
  be blank. Record OS build and driver version separately when unavailable.
* Each CSV contains one row per measured frame. `summary.json` gives elapsed
  seconds, mean FPS and nearest-rank p50/p95/p99 in milliseconds for each
  repeat. `high_over_low_gpu_p50` divides High median GPU time by Low for
  each pair. A value above 1 means Low used less GPU time.
* Each preset gets a PNG named after it from a separate untimed pass
  through the first sampled tick at or after 16900. Compare the ball edges,
  shadows, reflections, deck visibility and display text at native size.

On macOS, when Metal advertises timestamp queries with a positive, finite
period, the runner first checks 32 timestamp pairs outside the timed passes.
Each pair brackets a 4 MiB scratch buffer clear using the same markers as the
benchmark. If any pair is unusable, the runner logs a diagnostic and selects
host-only reporting before writing device metadata. A valid preflight keeps
GPU timing enabled. Invalid pairs during measurement, readback failures and
device loss still stop the run. Windows still requires GPU counters.

On Linux and macOS a device without timestamp queries can still produce a
host timing report. In that case `period_ns` is `unavailable`, both GPU CSV
columns are blank, `gpu_timestamps` is false and the JSON GPU percentiles,
over-budget counts and ratios are `null`. A zero probe duration with valid
counters means no measured probe work. Partial timestamp rows fail validation.

## Reading the traces

The renderer uses the Standard camera and identical precomputed snapshots
and display commands from the 305-tick Sky Deck input sequence. At rounded
display frequency H it samples tick `14000 + floor(1000 × frame / H)`, warms
up for 2H frames and measures 20H frames. Wall time varies with throughput.
Minimum uses 70% scale on each axis and Low uses 85%. Medium and High use
full scale. Ultra uses 125%.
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
acceptance. The existing latency diagnostics and requirements stay in force.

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

Use `--dry-run` to print the plan without writes. Only a dry run accepts
`--platform windows`, `--platform linux` or `--platform macos` to preview another
host. `--smoke` runs a tiny Vulkan check on Windows or Linux, or Metal on macOS
(640×360, two warmup and four measured frames per preset). Smoke runs allow
software rendering and ignore the adapter name filter. These checks cannot
supply hardware evidence.

```sh
python3 scripts/windows_gpu/run.py --dry-run --platform macos
python3 -I -m unittest discover -s scripts/tests -p windows_gpu_test.py
xvfb-run -a -s "-screen 0 1920x1080x24 -noreset" python3 scripts/windows_gpu/run.py --smoke
```
