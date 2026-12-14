# Threat model

## Scope

Table bundles (`.pinbundle` zips and folder bundles) are untrusted downloads (PLAN.md D25, §3.5).
Every byte of bundle content is treated as hostile.

Existing defences:

- **Lua sandbox.** Scripts load only `base` (without `dofile`, `loadfile`, `load`), `string`,
  `table`, `math` and `utf8`. `io`, `os`, `debug` and `package` are not loaded. (PLAN.md §3.4,
  "Sandbox (D25)"; `crates/pin_script/src/lua/sandbox.rs`.)
- **Instruction budget and memory cap.** A per-callback instruction budget and a memory cap abort
  runaway scripts. An aborted script drops into a safe "tilt" state. (PLAN.md §3.4.)
- **Hardened zip extraction.** Absolute paths, `..` components and symlinks are rejected. Caps apply
  to total uncompressed size and to compression ratio. (PLAN.md §3.5; `crates/pin_assets/src/zip/mod.rs`.)
- **Folder-bundle VFS containment.** The VFS refuses any path whose canonical form leaves the
  canonical bundle root, and any path that goes through a symlinked folder. (`crates/pin_assets/src/vfs/mod.rs`,
  module doc and `resolve_dir`.)

Web build (local hosting only): bundles are the three included `.pinbundle` files fetched from the same
origin, or a file the player picks or drops. The page checks `File.size` <= 32 MiB before copying, then
opens the bytes with `Vfs::from_zip_bytes` and the web `ZipLimits` (64 MiB total, 32 MiB per file,
ratio 100, 10 000 entries). Player bundles are never stored.

### Browser and portable rules safeguards

- **Wasm rules sandbox (all platforms).** D25 pre-scan and proposal set; import allowlist (the 18
  `pinball` functions) and export checks; then a load-time rewrite that enforces the per-callback fuel
  budget with wasmtime's cost model, a weighted call-depth limit (256 KiB of estimated frame bytes), the
  2 MiB memory and 65 536-element table maxima, and canonical NaN results. Native runs the rewritten
  module under wasmtime, the web under wasmi; both keep their own fuel as a backstop. Any trap tilts the
  script. (`crates/pin_script/src/wasm/`.)
- **Per-tick script budget.** 200 000 units per tick, shared by the tick's switch-edge callbacks and
  `on_tick`, Lua and Wasm alike; exhaustion is a `BudgetExceeded` fault.
- **Lua.** Heap accounting in logical (LP64) sizes with the 2 MiB cap on every target and a real-byte
  backstop at 2x the cap (KHZ 33); no address-, pointer-size- or CPU-dependent behaviour visible to
  scripts (KHZ 1, 2, 5, 10, 30-37); KHZ 35 closes a one-byte out-of-bounds read of string headers on
  32-bit targets; at most 100 nested C calls (KHZ 38); `collectgarbage` removed; a failing
  `lua_newstate` is a load error, never a C-heap fallback.
- **Web page.** `Content-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval';
  worker-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`;
  bundle content has no network or DOM access; a startup self-test refuses player bundles when the
  engine's stack cannot hold Lua's deepest legal recursion; an 8 ms per-frame script-time guard.

## Out of scope

- A hostile local filesystem: another local process with write access to the bundle folder, or to
  any folder above it on the path (which lets it rename or replace the bundle folder), while the
  bundle is loaded.

## Accepted risks

### TM-1 — VFS containment check is not bound to the opened file (TOCTOU)

The VFS validates that a path stays inside the bundle (canonicalize, then compare to the root). It
then opens the file by path. A symlink swapped in between the check and the open could therefore
escape the bundle. The swap can be a symlink anywhere on the checked path, including the bundle
folder itself, replaced through its parent. So the attacker needs write access to the bundle folder
or to a parent folder, not necessarily inside the bundle.

Exploiting this needs a concurrent local attacker with write access to the bundle folder or to a
parent folder. Write access inside the bundle is not required for this risk. That attacker is
outside the scope above.

- **Status:** accepted.
- **Revisit trigger:** bundles are ever loaded from a shared or downloaded location where another
  process can write to the bundle folder or any of its parent folders.
- **Fix then:** handle-relative opens (`cap-std`, or `openat2` with `RESOLVE_BENEATH` on Linux),
  which bind validation to the opened file.
- **Source:** GitHub issue #13; review thread https://github.com/donfuldauer/kilohertz-pinball/pull/4#discussion_r4573613058.

New accepted risks are added to this file as `TM-<n>` entries, each with a revisit trigger.

TM-1 does not apply to the web build: there are no folder bundles and no shared filesystem.

### TM-2 — Rust panics abort the web engine instance
`wasm32-unknown-unknown` is `panic=abort`: a panic in a loader, a decoder or a Lua host callback (natively
turned into a Lua error) aborts the instance. Effect: the player's own game stops; the page re-instantiates
the module and reloads the bundle. **Status:** accepted. **Revisit:** a panic is reachable from an included
table, or stable Rust gains `panic=unwind` on wasm32.

### TM-3 — The Wasm-rules rewriter is part of the sandbox boundary
A rewriter bug could break the fuel budget or the depth limit. Backstops: the engine's own fuel at
4 x budget + 4 Mi units, differential tests against wasmtime. **Status:** accepted. **Revisit:** any
bump of wasmtime, wasmparser, wasm-encoder or wasmi.

### TM-4 — A wasmi memory-safety bug could corrupt sim state in the page
Guest memory is bounds-checked in software inside the engine module; an exploit stays inside the
browser's wasm sandbox but could alter the running game. **Status:** accepted (local hosting, nothing
sensitive in the origin). **Revisit:** a wasmi security advisory, or hosting beyond localhost.

### TM-5 — Hostile rules can slow their own game
A callback may spend its whole budget (11-37 ms in Chromium, more on phones). The per-tick budget and the
8 ms frame guard turn this into slow motion, never a hung tab. **Status:** accepted. **Revisit:** a
player-visible hang is reported.

### TM-6 — Hash maps are not flood-resistant on wasm32
`std` `RandomState` uses fixed keys on `wasm32-unknown-unknown`; crafted names can slow a bundle's
loading. Bounded by the entry and size limits. **Status:** accepted. **Revisit:** loading a 10 000-entry
bundle takes more than 5 s on the reference machine.

### TM-7 — Browser engine bugs
Contained by the browser's process sandbox (site isolation on desktop Chrome and Firefox; partial on
mobile). Player bundles run inside our own origin, which holds no credentials or user data.
**Status:** accepted. **Revisit:** hosting beyond localhost.

## Sandbox guarantee matrix

These guarantees apply to the browser build. Both targets share rules instrumentation. The browser uses wasmi instead of wasmtime.

| Boundary | Guarantee | Web | Residual risk | Compensating control |
|---|---|---|---|---|
| Lua | G1-G17 and G19 | preserved; G6 exact with KHZ 33 | undiscovered ILP32 differences (U12) | S8 audit gates in CI |
| Lua | G18: a Rust panic in a callback becomes a Lua error | **lost** (`panic=abort`) | denial of service of the player's own game | no panicking paths (clippy deny); re-instantiate (S9 §10); TM-2 |
| Rules | G1 fuel per callback | preserved, wasmtime-exact | a rewriter bug | wasmi fuel backstop; differential proptest; TM-3 |
| Rules | G2 instantiation cost; G3 memory cap (`grow` returns −1); G4 tables ≤ 4 × 65 536 | preserved | none measured | adversarial corpus exact |
| Rules | G5 stack | preserved and deterministic (counter); natively the kill point moves from 5 453 to 2 338 frames | none | the counter trips before every engine's limit (S4 §5, S10 §6.2) |
| Rules | G6 NaN | preserved (wasmi `deterministic`) | none | 9 NaN cases exact |
| Rules | G7 proposals, G8 D25 compile limits, G9 imports (18 `pinball` functions), G10 exports, G11 argument validation, G12 tilt, G13 no reuse after a trap | preserved, shared code | none | corpus exact |
| Rules | G14 no host allocation per callback | preserved | none | 0 allocations over 60 000 ticks per table, with the value stack pre-sized (S4 §4) |
| Rules | wasmi memory safety | new exposure | a wasmi bug could corrupt sim state inside the page | browser wasm sandbox; local hosting; TM-4 |
| Both | per-callback budget | preserved | a hostile table slows its own game | **per-tick budget of 200 000 units** (S8 §6); 8 ms frame guard; TM-5 |
| Zip/VFS | path, size, ratio, entry, CRC, method and symlink rules | preserved, with a 33-file native comparison in Node and Chromium | linear memory never shrinks | `File.size` ≤ 32 MiB checked before any copy; one copy into the loader; web `ZipLimits` (S4 §8, S9 §6) |
| Zip/VFS | folder containment, TM-1 | not applicable (no folder bundles) | none | none needed |
| Assets | glTF and Ogg decoders under `catch_unwind` | **lost** (`panic=abort`) | denial of service of the player's own game | re-instantiate; TM-2 |
| Loader | `HashMap` keys randomised | **weakened**: keys are fixed on wasm32 (S1 A6) | a crafted bundle could slow loading by hash flooding | the 10 000-entry and size limits; TM-6 |
| Page | browser isolation | Chrome and Firefox desktop are site-isolated; mobile is partial (S5 F6) | browser engine bugs | CSP; local only; nothing sensitive in the origin; TM-7 |
