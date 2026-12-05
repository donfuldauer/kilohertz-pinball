# Lua sandbox attack corpus

Scripts the 4.2 Reviewer used to try to escape or stall the Lua sandbox, kept as data for future reviews (review finding N13). They are not run by `cargo test`; the `spec_stall.rs`, `spec_hardening.rs` and `lua_backend.rs` tests cover each class.

`RESULTS_engine_config.txt` is the Reviewer's per-script worst-tick measurement under `LuaConfig::engine()` (100,000 instructions, 2 MiB), release build, commit dfd52ec. Target: every tick ≤ 8 ms (DECISIONS "Orchestrator — 4.2 re-review round 3"). Measured worst: 5.7 ms. The 21 lines of the scripts that used to call `collectgarbage` were re-measured later (KP-139, release build, code at commit 51132c3, runner below); their worst tick over two runs was 4.4 ms. The rest of the file is as measured at dfd52ec.

Prefixes: no prefix = round 1, `n_`/`m_` = round 2, `r_` = round 3, `e_` = sized for the engine config.

`savebomb.lua` was later resized from `string.rep("x", 8000000)` to `string.rep("x", 65536)` (exactly the 64 KiB string cap): the original never loaded, so its save hook was never exercised. It now loads, and on reload its saved state is dropped by the save byte budget (`lua_backend.rs::corpus_savebomb_loads_and_its_state_is_dropped_on_reload`). Its `RESULTS_engine_config.txt` line and DECISIONS table row were re-measured after the resize (release build, `LuaConfig::engine()`, commit 3d9ffc3): worst tick 8.6 µs over 600 ticks, no fault, and worst of 20 reloads (which run the save hook) 2.03 ms. The original file failed to load (0.225 ms).

Six more files were resized later because under `LuaConfig::engine()` they stopped before the code they target ran; `lua_backend.rs` now checks each one reaches it (`corpus_e_sortbig_reaches_the_sort`, `corpus_e_sortlt_reaches_the_comparator`, `corpus_m_fmtlit2_loads_and_formats`, `corpus_r_rehash_reach_phase_1`: the file as given faults at the same tick as a copy with a probe in the targeted code). Their `RESULTS_engine_config.txt` lines and DECISIONS rows (`e_*` have none) were re-measured after the change (release build, `LuaConfig::engine()`, 600 ticks, code at commit ea26206); no tick reached 8 ms:

- `e_sortbig.lua`: 100 000 → 60 000 entries (the array part's growth to 131 072 slots hit the 2 MiB heap at tick 10, before `table.sort`). Now the sort runs at tick 10 and faults with `BudgetExceeded` after 27 µs; worst tick 0.68 ms (set-up).
- `e_sortlt.lua`: the 3 000 objects are built 500 per tick instead of at top level (where they ran out of budget, so `new` failed and `__lt` never ran). Now `table.sort` runs at tick 6 and faults with `BudgetExceeded` inside the allocating comparator after 2.02 ms (the worst tick).
- `m_fmtlit2.lua`: `string.rep("%%", 65536)` (128 KiB, over the string cap, failed to load) → `string.rep("%%", 32768)` (exactly 64 KiB). Its `string.format` loop runs and faults with `BudgetExceeded` at tick 0 after 0.14 ms.
- `r_rehash.lua` N 131 072 → 8 192, `r_rehash2.lua` and `r_rehash3.lua` N 262 144 → 16 384: the originals faulted in set-up (`MemoryLimit` at tick 4, `BudgetExceeded` at tick 16, `MemoryLimit` at tick 4), so phase 1 never ran (the originals are kept, runnable, as `r_rehash_orig.lua`, `r_rehash2_orig.lua` and `r_rehash3_orig.lua`; `corpus_r_rehash_original_sizes_fault_in_set_up` pins those set-up faults); 16 384 is the largest power of two whose phase 1 fits the 2 MiB heap (at 32 768 the first phase-1 rehash needs both node arrays and fails with `MemoryLimit`). Now each faults in phase 1 with `BudgetExceeded`: worst ticks 1.04 ms (tick 2), 1.52 ms (tick 11), 1.28 ms (tick 3).

## `collectgarbage` is nil in the sandbox

`collectgarbage` is removed on every target (SPEC §3.4, #167 KP-073), so no corpus script may call it: a script that does stops at its first call with a runtime error and attacks nothing. The 21 scripts that used to call it were rewritten in #301 (KP-139) to gauge the heap by entry counts instead: the filling code (`keep[n] = {i}` or `{}`, 3 000 or 6 000 entries per tick) is unchanged, and `if collectgarbage("count") > N then phase = 1 end` became `if n >= <count> then phase = 1 end`. Each count is calibrated with the host-side `LuaScriptBackend::used_memory()` (logical LP64 accounting, KHZ 33) after the filling ticks, the method of `lua_backend::emergency_gc_is_charged`. The heap per entry is the same as before, but the logical accounting differs from the old KB figures, so the counts target the old ladder (the heap of about that many KiB where it fits under the 2 MiB cap) rather than reusing it. Heap after `n` entries (`{i}`): 3 000 318 536 B, 6 000 600 072, 9 000 947 144, 12 000 1 163 144, 15 000 1 379 144, 18 000 1 857 288 (the array part doubles past 16 384), 21 000 2 073 288, 24 000 hits the cap; for `{}` entries: 24 000 1 905 278, 27 000 2 073 278, 30 000 hits the cap. The switch is read at the end of a filling tick, so the counts are multiples of the per-tick count. Figures are from the runner's `calibrate` test (its script also holds the 1 000-byte string `P` and `g`'s 64-slot table `T`, about 1 KB).

| Script | Old threshold (KB, `collectgarbage("count")`) | New entry count (`n >=`) | Live heap at the switch (B, `used_memory()`) |
|---|---|---|---|
| e_gcfull600, e_gcfullw600 | 600 | 6 000 | 600 072 |
| e_gcfull1200, e_gcfullw1200 | 1200 | 12 000 | 1 163 144 |
| e_gcfull1700, e_gcfullw1700 | 1700 | 18 000 | 1 857 288 |
| e_gcfull1900, e_gcfullw1900 | 1900 | 21 000 | 2 073 288 |
| e_gctab | 1500 | 15 000 | 1 379 144 |
| g (`keep[n] = {}`) | 1975 | 27 000 | 2 073 278 |
| r_gcfull, r_gcfull2, r_gcfull2b, r_gcfull5, r_gcfull6 | 14600 (r_gcfull6: 15900) | 18 000 | 1 857 288 |
| r_gcfull3 | 15200 | 18 000 | 1 857 288 |
| r_gcfull4, r_gcfull4b | 8000 | 12 000 | 1 163 144 |

The r_gcfull* thresholds were above the 2 MiB engine cap (their old runs faulted with `MemoryLimit` in set-up at tick 3), so they now switch at 18 000 entries (12 000 for the 8000 KB pair), which leaves about 240 KB (930 KB) free for the attack. For every rewritten script a probe copy (`error('probe reached')` at the start of the attack branch) raises the probe at the same tick the script faults, or, for the four scripts that run clean (`e_gcfull600`, `e_gctab`, `r_gcfull3`, `r_gcfull5`: their attack is bounded), raises it at the first attack tick (2, 5, 3, 3), so the attack phase is reached in all 21.

Scripts that attacked the `collectgarbage` C function itself now hammer the nearest reachable equivalent: `m_cg` loops a charged C-function call (`select("#")`) and `m_cgerr` loops `pcall(error, "collect")` (a protected call that raises each iteration); both end in `BudgetExceeded` at tick 0. `r_errmsg2` keeps `pcall(pinball.pulse_coil, s)` with its 60 000-byte string and replaces `pcall(collectgarbage, s)` by `pcall(error, s, 2)`: level 2 makes `error` prepend the position of the caller of `pcall`, so Lua builds a new error message of more than 60 000 bytes each iteration. No script is retired.

## Corpus run

No corpus runner is committed (the corpus is data). The 21 `RESULTS_engine_config.txt` lines marked `re-measured KP-139` come from this scratch test: save it as `crates/pin_script/tests/zz_corpus_run.rs`, run it, and delete it (do not commit it). `CORPUS_FILES=a.lua,b.lua` limits the files, `CORPUS_DIR` points at a directory of probe copies, `CORPUS_VERBOSE=1` prints `used_memory()` per tick, and the `calibrate` test prints the heap per filling tick.

```
cargo test --release -p pin_script --test zz_corpus_run -- --nocapture
```

```rust
//! Scratch corpus runner (not committed): `cargo test --release -p pin_script --test zz_corpus_run -- --nocapture`
use pin_core::ids::{CoilId, LampId, PersistKey, SwitchId};
use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32, SeedableRng, TableScriptBackend};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use std::time::{Duration, Instant};

fn names() -> NameTables {
    NameTables {
        switches: vec![
            ("left_sling".into(), SwitchId(4)),
            ("start".into(), SwitchId(9)),
        ],
        coils: vec![("sling".into(), CoilId(2)), ("trough".into(), CoilId(7))],
        lamps: vec![("shoot_again".into(), LampId(5))],
        persist: vec![("high_score".into(), PersistKey(3))],
        ..NameTables::default()
    }
}

struct Host {
    view: HostView,
    rng: Pcg32,
    cmd: HostCommandQueue,
}

impl Host {
    fn new(seed: u64) -> Self {
        Self {
            view: HostView::default(),
            rng: Pcg32::seed_from_u64(seed),
            cmd: HostCommandQueue::default(),
        }
    }
    fn tick(&mut self, b: &mut dyn TableScriptBackend) {
        self.cmd.clear();
        let mut ctx = HostCtx {
            view: &self.view,
            rng: &mut self.rng,
            cmd: &mut self.cmd,
        };
        b.on_tick(&mut ctx);
        self.view.tick += 1;
    }
}

fn run_src(name: &str, src: &str, verbose: bool) -> String {
    let mut b = match LuaScriptBackend::new(src.as_bytes(), &names(), LuaConfig::engine()) {
        Ok(b) => b,
        Err(e) => {
            let m: String = format!("{e:?}").chars().take(60).collect();
            return format!("{name:<22} rc=0 NEW ERR {m} | ");
        }
    };
    let mut h = Host::new(0);
    let (mut max, mut slow, mut fault) = (Duration::ZERO, 0, None);
    for t in 0..600 {
        let s = Instant::now();
        h.tick(&mut b);
        let d = s.elapsed();
        if verbose {
            println!(
                "  {name} tick {t} used_memory {} took {d:?}",
                b.used_memory()
            );
        }
        max = max.max(d);
        if d >= Duration::from_millis(8) {
            slow += 1;
        }
        if b.is_faulted() {
            fault = Some((
                t,
                d,
                format!(
                    "{:?}",
                    b.last_error().map(|e| match e {
                        pin_core::ScriptError::BudgetExceeded => "BudgetExceeded".to_string(),
                        pin_core::ScriptError::MemoryLimit => "MemoryLimit".to_string(),
                        o => format!("{o:?}"),
                    })
                ),
            ));
            break;
        }
    }
    let f = fault.is_some();
    let tail = match fault {
        Some((t, d, e)) => format!("FAULT at tick {t} after {d:?}: {e}"),
        None => String::new(),
    };
    format!(
        "{name:<22} rc=0 max tick {max:?} slow(>=8ms)={slow} faulted={f} faults={} | {tail}",
        f as u32
    )
}

#[test]
fn corpus_run() {
    let dir = std::env::var("CORPUS_DIR")
        .unwrap_or_else(|_| format!("{}/tests/attack_corpus", env!("CARGO_MANIFEST_DIR")));
    let only = std::env::var("CORPUS_FILES").ok();
    let verbose = std::env::var("CORPUS_VERBOSE").is_ok();
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "lua"))
        .collect();
    files.sort();
    for p in files {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if let Some(o) = &only {
            if !o.split(',').any(|x| x == name) {
                continue;
            }
        }
        let src = std::fs::read_to_string(&p).unwrap();
        println!("{}", run_src(&name, &src, verbose));
    }
}

#[test]
fn calibrate() {
    for (label, body, per) in [
        ("{i}", "keep[n] = {i}", 3000),
        ("{}", "keep[n] = {}", 3000),
        ("{i}x6000", "keep[n] = {i}", 6000),
    ] {
        let src = format!(
            "keep = {{}} n = 0 local P = string.rep('x', 1000) local T = {{}} for i = 1, 64 do T[i] = P end function on_tick() for i = 1, {per} do n = n + 1 {body} end end"
        );
        let mut b = LuaScriptBackend::new(src.as_bytes(), &names(), LuaConfig::engine()).unwrap();
        let mut h = Host::new(0);
        for t in 0..12 {
            h.tick(&mut b);
            println!(
                "CAL {label} tick {t} n={} used={} fault={}",
                (t + 1) * per,
                b.used_memory(),
                b.is_faulted()
            );
            if b.is_faulted() {
                break;
            }
        }
    }
}
```
