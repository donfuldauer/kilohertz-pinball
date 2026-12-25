# Development guide

This file holds the layout, commands, environment, gates and contract owners. The plan is the
set of GitHub issues labelled `work-unit` (tracking issues #79 M1 — Play experience and #80 M2 —
Backlog). Process rules are in `docs/PROCESS.md` (P1–P8, R1–R12); what the engine must do is
stated in the `work-unit` issues themselves (each carries its own requirements and acceptance
criteria). D-numbers and subphase numbers below are plain labels of earlier decisions and build
steps. Any issue whose change makes a section here stale updates it in its own PR.

## Toolchain and pins

- Rust is pinned to exactly **1.97.0**: `versions.toml` `[toolchain]` (`rust = "1.97.0"`, edition
  2024) and every workflow (`RUST_VERSION: "1.97.0"` and `dtolnay/rust-toolchain@1.97.0`; each
  job fails unless `rustc --version` is exactly that). There is no `rust-toolchain.toml`. Bump the
  version in `versions.toml` and the workflow lines together, as a decision recorded in the PR
  description (PROCESS.md R8).
- Workspace (`Cargo.toml`): resolver 3, edition 2024, `rust-version = "1.97"`,
  `license = "MIT OR Apache-2.0"`, `publish = false`; members `crates/*` and
  `crates/pin_script/guest-sdk`; `spikes/` is a separate workspace and excluded.
- Dependency pins: `versions.toml` `[crates]` holds the exact versions that passed the Subphase
  0.1 spikes, extended only by units whose brief owns it (#164 KP-070 added the web engine pins:
  wasmi 2.0.2, wasmparser and wasm-encoder 0.261.0, wasm-smith 0.261.0 with arbitrary 1.5.0, and
  the wasm-bindgen family wasm-bindgen 0.2.130, js-sys 0.3.107, web-sys 0.3.107,
  wasm-bindgen-futures 0.4.80), each with a compile and trivial-use check in `spikes/dep_smoke`
  (`spikes/dep_smoke/tests/versions.rs` asserts it agrees with `spikes/Cargo.toml` and
  `spikes/Cargo.lock`, features included). The root `[workspace.dependencies]` copies them
  with their feature sets; later pins are exact (`=x.y.z`), one line per crate, under a comment
  naming the work item that added them (for example `# Wave 3 additions …`; from now on
  `# #<N> KP-NNN additions`). Crates use `<name>.workspace = true`. The wasm-bindgen family is
  pinned at the root without features; the crates that use it declare it under
  `[target.'cfg(target_arch = "wasm32")'.dependencies]` and choose the web-sys features.
- `pin_script` backend features: `lua` (mlua, libm), `wasmtime` (wasmtime,
  wat, notify; hot reload needs `lua` and `wasmtime`) and `wasmi` (the web Wasm engine, default
  features off with `std`, `validate`, `auto-dispatch`, `deterministic`); the default is `lua` +
  `wasmtime`, so native builds are unchanged. With `--no-default-features` only the engine-neutral
  modules build (`config`, `rng`, `budget`, the Wasm pre-scan in `wasm/prescan.rs`, the name
  tables), and the crate must stay clean for the web target (the `wasm32-unknown-unknown` std is
  added with `rustup target add wasm32-unknown-unknown`):
  `cargo clippy --target wasm32-unknown-unknown -p pin_script --no-default-features -- -D warnings`.
- Vendored and patched: `third_party/lua-src` (Lua 5.4.9 build crate), `third_party/lewton`
  (Ogg Vorbis) and `third_party/sdl3-sys` (SDL3 bindings; the patch lets SDL3 build from checkout
  paths with spaces), each with its patches in `KHZ_PATCHES.md`, wired through
  `[patch.crates-io]`. They are part of the untrusted-table boundary (PROCESS.md R11).
- Native build: SDL3 3.4.20 is built from vendored source and linked statically (CMake and a C
  compiler on every OS). On Linux the native video, audio and input backends are compiled in only
  if their headers are present:

  ```sh
  sudo apt-get install -y --no-install-recommends \
    mesa-vulkan-drivers libvulkan1 xvfb xauth cmake \
    libx11-dev libxext-dev libxrandr-dev libxcursor-dev libxfixes-dev \
    libxi-dev libxss-dev libxtst-dev libxkbcommon-dev libwayland-dev \
    libegl-dev libdrm-dev libgbm-dev libudev-dev libdbus-1-dev \
    libasound2-dev libpulse-dev
  ```
- Targets: `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin` (CI);
  release adds `x86_64-apple-darwin` for the universal macOS package; `wasm32-unknown-unknown`
  for the table rule ports (`tables/*/rules-wasm`). The DOF bridge needs the .NET 8 SDK (Windows).
- Browser build (#178 KP-084): POSIX `sh` scripts in `scripts/web/` build the
  engine module on **Linux x86_64 (incl. WSL2), macOS arm64 and macOS x86_64** from the same pins;
  `scripts/web/lib.sh` picks the platform key from `uname -s`/`-m` (an x86_64 shell under Rosetta
  2, `sysctl.proc_translated = 1`, uses the `darwin-arm64` tools) and any other host stops with a
  message and **exit code 3**. The tool pins (wasi-sdk 32.0, binaryen version_132, wasm-bindgen-cli
  0.2.130 = Cargo.lock's wasm-bindgen, wasm-tools 1.263.0, Node 22.23.5) live in
  `scripts/web/tools.lock`, keyed by build platform, each with its sha256 and byte size;
  `fetch_tools.sh` accepts an archive only when both match and otherwise deletes it and extracts
  nothing. A pin changes only together with a re-verification against its publisher
  (`KHZ_WEB_REQUIRE_NETWORK=1 sh scripts/web/tests/run_all.sh`, which compares wasi-sdk with the
  GitHub release asset digests, binaryen with its `.sha256` files, Node with `SHASUMS256.txt` and
  the cargo tools with the crates.io index) and a decision in the PR description. The scripts use no
  GNU-only tool or flag (no `sha256sum`-only hashing, `nproc`, `realpath`, `readlink -f`,
  `stat -c`, `sed -i`/`-r`, `grep -P`, `date -d`, `xargs -r`); hashing goes through Node, then
  `shasum -a 256`, then `sha256sum`. The build flags live in `scripts/web/wasm_env.sh`, not in a
  `.cargo/config.toml`, so native builds and the `tables/*/rules-wasm` rebuilds are unaffected.

## Agent environment

Every brief's COMMANDS start from this block (from the Wave 5 `COMMON.md` "ENVIRONMENT", with
the target directory per issue).

* 4 cores, 15 GB RAM, shared by up to four units of work. **Every cargo command:**
  `CARGO_BUILD_JOBS=2` and `CARGO_TARGET_DIR=<repo-root>/target/<issue number>`
  (for example `/home/user/kilohertz-pinball/target/<issue number>` in Claude Code cloud sessions
  or `/home/antigravity/donfuldauer/kilohertz-pinball/target/<issue number>` in Antigravity remote
  VMs; the issue's dir is shared by its Implementer and Independent Tester, and the work-verifier
  uses `target/<issue number>_ver`).
  **Disk (added after a restart filled the allowance):** also export `CARGO_INCREMENTAL=0`,
  `CARGO_PROFILE_DEV_DEBUG=line-tables-only` and `CARGO_PROFILE_TEST_DEBUG=line-tables-only` for
  every cargo command. Check `df -h .` before big builds; if free space is under 4 GB, run
  `cargo clean -p <crate>` for crates you no longer need and tell the Orchestrator in your report.
  Build only the crates you need (`-p <crate>`); never `cargo build --workspace` unless the brief
  says so.
* Toolchain: rustc 1.97.0 (CI pins it), clippy, rustfmt, cargo-llvm-cov + llvm-tools, lavapipe
  (`mesa-vulkan-drivers`), Xvfb, SDL3 build headers, .NET 8 SDK (`dotnet`). Do not install other
  toolchains. cargo-nextest is CI's test runner for the Linux `core-tests` and `gpu-tests` jobs and the Windows/macOS `gpu-tests-cross` job,
  pinned to exactly **0.9.152** (`NEXTEST_VERSION` in `ci.yml`, `nextest-version` in
  `.config/nextest.toml`); it is not part of the image, and an agent that needs it (a CI or
  nextest-config change, or to reproduce a CI run) may install it with
  `cargo install cargo-nextest --locked --version 0.9.152` and says so in its report. Plain
  `cargo test` stays valid for everything else. Workspace dependency pins live in the root
  `Cargo.toml`; you may add exact pins under a `# #<N> KP-NNN additions` comment, one line per
  crate naming your issue. `versions.toml` stays unchanged.
* Stale-build hazard: when two agents share a target dir and a result contradicts the other's
  report, `touch` the changed sources and rebuild before calling it a defect.
* GPU tests: `--features gpu-tests` on the render crates, run on lavapipe (`WGPU_BACKEND=vulkan`,
  mesa lavapipe ICD). See `.github/workflows/ci.yml` job `gpu-tests` for the exact env the CI uses.
  Anything that opens a window runs under `xvfb-run -a` (the windowed-app evidence of
  PROCESS.md R12).

Commit attribution: `scripts/install-git-hooks.sh` sets `core.hooksPath=.githooks` and
`kilohertz.coauthor`; `.githooks/commit-msg` then adds `Co-authored-by:` for the human contributor
to agent-authored commits (`AGENTS.md` "Commit attribution"). Claude Code runs the script at
`SessionStart`; `.agents/setup-env.sh` runs it on Antigravity VMs.

Each issue works in its own git worktree `../kilohertz-issue-<N>` (`work-issue` skill §2; or a
branch inside the checkout when a sandbox restricts sibling directories); the absolute
`CARGO_TARGET_DIR` keeps every build under one `target/` for disk checks and cleanup.

## Workspace and crate map

```text
kilohertz-pinball/
├── Cargo.toml                     # Workspace, exact pins, [patch.crates-io] for the vendored crates
├── versions.toml                  # Toolchain and dependency pins from the 0.1 spikes (unchanged)
├── physics_defaults.toml          # Global tunables and bounds; data-only tuning happens here
├── contracts/CHANGE_REQUESTS.md   # Contract-change queue (PROCESS.md R2)
├── AGENTS.md                      # Canonical agent instructions (Claude Code & Gemini/Antigravity)
├── CLAUDE.md                      # Claude Code entry point (imports AGENTS.md)
├── GEMINI.md                      # Gemini / Antigravity entry point (imports AGENTS.md)
├── .agents/
│   ├── agents/                    # Antigravity custom subagent definitions (forward to .claude/agents/)
│   └── skills/                    # Gemini / Antigravity skills (forward to .claude/skills/, plus pr-watch)
├── .claude/
│   ├── settings.json              # Shared Claude Code sandbox and permission defaults
│   ├── agents/                    # Canonical subagent prompts (work-classifier, task-executor, work-verifier, issue-investigator)
│   └── skills/                    # Canonical skill procedures (work-issue, run-plan, plan-from-request, triage)
├── .coderabbit.yaml               # CodeRabbit configuration (path filters, path instructions)
├── .github/
│   ├── workflows/                 # ci.yml, release.yml, rules-wasm.yml, soak.yml, spikes.yml
│   ├── ISSUE_TEMPLATE/           # work-unit.md, human.md (P8 actions)
│   └── pull_request_template.md
├── docs/
│   ├── PROCESS.md                 # How work is done: P1–P8, R1–R12
│   ├── DEVELOPMENT.md             # This file
│   ├── BRIEF_TEMPLATE.md          # The delegation brief
│   ├── AUTHORING.md               # Table authoring with layout.toml and pin_tablegen
│   ├── TELEMETRY_PROTOCOL.md      # UDP telemetry protocol v1
│   ├── THREAT_MODEL.md            # Untrusted bundles and accepted risks
│   └── briefs/                    # Kept delegation briefs (wave5/, wave6/ are history)
├── scripts/                       # gate_a1.sh · gate_a2.sh · gate_a2_verdict.py
│                                  # package.py · issue_status.py (issue statuses) · issue_labels.py (labels)
│                                  # tests/ (unittest suites)
│   └── web/                       # Browser build (POSIX sh): lib.sh · tools.lock · fetch_tools.sh · wasm_env.sh
│                                  # build_web.sh · check_module.sh · size_report.sh · serve.cjs · tests/ (run_all.sh)
├── spikes/                        # Subphase 0.1 dependency probes (separate workspace) and spec_0_1 log tests
├── crates/
│   ├── pin_core/       # ALL shared contracts: ids, units, profiles, flipper, script, session, sim, input, haptics,
│   │                   # telemetry, materials, schema/, snapshot, triple_buffer, spsc
│   ├── pin_physics/    # world/ · ball/ · ball_ext/ (Magnus, remanence) · flipper/ · flipper_banana/ · mech/ · debug/
│   ├── pin_input/      # events/ · staging/ · profiles/ · calibration/ · haptics/
│   ├── pin_script/     # lua/ (Lua 5.4, sandbox, hot reload) · wasm/ (wasmtime; pre-scan) · config · rng · budget · guest_sdk/ (host side)
│   │   └── guest-sdk/  # crate pin_guest_sdk: no_std Rust SDK for Wasm table rules
│   ├── pin_assets/     # vfs/ · zip/ · gltf/ · validate/
│   ├── pin_tablegen/   # layout/ → .glb · clearance/ · backbox/ (binary pin_tablegen)
│   ├── pin_assetgen/   # sounds/ · fonts/ · art/ (binary pin_assetgen): placeholder kit, assets.toml
│   ├── pin_sim/        # sim/ · tick/ · commands/ · load/ · replay/ · hash/ · alloc_guard/ · autoplay/ · cli/ (binary pin_sim)
│   ├── pin_render/     # topology/ · gpu/ · debug/ · pbr/ · reflections/ · raytrace/ · post/ · displays/ · backbox/ · ui/
│   ├── pin_audio/      # mixer/ · ssf/ · telemetry/
│   ├── pin_web_audio/  # Browser audio cdylib: pwa_* C ABI · trigger records · www/ (AudioWorklet glue)
│   ├── pin_engine/     # Public game and CAD API
│   ├── pin_web/        # Browser reference implementation
│   ├── pin_app/        # Binary: platform/ · orchestrator/ · ui/ · dof/ · profiler/
│   └── pin_testmain/   # Dev-only: libtest-compatible arguments for `harness = false` test targets
├── tests/
│   ├── spec_ci/        # Standalone crate: workflow conformance (ci.yml, spikes.yml, …) and the proptest tripwire
│   └── spec_7_2/       # Python spec tests: packaging, release workflow
├── third_party/
│   ├── lua-src/        # Vendored Lua 5.4.9 build crate with hardening patches (KHZ_PATCHES.md); workspace-excluded standalone package
│   ├── lewton/         # Vendored Ogg Vorbis decoder with hardening patches (KHZ_PATCHES.md)
│   └── sdl3-sys/       # Vendored SDL3 bindings; builds SDL3 from checkout paths with spaces (KHZ_PATCHES.md)
├── tools/
│   ├── pinball_eval/   # Opt-in physics and rendering evaluation: run, compare (README.md)
│   └── dof_bridge/     # Windows-only .NET 8 companion: UDP telemetry → DirectOutput Framework
└── tables/
    ├── greybox/        # Gate A1 reference table
    ├── apex_circuit/   # Variant A; rules.lua, rules-wasm/ → rules.wasm
    ├── sky_deck/       # Variant B; rules.lua, rules-wasm/ → rules.wasm
    └── feature_lab/    # Showcase: Banana flipper, backbox playfield, XL ball, Magnus, remanence
```

| Crate | GPU-free (R5) | Coverage floor | Binaries / features | Notes |
|---|---|---|---|---|
| `pin_core` | yes | 85 % | — | Contracts only; changes through `contracts/CHANGE_REQUESTS.md` (R2). Clippy bans std transcendentals (CR-009). Fixtures in `crates/pin_core/fixtures/`; `tests/schema_fixtures.rs` checks the schema fixtures. |
| `pin_physics` | yes | 85 % | — | Module-level ownership: one owner per module directory. |
| `pin_input` | yes | 85 % | — | |
| `pin_script` | yes | 85 % | features `lua`, `wasmtime` (default), `wasmi` | Sandbox and budgets (R11); `tests/attack_corpus/`. Engine-neutral `config` (limits), `rng` (both backends' random helpers), `budget` (per-tick budget) and the Wasm pre-scan build with `--no-default-features` (wasm32). |
| `pin_assets` | yes | 85 % | — | VFS, zip hardening, glTF loader, validation and lints. |
| `pin_tablegen` | yes | 85 % | `pin_tablegen` | `<layout.toml> --table <table.toml> --out <dir>`; `validate <bundle>`. |
| `pin_sim` | yes | 85 % | `pin_sim` | Headless simulation, replay, state hash, autoplay and soak. |
| `pin_assetgen` | yes | none set | `pin_assetgen` | `--title <t> --palette <hex,…> --out <dir>`. |
| `pin_render` | no | 60 % | feature `gpu-tests` | Adapter-dependent tests behind the feature. |
| `pin_audio` | no | 60 % | feature `sdl` (default) | SDL output stream behind `sdl`. |
| `pin_web_audio` | no (one test needs a browser) | 60 % | cdylib | Browser audio: `pin_audio::Mixer` without SDL in an AudioWorklet wasm module (cdylib); `pwa_*` C ABI and trigger record protocol; main-thread fallback. `www/` holds `worklet.js`, `fallback-worklet.js` and `audio.js`. The Chromium parity test `tests/wa_browser.rs` needs node, Playwright, Chromium and the wasm32 target; `PIN_REQUIRE_BROWSER=1` turns a missing one into a failure instead of a skip (same convention as `PIN_REQUIRE_GPU`). |
| `pin_engine` | yes | none set | `native-backends` (default), `lua`, `wasmi` | [Embedding API](EMBEDDING.md). |
| `pin_web` | browser host | 60 % (host) | cdylib, rlib | Browser reference player. |
| `pin_app` | no | 60 % | `pin_app`; feature `gpu-tests` | Desktop reference player. |
| `pin_testmain` | yes | none set | — | Dev-only test helper. |
| `pin_guest_sdk` | yes | none set | — | Built for `wasm32-unknown-unknown` by the rule ports. |

### `pin_app` menu and settings layout (`crates/pin_app/src/ui/`)

One file per menu panel and per `config.toml` section, so M3 units that add settings run in
parallel. Each later unit owns **one panel file and one config file** and edits neither root.

| Path | Role |
|---|---|
| `menu.rs` | Root of the menu state machine: `MenuState`, `MenuInput`, `UiCommand`, `SettingRow`, the load lifecycle. The `menu::Panel` enum is the *shown* tabs (`Panel::ALL`). |
| `panels/mod.rs` | The `panels::Panel` trait (`title`, `visible`, `nav_rows` for gamepad order, `row_count`, `draw`) and `ALL_PANELS`, the one registration list. |
| `panels/{tables,display,input}.rs` | The first three tabs (widgets moved from `view.rs`, which only dispatches). |
| `panels/game.rs`, `config/game.rs` | The Game tab (KP-223, after Input) includes the pause settings in `[game]`. |
| `panels/display_pacing.rs` | The shown "Frame pacing" tab (KP-238, after Game): VSync, Variable refresh rate, Frame limit, FPS counter (`SettingRow::PACING`); a present-mode fallback reason shows beside VSync. |
| `panels/graphics.rs`, `panels/graphics_trails.rs`, `config/graphics_trails.rs`; `pin_render/src/trails/` | Ball trails (#534 KP-237): the shown Graphics tab (6th, after Frame pacing) with the rows Ball trails, Trail length, Trail opacity, Trail colour, Trail fade; `[graphics.trails]` keys `enabled` (default `false`), `length_ms` (50..=1000, 250), `opacity` (0..=1, 0.6), `color` (`"ball"` or `"#RRGGBB"`), `fade` (0..=1, 1), global, applied live, never written at defaults, unknown keys kept and warned as `graphics.trails.<key>`. `pin_render::trails`: the fixed per-ball history ring (`TrailHistory`), `TrailParams`, the depth-tested ribbon pass (`TrailRenderer`, between the PBR pass and post) and `render_offscreen` for tests. |
| `config/graphics.rs` | Graphics settings, including the trail controls above. |
| `panels/cabinet.rs`, `config/cabinet.rs` | The Cabinet tab (seventh, after Graphics) and `[cabinet]` (#539 KP-242): see [Cabinet display layouts](#cabinet-display-layouts-kp-242). |
| `panels/{physics,audio,controls}.rs` | Registered, empty and hidden (`visible() == false`): no tab, no navigation row, no snapshot. A unit fills its file and flips `visible()`. |
| `config.rs` | Root of `config.toml`: `AppConfig`, the known-key lists, the registered M3 sections (`M3_SECTIONS`, `M3_F32_KEYS`) and `sanitize` order. Re-exports every public item, so `ui::config::*` paths are unchanged. |
| `config/{display,camera,calibration,input,audio,telemetry,dof}.rs` | The existing sections (types, known keys, range checks). |
| `config/{physics,controls}.rs` | Registered empty sections: never written while empty, an empty table loads silently, unknown keys keep their own `extra` and warn as `<section>.<key>`. `[audio]` keeps `decoded_budget_mib`. |
| `config/display_pacing.rs` | `[display_pacing]` (KP-238): `vsync` (`on` / `off` / `adaptive`), `vrr`, `frame_limit_hz` (`0` off or `30..=500`), `show_fps`; never written at its defaults. |
| `config/overrides.rs` | Generic per-table overrides over `BTreeMap<String, T>`: `get_or`, `set`/`clear` (cap 256, ids 1..=128 bytes), `take_table` and `retain_valid` (bad entries dropped alone with a warning). The camera override is its first user. |
| `config/{io,validate,warning}.rs` | Shared load/save (size cap, atomic durable write, symlink write-through, shortest round-trip `f32`), per-value validation and unknown-key preservation, `ConfigWarning`. |

### Cabinet display layouts (KP-242)

Open the in-game menu with Esc or the gamepad Guide button. From Tables, move left once
or right six times to Cabinet. Down selects **Suggest layout**. Select applies the suggestion
to the monitor assignments, mode and transforms. Another Down reaches **Layout preset**,
which changes the transforms without reassigning monitors. The panel also offers each role's
monitor, clockwise rotation and mirror, plus panel dimensions in millimetres and the viewer's
eye point in metres. Mode and monitor choices take effect at the next start. The other edits
apply live. Playfield rotation and mirror apply only to the Cabinet camera.

The suggestion ranks displays by physical area when every display reports a usable size,
otherwise by pixel area. It assigns the largest to the playfield, the next to the backglass
and then the score display, breaking ties in report order. Count and playfield orientation
select the preset. Each window follows the assigned display's desktop coordinates, including
negative offsets. Moving a display without changing its size changes window placement but
keeps the preset. For true scale, enter both active panel dimensions or use a reported size.
Without either, the camera fits the playfield and scale is uncalibrated.

| Path | Role |
|---|---|
| `pin_render/src/topology/layout.rs` | Pure, panic-free: `LAYOUT_PRESETS` (`single`, `cabinet2_landscape`, `cabinet2_portrait`, `cabinet3_landscape`, `cabinet3_portrait`), `suggest_layout` over `DisplayReport`s (physical area when every display reports one, else pixel area; largest = playfield), `RoleTransform` (clockwise `Rotation`, then a horizontal mirror), `plan_assignments` (a cabinet `TopologyPlan` whose windows carry their role's transform), `edid_physical_size_mm` and `parse_mock_displays`. |
| `pin_render/src/displays/quad.rs` | `TransformBlit`: a dedicated backglass / score window with a transform is laid out at `RoleTransform::layout_size` (90/270 swap width and height) in a layout texture and copied onto the window pixel for pixel; a mirrored Cabinet playfield is rendered unmirrored and flipped the same way (a mirrored projection would reverse the triangle winding). PiPs are never transformed. |
| `pin_app/src/orchestrator/view/camera.rs` | The Cabinet camera at true scale: `CameraRig::set_cabinet_panel` (panel height sets the pixel pitch, plan centred, cropped symmetrically, the eye only changes parallax) and `set_cabinet_mirror`. |
| `pin_app/src/platform/display.rs` | `DisplayTopologyManager::reports()`: on Linux a best-effort physical size from `/sys/class/drm/*/edid`, kept only when one connector's preferred mode matches one display's bounds. |

`PIN_MOCK_DISPLAYS` replaces SDL's display list (start-up and display change): comma-separated
`WxH+X+Y` items, each optionally `@HZ` and then `/PWxPH` (physical mm), e.g.
`1080x1920+0+0/530x940,1280x1024+1080+0@60`; the index is the position, at most 8 items, and a
malformed value is ignored with one stderr line. Mocked windows are borderless at the mocked bounds,
never fullscreen, so several fit in one Xvfb screen. In cabinet mode (`display_mode = "multi"`) the
Cabinet camera is the default when the chosen preset is Standard; `[cabinet]` display settings affect
presentation only (never in a replay). The app prints one `pin_app: window <i>: <role> at x,y wxh
rotation=<deg> mirror=<bool>` line per window and `pin_app: camera: <preset>` at start.

Windowed evidence: `KP242_PROFILE=dev scripts/windowed/kp242_impl_cabinet.sh <out_dir>` (release by
default) runs the grey-box table under its own Xvfb (1280x1024) on lavapipe with three mocked
displays, once plain and once with `playfield_rotation = 90`, `backglass_rotation = 180`,
`score_mirror = true`, and checks the window lines, black gaps between the windows, the backglass
region equal to the plain one turned 180, the score region to the plain one mirrored and the
playfield's centred square (both runs at true scale on the mocked 300x533 mm panel) to the plain one
turned 90 clockwise. The shared XTest sender opens the menu, moves six tabs right and then
two rows down. Check the Cabinet tab and the focus on **Layout preset** in the playfield
window of the third capture. Captures `<out_dir>/frame_cabinet_*.png`,
numbers in `<out_dir>/cabinet_summary.txt`.

### USB cabinet feedback on Linux and macOS (KP-245)

**unverified on hardware**. Never drive loads directly. Use independently protected
outputs with current limiting, an external watchdog and a physical safety cutoff.
Check indicators with actuators disconnected before connecting any loads. A process
crash, unplugged device, stalled thread or hung driver can prevent an OFF command.

This binary profile supports USB HID modules with VID `16c0`, PID `05df`, manufacturer
`www.dcttech.com` and product `USBRelay1`, `USBRelay2`, `USBRelay4` or `USBRelay8`.
The suffix gives the channel count. Matching these shared numeric IDs alone is
insufficient. Ambiguity and invalid assignments prevent use. The open
[usbrelay protocol](https://github.com/darrylb123/usbrelay) documents the descriptors
in its README and the DCTTECH commands in `libusbrelay.h` and `libusbrelay.c`.
Each rising edge requests a binary pulse, up to 100 ms and at least 100 ms off
before another pulse. A sustained input needs to fall before retriggering. Use this
for brief effects only, including on shaker, flasher and button-light channels.
There is no dimming, speed control or continuous lighting.

In **Cabinet**, the first 17 rows are the display controls. **USB feedback** is row 18.
On each **Output 1** through **Output 8**, Right or Select cycles from Unbound through
unique, available table keys in declaration order. Left reverses. A stale selection can
be cleared. Any assignment edit turns feedback off. On the switch, Right requests On,
Left requests Off and Select toggles. Use the flippers to move between rows, the upper
buttons to change values, Start to select and Action to go back.

The local `config.toml` stores the preference in `[cabinet]`. The Boolean
`feedback_enabled` defaults to false and `feedback_bindings` defaults to an empty list.
Both defaults are omitted independently. An assignment like `"S1=2"` maps the table's
`S1` to physical output 2. A list can have up to eight assignments. Use uppercase
S, W, L, G or E, the decimal element number 0–65535 with no leading zeros, `=`
and one digit 1–8. Both keys and channels must be unique. No spaces or implicit
assignment. An invalid list disables the whole set. The table's existing `[dof]` map
supplies logical sources only. Windows and the separate DOF bridge are unchanged.

The menu distinguishes the preference from worker status. An enabled preference
needs a valid table map, compatible assignments, an active telemetry sender and a
supported device. An absent device stays inactive. An armed worker may still be
synchronizing. Pause, countdown, table retirement and shutdown stop local output.
The first load can use its first complete state. Re-entry waits for a muted baseline,
the safety interval and a fresh rise. A terminal fault disables output for this run.

Enabling requires a successful save. A failed disable or edit stops output now but
the old setting may remain on disk. After any error check settings before restarting.
To guard an interrupted enable, the app first syncs a private
`.<config filename>.kp245-pending` marker next to the resolved settings file.
Its presence vetoes consent, including on restart. After correcting any storage
problem, enable again deliberately. Only a durable save can release the verified
marker. A cleanup warning means the marker could return after a restart. An unknown
file, link or unverified marker blocks the operation. Never delete it to enable output.
This safeguard assumes private, reliable storage with file locking and directory sync.
It cannot protect against external file replacement, removal or storage loss.

For software evidence on Linux, run from the repository root with an offline Cargo
cache, Bash, bubblewrap with user namespaces, Xvfb, XTest, xwd, ImageMagick,
Python 3.11+, Vulkan tools and Mesa lavapipe installed. Set `VK_DRIVER_FILES` to
the one lavapipe ICD JSON file. Use a fresh output path.

```bash
KP245_PROFILE=dev scripts/windowed/kp245_feedback.sh /tmp/kp245-fresh
```

The script builds a development player and a private validated grey-box bundle.
Each launch uses an isolated display and filesystem, software Vulkan, dummy audio,
synthetic keys and a private config with telemetry and the bridge disabled. It refuses
to run the player outside isolation. Inspect the full-size captures, metrics, settings
history and logs under the output directory. The run covers scrolling, mapped edits,
save and reload, disabling and a failed enable. Test output sequences only with the
injected mock transport. Physical acceptance remains pending under #616.

The simulation and table generators build on `pin_core` and the domain libraries.
`pin_engine` exposes them to any host. Run `bash scripts/check_engine.sh` to check
transitive dependencies and exercise CAD and portable play in isolation.
The reference players add rendering, audio and device integration.
Only `pin_app` (and `pin_render`'s window tests) use SDL video.

Frame pacing on the render thread (KP-238, `crates/pin_app/src/orchestrator/`): `present.rs`
holds `select_playfield_present_mode` (the playfield's mode from the VSync / VRR settings, with a
fallback reason), the `FrameLimiter` (OS sleep, then at most 1 ms of spin; integer deadlines),
the `PacingMeter` and the shutdown `pacing_line`; `hud_fps.rs` holds the `FpsCounter` (a fixed
ring of 1024 present times) and the `FpsOverlay` drawn top-right over the playfield. The
playfield surface is re-configured through `AppSurfaces::set_playfield_present_mode` /
`SurfaceSet::set_playfield_present_mode` (`desired_maximum_frame_latency` stays 1); the backglass
and score surfaces keep `choose_present_mode`. `F` (`keymap::FPS_COUNTER_SCANCODE`) toggles the
counter for the session.

## Tests

- Unit tests sit next to the code (`#[cfg(test)]`). Implementer integration tests are
  `crates/<crate>/tests/<prefix>_*.rs`. Independent Tester spec tests are
  `crates/<crate>/tests/spec_<id>_*.rs` (`<id>` is the subphase for the v5 suites, `spec_2_5_*`,
  and the lower-case plan ID for issues, `spec_kp001_*`), or the paths the brief assigns.
- A test's name or doc comment says which requirement or acceptance criterion of its issue it
  checks.
- Committed fixtures: `crates/*/tests/fixtures/`, `crates/*/tests/spec_fixtures/`,
  `crates/pin_core/fixtures/` (schema examples), the replay-hash fixture
  `crates/pin_sim/tests/fixtures/replay_table`, `tools/dof_bridge/tests/fixtures/` (recorded
  telemetry), and committed `*.proptest-regressions` seed files.
- SDL tests run headless with `SDL_VIDEO_DRIVER=dummy`, `SDL_AUDIO_DRIVER=dummy`,
  `SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS=1`, from `harness = false` targets so SDL runs on the main
  thread (required on macOS). `PIN_REQUIRE_GPU=1` turns a missing GPU adapter into a failure
  instead of a skip. `PIN_REQUIRE_BROWSER=1` does the same for the `pin_web_audio` Chromium test
  (missing node, Playwright, Chromium or wasm32 target); the `web-audio-browser` CI job sets it.
  `KHZ_WEB_REQUIRE_NETWORK=1` does the same for the `scripts/web/tests/` suite: a missing
  prerequisite (a download site or a tool such as busybox, shellcheck-py or openssl that cannot be
  obtained) prints `SKIPPED <test>: <reason>` without it and is a failure with it; the
  Orchestrator, the work-verifier and CI run with it set.
- Allocation guard (R4): the `*_alloc` test targets of the touched crate (for example
  `cargo test -p pin_sim --test sim_alloc --test spec_2_5_alloc`,
  `cargo test -p pin_app --test orchestrator_alloc --test profiler_alloc`).

## Render thread: device-loss recovery

The render thread (`pin_app::orchestrator::threads`) owns the one wgpu device (Subphase
1.4) and rebuilds it after a GPU device loss (#133, #239, #232):

- **Detection.** `GpuContext` registers the device's single device-lost callback; it sets a loss
  flag on the context (`device_lost()`, `device_lost_reason()`, first reason wins). The render
  loop checks it at the top of every iteration and never draws on a lost device. The forced-loss
  test hook `RenderConfig::force_device_loss` (and the #242 containment of a caught device-removal
  panic) destroys the device and then takes the same path: `force_device_loss` waits for the
  queue with `wait_for_device` (5 s), repeating the wait while the callback is missing, at most
  3 times (`FORCED_LOSS_WAITS`; a presenter-thread submit that raced the destroy can outlive the
  first wait), then polls without blocking at most 64 times (`FORCED_LOSS_POLLS`). The flag is
  never set by hand. While a forced loss is pending and the callback is still missing, the loop
  polls once per iteration and skips the frame (`frame_blocked`), so a destroyed device never
  encodes work or creates resources; the iteration still parks.
- **Dissolving the dead presenter.** The table presenter breaks into its surfaces with
  `AppSurfaces::into_sources`: renderers, menu overlay and GPU timer are dropped (the timer is
  taken first, `take_gpu_timer`), and every surface comes back as a `SurfaceSource` with its window
  guard and current pixel size. A presenter-thread backglass or score window comes back too:
  closing its hand-off ends `run_presenter`, which returns its surface; the thread is joined and
  the surface handed back. The surface is always dropped before its window guard. Only a presenter
  thread that panicked (the surface was dropped while unwinding) or did not stop within
  `PRESENTER_JOIN_TIMEOUT` leaves its window in `SurfaceRecovery::unrecovered`; then every rebuild
  attempt fails with a message naming that window. The debug view (`SurfaceSet`, no table or a
  playfield the table renderer cannot draw) dissolves the same way through
  `SurfaceSet::into_sources`, its own presenter threads handing their surfaces back.
- **Instance and surface reuse.** The instance is cloned from the dead context, the dead context
  is dropped, and a new context is built on the same instance with the same `GpuOptions` and
  features. On DX12 and Vulkan the surfaces are first recreated once per loss from the same window
  handles (`recreate_surface`, #239); other backends reuse them. No window is created on the
  render thread. The table presenter is rebuilt with `AppSurfaces::try_new`, the debug view with
  `SurfaceSet::try_new`; both hand the sources back when they fail, for the next attempt.
- **Retry budget.** One loss is counted once (`device_losses`), one attempt is made per
  render-loop iteration and at most `MAX_DEVICE_REBUILD_ATTEMPTS` = 3 per loss, each logged
  (`pin_app: GPU rebuild attempt n of 3: ...`); a success counts `device_rebuilds` and resets the
  budget. After the third failure the thread logs once, sets `gpu_error` and stops presenting.
  The table presenter and the debug view share this policy.
- **GPU frame timing resumes.** The profiler writer is taken back from the dead device's timer
  (`GpuFrameTimer::into_profiler`) and given to a timer on the new device
  (`GpuFrameTimer::try_new`). When the new device has no timestamp queries the writer is kept for a
  later rebuild and no GPU frame time is recorded (never host time).
- **What carries over and what resets.** Carried: the last display scene and every player's latest
  score (`DisplayMemory`, replayed by `restore_state`), minimised windows (still hidden), the last
  menu state, the profiler's recorded samples. Reset: the renderers' `display_commands` counters,
  `AppSurfaces::frames`, per-renderer GPU history (post-chain temporal state, reflection probes),
  GPU timestamps in flight on the lost device, and the HUD text until its next 250 ms refresh.
- **Vulkan note.** A rebuild that reused the old surface would let wgpu-hal's Vulkan backend reconfigure
  it on the new device: it would release the old swap chain's sync objects through the new
  `VkDevice` and pass an `oldSwapchain` from the old device, which is outside Vulkan valid usage
  (it happens to work on lavapipe). The rebuild therefore recreates every surface once per loss on
  Vulkan and DX12 (#239), so the new swap chain never refers to the old device. Checked for #232
  with the Khronos validation layer (`vulkan-validationlayers` 1.3.275) on lavapipe:
  `VK_LOADER_LAYERS_ENABLE='*validation*' VK_LAYER_REPORT_FLAGS=info,warn,error WGPU_VALIDATION=0
  WGPU_DEBUG=0` (wgpu's own validation flag registers a debug messenger whose messages go to the
  `log` crate, which the test targets do not print, so it is turned off to let the layer print) on
  `xvfb-run -a env WGPU_BACKEND=vulkan PIN_REQUIRE_GPU=1 cargo test -p pin_app --features gpu-tests
  --test device_loss_window`: no swap-chain, surface or cross-device message across six forced
  losses (playfield-only, presenter-thread backglass and score, debug view). The layer does report
  `SYNC-HAZARD-READ-AFTER-WRITE` (a vertex read after a buffer copy) and, in
  `presenter_thread_window`, one `UNASSIGNED-Threading-MultipleThreads-Write` (`vkDeviceWaitIdle`
  on the queue while a presenter thread uses it); both also occurred without any device loss. Their
  causes (#312 KP-141: a validation-layer range error on instance-rate vertex buffers for the
  display quads, and the `gpu_lock` discipline) were fixed with #430: display-quad instance padding, presents under the `gpu_lock`, presenter threads
  joined before an `AppSurfaces` drops its surfaces), and the check runs in the `vulkan-validation`
  job of `windowed.yml` (also landing with #312). After #430 the layer reports no error-level
  message on `device_loss_window` and `presenter_thread_window`.

## Commands

Run from the repository root, with the agent environment above.

```sh
# Format and lint (unit gate item 1)
cargo fmt --all --check
cargo fmt --manifest-path tests/spec_ci/Cargo.toml --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p <crate> --all-targets -- -D warnings                      # one touched crate
cargo clippy -p pin_render -p pin_app --features gpu-tests --all-targets -- -D warnings
cargo clippy --manifest-path tests/spec_ci/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path third_party/lua-src/Cargo.toml --all-targets -- -D warnings

# Tests
cargo test --workspace --exclude pin_render --exclude pin_audio --exclude pin_app   # GPU-free crates
xvfb-run -a env WGPU_BACKEND=vulkan PIN_REQUIRE_GPU=1 \
  cargo test -p pin_render --features gpu-tests -p pin_audio -p pin_app            # GPU crates, Linux
# The same sets the way CI runs them (cargo-nextest 0.9.152, config in .config/nextest.toml; see "CI").
# The default profile is the full set (main and dispatch); `--profile pr` leaves out the slow tier
# (local shortcut). nextest does not run doctests, so `cargo test --doc` runs them.
cargo nextest run --workspace --exclude pin_render --exclude pin_audio --exclude pin_app                 # full set
cargo nextest run --profile pr --workspace --exclude pin_render --exclude pin_audio --exclude pin_app    # quick local set
cargo test --doc --workspace --exclude pin_render --exclude pin_audio --exclude pin_app                  # doctests
cargo nextest run --profile slow --workspace --exclude pin_render --exclude pin_audio --exclude pin_app  # slow tier only
xvfb-run -a env WGPU_BACKEND=vulkan PIN_REQUIRE_GPU=1 \
  cargo nextest run -p pin_render --features gpu-tests -p pin_audio -p pin_app     # GPU crates, Linux, as CI
cargo test --manifest-path tests/spec_ci/Cargo.toml                                 # workflow conformance
cargo test --manifest-path third_party/lua-src/Cargo.toml                         # vendored lua-src unit tests (excluded from the workspace)
# Browser audio. Prerequisites: node 22, `playwright` resolvable by node (for example
# NODE_PATH=<dir>/node_modules), `playwright install chromium`, `rustup target add wasm32-unknown-unknown`.
cargo build -p pin_web_audio --release --target wasm32-unknown-unknown
cargo clippy -p pin_web_audio --lib --target wasm32-unknown-unknown -- -D warnings
cargo clippy -p pin_web_audio --all-targets -- -D warnings
PIN_REQUIRE_BROWSER=1 cargo test -p pin_web_audio                                   # without it a missing prerequisite skips
# Web engine. Native tests need python3 (zip corpus). The wasm32 Lua
# build needs wasi-sdk 32.0 (WASI_SDK, or KHZ_WASI_SYSROOT + CC_/AR_wasm32_unknown_unknown) and
# wasm-bindgen-cli 0.2.130. The full browser build is scripts/web/build_web.sh (below), which
# supersedes the #177 stop-gap crates/pin_web/node/build_for_node.sh; both write a pkg directory
# (pin_web.js, pin_web_bg.wasm) the Node checks load (PIN_WEB_PKG=target/web/dist/webgpu).
cargo test -p pin_web
cargo clippy -p pin_web --all-targets -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p pin_web --no-default-features -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p pin_web --features lua,wasmi -- -D warnings   # needs KHZ_WASI_SYSROOT
crates/pin_web/node/build_for_node.sh <pkg_dir>                                      # needs WASI_SDK
PIN_WEB_PKG=<pkg_dir> PIN_REQUIRE_NODE=1 node crates/pin_web/node/parity_node.mjs     # 20/20 per-tick parity
# Golden mode (#184): each case's module text vs crates/pin_web/tests/fixtures/goldens/<case>.golden
# (ticks, last line, FNV-1a 64 of the text); no native pin_web_headless run, only the fixture writer.
PIN_WEB_PKG=<pkg_dir> PIN_REQUIRE_NODE=1 PIN_WEB_GOLDENS=crates/pin_web/tests/fixtures/goldens node crates/pin_web/node/parity_node.mjs
PIN_WEB_PKG=<pkg_dir> PIN_REQUIRE_NODE=1 node crates/pin_web/node/probes_node.mjs     # corpora, probes, zip corpus
# Startup self-test. Needs the same toolchain as the build above
# (wasi-sdk 32, wasm-bindgen-cli 0.2.130, rustup target wasm32-unknown-unknown) and Node 22;
# <pkg_dir> is from scripts/web/build_web.sh (target/web/dist/webgpu) or build_for_node.sh.
PIN_WEB_PKG=<pkg_dir> node crates/pin_web/node/selftest_node.mjs   # one `selftest PASS|FAIL ...` line + frame_tick_count lines; exit 1 on failure
# The Node-gated test pair: skips without PIN_WEB_PKG or node; PIN_REQUIRE_NODE=1 makes that a failure.
PIN_WEB_PKG=<pkg_dir> PIN_REQUIRE_NODE=1 cargo test -p pin_web --test spec_web_selftest_node --test impl_selftest_node
# Web build (scripts/web/). Linux x86_64 or macOS arm64/x86_64
# (other hosts: exit 3). Prerequisites: rustup toolchain 1.97.0 with the wasm32-unknown-unknown
# target, Node 22, python3, curl, tar; on macOS the Xcode Command Line Tools (xcode-select -p).
sh scripts/web/fetch_tools.sh                      # pinned tools -> target/web-tools/ (sha256 + size checked; --node: Node too)
sh scripts/web/build_web.sh                        # webgpu + webgl artifacts, table bundles -> target/web/dist/ + SHA256SUMS
sh scripts/web/build_web.sh --no-remap             # without host-path remapping (bytes then depend on paths and CARGO_HOME)
sh scripts/web/check_module.sh target/web/dist/webgpu/pin_web_bg.wasm --webgpu   # validate, imports, EH, relaxed SIMD, brotli <= 3.0 MiB
sh scripts/web/check_module.sh target/web/dist/webgl/pin_web_bg.wasm --webgl     # ... brotli <= 3.5 MiB
sh scripts/web/size_report.sh                      # raw / gzip / brotli of both artifacts
node scripts/web/serve.cjs target/web/dist 8790    # 127.0.0.1, strict CSP, no COOP/COEP; prints "serve.cjs listening <url> root <dir>"
KHZ_WEB_REQUIRE_NETWORK=1 sh scripts/web/tests/run_all.sh   # every scripts/web test, PASS/FAIL table (`quick`: no cold builds)
node --test scripts/web/tests/                     # the serve.cjs suite alone
# JavaScriptCore / SpiderMonkey shells (#184, #365; Linux x86_64, python3, cc, unzip; wasm-tools from fetch_tools.sh)
sh scripts/web/run_engines.sh fetch                # pinned shells -> target/web-tools/engines/ (sha256 + size + publisher checksum, smoke run)
PAR=2 sh scripts/web/run_engines.sh run            # web artifact in every shell/tier (12, JSC interpreter tiers included) -> target/web-engines/summary.md; exit 1 on any FAIL
sh scripts/web/run_engines.sh run --engines "v8:default jsc:default sm160:default" --only "adv"   # the per-tick budget cases alone (seconds)
python3 -I -B scripts/web/engines/adv/adv_test.py  # self-test of the per-tick budget case builder (run_engines.sh runs it too)
python3 -I -m unittest discover -s scripts/tests -p '*_test.py'                     # script suites (issue_status_test: status helper and migration on a fake GitHub API; status_wording_test: no retired progress label in the process files)
python3 scripts/issue_status.py <n> <status> [--if <status> ...]                    # set an issue's status (PROCESS.md P1 "Statuses"); also: get <n> · list <status> [--label work-unit] · migrate [--dry-run|--apply]
python3 -I scripts/citation_check.py [--list]                                       # no citation of the deleted spec and record documents (exit 1 on a hit; --list also shows the allow-list)
python3 -I -m unittest discover -s tests/spec_7_2 -p 'test_*.py'                    # 7.2 spec suites

# Coverage (unit gate item 4); per-file lines show the owned modules
cargo llvm-cov --summary-only -p <crate>
cargo llvm-cov --summary-only -p pin_core -p pin_physics -p pin_input -p pin_script \
  -p pin_assets -p pin_tablegen -p pin_sim                                           # what CI prints

# Replay hash x10 (unit gate item 6; the CI replay-hash job)
fail=0
cargo build --release -p pin_sim --bin pin_sim || { echo "build failed"; fail=1; }
bin="${CARGO_TARGET_DIR:-target}/release/pin_sim"
rec="${CARGO_TARGET_DIR:-target}/replay_fixture.khzrec"
h=$("$bin" crates/pin_sim/tests/fixtures/replay_table --ticks 10000 --record-inputs "$rec") || { echo "record run failed"; fail=1; }
[ -n "$h" ] || { echo "record run produced no state hash"; fail=1; }
if [ "$fail" = 0 ]; then
  for i in 1 2 3 4 5 6 7 8 9 10; do
    out=$("$bin" crates/pin_sim/tests/fixtures/replay_table --replay-inputs "$rec") || { echo "replay $i failed"; fail=1; continue; }
    [ "$out" = "$h" ] || { echo "replay $i differs"; fail=1; }
  done
fi
[ "$fail" = 0 ]   # nonzero status if the build, the record run or any replay failed or differed

# Table bundles (each runs pin_tablegen, pin_assetgen and validation)
tables/greybox/build.sh target/greybox
tables/apex_circuit/build.sh target/apex_circuit        # likewise sky_deck, feature_lab
tables/<table>/rules-wasm/rebuild.sh [<out.wasm>]      # rebuild rules.wasm (needs the wasm32 target)
tables/generations/rules-wasm/rebuild.sh              # shared guest for the four historical games

# Running
cargo run --release -p pin_sim -- target/greybox --ticks 10000 --record-inputs /tmp/run.khzrec   # prints state_hash=<hex>
cargo run --release -p pin_sim -- target/greybox --replay-inputs /tmp/run.khzrec
cargo run --release -p pin_sim -- soak target/greybox --games 100 --skill standard --out target/soak
cargo run --release -p pin_app -- --table target/greybox                         # windowed app
cargo run -p pin_app -- --headless-ticks 1000 --table target/greybox             # no window, no GPU

# Evaluation harness: physics, frame cost and images of both tables (tools/pinball_eval/README.md).
# Opt-in, needs a hardware GPU; records go to the git-ignored artifacts/eval/<run_id>/.
python3 tools/pinball_eval/run.py run <run_id>                                   # never overwrites a run
python3 tools/pinball_eval/run.py compare <base> <new>                           # exit 1 on a failed hard gate
python3 -I -m unittest discover -s tools/pinball_eval -p '*_test.py'

# Gates (see "Gate scripts")
GAMES=1000 scripts/gate_a1.sh
scripts/gate_a2.sh
DRY=1 TABLES="apex_circuit" scripts/gate_a2.sh

# Release and acceptance
python3 -I scripts/package.py --target x86_64-unknown-linux-gnu --out target/package --dry-run

# DOF bridge (Windows, .NET 8)
dotnet build tools/dof_bridge/src/KilohertzDofBridge/KilohertzDofBridge.csproj -c Release
dotnet test tools/dof_bridge/tests/<project>/<project>.csproj -c Release
```

**Tick-time benchmark** (phase gate): callgrind instructions per tick (Ir) of `pin_sim` in release
on the replay-hash fixture, 10 000 and 100 000 ticks minus a 100-tick run, compared with the
previous phase gate's commit on `main`'s first-parent line. Wall-clock medians move 5–9 % between
sessions on the agent VM and cannot resolve the 10 % limit.

## Web build (`scripts/web/`)

The browser version (design W20; #178 KP-084). Commands are in "Commands"; the rules:

- `build_web.sh` runs the recipe: `wasm_env.sh` (removes host `CFLAGS`, `TARGET_CFLAGS`, `CPATH`,
  `C_INCLUDE_PATH`, `CCC_OVERRIDE_OPTIONS`, `RUSTFLAGS` and the rest of its list; wasi-sdk clang
  for the vendored Lua; `CARGO_ENCODED_RUSTFLAGS` with `+simd128`, the 4 MiB stack and the
  host-path remaps), `cargo build --locked` per artifact, `wasm-bindgen --target web --out-name
  pin_web`, `wasm-opt -Oz`, `check_module.sh`, the table bundles (`tables/*/build.sh`, then
  `scripts/package.py`'s deterministic bundle writer) and `SHA256SUMS`. Output:
  `target/web/dist/{webgpu,webgl}/{pin_web.js,pin_web_bg.wasm,pin_web.d.ts}`,
  `target/web/dist/tables/<name>.pinbundle`, `target/web/dist/SHA256SUMS`; log
  `target/web/dist.log`. Until the web render units add `pin_web`'s `webgpu` / `webgl` features,
  both artifacts build `--no-default-features --features lua,wasmi` and the script prints a NOTE
  (#178 KP-084).
- With the default remap the module sha256 does not depend on the checkout path, `CARGO_HOME`,
  `HOME` or the target directory (`scripts/web/tests/repro_paths.sh`); `--no-remap` embeds them.
  Across host architectures the sha256 is reported, not required; Node per-tick parity is the gate.
- `check_module.sh` fails, naming the check, on a module that does not
  validate with the pinned feature list, imports anything but its wasm-bindgen glue
  (`./pin_web_bg.js`; no `env.*`, no `wasi_*`), uses `try_table` or mixes it with legacy `try`,
  uses a relaxed-SIMD opcode, or is above its brotli budget (quality 11, lgwin 24: WebGPU 3.0 MiB,
  WebGL2 3.5 MiB).
- `serve.cjs` (Node 22 built-ins only) binds 127.0.0.1 by default; every response
  carries the strict CSP, `.wasm` is `application/wasm` with an ETag, paths stay inside the root,
  and there is no COOP/COEP (`--coop` adds them for profiling only). `--host 0.0.0.0` on macOS may
  make the application firewall ask whether `node` may accept incoming connections. `--tls CERT
  KEY` serves HTTPS; `--results FILE` (test mode) accepts `POST /__results` bodies up to
  `--max-body` bytes.
- Tests: `scripts/web/tests/run_all.sh` (shell tests and `node --test`; no third-party Node
  packages; shellcheck-py and Debian's busybox are fetched hash-pinned into `target/`). No CI job
  runs it yet.

**Build hosts (#184 KP-090).** The recipe is supported on **Linux x86_64 (and
WSL2)**, **macOS arm64** and **macOS x86_64**, all from the same pins of `scripts/web/tools.lock`.
CI proves each one in `web.yml` (`web-build` on `ubuntu-latest`, `web-build-macos` on `macos-15`
for arm64 and on `macos-26-intel` for Intel). Intel coverage lasts while GitHub offers an Intel
macOS image (`macos-26-intel`); once it is retired, macOS x86_64 is "best effort: same
`darwin-x86_64` pins, untested", and the change is recorded in this file. Rosetta 2 on an arm64
runner cannot stand in for an Intel CPU (`lib.sh` picks the `darwin-arm64` tools under Rosetta 2,
and the CPU is still Apple silicon). The macOS jobs run every script with `/bin/sh` (bash 3.2 in
POSIX mode) on purpose and never install GNU coreutils or a newer bash.

**Goldens and parity on other hosts.** The committed goldens
(`crates/pin_web/tests/fixtures/goldens/*.golden`) come from the Linux native headless run. macOS
native replays differ from x86_64 until W02, so web parity on macOS compares the wasm module with
the goldens (`PIN_WEB_GOLDENS`, golden mode of `parity_node.mjs`), never with a macOS native
build; only the fixture writer `pin_web_fixtures` (bundles and recordings, no replay) is built
natively there. The module sha256 on macOS against Linux is reported in the job summary, never
gated. Safari through `safaridriver` belongs to the `web-safari-firefox` job (W27, a later unit),
which uses the Linux artifact.

**Engine shells (`web-engines`).** `scripts/web/run_engines.sh` runs the web
artifact's own `pin_web.js` and `pin_web_bg.wasm` in pinned Linux shells
(`scripts/web/engines/engines.lock`): JavaScriptCore of the WebKitGTK JSC CLI bundle, WebKit trunk
**327409@main** (tiers default, `bbq`, `omg`, and the interpreter tiers `ipint`, the in-place Wasm
interpreter alone, and `nojit`, no JIT at all), SpiderMonkey jsshell **160.0.1** and **153.7.0esr**
(tiers default, `baseline`, `ion`), with Node as the control. Per shell and tier: the 20 parity
cases against the committed goldens, the Lua corpus (79), audit probes (14), budget edge, the Wasm
corpus (82) and the 33-file zip corpus against the native `pin_web_probes` lines, the startup
self-test, the 115-op float micro-test against a native C reference (`scripts/web/engines/micro/`),
and the eight per-tick budget cases (`adv`, #365: six Lua and two Wasm rules mixes of
`scripts/web/engines/adv/` that exhaust the tick's shared 200 000 units) against the native
`pin_web_headless` lines tick by tick. `jsc:nojit` runs four of the 20 parity cases (`NOJIT_SIM`);
every other tier runs every unit: 404 units, about 13 minutes at `PAR=2` once built. The
interpreter tiers dominate (`jsc:ipint` about 14 minutes of unit time, 24 times `jsc:default`; its
600 000-tick soak about 3.5 minutes, started first). The JSC server keeps about a month of
builds, so CI keeps the verified zips in the actions cache (key: `engines.lock`); when the pinned
build is gone and the cache is cold, `fetch` fails and the pin moves to a newer build
(re-verified against its `.sha256sum`, with a decision in the PR description). What of spike
S10 is not ported, and why, is recorded on #184 KP-090 and #365 KP-157 and their PRs (op-level probes, EH variants and separate probe units covered elsewhere; aarch64
SpiderMonkey under qemu not ported).

The Linux ARM64 leg (#431) runs natively on `ubuntu-24.04-arm` using the Linux x86_64
web artifact. It runs both SpiderMonkey releases at all three tiers and Node as the
control (245 units). JavaScriptCore runs only on x86_64. The shells are selected by the
host column of `engines.lock`. This leg needs only the native `wasm-tools` CLI from
`tools.lock` for WAT conversion. To run locally with the Linux web artifact and Node 22,
install `wasm-tools` at that version with `cargo install --locked`, then run
`sh scripts/web/run_engines.sh fetch` and `PAR=2 sh scripts/web/run_engines.sh run`.
The full web build's host requirements are unchanged.

## CI

Workflows live in `.github/workflows/`. The single required status check on `main` is
**`pr-checks`** (PROCESS.md P6 routine step 3); changing that set is a repository setting (P8).

**Pull requests.** Every `pull_request`, including a documentation change, runs `fmt` (Rust
formatting and ShellCheck), `citation-guard` and `pr-checks`. Both lint jobs and the aggregator
must succeed on the current PR head along with any other required checks and applicable PR
workflows. A newer commit cancels the previous PR run. Automatic author assignment is unchanged.
The full matrix is skipped on PRs. Use the event, ref and PR association to distinguish other
runs on the same SHA (PROCESS.md P6). Keep the issue's local checks and exact-head verifier pass.

**Nightly runs.** GitHub Actions runs schedules on the default branch (`main`). Full CI
starts at 02:17 UTC. Packaging dry-run, web, Gate A3, rules-wasm, soak, spikes and windowed
checks start between 03:23 and 05:13 UTC. Branch pushes no longer trigger these suites.
Scheduled and manual full runs are advisory. Their status never blocks, reorders or starts
work, from issue selection through merge, gate or missed-gate close-out and phase confirmation.
No full run is needed for a gate record. For separate troubleshooting before the next nightly,
`gh workflow run ci.yml --ref main` is optional. The `gate-a1` job runs only on manual dispatch.

**Test runner and slow tier** (as amended by
"CI — nextest and main-only slow-test tier (amends D40)"). The Linux `core-tests` and `gpu-tests` jobs and the Windows/macOS `gpu-tests-cross` job run their tests with
cargo-nextest, pinned to exactly 0.9.152 (`NEXTEST_VERSION` in `ci.yml`; the job fails on any
other version). nextest runs each test in its own process and test binaries in parallel; its
configuration is `.config/nextest.toml`: test groups that serialise the tests which must not
overlap (`gpu-serial`: the tests that open a GPU adapter or a window; `pin-web-bundle-cache`:
pin_web's shared bundle cache), no retries (a flaky or nondeterministic test fails), no fail-fast.
The `harness = false` targets of pin_app, pin_render and pin_audio list themselves through
`crates/pin_testmain`, which prints libtest's exact terse list under `--list --format terse`, so
nextest lists them directly (no list wrapper).
The lavapipe and WARP matrices each run three disjoint partitions of the full default profile.
Append `--partition hash:1/3`, `--partition hash:2/3` or `--partition hash:3/3`
to the GPU nextest command to reproduce one leg. Metal uses `hash:1/1`.
The GPU group still serialises adapter tests on each runner.
nextest does not run doctests, so `core-tests` also runs `cargo test --doc` for the same crate
set (the GPU crates have no runnable doctests). Nightly and manual runs use the full default
profile. For a shorter local run, the `pr` profile omits the slow tier in `.config/nextest.toml`.
The `slow` profile selects just those tests.

| Workflow / job | Runs | What it does |
|---|---|---|
| `ci.yml` `fmt` | every PR, nightly and dispatch | Rust formatting for the workspace and `tests/spec_ci`, plus ShellCheck for tracked non-vendored shell scripts. |
| `ci.yml` `clippy` / `clippy-cross` | nightly and dispatch | `cargo clippy --workspace --all-targets -- -D warnings` on Linux; Windows MSVC and macOS arm64 on main. |
| `ci.yml` `core-tests` / `core-tests-cross` | nightly and dispatch | GPU-free crates (`--workspace --exclude pin_render --exclude pin_audio --exclude pin_app`). Linux: `cargo nextest run --profile default` (full set), then `cargo test --doc` for the doctests; also `tests/spec_ci` clippy and tests, and clippy and unit tests of `third_party/lua-src` (`cargo test`). Windows and macOS (`core-tests-cross`): `cargo test`. |
| `ci.yml` `gpu-tests` / `gpu-tests-cross` | nightly and dispatch | `-p pin_render --features gpu-tests -p pin_audio -p pin_app` with `PIN_REQUIRE_GPU=1`: on Linux `xvfb-run -a cargo nextest run --profile default` on lavapipe (the full set on every event; window and adapter tests serialised in the `gpu-serial` test group); WARP (Windows) and Metal (macOS) `cargo nextest run --profile default` on main (the full set, no doc step because the three crates have no doctests; the build step `cargo nextest run --no-run` and the test step keep their budgets and timeouts). |
| `ci.yml` `gpu-trace` | nightly and dispatch | Requires exactly one valid single-stroke trace across the three Linux partitions. |
| `ci.yml` `replay-hash` / `replay-hash-cross` | nightly and dispatch | `scripts/ci/replay_hash_assert.sh`: record the fixture for 10 000 ticks, replay it 10 times, fail on any mismatch on that machine and unless the recorded `state_hash` equals the committed x86_64-linux golden `crates/pin_sim/tests/fixtures/replay_table.golden`; `ball_seam_bitident` with its printed `[seam digest]` lines checked (all five `same`). Gates x86_64 Linux, Windows x86_64 and macOS arm64 (reference set). |
| `ci.yml` `replay-hash-aarch64` | nightly and dispatch | pin_sim and `ball_seam_bitident` cross-built for `aarch64-unknown-linux-gnu` and run under qemu-user on the Linux runner: the same assert script (golden) and the seam test asserting its EXPECTED digests. About 2-4 min warm, 8-12 min cold (the cross build; emulated runs about 20 s). |
| `ci.yml` `web-audio-browser` | nightly and dispatch | node 22, Playwright (exact pin, installed under `$RUNNER_TEMP`, found through `NODE_PATH`) and Chromium; builds `pin_web_audio` for `wasm32-unknown-unknown` (release, default flags), clippy on its lib for that target, then `cargo test -p pin_web_audio` with `PIN_REQUIRE_BROWSER=1`, failing if the log shows `SKIPPED wa_browser` or no `PASS`. |
| `ci.yml` `dof-bridge` | nightly and dispatch | `dotnet build` and every `tools/dof_bridge/tests/*/*.csproj` on Windows; .NET coverage reported. |
| `ci.yml` `coverage` | nightly and dispatch | `cargo llvm-cov --summary-only -p <crate>` per leg of an eight-leg matrix: one leg per core crate for six crates, and `pin_sim` split by test target into `pin_sim-slow` (`drop_reset_escape`, `autoplay_fixtures`) and `pin_sim-rest` (lib, bin and every other target; spec_ci checks the two cover each `crates/pin_sim/tests/*.rs` exactly once). pin_sim legs are predicted at about 16-21 min (was 22-27 as one leg), the others at 11 min or less, all inside a 40-minute timeout with at least 25 % headroom; non-gating (`continue-on-error`); floors are enforced by the work-verifier. |
| `ci.yml` `gate-a1` | dispatch only | `scripts/gate_a1.sh`, soak reports uploaded. |
| `ci.yml` `citation-guard` | every PR, nightly and dispatch | Fails if any of the five deleted specification and record documents (listed in the job) exists again, then runs `python3 -I scripts/citation_check.py` (exit 1 on any citation of the deleted documents or requirement ids in a tracked file). In `pr-checks` `needs`. |
| `ci.yml` `pr-checks` | every PR | Requires success from `fmt` and `citation-guard`. Failed, cancelled and skipped jobs block merging. |
| `release.yml` | nightly dry-run, dispatch or `v*` tag | Nightly `dry-run` (script unittest suites, `package.py --dry-run` with real bundles). Dispatch or tag: `verify` (release build and tests with zero warnings on Windows x64, Linux x64, macOS arm64 and x86_64; the x86_64 macOS leg also runs `scripts/ci/replay_hash_assert.sh` under Rosetta 2 and asserts the replay-hash golden), `package`, and on a tag a draft prerelease. Never publishes (P8). |
| `gate-a3.yml` | nightly and dispatch | Runs the soaks and presentation checks described under Gate A3. |
| `rules-wasm.yml` | nightly and dispatch | Builds every guest twice in fresh directories and checks both copies against committed bytes, including shared and game-specific guests in `tables/generations/`. Runs guest formatting, Clippy and tests, checks the assembled games and compares Lua and Wasm play. |
| `soak.yml` | nightly and dispatch | `cargo test --release -p pin_app --test profiler_soak -- --ignored` on each OS: 10-minute multiball replays per table, `SOAK_HASH` lines compared across OSes (report only). |
| `windowed.yml` | nightly and dispatch | The windowed latency harness (KP-002): the release `pin_app` with the grey-box table for 60 s under Xvfb on lavapipe (`LP_NUM_THREADS=2`), flipper presses through XTest, checks a to d on its latency trace (see "Windowed latency harness"); before the latency run, `scripts/windowed/kp237_trails.sh` turns the ball trails on through the menu and checks its captures and the saved `[graphics.trails]` (#534 KP-237). Artifact `windowed-latency`. Not in `pr-checks`: it becomes required only when the owner makes it a required check (P8 setting). |
| `web.yml` `web-build` | nightly and dispatch | Linux x86_64: rustc 1.97.0 with `wasm32-unknown-unknown`, Node 22.23.5, `target/web-tools` cached by `hashFiles('scripts/web/tools.lock')`, `fetch_tools.sh`, `build_web.sh --artifact both`, `check_module.sh` (`--webgpu`, `--webgl`), `size_report.sh` budgets. Artifact `web-dist-linux` (`target/web/dist` with `SHA256SUMS`, and `dist.log`). |
| `web.yml` `web-build-macos` | nightly and dispatch | Both arm64 and Intel run every script through `/bin/sh`; Xcode CLT present, `fetch_tools.sh` (sha256 and smoke lines), `build_web.sh`, `check_module.sh`, Node parity in golden mode (20/20 per artifact, no SKIPPED), `size_report.sh`, then "Module sha256 vs Linux (report)" (`equal`/`different` with both sums in the job summary, a notice or warning, never a failure). Uploads `SHA256SUMS` and the build log. |
| `web.yml` `web-parity` | nightly and dispatch | Node on the `web-dist-linux` artifact, both artifacts: `parity_node.mjs` in golden mode and in the native mode (20/20 each, alloc check, stream check), `probes_node.mjs`, `selftest_node.mjs`; fails on a `SKIPPED` line. |
| `web.yml` `web-browser` | nightly and dispatch | For each shipped `.pinbundle`, `web-parity` captures a native 640×360 frame on lavapipe. Chromium renders the same archive through WebGPU and WebGL2, checks playfield detail and compares each frame with its native reference. The two browser frames may differ by more than 2 in an RGB channel on at most 4 pixels, with a peak difference of 26. |
| `web.yml` `web-engines` | nightly and dispatch | JavaScriptCore (default, `bbq`, `omg`, `ipint`, `nojit`) and SpiderMonkey (default, `baseline`, `ion`): `run_engines.sh fetch` (shells cached by `engines.lock`), `run_engines.sh run` with `PAR=2` and its full default plan (parity cases, corpora, self-test, micro-test, per-tick budget cases) on the WebGPU artifact; fails on any `FAIL` line; uploads `summary.md` and the logs (`web-engines-summary-x86_64` and `web-engines-summary-aarch64`). |
| `spikes.yml` | nightly and dispatch | The 0.1 spikes on three OSes, and the `spec_0_1` tests. |

`tests/spec_ci` asserts the workflow structure; a workflow change updates it in the same PR.

**Replay-hash golden (R3).** `crates/pin_sim/tests/fixtures/replay_table.golden` holds the
x86_64-linux `state_hash=<16 hex digits>` of the replay-hash fixture at 10 000 ticks, and
`ball_seam_bitident`'s `EXPECTED` holds the seam digests. x86_64 Linux, aarch64 (qemu-user and
macOS arm64), Windows x86_64 and x86_64 macOS under Rosetta 2 must reproduce both; other cross-OS
hashes (`soak.yml`) stay report-only. A later unit that changes simulation output for every table
re-baselines the golden and `EXPECTED` once, in its own PR (R3); the assert script strips `\r`, so
a CRLF checkout compares equal. Updating the hashes does not replace the validation: the same PR
reruns Gate A1 (`GAMES=1000 scripts/gate_a1.sh`) and Gate A2 (`scripts/gate_a2.sh`), as described
under "Gate scripts" below.

## Coverage floors

Line coverage by `cargo-llvm-cov`, measured by the work-verifier on the touched crates and the
owned modules (PROCESS.md P5 unit gate item 4):

| Crates | Floor |
|---|---|
| `pin_core`, `pin_physics`, `pin_input`, `pin_script`, `pin_assets`, `pin_tablegen`, `pin_sim` | 85 % |
| `pin_render`, `pin_audio`, `pin_app`, `pin_web_audio`, `pin_web` | 60 % |

A new public function with no test fails even when the crate total passes. `pin_assetgen`,
`pin_testmain`, `pin_guest_sdk`, `tests/spec_ci` and the DOF bridge have no floor set; their
numbers are reported. CI's `coverage` job prints one summary per core crate on `main` and does not
gate.

## Gate scripts

- **Gate A1**: `scripts/gate_a1.sh`. Physics reference suite on the grey box
  (analytic checks, feel windows, 1,000-game soak at three skill levels, tick time). Environment:
  `OUT` (default `target/gate_a1`), `GAMES` (default 1000), `SEED` (default 1); the criteria and
  the test targets behind them are in the script header. CI: `ci.yml` job `gate-a1`
  (`workflow_dispatch`, 135-minute limit for all three serial soaks).
- **Gate A2**: `scripts/gate_a2.sh`, verdict computed by
  `scripts/gate_a2_verdict.py` into `$OUT/gate_a2_verdict.txt`. Every table with a `build.sh`
  except the grey box, 1,000 games at each skill level, sampled replays. Environment: `OUT`,
  `GAMES`, `SEED`, `THREADS`, `TABLES`, `REPLAYS`, `PATTERN_TICKS`, `DRY=1` (smoke run, never a
  pass), `READINESS=0`; `scripts/gate_a2.sh --verdict-only OUT` recomputes the verdict. Only a run
  with `GAMES>=1000`, `REPLAYS>=20` and no `DRY` prints `GATE A2: PASS`.
  The soaks run with `--play-on-stuck`: a game goes on after a ball is reported stuck, so that
  the engine's ball search can free it. Each `FreedBall` finding must follow a `StuckBall` of
  the same game and subject. Row A2.1a fails on a `StuckBall` that was not freed; row A2.1e
  lists every freed ball and its place, and fails when more than 2 games per 1,000 needed the
  search. Gate A1 fails on every `StuckBall`, freed or not.
- **Gate A3** (#124 KP-043): run `scripts/gate_a3.sh` on Linux or dispatch
  `gate-a3.yml`. The gate validates each shipped bundle from the release manifest and checks
  117 screenshots under `target/gate_a3/screenshots/<table>/` (12 landscape presets and
  portrait Standard per table). A2 still runs the full soak for Apex
  Circuit, Feature Lab and Sky Deck. The workflow runs the three soaks in parallel with
  presentation checks and the four Sky Deck readiness tests. The final job verifies all
  revisions, views, latency and readiness results, recomputes the Sky Deck partial verdict
  and judges the combined A2 reports. Only the complete `gate-a3-<sha>` artifact contains
  the final verdict. A play artifact alone cannot pass A3. Its
  latency part reuses the windowed harness (`windowed.yml`, `scripts/windowed/run.sh` and the
  `--latency-trace` file; see "Windowed latency harness").
- **Gate review base** (no script reads it): the base of a gate review is the reviewed head named
  in the closing comment of the previous gate review PR (`docs/PROCESS.md` P6), never a repository
  file. Find it with
  `gh api -X GET "repos/donfuldauer/kilohertz-pinball/issues/<review-pr>/comments?per_page=100"`
  and read the closing comment's first line, `Gate <gate> closed: reviewed <sha>` (or
  `Gate <gate> closed: unreviewed (<reason>)`, which names no reviewed head; add `&page=2` and so on when the
  review PR has more than 100 comments). A tool that needs the base takes it as an explicit input,
  `--base <sha>` or the environment variable `GATE_BASE`; no script's self-test calls the network.
- **Windowed latency harness** (KP-002): `scripts/windowed/run.sh [<out_dir>]`, run
  by `windowed.yml`; see the next section.

## Windowed latency harness

What it measures (R12): a player's flipper press in the real windowed app. The release
`pin_app` runs the grey-box table (`--table target/greybox --latency-trace <file> --run-ms
60000`) under Xvfb with lavapipe (`WGPU_BACKEND=vulkan`, `PIN_FORCE_FALLBACK_ADAPTER=1` so wgpu
takes the software adapter or fails, `SDL_VIDEODRIVER=x11`). Xvfb is needed only when `DISPLAY` is
unset or empty: the driver then starts its own Xvfb with `-displayfd` (Xvfb picks a free display
and reports it once it accepts connections); a `DISPLAY` that names a server is used as is, for key
injection and capture (`DisplayChoice`, `Existing` or `StartXvfb`: made once from `DISPLAY` and
used for both the tool preflight and the launch; `xdotool`, `xwd`, `convert` and `nice` are always
required, `Xvfb` only when the driver starts it). `scripts/windowed/run.sh` always runs `unset
DISPLAY` before the driver and still checks for Xvfb, so it always gets its own Xvfb; the direct
`cargo test ... --ignored` command honours a set `DISPLAY`, for example under `xvfb-run -a`. The
driver waits for the app's `pin_app: latency trace: first frame presented` line, focuses the window
and injects flipper presses for the rest of the 60 s through XTest (`xdotool keydown/keyup` of X
keycodes 50 and 62, Shift_L and Shift_R; the keysym `Shift_R` would also press Shift_L).

**Timing anchors.** The first-frame timeout (90 s, `FIRST_FRAME_TIMEOUT`) is measured from the
app's spawn. The press cutoff (`run_ms` minus the 1.5 s `PRESS_END_MARGIN`) and the exit grace
(`run_ms` plus the 60 s `EXIT_MARGIN`) are measured from the app's own run-start line, `pin_app:
latency trace: run started` (`orchestrator::RUN_START_MARKER`), which `spawn_threads` prints on
the calling thread after all threads spawn, only when a latency trace is installed, and which the
driver sees on its first poll (every 50 ms) of the app's stderr (`RunDeadlines`). If the line is
missing before the first frame, the driver falls back to the spawn time and logs `windowed: no "pin_app:
latency trace: run started" line before the first frame; deadlines from the spawn`. The driver's
mirror constant `driver::RUN_START_MARKER` is pinned to the app's by
`harness_deadlines_from_the_run_start` in `crates/pin_app/tests/windowed/main.rs`
(#246).

**Press schedule** (#82): seeded and deterministic
(`KP_WINDOWED_SEED`), all times in microseconds so never aligned to ticks. Each key presses on its
own timeline, the right one phase-shifted, so left and right alternate and overlap: every hold is
at least three frame intervals (`KP_WINDOWED_FRAME_MS`, default 125 ms, i.e. 375 ms; capped at
1 s) plus 0 to 170 ms of jitter, every gap 100 to 250 ms. Check b counts only frames that showed
the bat raised while the key was held, and lavapipe draws about 8 frames per second, so a shorter
hold could end before any frame reads a snapshot with the bat up. Over a 60 s run this gives
about 150 presses (at least 100 are needed). After 10 presses the plan waits for both keys to be
up and holds the left key alone for 800 ms with a screenshot, after 20 the right key, after 30 a
rest screenshot; one more rest screenshot comes first. A step that runs late (a slow capture)
shifts every later step by its delay, so holds keep their planned length.
A press whose full hold no longer fits before the press end is not injected; a hold in progress
is never cut. The step logic is `run_plan` (pure, with an injected clock and unit-tested without a
display): it skips such a press together with its key-up and any solo screenshot inside it, and
never ends the plan early, so every injected key-down gets its planned key-up. `release_held` is
only the fallback for failed key-ups. The driver log line reports the injected, planned and
skipped presses (`windowed: injected N of M planned presses (K skipped)`); check d compares the
injected count with the traced one.

**Driver hygiene.** Every helper process (`xdotool`, `xwd`, `convert`) runs through one bounded
runner (polled `try_wait`, killed and reaped at a 5 s deadline). At the end of the presses the
cleanup key-ups share one 400 ms deadline: each `xdotool keyup` is bounded by the budget left
(never above 5 s; a first attempt never below 50 ms, so both held keys get one), a key whose key-up
failed stays marked held and is retried only while budget remains (a retry of a key that already
had an attempt is skipped once the budget is spent; a retry is bounded by the budget left, with no minimum), and one still held is reported. The screenshot pipes `nice -n 10
xwd -root -silent -display <d>` into `nice -n 10 convert xwd:- png:<path>` with
`MAGICK_THREAD_LIMIT=1`, no shell. A run first creates the artifact directory and removes the
previous run's `latency_trace.csv`, `pin_app_stderr.log`, `summary.txt` and `frame_*.png` from it,
before the tool, binary and bundle checks; a failed check, or a startup failure after them (Xvfb
or the app cannot start), writes a fresh `summary.txt` (`verdict: FAIL (windowed driver:
<what>)`) and no `pin_app_stderr.log`. The app's stderr is decoded lossily (a non-UTF-8 line does
not stop the capture) and a read error is logged as `windowed: stderr read failed: <error>`. Every exit path
after the app started (window focus, key injection, first-frame timeout, a hang) kills the app if
it still runs, waits at most 5 s for the stderr capture to reach its end (a process the app
started may hold the pipe: then the log keeps what was captured and ends with `windowed: stderr
drain timed out after 5 s`) and writes `pin_app_stderr.log`; a failure also writes
`summary.txt` (`verdict: FAIL (windowed driver: <what>)` and the stderr tail). When the app exits
with a failure status, `summary.txt` keeps the measurement report (its own verdict line reads
`measurements verdict: ...`) and its overall line is `verdict: FAIL (app exit status <status>)`,
so the artifact agrees with the job. The run fails when
fewer than 3 screenshots were captured or none was taken with a flipper held. Code:
`crates/pin_app/tests/windowed/` (`verdict.rs`: the pure checks, unit-tested in plain `cargo test`;
`driver.rs`: Xvfb, the app, xdotool, screenshots, the press plan). The checks are defined below
(#82).

**Receipt stamp and first eligible tick** (#147). With `--latency-trace` the
main-thread forwarder (`EventForwarder::enable_receipt_stamps`) reads the SDL clock at each push
into the input ring (for a retained release, at the retry push that succeeded) and pushes that
stamp into a parallel side ring of `u64` (`INPUT_RING_CAPACITY + 4` slots, so it is never full
while the input ring has room): it checks the input ring has room, pushes the stamp, then the
event. The sim thread's trace writer (`SimTraceWriter::set_receipt_stamps`) pops one stamp per
delivered event (buttons and axes), after the event, so the stamp is always there; `InputEvent`
is unchanged and the pop is allocation-, lock- and I/O-free. That receipt stamp (t0) is only a
lower bound on when the sim could see the event (a main-thread pre-emption between the clock read
and the push can span a tick's drain), so since #374 (KP-159) the forwarder also reads the clock after the event push
and pushes that publish stamp (t1) into a second side ring of the same capacity
(`EventForwarder::take_publish_stamps` → `SimTraceWriter::set_publish_stamps`): the order is
stamp t0, event, stamp t1, one t1 per event sent (a retained release's retry too); a full input
ring takes neither, and a full publish ring (never expected) drops t1 rather than block. The
writer pops one t1 per delivered event and computes the first eligible tick from it. An event the
sim pops before its t1 is pushed is first eligible in its applying tick and its t1 is owed: it is
discarded before the next event's t1 is popped (at most one is owed at a time). `received_sdl_ns`
stays t0, the forwarding / engine split of check a is unchanged, and t1 is not a column (a row
still has 20 fields). Three columns are appended after
`frames_to_photon` (every earlier column keeps its name and position; a row had 19 fields until
#148 appended `coil_tick` as the 20th):
`received_sdl_ns` (the stamp; `sdl_ts_ns` when there is no stamp source or the side ring is
unexpectedly empty), `first_eligible_tick` (the first executed tick whose true drain, the SDL
clock read when it started, is not before the publish stamp t1 (`received_sdl_ns` without a
publish-stamp source) and whose end is not before
`sdl_ts_ns`; at most `apply_tick`; a `stall = 1` row's drain columns carry the stall window, the
rule uses each tick's true drain) and `buffer_deferred` (`1` when `first_eligible_tick <
apply_tick` and every executed tick from it to `apply_tick - 1` delivered the full per-tick input
buffer of 256 events). The writer derives the last two from a fixed history of the 16 most recent
executed ticks. Check a fails a press with `apply_tick > first_eligible_tick` that is not
`buffer_deferred` (the message names the press, `first eligible tick` and the applying tick) and
a press with `first_eligible_tick > apply_tick`; a `buffer_deferred` press passes this sub-check
when it waited 1 to 3 ticks (the 1,024-event input ring drains at 256 per tick, so a backlog spans
at most 4 ticks) and fails otherwise. Accepted buffer-deferred presses are counted in the
verdict's `Summary::buffer_deferred_presses`, reported on their own `buffer-deferred` line of check
a and in `summary.txt` (`buffer_deferred_presses`). A late arrival (received after its own tick
drained) has `first_eligible_tick == apply_tick` and passes.

**The latency trace** (`pin_app --latency-trace <file>`): CSV, `\n` line ends,
integers only; an event table (one row per delivered button event: `event_seq, input, down,
sdl_ts_ns, apply_tick, apply_tick_end_sdl_ns, prev_tick_end_sdl_ns, drain_sdl_ns,
prev_drain_sdl_ns, dropped_ticks_at_apply, stall, move_tick, frame, frame_snap_tick, present_ns,
frames_to_photon, received_sdl_ns, first_eligible_tick, buffer_deferred, coil_tick`; 20 fields
since #148 appended `coil_tick`, every earlier column keeping its name and position), an empty
line, the frame table (`frame, snap_tick, present_ns`, one row per
presented playfield frame; a backglass-only present is not a frame) and a two-line trailer:
`# overflows: input=N move=N frame=N pending=N` (each counter exactly once) and `# run_end_ns=N`
(the SDL clock read on the main thread when the run loop ended, before the threads were joined).
Every column is documented in the rustdoc of `crates/pin_app/src/orchestrator/trace.rs`; the names
are stable (Gate A3 and KP-043 read them). All times are on SDL's clock (`SDL_GetTicksNS`).
`move_tick` is the first tick at whose end a bat bound to the pressed input is raised at least
1 degree (0.01745 rad) from its angle at the applying tick's start, in its energised direction
(the sign of the flipper's sweep); a bat still returning from an earlier release never sets it,
and a press's watch ends at its release (a raise at the release tick still counts; a later press's
raise never does).
`coil_tick` (#148) is, for a press of an input bound to flippers, the first executed
tick from the applying tick on (inclusive) whose published snapshot shows at least one of the
press's flippers with its coil energised; its source is `FlipperState::coil_energised` (CR-016),
which the sim writes every tick from `FlipperSet::is_energised` after the tick's physics step
(a press applied in tick N reads energised in tick N's snapshot; the flag is not part of the
replay state hash). Its watch ends like `move_tick`'s (at the release, the release tick included,
or 5 000 ticks after the applying tick), and it is recorded whether or not the bat later moves.
It is empty for a release, an unbound input and a press whose flippers were never energised in
the watch. The sim thread's writer watches it in a second fixed table beside the move watches and
pushes it into its own preallocated ring; a lost coil record counts under the trailer's `move`
counter and a press that finds a watch table full counts once under `pending` (#148).
`frame` is the first presented frame, in present order, whose snapshot tick lies between
`move_tick` and the `apply_tick` of the next release of the same input and whose snapshot shows the
bat displaced at least 1 degree in the energised direction from the press's applying-tick base (a
bat that crossed 1 degree and fell back is matched to a later frame that shows it raised, or to
none); `frames_to_photon = frame - F0` counts from the press timestamp (`F0` the last frame
presented at or before it; a press before the first presented frame counts from frame index 0,
so the count is `frame + 1`), and `move_tick` only selects the earliest candidate frame. For a press
with `stall = 1`, `prev_drain_sdl_ns` and `drain_sdl_ns` are the stall's start and end (so their
difference is the stall). The stall window is bounded by the scheduler batch, which is one
`SimLoop::run_ticks` call (what `sim_thread` runs per wake); `SimTraceWriter::begin_tick` receives
the batch's first tick. A late tick later in the same batch (the sim thread preempted between two
catch-up ticks) extends the window to its own drain and keeps the window's start. A late first
tick of a batch starts a new window from the previous drain and never extends the old one. An
on-time first tick keeps the old window only while the catch-up goes on (its tick was already due
at the previous drain, `end_ns <= prev drain`); otherwise it clears the window (#246). On both presenters `present_ns` is the SDL clock read
immediately after the playfield `queue.present` returned, before a suboptimal surface is
reconfigured and before the backglass and score surfaces are drawn. The windowed harness runs a
table, so it uses the table presenter; `--debug-overlay` only draws the debug lines over the PBR image
(`TableRenderOptions::debug_overlay`) and does not change the presenter. The debug presenter
(`pin_render::SurfaceSet`) is used only when no table is loaded or the table presenter cannot be
used (the playfield offers no 8-bit format); there the clock is read in the callback of
`SurfaceSet::render_with_present_hook` (for a presenter-thread playfield, right after the frame is
handed to the presenter thread). The trace is written to a sibling temp
file (`.kp-trace.<pid>.<n>.part`, created exclusively; the name never contains the destination's and never ends in `.tmp`, the config save scratch suffix,
so a destination name at the file-name limit works) and renamed over the destination at shutdown; the destination is never truncated, so a
hard-linked bundle is safe (the `--table` bundle file itself is refused before anything is created;
a value starting with `--` is not a path; a path whose metadata fails other than "not found", a
missing path ending in a separator and an existing FIFO are refused before anything is opened). On
Unix the temp file is created with mode `0600`, never chmod-ed, and renamed over the
destination, so every committed trace has owner-only mode bits, whether or not a destination existed; the existing
destination's permissions, owner, group and ACL are not read or preserved (overwriting a trace that
others could read gives it mode `0600`; a device written directly keeps its own permissions). The
guarantee is the Unix mode bits only: on Linux a directory default ACL gets the mask `---` and grants
nothing; on macOS extended ACL entries inherited from the directory are not removed and can grant
other accounts access; on Windows no mode is set, so the trace takes the DACL inherited from its
directory (std's default file creation) and there is no owner-only guarantee. Directory-inherited ACLs are accepted as
the directory owner's choice (owner decision "Accept folder ACLs", #163 gate review round 6). It
is written on the main thread after every
sim, render and audio thread was joined, also when the run failed (run cap not met, a thread join
error), so a failed run's trace can be diagnosed; a run that ends before that point (a startup
error after the trace file was prepared, a panic or an early return) removes the temp file and
leaves the destination untouched, and a failed commit is reported and makes the run fail; no thread that runs a tick or draws a frame touches the
filesystem (same class as the startup table load). Records go into rings preallocated before the
threads start, and `pin_app: latency trace: <path>, <n> events, <m> frames, <k> overflows` follows
the shutdown lines. Without the flag nothing is allocated or recorded.

**Checks** (presses = down events of the four flipper inputs; `TICK` = 1 ms):

- **a. Key to coil.** (1) `apply_tick_end_sdl_ns >= sdl_ts_ns`; (2)
  the lateness split at the press's receipt (`received_sdl_ns`; #243, KP-114): the engine part
  `apply_tick_end_sdl_ns - max(sdl_ts_ns, received_sdl_ns) <= TICK + 2 ms` (the 2 ms tolerance
  covers the sim thread's wake-up), plus, for a press with `stall = 1`, the stall `drain_sdl_ns -
  prev_drain_sdl_ns` and no more (a failure says `after receipt`); and the forwarding part
  `received_sdl_ns - sdl_ts_ns` (the main thread's delay from SDL's stamp to the input ring, which
  adds on top of the engine bound) `<= 10 ms` (`Params::forwarding_bound_ns`; a failure
  says `forwarding delay`). A row without a receipt stamp has no forwarding part, so its whole
  lateness is held to the engine bound. Check a's third info line and the summary table print the
  max, p99 and p99.9 of both parts over all presses; (3) the press takes effect in the applying
  tick, in two legs (#148): (i) apply to coil, `coil_tick >= apply_tick` and `coil_tick - apply_tick <= 0`
  ticks (`Params::coil_energise_ticks`: the coil is energised in the applying tick);
  (ii) coil to move, `coil_tick <= move_tick` and `move_tick - coil_tick <= 8` ticks
  (`Params::coil_to_move_ticks`). The two defaults sum to 8 ticks, the press-to-raise bound that
  the render thread's 11 ms late-latch lag rests on. Both are tick counts of the sim, so a stall
  adds nothing to them; a failure names the press, `coil_tick` and the applying tick, so the
  failing leg is visible. A press with no `coil_tick` fails (the coil was never energised), and
  one with a `coil_tick` but no `move_tick` fails (the bat never moved), unless its applying tick
  ended within `0 + 8 + 2` ticks of `run_end_ns`. The summary prints `max coil delay`
  (`move_tick - apply_tick`), `max apply to coil` and `max coil to move`. Check b keeps
  `move_tick`. `stall = 1` when the press was
  stamped at or after the start and before the end of a stall the sim thread observed (a tick that started more than 2 ms
  after the previous executed tick, or after dropped ticks) and was applied in that tick or a later
  tick of the same catch-up batch: the sim thread's own scheduling and the timestamp, never the
  lateness being checked. That the applying tick is the first executed tick that received the
  press is verified by the deterministic SimLoop tests, not by this run; the sim
  pops every ring event stamped at or before the tick end up to the per-tick input buffer of 256
  events (`INPUT_BUFFER_CAPACITY`), and eligible events beyond 256 are applied in a later executed
  tick (the next one, or later ones when more than 256 remain; the app input ring holds 1,024).
  A press whose timestamp is later than the trace's `run_end_ns` marker is a failure and gets
  neither the end-of-run excuse nor the end exclusion.
- **b. Key to photon in frames (CI form).** For each press except those stamped
  within 500 ms of `run_end_ns` (excluded and counted): the raw count `n_raw = frame - F0`, `F0` the
  last presented frame at or before `sdl_ts_ns` (`n_raw = frame + 1` for a press before the first
  presented frame: the count starts at frame index 0), must be `<= 2`. The raw count is the only
  gate (#149: no in-flight allowance); the summary and check b's line print its max and p99. A
  press with no move, or no frame that showed the bat raised while held, fails. The trace's `frame` is chosen by the app (the drawn angles are not in the
  file); the verdict checks it exists, matches the frame table and is a candidate. Counted in frames, never milliseconds (lavapipe draws about 8 frames per
  second); key-to-photon p50/p99 in ms is printed as information. A selected response frame
  presented before the press's input drain (`drain_sdl_ns`) fails; equal times pass.
  The render thread latches its snapshot late (#149): it reads the triple buffer once at the top of
  each iteration and again just before it encodes the playfield, after the playfield's acquire
  returned and no earlier than 11 ms (`LATE_LATCH_MIN_LAG`: check a's press-to-raise bound) after
  the previous playfield present, and that second snapshot is the one drawn and traced. lavapipe's
  acquire returns at once, so without the lag a press just before a present returned was shown
  only by the frame after next. The playfield still queues at most one frame ahead
  (`desired_maximum_frame_latency` 1); on lavapipe the lag costs about a fifth of the frame rate.
- **c. Real time (CI form).** From `pin_app: N sim ticks (D dropped), ...`:
  `D / (N + D) <= 0.001`, and `N` within 1 % of 60 000. The simulated-to-wall ratio `N / (N + D)`
  is printed. On lavapipe the app now starts lean (#83: MSAA, bloom and motion blur
  off, one warning line on stderr naming only those three), and the worker-thread cap also
  applies. The full Low preset (render scale, probe captures) arrives with KP-035; until then the
  warning does not claim them.
- **d. Completeness.** No trace overflow, at least 100 presses, as many presses traced as the
  driver injected, and `input dropped 0` on the shutdown line (a dropped input event is a missing
  trace row; a shutdown line without the field is malformed). The number of frame rows in the
  trace equals the `F frames` of the shutdown line (the windowed run drives one playfield
  surface, so both count the same presents). When no overflow is reported, `event_seq` must be 0,
  1, 2, ... with no gap, duplicate or reordering: the verdict reports the first missing id (a
  row's id too large) or the first unexpected id (a duplicate or out-of-order id). An empty event
  table is valid. This catches a lost interior row; a lost release row is otherwise accepted
  (#246).

**The lavapipe cap.** lavapipe's worker threads are capped with `LP_NUM_THREADS=2` (the workflow
env and `run.sh`'s default), so on a 4-vCPU GitHub runner the sim thread keeps a core next to the
render, main and audio threads and lavapipe's two workers. Measured on the 4-core agent VM, one
60 s run each (dropped ticks of about 60 000 / presented frames / check a): 1 thread 30
(0.050 %) / 277 / pass; 2 threads 8 (0.013 %) / 526 / pass; 3 threads 20 (0.033 %) / 734 / fail
(one press 4 ms late: the main thread starved). To measure: `LP_NUM_THREADS=<n>
scripts/windowed/run.sh target/windowed_lp<n>` for each `n`, discard every setting whose
`summary.txt` does not pass checks a to d, then among the passing settings choose the one whose
`dropped ratio` row stays well under 0.1 % (use the ratio only to compare settings that pass;
#82).

**Running it locally** (from the repository root, with the agent environment):

```sh
# Prerequisites: mesa-vulkan-drivers libvulkan1 xvfb xauth xdotool x11-apps imagemagick
scripts/windowed/run.sh                     # builds the bundle and the release app, runs 60 s
scripts/windowed/run.sh --print-paths       # prints the resolved paths, builds nothing
# or, with the bundle and the release app already built (DISPLAY unset, as run.sh does, so the
# driver starts its own Xvfb; a set DISPLAY, for example under `xvfb-run -a`, makes it inject keys
# into and capture that X server and needs no Xvfb of its own):
env -u DISPLAY LP_NUM_THREADS=2 PIN_FORCE_FALLBACK_ADAPTER=1 \
  WGPU_BACKEND=vulkan cargo test --release -p pin_app --test windowed -- --ignored --nocapture
cargo test -p pin_app --test windowed       # the verdict, parser, property and allocation tests
python3 -I -m unittest discover -s scripts/windowed/tests -p '*_test.py'   # workflow structure
```

The bundle defaults to `<target>/greybox` (`run.sh` builds it with `tables/greybox/build.sh`);
both `scripts/windowed/run.sh` and the direct `cargo test` command honour `KP_GREYBOX_BUNDLE` to
use another bundle (`run.sh` builds that path, resolves a relative one against the repository root,
and `--print-paths` shows the effective `bundle=`). The driver starts its own Xvfb (1280x720x24, `-displayfd`) only when `DISPLAY` is unset or empty
(`run.sh` always unsets it). Environment:
`KP_GREYBOX_BUNDLE` (default `<target>/greybox`), `KP_WINDOWED_OUT` (default
`<target>/windowed`), `KP_WINDOWED_RUN_MS` (default 60000), `KP_WINDOWED_SEED`,
`KP_WINDOWED_FRAME_MS` (default 125), `KP_PIN_APP`, `LP_NUM_THREADS` (default 2). `run.sh` takes a
relative `CARGO_TARGET_DIR` or `<out_dir>` relative to the repository root and exports the
absolute `CARGO_TARGET_DIR` before Cargo runs.

**Artifacts** (`windowed.yml` uploads them as `windowed-latency`, also on failure):
`latency_trace.csv` (the trace), `summary.txt` (verdicts and summary table), `pin_app_stderr.log`
(the app's stderr, with the adapter line and the shutdown line), `frame_0_rest.png`,
`frame_1_left_held.png`, `frame_2_right_held.png`, `frame_3_rest.png`. Every file is from the
current run: older ones are removed when a run starts (a failed removal leaves a
`windowed setup: cleanup` summary), and a failed run still writes `pin_app_stderr.log` and a
failure `summary.txt`.

**Pause run** (KP-223, #520): `scripts/windowed/kp223_pause.sh <out_dir>`, the `windowed` job's
step after the latency run (`PIN_FORCE_FALLBACK_ADAPTER=1`, out dir `target/windowed`). It starts
its own Xvfb (1280x720x24) and runs the release app on the grey-box table twice. Run 1 (default
settings): `Esc` opens the menu, which pauses (`[game] pause_on_menu`); the app's `pin_app: pause:
paused tick=N reasons=menu` and `pin_app: pause: resumed tick=M paused_ms=T ticks_during_pause=K
audio_peak_during_pause=P` lines must show `K = 0`, `M = N`, `P = 0.0` and `T >= 1500`; the first
left-flipper press after the resume must meet check a's CI bound on the run's latency trace
(engine part at most one tick + 2 ms plus an observed stall, forwarding part at most 10 ms). With a
ball in play, `p` pauses: the centred PAUSED banner region (480x110 at 400,305) of the paused capture
must differ from the running capture by a mean luma above 0.03 and hold at least 200 bright text
pixels, and a second capture 1 s later must equal the first outside the banner (at most 0.1 % of
pixels differ by more than 2 %: the displays and table hold their last frame); after `p` resumes,
the tick count must advance by at least 1000 in 2 s. Run 2 (`resume_countdown_s = 2`) checks that
the countdown is drawn and the ticks stay frozen until it ends. The captures are
`<out_dir>/frame_pause_*.png` (uploaded with the `windowed-latency` artifact), the measured values
and result `<out_dir>/pause_summary.txt` (also in the job summary), the app logs, configs and
traces `<out_dir>/kp223/`. The real-time ratio check excludes paused intervals: the sim
thread rebases its clock on resume, so a pause adds no dropped ticks, `sim_ticks_due` stays equal
to the executed ticks plus the drops, and the shutdown line `pin_app: N sim ticks (D dropped)`
counts no tick for the paused time. Pause never triggers in the 60 s latency run (no menu, no
Pause key, the window keeps its focus).

**Pacing run** (KP-238, #535): `scripts/windowed/kp238_pacing.sh <out_dir>`, the `windowed` job's
step after the pause run (`PIN_FORCE_FALLBACK_ADAPTER=1`, out dir `target/windowed`). (a) The FPS
counter, on the debug view (no `--table`, the opening Tables menu closed with `Esc`) in a 480x360
Xvfb: the X root is captured with `[display_pacing] show_fps = false` and `true`; the counter
rectangle (250x36 at the top-right corner) must differ by a mean luma above 0.03 and hold at least
100 pixels of luma >= 0.9; `f` must hide it (fewer than 100 bright pixels, mean difference from
"off" at most 0.01) and show it again. A second run (1280x720, `vsync = "off"` with `vrr = true`)
steps the open menu to its Frame pacing tab with Return (Launch, Select on the tab bar) and
captures it; the tab's region (120x26 at 562,81) must differ from the Tables-panel capture by a
mean luma above 0.05 (it is now the highlighted tab), and the fallback reason must be
printed exactly once (`pin_app: pacing: VSync Off ignores variable refresh rate; using <mode>`). (b) The frame-rate limit, on the same
scene with `vsync = "off"` (the limiter alone paces it): the pacing line printed after the shutdown
line (`pin_app: pacing: present_mode=<mode> frame_latency=<n> limit_hz=<n|off> presented=<n>
window_ms=<n> fps=<f>`, the presents after a 1 s warm-up) gives the unlimited rate U and, for each
limit L of 30, 60 and 120 with U >= 1.25 L, an `fps` within 2 % of L; 30 and 60 must meet the
precondition, 120 is reported "untestable here: measured unlimited rate U fps" when lavapipe
cannot reach it (the limiter's simulated-clock tests are its evidence). Every pacing line must show
`frame_latency=1`. (c) The grey-box table in a 1280x720 Xvfb under limits 30, 60 and 120 (30 s runs, so the
start-up, when lavapipe compiles its pipelines on every core, cannot dominate): the
shutdown line's `N / (N + D)` must be at least 0.999, and the software-adapter warning appears at
most once per run. (d) `scripts/windowed/run.sh` (the 60 s flipper-latency harness) with
`[display_pacing] vsync = "on"` in the `config.toml` the app reads (a private `XDG_DATA_HOME`);
its summary is copied in and it must pass. (e) The Independent Tester's
`spec_pacing_windowed` tests, when present (`--ignored --test-threads=1`, `PIN_APP_BIN`,
`KP_GREYBOX_BUNDLE`). Captures: `<out_dir>/frame_pacing_counter_off.png`,
`frame_pacing_counter_on.png`, `frame_pacing_menu_tab.png`; values and result:
`<out_dir>/pacing_summary.txt` (also in the job summary); logs, configs and the harness output:
`<out_dir>/kp238/`.

### Presentation coverage (P5)

For a targeted Linux coverage run, manually dispatch `windowed.yml` with the boolean input
`presentation_coverage=true`. The scheduled run and default manual dispatch run latency and
validation. Pushes and PRs do not trigger this workflow. Keep local P5 and R12 evidence for
the issue.
The coverage run uses Xvfb, lavapipe and nextest's full default profile
with the GPU tests enabled. It reports `src/` line totals by crate and
module in the job summary and uploads `presentation-lines` for seven
days. A missing or below-60% crate fails the job. This measures the
host builds of `pin_render`, `pin_audio`, `pin_app`, `pin_web` and
`pin_web_audio`. The browser workflow separately exercises Wasm and
JavaScript on actual browser engines.

## Owned paths and shared files

Each issue lists its owned paths (PROCESS.md R1); change nothing outside them. A gate-review fix
brief may own paths outside the gate issue's owned paths; the Orchestrator posts them as a
`fix paths: <paths>` comment on the gate review PR, and the owned-path check of the gate's
verifier runs allows them (P5 unit gate item 8). The only shared append-only file is
`contracts/CHANGE_REQUESTS.md`; every issue may append to it (P5 unit gate item 8), and a merge
conflict in it is resolved by keeping both sides in order. New exact pins go in the root
`Cargo.toml` under a comment naming the issue. No repository file holds decisions, human-action
items or work records: they live in PR descriptions, issue comments and `human` issues
(PROCESS.md P1 "Records"). Contract changes after the owning unit merges go through
`contracts/CHANGE_REQUESTS.md` (R2). Blast-radius levels are defined in PROCESS.md P3.

## Contracts (PROCESS.md P3) and owners

v5 subphase numbers (1.1, 2.4, …) are plain labels of the earlier build steps; `CR-NNN` entries are in `contracts/CHANGE_REQUESTS.md`; `KP-NNN`
are work-unit issues.

| Contract | Where | Owner |
|---|---|---|
| IDs, units, ball profiles, flipper contract, scripting contract, `InputEvent`, `CabinetInput`, `CabinetAxis`, `MaterialPair`, unit helpers | `crates/pin_core/src/` | 1.1; later changes by CR |
| SPSC ring | `pin_core::spsc` | CR-001 (with 1.3) |
| `SimStep` | `pin_core::sim` | CR-002 (with 1.4) |
| `HapticsTelemetryEvent` | `pin_core::haptics` | 1.1; rich event CR-003 (with 3.4) |
| `FrameStateSnapshot`, `TripleBuffer` | `pin_core::snapshot`, `pin_core::triple_buffer` | 1.1; mech motion slots and lamp positions KP-008 (#88), inline `SessionState` CR-030 (KP-214, #511) |
| Game-start settings and session state | `pin_core::session`, `pin_sim::SimConfig::session` | CR-030 (KP-214, #511) |
| `HostCommandQueue` clearing rule | `pin_core::script` | 1.1; doc CR-008 |
| Game-flow surface (`GameView`, game commands and callbacks, `PLAYER_SLOTS`) | `pin_core::script` | CR-028 (KP-212, #509) |
| `table.toml`, `backglass.toml`, `layout.toml` | `pin_core::schema`, fixtures `crates/pin_core/fixtures/` | 1.1; `[[mechs]]` parameters CR-004 (2.4); `[balls] restrict` area CR-005 (2.8); `[dof]` 3.5; `[game]` and `[[part_adjust]]` CR-029 (KP-213, #510) |
| `glass.toml` | `pin_core::schema::glass` | CR-007 (PR #26) |
| `cabinet.toml`, presets `crates/pin_core/data/cabinet_presets.toml`, `playfield_attitude` | `pin_core::schema::cabinet` | CR-012 (KP-009, #89) |
| Part styles, material library, table theme, part placement, built-ins `crates/pin_core/data/materials.toml` and `part_styles.toml` | `pin_core::schema::parts` | CR-013 (KP-010, #90) |
| `physics_defaults.toml` and bounds | repository root | 1.1; `[mechs]` CR-004; steel–acrylic pair CR-006; feel defaults KP-007 (#87), data only |
| UDP telemetry protocol v1 | `pin_core::telemetry`, `pin_audio::telemetry`, `docs/TELEMETRY_PROTOCOL.md` | 1.1 (packet types); 3.4 (encoder, sender, written protocol) |
| Replay file format (`*.khzrec`, game recordings) | `pin_sim::replay` | 2.5; game recordings with Gate A2 (PR #61), v2 session headers for both formats and v1 defaults CR-030 (KP-214, #511) |
| `.pinbundle` layout and its hardening | `pin_assets::vfs`, `pin_assets::zip`; packages `scripts/package.py` | 4.1; release layout 7.2 |
| Asset manifest IDs (`assets.toml`) | `pin_assetgen` | 4.6 |
| Lua `pinball` module, sandbox, budgets | `pin_script::lua` | 4.2 |
| Wasm `pinball` imports, guest exports, sandbox | `pin_script::wasm` | 4.5 |
| Guest SDK | `crates/pin_script/guest-sdk` (`pin_guest_sdk`) | 4.5; used by 6.3 |
| `config.toml` (application settings) | `pin_app::ui::config` | 4.4; live in the app KP-004 (#84) |
| Autoplay soak report and the Gate A1 verdict | `pin_sim::autoplay` | 2.9; Gate A1 (PR #28) |
| DOF bridge input (`[dof]` map, telemetry replay) | `tools/dof_bridge` | 3.5 |
| Latency trace (`--latency-trace`) | `pin_app` | KP-002 (#82) |
| Toolchain and dependency pins | `versions.toml`, root `Cargo.toml` | 0.1; root pins 1.1 |
| CI workflow and the `pr-checks` aggregator | `.github/workflows/ci.yml`, `tests/spec_ci` | 1.2; `pr-checks` PR #37 |
| Release workflow and package layout | `.github/workflows/release.yml`, `scripts/package.py` | 7.2 |
| Rule ports and their workflow | `tables/*/rules-wasm`, `.github/workflows/rules-wasm.yml` | 6.3 |
| Soak workflow | `.github/workflows/soak.yml` | 7.1 |
| Gate A2 runner and verdict | `scripts/gate_a2.sh`, `scripts/gate_a2_verdict.py` | Gate A2 runner (PR #61) |
| Gate A3 runner | `scripts/gate_a3.sh`, `scripts/gate_a3/run.py` | KP-043 (#124) |

## Cache and fixture paths

- `target/` is git-ignored: per-issue build dirs `target/<issue number>` (and `_ver`), table
  bundles `target/<table>`, gate output `target/gate_a1`, `target/gate_a2`, soak output
  `target/soak`.
- Also git-ignored: `*.pinbundle`, `/dist/`, `config.toml.local`, coverage output (`*.profraw`,
  `*.profdata`, `/coverage/`), .NET build output under `tools/dof_bridge`, `__pycache__/`.
- Committed binaries: `tables/*/rules.wasm` (rebuilt and compared by `rules-wasm.yml`), the
  replay-hash fixture's `playfield.glb`, and test fixtures; CodeRabbit's `path_filters` keep
  them out of review.
