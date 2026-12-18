# Kilohertz Pinball

Kilohertz Pinball is a reusable Rust engine for standalone virtual pinball games and physical table design. Its simulation advances in fixed 1 ms steps. The Windows, Linux, macOS and browser players are reference implementations.

**[Build your own front end](docs/EMBEDDING.md)** with [`pin_engine`](crates/pin_engine). Generate and check table geometry, run rules and physics, and read game state without a window, GPU, audio device or reference player.

The desktop and [browser](#browser-version) builds include eight playable games and the Grey Box test table. [Author your own table](docs/AUTHORING.md) or start with one of the included designs. For the original v5 build and subsequent play testing, see [Implemented](#implemented) and [Plan and open work](#plan-and-open-work).

## Overview

The engine is specified in [`docs/SPEC.md`](docs/SPEC.md) (formerly `docs/PLAN.md`; its section, subphase and decision numbers are unchanged) and was built by autonomous coding agents in 10 waves (0 to 9), with one human setup step before the run and one acceptance step after it. Further work is planned as GitHub issues (see [Development process](#development-process)). Key design points (SPEC sections 1, 2.2 and 2.4):

- **Language and platform layer:** Rust 2024 workspace (toolchain pinned to 1.97.0); SDL3 for windows, display enumeration, input events and audio output.
- **Simulation:** 1,000 Hz fixed timestep (1 ms) on a dedicated sim thread with an accumulator that catches up at most 8 ticks. The render thread reads the latest snapshot through a lock-free triple buffer. Fixed tick order: drain input, scripts, host commands, physics, switch and haptic edges, publish snapshot. No allocation, locks or file I/O inside `step_1ms()`.
- **Physics:** `parry3d` BVH and shape-casts, C2 spline wireform colliders, a custom impulse, spin and friction solver, torque-driven flippers (including curved "Banana" bats and vertical backbox flippers), Magnus effect and magnetic remanence, data-driven ball profiles (steel, ceramic Powerball, UV Glo-Ball, mini, jumbo, captive Newton balls).
- **Rendering:** `wgpu` (Vulkan, DX12, Metal) from one WGSL codebase; PBR, per-ball reflection probes, HDR post-processing, optional hardware ray-query reflections, backglass and DMD/LCD score displays, backbox mini-playfield.
- **Tables:** bundles (`.pinbundle` zip or folder) of glTF 2.0, TOML manifests and sandboxed rules in Lua 5.4 (hot reload) or WebAssembly (`wasmtime`). Bundles are treated as untrusted input.
- **Cabinet:** single window or up to three monitors, X-Arcade profiles, analog plunger and nudge calibration, rumble, 7.1 SSF audio, UDP telemetry and a Windows DirectOutput Framework (DOF) bridge.
- **Determinism:** the same binary on the same machine replays any recording to identical ball state, switch counts and scores. Randomness comes from a sim-owned seeded PCG; no fast-math or FMA contraction; `libm` for transcendentals. The replay-hash CI checks fail when a supported platform (aarch64, Windows x86_64, wasm32) differs from the committed x86_64-linux golden; the cross-OS soak hashes (`soak.yml` `SOAK_HASH` lines) are report-only and never fail the build.

## Repository layout

| Path | Purpose |
|---|---|
| `crates/pin_engine` | Public game and CAD API, validated bundle loading and portable rules runner. |
| `crates/pin_web` | Browser reference implementation with wasm-bindgen exports, browser input, timing and presentation. |
| `crates/pin_core` | Shared contracts (IDs, units, ball profiles, flipper and script contracts, input events, TOML schemas, `FrameStateSnapshot`, triple buffer, SPSC ring). Changes only through [`contracts/CHANGE_REQUESTS.md`](contracts/CHANGE_REQUESTS.md). |
| `crates/pin_physics` | Collision world and C2 splines (`world`), ball solver with CCD, spin, friction, magnets and Newton balls (`ball`), Magnus and remanence (`ball_ext`), flipper solver (`flipper`), Banana flipper (`flipper_banana`), bumpers, slingshots, targets, plunger and tilt (`mech`), debug geometry (`debug`). |
| `crates/pin_input` | Input ingestion (`events`), flipper staging (`staging`), X-Arcade and device profiles (`profiles`), plunger and nudge calibration (`calibration`), rumble/haptics mapping (`haptics`). |
| `crates/pin_script` | Lua 5.4 backend with sandbox, budgets and hot reload (`lua`); `wasmtime` backend with fuel metering (`wasm`); `pin_guest_sdk` for Rust-authored Wasm rules (`guest-sdk`). |
| `crates/pin_assets` | Bundle VFS, zip hardening, glTF loader, `table.toml` / `backglass.toml` validation and guide lints. |
| `crates/pin_tablegen` | Procedural table generator (`layout.toml` to `playfield.glb`), clearance validation, backbox generator. Has a `pin_tablegen` binary. |
| `crates/pin_assetgen` | Generates playfield and cabinet art, apron prints, bitmap fonts, sound effects, music and optional score-display clips. |
| `crates/pin_sim` | Headless deterministic `Simulation`, tick order, command application, record/replay, state hash, autoplay bot and soak harness. Has a `pin_sim` binary. |
| `crates/pin_render` | Display topology, `wgpu` context and layer compositor, debug renderer, PBR, reflection probes, HDR post, ray-query reflections, backglass and score displays, backbox renderer, UI overlay. Feature `gpu-tests` enables adapter-dependent tests. |
| `crates/pin_audio` | Three-bus mixer with decoding and SDL output (`mixer`), SSF channel mixer (`ssf`), UDP telemetry (`telemetry`). Feature `sdl` (default) enables the SDL output stream. |
| `crates/pin_app` | Desktop reference implementation: SDL platform shell, thread orchestrator, menu UI, DOF launcher, latency profiler. Feature `gpu-tests` enables window and GPU tests. |
| `contracts/` | [`CHANGE_REQUESTS.md`](contracts/CHANGE_REQUESTS.md): queue for changes to `pin_core` contracts. |
| `spikes/` | Subphase 0.1 dependency probes (separate workspace; wgpu, SDL3, mlua, wasmtime, parry3d). |
| `tables/apex_circuit/`, `tables/sky_deck/`, `tables/feature_lab/` | The original three reference games for Gate A2. |
| `tables/generations/` | Four period games and Deep Current, with its playable lower deck. |
| `tables/greybox/` | Milestone M1 grey-box table: `table.toml`, `layout.toml`, `rules.lua`, backglass and display scenes, `build.sh` to assemble a bundle. See [`tables/greybox/README.md`](tables/greybox/README.md). |
| `tests/spec_ci/` | Standalone crate that checks `.github/workflows/*.yml` conform to the CI spec and guards the proptest workaround. |
| `tools/dof_bridge/` | Windows-only .NET 8 companion that turns UDP telemetry into DirectOutput Framework updates. |
| `scripts/` | Gate runners [`gate_a1.sh`](scripts/gate_a1.sh) and [`gate_a2.sh`](scripts/gate_a2.sh), release packaging (`package.py`), the acceptance-checklist generator (`human_acceptance.py`) and the plan traceability check (`req_coverage.py`). See [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md). |
| `third_party/` | Vendored `lua-src` (Lua 5.4.9) and `lewton` (Ogg Vorbis) with Kilohertz hardening patches (`KHZ_PATCHES.md` in each). |
| `physics_defaults.toml` | Global physics tunables (SPEC Appendix C); data-only tuning happens here. |
| `versions.toml` | Dependency pins and toolchain version produced by the Subphase 0.1 spikes. |
| `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.agents/`, `.claude/` | Agent instructions, custom subagents, skills and Claude Code settings for both Claude Code and Gemini / Antigravity (see [Development process](#development-process)). |
| `docs/` | Specification, process, development guide, decision and run logs, authoring guide, protocol and threat model (see [Development process](#development-process)). |
| `.github/` | Workflows (`ci.yml`, `release.yml`, `rules-wasm.yml`, `soak.yml`, `spikes.yml`; see [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) "CI"), the `work-unit` issue template and the pull request template. |

## Implemented

Source: [`docs/RUN_LOG.md`](docs/RUN_LOG.md) (reviewer and verifier pass rows, wave gate rows), the git history and the code in `crates/`. Subphase IDs and names follow SPEC section 4; the wave-by-wave record is the run log.

| Wave | Subphases | Status |
|---|---|---|
| 0 | 0.1 Dependency spikes and version pinning | Passed; CI green on Windows, Linux and macOS. |
| 1 | 1.1 Workspace, contracts and triple buffer | Passed. |
| 2 | 1.2 CI matrix skeleton; 1.3 SDL3 windows and display topology; 2.1 BVH, collision layers and C2 spline colliders; 3.1 Input ingestion and staging; 4.2 Lua 5.4 backend, sandbox and hot reload | All passed; wave gate green on all three OSes. |
| 3 | 1.4 `wgpu` multi-surface context, thread orchestrator and debug renderer; 2.2 CCD, spin, friction, magnets and Newton balls; 3.2 X-Arcade profiles, plunger and nudge calibration; 3.3 Audio mixer; 4.1 Bundle VFS, glTF loader and manifest validation; 4.5 WebAssembly backend | All passed after review fix rounds; wave gate green (CI run 115). Hardening follow-ups 2.1-B1, 3.3-H and 4.1-H also passed. 3.2 passed by Orchestrator ruling (noisy curved-stroke accuracy ruled non-gating). |
| 4 | 2.3 Flipper solver; 2.4 Bumpers, slingshots, targets, plunger and tilt bob; 2.7 Magnus effect and magnetic remanence; 3.4 Haptics bus, SSF mixer and UDP telemetry; 4.3 Procedural table generator; 4.6 Placeholder asset kit; 5.1 PBR pipeline and pinball materials; seam task 2.2-S (moving-body and force-hook seams) | All passed; wave gate green (CI run 215). |
| 5 | 2.5 Headless simulation, state injection and replay; 2.6 Curved "Banana" flipper; 2.8 Large balls and clearance validation; 3.5 DOF bridge; 4.4 Table browser, display setup and input menu; 5.2 Ball reflection probes and HDR post-processing; 5.3 Backglass and dual-mode score display | All passed; wave gate green (CI run 301; replay hash reproducible 10x per machine on all three OSes). |
| 6 | 6.0 Integration and grey-box table (the v5 Milestone M1, PR #21); 5.4 Hardware ray-query reflections (PR #22); 5.5 Backbox mini-playfield, vertical flippers and 3D toys (PR #20); 2.9 Autoplay bot and soak harness (PR #19) | All merged; wave gate green (CI run 610). |
| Gate A1 | Physics reference suite and grey-box soak (`scripts/gate_a1.sh`) | Passed (PR #28 plus ball-solver fixes): zero stuck, endless, escaped or non-finite balls at three skill levels, 100 % switch coverage, p99.9 tick time below 0.35 ms. |
| 7 | 6.1 "Apex Circuit" (PR #55); 6.2 "Sky Deck" (PR #60); 6.4 "Feature Lab" (PR #58); Gate A2 runner (PR #61) | All merged; wave gate green (CI run 791). |
| Gate A2 | Table soak and rules freeze (`scripts/gate_a2.sh`) | Passed at 106e7e4: 1,000 games at three skill levels on each table, zero stuck, endless, escaped or non-finite balls, 100 % switch, shot and mode coverage, 20 of 20 sampled replays identical per table. |
| 8 | 6.3 WebAssembly ports of the table rules (PR #67); 7.1 Latency profiler and determinism soak (PR #68) | All merged; wave gate green (CI run 803). |
| 9 | 7.2 Packaging and release (PR #77) | Merged; wave gate green (CI run 830). The release workflow's dispatch and tag paths have not run yet. |

Post-wave fixes recorded in the run log (all merged to `main`):

- **w7pre process and docs:** decision and queue entries become one file per unit under `docs/decisions/` and `docs/queue/` (D41, superseded on 2026-11-20 by one decision log and a P8-only human queue, `docs/PROCESS.md` P1); main-branch CI runs are no longer cancelled; the Fable-allowance ask rule (D42); [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md) with accepted risk TM-1 (fix-13, PR #47); telemetry session-id deferral in [`docs/TELEMETRY_PROTOCOL.md`](docs/TELEMETRY_PROTOCOL.md) (fix-12, PR #46).
- **w7pre tests and tables:** proptest/f32 workaround tripwire in `tests/spec_ci`; geometric Banana bat-pose test; grey-box below-deck catch gaps closed; queue rulings on VUK scatter, backbox escape box and ramp corner-clip limit.
- **fix-10 (PR #50):** sRGB-correct display-layer blending through `LayerTarget` / `LayerCompositor` in `pin_render`, wired into the `pin_app` presenter.
- **fix-11 (PR #49):** telemetry ring capacity clamped to a safe minimum with a best-effort warning.
- **fix-14 (PR #48):** motion-blur occlusion limit documented.
- **fix-wireform-flake (PR #52):** guide cast ignores a touching contact when the true closing rate is non-negative, removing a rare property-test flake; grey-box autoplay expectations re-pinned; Gate A1 still passes.

## Plan and open work

The plan is the set of GitHub issues labelled `work-unit`, one issue per pull request, grouped under two tracking issues:

- [**M1 — Play experience (#79)**](https://github.com/donfuldauer/kilohertz-pinball/issues/79): what the owner's first final-acceptance session found (SPEC section 7): a perspective 3D view of a whole machine with its cabinet and backbox, camera presets, every part drawn where the simulation has it, flipper response within two display frames, feel defaults in the middle of their windows, the three tables redesigned, and Gate A3 (the play-experience gate in the real windowed app). Final human acceptance is repeated after M1.
- [**M2 — Backlog (#80)**](https://github.com/donfuldauer/kilohertz-pinball/issues/80): deferred work carried over from the old human queue.

Each issue lists its dependencies, SPEC requirements, deliverables, acceptance criteria and owned paths. Items only a person can do (repository settings, hardware checks, real assets, publishing a release, licensing, SPEC edits) are the open `P8` lines in [`docs/HUMAN_QUEUE.md`](docs/HUMAN_QUEUE.md).

## Browser version

### How to run locally

With a release archive, extract `kilohertz-web-<version>.zip` and run
`node serve.cjs dist 8790` in the extracted directory on any OS with Node 22.
Open [the local player](http://127.0.0.1:8790/) and press **Start game**.
Use **Shift** on either side to flip, **Space** to launch, **V/B** to switch
camera, **A** for Action and **M** for the menu. Choose among eight games.

| Table | What to try |
| --- | --- |
| Penny Fair | Steer the plunge through a pre-flipper pin field with a nudge. |
| Bell Garden | Use the short bats and listen for chimes as the score reels turn. |
| Solar Relay | Clear the drop bank and watch the score change on the seven-segment display. |
| Night Post | Follow the delivery route on the alphanumeric display. |
| Apex Circuit | Make a skill shot and watch the dot-matrix display. |
| Sky Deck | Press Action to open the bridge, then shoot the left ramp to the upper flipper. |
| Feature Lab | Play the vertical game in the backbox. |
| Deep Current | Open the dive gate with Action and play the lower field through the window. |

Together the games cover six generations, from a pin field without bats to
a modern LCD machine. The eight games include both Lua and Wasm rules.
For a stripped-down Lua fixture, open **Diagnostics → Grey Box** in the browser
menu or start the desktop player with `--table tables/greybox.pinbundle` from
the installation folder. To play a
[custom table](docs/AUTHORING.md#bundles), choose **Load bundle** or drop one
`.pinbundle` or ZIP file onto the page. The browser accepts up to 32 MiB per
archive. Only settings and the last built-in table selection persist on the device.

To build from source, use Linux x86_64 (including WSL2 on Windows) or
macOS 15+ on Apple silicon or Intel. Install rustup, Python 3, curl, Node
22 (22.23.5 tested) and a native linker. On macOS run
`xcode-select --install` for the Command Line Tools. From the checkout run

```sh
rustup toolchain install 1.97.0 --profile minimal --target wasm32-unknown-unknown
rustup override set 1.97.0
sh scripts/web/fetch_tools.sh
sh scripts/web/build_web.sh
node scripts/web/serve.cjs target/web/dist 8790
```

The first script verifies pinned downloads against [tools.lock](scripts/web/tools.lock)
and installs the WASI SDK, Binaryen, wasm-bindgen CLI and wasm-tools in
`target/web-tools`. Use `--node` to fetch Node too. Rebuild with the final
two commands. The build produces both browser modules, nine table bundles and
`SHA256SUMS`. Use the supplied server so WebAssembly gets the right MIME
type and security policy.

For reproducible sizes, use `sh scripts/web/build_web.sh --dry-run` to
inspect the Cargo commands. The WebGL2 build uses `opt-level="s"` for
`wast` (text-format WebAssembly rules). Shader translation, asset loading
and selected parsers for modules, models, images, archives and fonts use
`opt-level="z"`. See `scripts/web/build_web.sh` for the package list.
Simulation, the render loop, audio and rules execution keep the standard
release settings.
The same module checks enforce the 3 MiB WebGL2 and 2.5 MiB WebGPU Brotli
limits on every build.

The player tries WebGPU first on Chrome/Edge 113+, Firefox 141+ on Windows
or 145+ on macOS, Safari/iOS 26+, and Chrome 121+ on Android 12+. The WebGL2
fallback requires `EXT_color_buffer_float` on Chrome 96+, Firefox 100+ or
Safari 16.4+. Adapter and driver support also matter.

- On Android, connect via USB and run `adb reverse tcp:8790 tcp:8790`.
  Open `http://localhost:8790/` in Chrome.
- On iPhone, use HTTPS on a trusted private network. Supply a certificate
  trusted by the phone for the computer’s local hostname and keep the key
  outside the served directory. Run
  `node scripts/web/serve.cjs target/web/dist 8790 --host 0.0.0.0 --tls cert.pem key.pem`.
  Open `https://<hostname>:8790/` in Safari and choose **Add to Home Screen**.
  Stop the server when finished. Plain HTTP on a LAN address lacks secure
  context features such as WebGPU and AudioWorklet.

### Native playfield and apron controls

On a new landscape installation the game opens in **Close Playfield** with the score
and backglass beside the table. **F1** shows the whole backbox in **Standard** and
**F6** returns to the closer player view. The Display menu controls picture-in-picture.
Existing configuration files keep their camera choices.

With a table loaded, press **Esc** to open the menu, then **I** for **Rules & pricing**.
The enlarged prints match the cards under the glass, including custom table artwork.
Press **I** again for the menu or **Esc** to return to the game with the same camera.

## Building and testing

Prerequisites: Rust 1.97.0 (the version CI pins; see `versions.toml`; the workspace `rust-version` is 1.97), CMake and a C toolchain (SDL3 is built from source). On Linux install the SDL3 build headers and, for GPU tests, a Vulkan software driver and Xvfb:

```sh
sudo apt-get install -y --no-install-recommends \
  mesa-vulkan-drivers libvulkan1 xvfb xauth cmake \
  libx11-dev libxext-dev libxrandr-dev libxcursor-dev libxfixes-dev \
  libxi-dev libxss-dev libxtst-dev libxkbcommon-dev libwayland-dev \
  libegl-dev libdrm-dev libgbm-dev libudev-dev libdbus-1-dev \
  libasound2-dev libpulse-dev
```

Commands CI runs (`.github/workflows/ci.yml`):

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --exclude pin_render --exclude pin_audio --exclude pin_app         # GPU-free crates
PIN_REQUIRE_GPU=1 cargo test -p pin_render --features gpu-tests -p pin_audio -p pin_app   # needs a GPU adapter; use xvfb-run -a on Linux; PIN_REQUIRE_GPU=1 makes a missing adapter fail instead of skipping
cargo test --manifest-path tests/spec_ci/Cargo.toml                                       # CI workflow conformance
cargo fmt --manifest-path tests/spec_ci/Cargo.toml --all --check                          # CI formatting check for tests/spec_ci
cargo clippy --manifest-path tests/spec_ci/Cargo.toml --all-targets -- -D warnings        # CI Clippy check for tests/spec_ci
```

On Windows PowerShell, set the variable first:

```powershell
$env:PIN_REQUIRE_GPU = '1'
cargo test -p pin_render --features gpu-tests -p pin_audio -p pin_app
```

The [Sky Deck benchmark guide](scripts/windows_gpu/README.md) covers native and browser measurements.
Run `py -3 scripts/windows_gpu/run.py` in PowerShell on a Windows RTX 4070 PC,
or `python3 scripts/windows_gpu/run.py` on Linux with Vulkan or macOS with Metal.
It records frame pacing, available GPU timings and separate captures for all three presets.
Use the [browser companion](scripts/browser_gpu/README.md) for WebGPU or WebGL2.

The DOF bridge is tested on Windows with .NET 8 (`dotnet build` / `dotnet test` under `tools/dof_bridge`). CI also runs a replay-hash job on all three OSes (record a fixture with `pin_sim`, replay it 10 times), a non-gating `cargo llvm-cov` coverage summary, and a manual `gate-a1` job.

Binaries that exist in the workspace:

```sh
# Build the grey-box table bundle (runs pin_tablegen, pin_assetgen and validation)
tables/greybox/build.sh target/greybox

# Headless deterministic run; prints state_hash=<hex>
cargo run --release -p pin_sim -- target/greybox --ticks 10000 --record-inputs /tmp/run.rec
cargo run --release -p pin_sim -- target/greybox --replay-inputs /tmp/run.rec

# Bot soak (also the core of Gate A1)
cargo run --release -p pin_sim -- soak target/greybox --games 100 --skill standard --out target/soak

# Full gate (see the header of scripts/gate_a1.sh for the criteria)
GAMES=1000 scripts/gate_a1.sh

# The application: windowed, with the grey-box table
cargo run --release -p pin_app -- --table target/greybox
# or without SDL windows or GPU:  cargo run -p pin_app -- --headless-ticks 1000 --table target/greybox
```

`pin_tablegen` (`<layout.toml> --table <table.toml> --out <bundle_dir>`) and `pin_assetgen` (`--title <t> --out <dir>`) can also be run directly; see [`docs/AUTHORING.md`](docs/AUTHORING.md) for table authoring. The full command list, the agent environment and the gate scripts are in [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md).

## Development process

The project is built by AI coding agents under [`docs/PROCESS.md`](docs/PROCESS.md) (sections P1 to P8, rules R1 to R12):

- **Starting work:** open a Claude Code or Gemini / Antigravity session on this repository and say "Start work on issue #N" (the `work-issue` skill: it checks the issue's dependencies are merged, routes the work through the agents, opens a pull request that closes the issue, drives the review and merges). "Start work on the next ready issue" picks the next one in plan order; the `run-plan` skill works through every ready issue.
- **Instructions:** [`AGENTS.md`](AGENTS.md) is the canonical agent instruction file, imported by [`CLAUDE.md`](CLAUDE.md) (Claude Code) and [`GEMINI.md`](GEMINI.md) (Gemini CLI and Antigravity).
- **Model routing (P4):** every unit of work goes through the `work-classifier` agent, which picks a model tier (Haiku 5.5 / Sonnet 5.5 / Opus 5.5 / Fable 5.2 in Claude Code; Flash-Lite / Flash / Pro / T3 escalation in Gemini / Antigravity); a triage fast path handles trivial items.
- **Agents and skills (P5):** `.claude/agents/` holds the canonical role prompts for `work-classifier`, `task-executor` (Implementer, Independent Tester and Fixer roles), `work-verifier` and `issue-investigator`, and `.agents/agents/` provides Antigravity custom subagent definitions forwarding to them. Likewise, `.claude/skills/` holds `work-issue`, `run-plan`, `plan-from-spec` and `triage`, with Gemini / Antigravity adapters in `.agents/skills/` plus the Gemini / Antigravity-specific `pr-watch` skill (`.agents/skills/pr-watch/SKILL.md`). Agents record their judgement calls in `docs/DECISIONS.md`; only items a person must do go to `docs/HUMAN_QUEUE.md`.
- **Pull requests (P6):** every change is a PR against `main`, gated by tests, `work-verifier`, and the required `pr-checks` check. Routine PRs get no code review; CodeRabbit reviews cumulatively only when an issue completes a phase or milestone, on a review-only gate review PR covering every change since the previous gate. Agents do not review their own code.
- **Claude Code settings:** `.claude/settings.json` holds the shared sandbox and permission defaults; put personal overrides in `.claude/settings.local.json`, which is git-ignored. `gh` and git over ssh run outside the sandbox (read-only `gh` commands in the allow list run without a prompt; anything else asks) because `~/.ssh` and `~/.config/gh` are deliberately unreadable inside it. History-rewriting, branch-deleting and release commands (`git reset`, `git rebase`, `git tag`, `git branch -D`, `git clean`, force and mirror pushes, pushes that delete a remote branch or tag, `gh pr close`, `gh release`) always ask, even in Auto mode and with git global options such as `-C <dir>` before the subcommand; commits, pushes, merges and `gh api` searches do not, so the `work-issue` and `run-plan` skills can run unattended.
- **Gemini / Antigravity setup:** Antigravity reads `AGENTS.md`, `.agents/agents/` and `.agents/skills/` automatically; in Antigravity environments that do not auto-load `.agents/agents/`, register each role with `define_subagent` and invoke it with `invoke_subagent`. Gemini CLI reads `GEMINI.md` and `.agents/skills/` (it does not discover `.agents/agents/`; see [`GEMINI.md`](GEMINI.md) for the standalone Gemini CLI workflow). Antigravity stores user settings in `~/.gemini/config/`; Gemini CLI uses `~/.gemini/settings.json` for user settings and `.gemini/settings.json` for project settings (`.gemini/settings.json` is git-ignored so personal project overrides stay out of Git). GitHub actions use the GitHub MCP tools when configured or the `gh` CLI when connected via the Antigravity GitHub plugin. Unlike Claude Code cloud sessions, Antigravity does not have built-in PR auto-fix or GitHub-webhook subscriptions; use the `pr-watch` skill (`.agents/skills/pr-watch/SKILL.md`), `/schedule`, a polling `/automation` job, or `/goal` to schedule non-blocking check-ins and drive CodeRabbit reviews to approval.
- **Contracts:** `pin_core` changes only through [`contracts/CHANGE_REQUESTS.md`](contracts/CHANGE_REQUESTS.md).

| Document | Contents |
|---|---|
| [`docs/SPEC.md`](docs/SPEC.md) | The normative specification: architecture decisions, thread model, contracts, component specifications, presentation requirements, appendices. |
| [`docs/PROCESS.md`](docs/PROCESS.md) | How work is done: sources of truth, rules, model routing, agents, review and merge, failure policy. |
| [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) | Toolchain, agent environment, workspace map, commands, CI, coverage floors, gate scripts, contract owners. |
| [`docs/BRIEF_TEMPLATE.md`](docs/BRIEF_TEMPLATE.md) | The delegation brief every agent receives. |
| [`docs/DECISIONS.md`](docs/DECISIONS.md) | Every decision an agent or the owner made, with rationale. |
| [`docs/RUN_LOG.md`](docs/RUN_LOG.md) | Every work attempt, review round, gate result and merge. |
| [`docs/HUMAN_QUEUE.md`](docs/HUMAN_QUEUE.md) | Actions only a person can carry out. Agents make every decision. |
| [`docs/HUMAN_ACCEPTANCE.md`](docs/HUMAN_ACCEPTANCE.md) | The final human acceptance checklist (generated). |
| [`docs/CUSTOM_PARTS.md`](docs/CUSTOM_PARTS.md) | Customize parts, import models, compare surface, spring and multi-axis mounts, score hits, level the cabinet and tune the tilt bob with Sky Deck. |
| [`docs/CAD.md`](docs/CAD.md) | Export the built playfield to DXF and inspect dimensions and spring travel in a CSV inventory. |
| [`docs/AUTHORING.md`](docs/AUTHORING.md) | How to author tables with `layout.toml` and `pin_tablegen`. |
| [`docs/TELEMETRY_PROTOCOL.md`](docs/TELEMETRY_PROTOCOL.md) | UDP telemetry wire protocol. |
| [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md) | Threat model for untrusted bundles and accepted risks. |

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
