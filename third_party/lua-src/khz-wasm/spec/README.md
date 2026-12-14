# KP-072 web build checks for the vendored Lua (wasm32)

These scripts check the wasm32 builds of the vendored Lua (KHZ 29, 31; SPEC D10 amended,
REQ-WEB-005, REQ-WEB-011, D9). The Independent Tester of #166 wrote them from the brief alone,
without reading the build script, so they test the build as a black box. Later units and the
work-verifier can run them again. Each one exits non-zero on any violation and prints one
`<NAME>: PASS` or `<NAME>: FAIL ...` line at the end.

| File | What it checks |
|---|---|
| `audit_module.sh` (+ `audit_wasm.rs`, `build_module.sh`) | REQ-WEB-011 checks on a wasm32-unknown-unknown module that links the Lua VM |
| `run_wasip1_suites.sh` (+ `run_wasi_test.mjs`) | REQ-WEB-005: the repository's Lua suites built for wasm32-wasip1 pass under `node:wasi`, and the budget edge matches native |
| `order_independence.sh` (+ `rustc_remap.sh`) | D9: the same module bytes and the same sorted Lua archive members, whatever order the file system lists the files in |

The native black-box tests `crates/pin_script/tests/spec_kp072_budget_edge.rs` and
`spec_kp072_buffer_charge.rs` (REQ-WEB-005) go with the scripts. `run_wasip1_suites.sh` also runs
them on wasm32-wasip1.

## Environment

wasi-sdk 32 is installed outside the repository. Its pin and sha256 are in `docs/DECISIONS.md`,
"KP-072 — wasi-sdk pin and build environment for the wasm32 Lua build". Node 22 must be on `PATH`, or set `NODE`.

```sh
export WASI_SDK=/path/to/wasi-sdk                        # required by all three scripts
export KHZ_WASI_SYSROOT=$WASI_SDK/share/wasi-sysroot     # optional; this is the default
export CARGO_TARGET_DIR=/path/to/target                  # native builds (budget-edge reference)
export KHZ_SPEC_SCRATCH=/path/outside/the/repo           # scratch; default $CARGO_TARGET_DIR/khz072_spec
export NODE=/opt/node22/bin/node                         # optional; default `node`
export CARGO_BUILD_JOBS=2                                # optional
```

The scripts write only under `$KHZ_SPEC_SCRATCH`. `order_independence.sh` also writes to `/dev/shm`
(set `KHZ_TMPFS` to change this) and removes that copy when it exits. Nothing in the repository is
edited. The scripts need no network access beyond what cargo needs to fetch the crates pinned in
`Cargo.lock`.

## audit_module.sh (REQ-WEB-011)

```sh
third_party/lua-src/khz-wasm/spec/audit_module.sh              # build and audit the module
third_party/lua-src/khz-wasm/spec/audit_module.sh --wasm m.wasm # audit an existing module
```

`build_module.sh` generates a scratch cdylib in `$KHZ_SPEC_SCRATCH/audit_crate`. The cdylib depends
by path on `pin_script` with `--no-default-features --features lua` and on `pin_core`. It copies the
root `[patch.crates-io]` section and the repository's `Cargo.lock`, and exports
`khz_audit_tick()`, which creates a `LuaScriptBackend` (`LuaConfig::engine()`) and runs one tick. In
that tick a script runs `pcall(error, string.format(...))`, so the longjmp/EH path is exercised.
The cdylib is built for wasm32-unknown-unknown in release with
`RUSTFLAGS="-C target-feature=+simd128 -C link-arg=-zstack-size=4194304"`.

`audit_wasm.rs` is built as a scratch binary against wasmparser 0.261.0, the workspace pin. It
then:

- prints every import. An import from `env` or from any module whose name starts with `wasi` is
  always a violation. Any other import is a violation unless an `--allow-import <mod>::<name>=<why>`
  argument justifies it, and the justification is printed. The scratch crate uses no wasm-bindgen
  and no extern block, so `audit_module.sh` passes no allowance: any import fails.
- requires at least one legacy `try` operator, which proves that EH is in the module, and allows
  zero `try_table` and zero `throw_ref` (exnref).
- requires zero relaxed-SIMD operators.
- validates the module with the pinned feature list: rustc 1.97's wasm32 defaults, plus `simd128`,
  plus Wasm EH. See `docs/DECISIONS.md`, "KP-072 — Independent Tester: the pinned Wasm feature list
  of the module audit".

It also prints the module's sha256 and size. Then it instantiates the module under Node with an
empty import object and requires `khz_audit_tick() == 1`.

Expected output, measured on the #166 branch with wasi-sdk 32, rustc 1.97.0 and Node 22.23.5. The
sha256 depends on the toolchain and on the source tree:

```text
sha256: 91392fc1502049b435219fbd54b6f962d926aef3c9b6d9a2aa47e7fd5505a7c0   (1e27330)
size: 587324 bytes
imports: 0
legacy EH: try=1 catch=1 catch_all=0 delegate=0 rethrow=0; throw=1 tags=1
exnref EH: try_table=0 throw_ref=0
relaxed SIMD operators: 0
validation with the pinned feature list: ok
khz_audit_tick() = 1
AUDIT_MODULE: PASS
```

The mutation checks the Tester ran in scratch all fail as they should:

- a module with one `env` import;
- a module with one `wasi_snapshot_preview1` import;
- a module with one unjustified `js` import;
- a module with a `try_table`;
- a module with a relaxed-SIMD operator;
- a module with no `try`;
- a module with a shared memory;
- the real module built with `KHZ_WASM_LEGACY_EH=false` (`try=0 try_table=1`);
- `KHZ_WASM_LEGACY_EH=bogus`, where the build fails.

## run_wasip1_suites.sh (REQ-WEB-005)

```sh
third_party/lua-src/khz-wasm/spec/run_wasip1_suites.sh
```

The script copies the repository, without `target/` and `.git`, to
`$KHZ_SPEC_SCRATCH/repo_wasip1`. It edits only the copy:

- the Lua-only suites' `required-features` become `["lua"]`;
- `proptest` loses its default `fork`/`timeout` features, because `wait-timeout` and `rusty-fork` do
  not build for wasip1.

It then builds these binaries with
`cargo test --target wasm32-wasip1 -p pin_script --no-default-features --features lua --no-run`
(`CC_wasm32_wasip1`/`AR_wasm32_wasip1` = wasi-sdk,
`RUSTFLAGS=-L native=$KHZ_WASI_SYSROOT/lib/wasm32-wasip1`):

- pin_script's unit tests;
- `cr_lua_budget`, `cr_weak_tables`, `lua_alloc`, `spec_api`, `spec_crossproc`, `spec_determinism`,
  `spec_faults` and `spec_stall` (the S2 §12 set);
- `spec_kp072_budget_edge` and `spec_kp072_buffer_charge`;
- `lua_addr_free` and `spec_lua_addr_free`, when they build.

Each binary runs under Node's `node:wasi` (`run_wasi_test.mjs`: preopens `{ '/': '/' }`,
`returnOnExit`) with `--test-threads=1 --exact`.

Some tests are skipped by exact name, and the script prints each skip with its reason. They need a
thread or a child process, and wasip1 has neither:

- `cr_lua_budget`: `looping_xpcall_message_handler_faults` and `ordinary_xpcall_still_works`
  (watchdog thread);
- `spec_crossproc`: `pairs_order_and_random_draws_are_identical_across_processes` and
  `table_sort_with_ties_is_identical_across_processes` (child processes);
- `lua_addr_free`: `d9_pairs_order_over_object_keys_is_identical_across_processes` and
  `d9_string_cache_units_and_heap_are_identical_across_processes`;
- `spec_lua_addr_free`: `d9_pairs_order_identical_across_processes`,
  `d9_string_cache_units_and_heap_identical_across_processes` and
  `d9_command_streams_identical_across_processes`.

Libtest's `filtered out` count must equal the number of skips, so a renamed test cannot hide behind
a skip. A panic aborts a wasip1 test binary. When that happens, the script runs each test of that
suite in its own process, so that it names every failure and counts every pass.

The script fails when:

- any test fails or any binary does not finish;
- any test is ignored;
- a suite passes fewer tests than S2 §12 recorded: unit 16, cr_lua_budget 11, cr_weak_tables 1,
  lua_alloc 2, spec_api 33, spec_crossproc 4, spec_determinism 14, spec_faults 48, spec_stall 75;
- the S2 §12 set passes fewer than 204 tests in total (`KHZ_WASIP1_MIN_PASSED`).

Last, it runs `spec_kp072_budget_edge` natively, saves the eight `<name> n_max=<n>` lines of both
runs (`$KHZ_SPEC_SCRATCH/budget_edge_{native,wasip1}.txt`) and diffs them. They must be identical.

`KHZ_WASIP1_EH` controls exception handling (EH):

- `auto` (default) tries, in order:
  1. the wasi arm's default build with plain `node`;
  2. `node --experimental-wasm-exnref`;
  3. a build with `KHZ_WASM_LEGACY_EH=true`.
- `default`, `flag` or `legacy` forces one of these.

**Outcome on Node 22.23.5:** the default build instantiates and runs under plain `node`, with no
flag and no legacy rebuild. The audit's `KHZ_WASM_LEGACY_EH=false` mutation shows the same thing for
wasm32-unknown-unknown: an exnref module runs a `pcall(error)` tick under plain Node 22.23.5.

Measured on the #166 branch (1e27330):

```text
lib 43, cr_lua_budget 11 (2 skipped), cr_weak_tables 1, lua_alloc 2, spec_api 33,
spec_crossproc 4 (2 skipped), spec_determinism 14, spec_faults 48, spec_stall 75
S2 §12 suites: passed=231 failing suites=0
this unit's spec tests: passed=4 failing suites=0
newer Lua suites: passed=18 failing suites=2
  FAILED lua_addr_free::d9_string_cache_units_do_not_depend_on_name_creation_order
         (names of 49 bytes: units 87924 vs 87923)
  FAILED spec_lua_addr_free::d9_string_cache_independent_of_creation_order
         (Suffix probe, Reverse order: mem 46604 vs 46697)
budget edge native vs wasip1: identical (2091 1092 1436 47 1483 4997 33664 16832)
RUN_WASIP1_SUITES: FAIL: ... (the two string-cache tests)
```

The two string-cache failures are a wasm32 platform dependency in the KP-068 string cache. The
Implementer of #166 reported it as out of scope (`docs/DECISIONS.md`, "KP-072 — Two KP-068
string-cache tests fail on wasm32"). The script keeps them failing on purpose (R10) until a later
unit fixes them. They fail in the same way on the pre-unit tree (main at 89dc887), so this unit did
not cause them.

The same script, run with this unit's spec tests on the pre-unit tree (89dc887), shows that the
spec tests catch the `LUAL_BUFFERSIZE` platform dependency. There, wasm32-wasip1 gives
`concat_700 n_max=810`, `format_700 604`, `gsub_600 46` and `rep_900 693`, against native 2091,
1092, 47 and 1483. All four spec tests fail, and the budget-edge diff fails. A failing test
appended to `spec_api` in a scratch copy fails the run as well: the per-test rerun shows
`FAILED spec_api::khz_mutation_must_fail` and reports the S2 set's "failing suites=1".

## order_independence.sh (D9, REQ-WEB-005, REQ-WEB-011)

```sh
third_party/lua-src/khz-wasm/spec/order_independence.sh
```

The script copies `third_party/lua-src` twice:

- copy A goes to `$KHZ_SPEC_SCRATCH/order/a/lua-src` (ext4 here, hashed directory order);
- copy B goes to `/dev/shm/khz072_order_<uid>/b/lua-src` (tmpfs). B is recreated with its files in
  reversed name order if the two unsorted listings happen to agree.

It prints both `ls -U` listings of `lua-5.4.9/*.c` and requires them to differ. It requires the two
copies to have the same content. Then it builds the audit module from each copy with the same
layout. The scratch crate is `<root>` itself, with `<root>/repo` and `<root>/target` below it.
`<root>` is remapped to `/khz`: rustc gets `--remap-path-prefix` through the `rustc_remap.sh`
wrapper, and clang gets `CFLAGS_wasm32_unknown_unknown=-ffile-prefix-map=...`.

The layout matters for two reasons the Tester measured:

- Cargo hashes a path dependency by its path relative to the workspace root only when the
  dependency lies inside that root. Otherwise it uses the absolute path. With the repository
  outside the scratch crate, every `-C metadata` hash, symbol name and the code layout differed
  between the two roots.
- The remap flag goes through a wrapper so that it stays out of `RUSTFLAGS` and so out of
  cargo's hashing.

The check passes only when both of these hold:

- each build's Lua archive (`liblua*.a`) lists its members (`llvm-ar t`) in lexicographic order, in
  the same order in both builds. File names are compared without cc's `<16 hex>-` prefix, which
  hashes each object's source directory and so differs between roots.
- the two modules have the same sha256.

**Outcome on this machine (#166 branch, 1e27330):** the ext4 and tmpfs listings differ (ext4 is in
hash order, tmpfs in reverse creation order). Both archives list `khz_wasm_shim.o` and then
`lapi.o` … `lzio.o` in sorted order, and both modules are
`69e6baef2350b98c90c6ad8b163771ca25e9fdea837ed1be68a7b986748c6fbd` (587301 bytes).
`ORDER_INDEPENDENCE: PASS`.

Whether an unsorted build differs on this machine: the Tester did not read the build script and
could not build an unsorted variant. Instead, a scratch mutation re-created B's archive with its
members in reverse order and relinked B. The module came out byte-identical to A's, but the script
failed on "B archive members: NOT in lexicographic order". So with wasm-ld and this module, member
order did not change the bytes here. The sorted-archive requirement is still checked
independently, because another linker or a future duplicate symbol could make member order
matter.

Mutation checks that fail as they should:

- B's archive re-created with its members in reverse order fails "NOT in lexicographic order";
- a one-string change in copy B's `lauxlib.c` fails "module bytes: DIFFER";
- the first version of this script, which kept the repository outside the scratch crate, failed
  on the remaining path-dependent symbol hashes. This shows the byte comparison is strict.
