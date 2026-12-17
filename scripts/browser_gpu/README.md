# Sky Deck browser frame pacing

Use this opt-in diagnostic on a target machine with a foreground browser.
It measures the cadence of successful browser draw submissions and the host
time spent in the simulation and renderer. It cannot measure GPU execution
time, scan-out, input latency, or equivalence with native rendering.

## Run each API separately

Use Node 22 or newer and a web distribution built from a known revision.
The [browser build instructions](../../README.md) cover prerequisites.
To build locally from a clean checkout, run these commands at the repo root.

```sh
sh scripts/web/fetch_tools.sh
sh scripts/web/build_web.sh
node scripts/browser_gpu/serve.cjs --dist target/web/dist --revision "$(git rev-parse HEAD)"
```

For a copied distribution, pass the **build's** source commit instead of
the local HEAD. For example, in PowerShell with a matching clean checkout
run `node scripts/browser_gpu/serve.cjs --dist target/web/dist --revision (git rev-parse HEAD)`.
The revision is supplied by the operator. The launcher records SHA-256
digests of the actual modules, glue and included Sky Deck archive. It
copies only those files and the diagnostic page to a temporary directory.
It never writes the distribution, adds a production endpoint or uploads results.

1. Open [WebGPU](http://127.0.0.1:8791/?backend=webgpu). The Node server
   listens only on loopback. Use `--port 8792` if needed and update the URL.
2. Set the drawable size. Keep the browser visible, on one display, at
   stable zoom and refresh. Use AC power and record the display refresh,
   OS, driver, browser version and power mode alongside the results.
   Close other GPU-heavy workloads. Avoid browser instrumentation while measuring.
3. Select **Run all**. Allow at least four minutes. Download **Trace + summary**
   and all three PNGs before reloading or starting another run. Save the exact
   browser version manually if the browser withholds its full version.
4. Repeat on [WebGL2](http://127.0.0.1:8791/?backend=webgl) with the same
   display settings and resolution. Use Ctrl+C to stop the server.

The selected module must be installed and create the requested canvas context.
If one API fails, record the browser, build and displayed failure for that API.
The page never substitutes the other backend. The diagnostic reports the
actual WebGL2 renderer where exposed, or the configured WebGPU device's
adapter info where available. Browsers can mask this information. **Hardware
unverified** requires independent confirmation in the browser's GPU diagnostics.
Keep SwiftShader, llvmpipe, fallback adapters, unknown adapters and short smoke
runs separate from confirmed hardware results.

## Phones and tablets

Loopback works only on the device hosting the server. To use an existing
trusted HTTPS static server on your network, stage into a new directory.

```sh
node scripts/browser_gpu/serve.cjs --dist target/web/dist --revision "$(git rev-parse HEAD)" --export target/sky-benchmark
```

Serve only that directory, under one origin. Configure `.wasm` as
`application/wasm`, `.js` and `.mjs` as JavaScript and the bundle as binary.
Use a certificate trusted by the device. Avoid `file:` URLs, insecure LAN
HTTP and browser security overrides. Choose 720 × 1280 or 1080 × 1920 in
portrait, or 1280 × 720 for lower landscape load. The selector sets **actual
canvas pixels** independently of device pixel ratio (DPR) and CSS preview size.
Leave orientation and the browser toolbar stable. Keep the screen awake.
Use the download links or the browser's Save/Share menu. The target browser
requires no local scripts or filesystem API.

## Workload and interpretation

* Runs use the existing `pin_web` glue, startup self-test, included Lua Sky
  Deck with the default seed, Standard camera and picture-in-picture. There
  is no audio playback, interactive UI polling or menu rendering. Like the
  [native benchmark](../../crates/pin_app/tests/windows_gpu/main.rs), the
  script starts at tick 10, launches at 1600 and every 2500 ticks thereafter,
  and pulses the lower bats, upper bats and action button every 328 ticks.
  All scripted edges are included in the JSON.
* Each repeat loads the table afresh and advances at 1 ms resolution to
  tick 16,900. Each quality gets a separate PNG from the first repeat's
  successful draw at that tick, before the clocked section. Compare ball
  edges, wire rails, shadows, display lettering and raised playfield at 100%.
* Low, Medium and High run in order. Each has three repeats, with at least
  2 s warm-up followed by at least 20 s of measurement and 30 complete
  successful intervals. Transition, setup and PNG work are untimed.
  The browser uses real animation callbacks and live simulation. The engine's
  50-tick cap and 8 ms simulation guard can cause timeline drift under load.
  Inspect each sample's simulation tick and slow warning. Native benchmark
  timings instead replay prepared snapshots and may use GPU timestamps.
* Each JSON run has its own summary and raw `samples`. `rafMs` is the timestamp
  supplied by `requestAnimationFrame`. `hostMs` uses `performance.now()` around
  `step` and `draw` for every measured callback, including rejected submissions.
  The browser can round both clocks. GPU work may continue asynchronously.
* `draws` counts successful submissions. `missed` counts callbacks where
  `draw` returned false, including backpressure. A browser that never fired
  a callback contributes a longer gap, with no invented number of misses.
  The window begins and ends on successful draws. Its FPS is 1000 times
  (draws − 1) divided by the elapsed milliseconds. The quality summary sums
  those interval counts and durations over repeats without bridging idle gaps.
  `frameMs` gives nearest-rank percentiles of successful draw gaps, including
  intervening misses. `hostMs` gives the same percentiles over host durations.
  Rank is ceil(p × sample count), counting from one.
* Display refresh, compositing, browser scheduling, power policy and other
  apps can cap FPS. Compare the same device, browser, adapter, distribution,
  pixel dimensions and refresh. Inspect tails and misses next to the mean.
  Hidden tabs, resizes, context loss, invalid samples, insufficient progress
  and incomplete runs fail without issuing a result set.

## Verify the diagnostic

```sh
node --test scripts/browser_gpu/*.test.mjs
```

The tests use deterministic synthetic timing data and staging fixtures.
For a real end-to-end smoke test open
[WebGPU smoke](http://127.0.0.1:8791/?backend=webgpu&smoke=1) and
[WebGL2 smoke](http://127.0.0.1:8791/?backend=webgl&smoke=1) in turn.
Each uses 640 × 360, two repeats per preset, at least 300 ms warm-up
and 600 ms of measured callbacks with three complete intervals. Verify
the reported context, six completed repeats and three nonblank images.
Repeat with a resize or tab change and confirm the run fails without downloads.
Use `validate(report)` from `stats.mjs` to recompute summaries from raw samples.
Do not treat smoke output as a performance score.
