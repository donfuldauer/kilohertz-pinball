# Build a game or table editor

Use `pin_engine` as the only Kilohertz dependency in a Rust host. It re-exports the same types that the reference players and command-line tools use. The host supplies scheduling, controls, storage and any presentation it needs.

## Add the dependency

For a project beside a checkout called `kilohertz-pinball`, add this to its Cargo manifest. Put the patch in the **consumer workspace root**. Cargo ignores patches in dependency manifests. Lua relies on the vendored runtime for budget enforcement and determinism.

```toml
[dependencies]
pin_engine = { path = "../kilohertz-pinball/crates/pin_engine" }

[patch.crates-io]
lua-src = { path = "../kilohertz-pinball/third_party/lua-src" }
# Include this patch when enabling the wasmi feature.
# wasmi_core = { path = "../kilohertz-pinball/third_party/wasmi_core" }
```

Keep the checkout intact and use the Rust version in the root Cargo manifest. Commit your application's lockfile. The engine is a workspace library distributed as source.

| Host | Cargo settings on the dependency | Entry point |
|---|---|---|
| Native game with Lua and Wasmtime | Defaults | `validate_table`, then `load_checked` |
| CAD editor or custom rules implementation | `default-features = false` | `cad`, `assets`, `validate_snapshot`, `Simulation::load_from_vfs_with_script` |
| Portable game | `default-features = false, features = ["lua", "wasmi"]` | `portable::Engine::from_vfs` and `sim_mut()` |

Portable hosts can omit either backend. Builds without Lua can omit the Lua patch. Enable the wasmi_core patch for Wasmi so callback memory is reserved before play. For Lua on wasm32 follow the [web toolchain instructions](DEVELOPMENT.md). The portable runner accepts an open virtual filesystem. For untrusted archives, bound the input size before reading, use `assets::Vfs::from_zip_bytes` with explicit `ZipLimits`, then `BundleSnapshot::from_vfs_with_limits` and `validate_snapshot`. Pass the checked snapshot's `vfs()` to the runner. Keep the same limits throughout.

## Drive the game

Run the [small native host](../crates/pin_engine/examples/custom_host.rs) from the repository root.

```sh
cargo run -p pin_engine --example custom_host -- crates/pin_sim/tests/fixtures/replay_table
```

Validate and construct the simulation outside the tick loop. Keep the checked snapshot so rendering, rules and physics see the same bytes even if a file changes. Surface validation warnings to the author. Use the example's thread stack size for native Wasm rules.

Advance `SimStep::step_1ms` once per millisecond starting at tick 1. Pass the `InputEvent` values due by that tick's end in arrival order. Reuse a `FrameStateSnapshot` and publish the latest frame to your renderer. Read `sound_commands()`, `haptic_events()`, `display_scenes()` and `score_reports()` each tick so a slower display never loses events. Keep allocation, locks and I/O outside the simulation step. See `sim::replay` for recording and playback.

## Design a physical table

Parse layout and base table TOML with `LayoutManifest::from_toml_str` and `TableManifest::from_toml_str`. Pass both to `cad::generate` to get GLB geometry, a merged manifest and warnings in memory. Use `cad::cabinet`, `cad::backbox` and `cad::parts` for the other assemblies. The [authoring guide](AUTHORING.md) describes the schemas. Layout dimensions use millimetres and generated geometry uses metres.

Use `cad::write_bundle` for the playfield and manifest. Supply the referenced files, including rules and any backbox assets, before calling `validate_table` on the complete bundle. Validation checks ball clearances across declared profiles without executing rules. For structured findings use `cad::clearance::validate_clearance_with_backbox`. These checks cover modeled geometry. Use `cad::interchange::export` with the checked scene, a new output directory and `assets::validate::driven_colliders(&checked.table.manifest)` to write DXF views and CSV reports. Verify fabrication tolerances and physical fit separately.

The [host tests](../crates/pin_engine/tests/host.rs) show both paths. For full platform integrations see the [desktop orchestrator](../crates/pin_app/src/orchestrator/) and [browser player](../crates/pin_web/src/web/). The browser reuses desktop presentation code for GPU builds. Neither player is required by the engine.
