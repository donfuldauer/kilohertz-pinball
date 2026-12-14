//! #171 KP-077 spec tests: the instrumented module's fuel equals native
//! wasmtime's, callback by callback, over the three production rules
//! modules (REQ-WEB-006, SPEC 3.4, D10).
//!
//! For each committed `tables/{apex_circuit,sky_deck,feature_lab}/rules.wasm`
//! the original module runs on wasmtime with its own fuel and the module
//! from `instrument(bytes, &Config::engine(100_000))` runs unmetered, both
//! against the same deterministic host stub (`spec_instr_support`). The
//! callbacks are `on_init` and then seeded game-like traffic: every tick an
//! `on_tick` and 0-3 `on_switch_edge` calls, half of them on the table's
//! switch numbers (read from `table.toml`), the rest anywhere in 0..=255.
//! For every callback: the same outcome (neither traps), exactly the same
//! fuel used and the same host-call log (so the same path ran); memory is
//! compared every 1 000 ticks and at the end.
//!
//! The traffic is synthetic rather than the app's recorded games:
//! DECISIONS "#171 KP-077 — recorded-game traffic in spec_instr_fuel_exact".

mod spec_instr_support;

use pin_core::{Pcg32, Rng, SeedableRng};
use spec_instr_support::{BUDGET, Cb, Harness, Outcome};
use std::path::PathBuf;

/// The production tables with a committed `rules.wasm`.
const TABLES: [&str; 3] = ["apex_circuit", "sky_deck", "feature_lab"];

/// Traffic seeds (at least three).
const SEEDS: [u64; 3] = [1, 0x5eed_0171, 0xdead_beef_cafe];

/// Ticks of traffic per (table, seed).
const TICKS: i64 = 20_000;

fn table_dir(table: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(table)
}

/// `(name, number)` of every `[[switches]]` entry of the table's
/// `table.toml` (a line scan: `id = "..."` and `number = N`).
fn switch_list(table: &str) -> Vec<(Vec<u8>, i32)> {
    let text = std::fs::read_to_string(table_dir(table).join("table.toml")).expect("table.toml");
    let mut out = Vec::new();
    let (mut in_switch, mut name, mut number) = (false, None::<String>, None::<i32>);
    let mut flush = |name: &mut Option<String>, number: &mut Option<i32>| {
        if let (Some(n), Some(k)) = (name.take(), number.take()) {
            out.push((n.into_bytes(), k));
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            flush(&mut name, &mut number);
            in_switch = line == "[[switches]]";
            continue;
        }
        if !in_switch {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "id" => name = Some(v.trim().trim_matches('"').to_owned()),
            "number" => number = v.trim().parse().ok(),
            _ => {}
        }
    }
    flush(&mut name, &mut number);
    out
}

/// Per (table, seed) statistics.
#[derive(Debug, Default)]
struct Stats {
    callbacks: u64,
    total: u64,
    max: u64,
}

/// Runs `cb` on both harnesses and asserts identical outcome, fuel and
/// host-call log; returns the fuel used.
fn both(nat: &mut Harness, ins: &mut Harness, cb: Cb, at: &str) -> u64 {
    let a = nat.call(cb);
    let b = ins.call(cb);
    let used = match (&a, &b) {
        (Outcome::Ok(x), Outcome::Ok(y)) => {
            assert_eq!(
                y, x,
                "REQ-WEB-006 {at} {cb:?}: instrumented fuel used {y} != wasmtime {x}"
            );
            *x
        }
        _ => panic!(
            "REQ-WEB-006 {at} {cb:?}: callback did not return: native {a:?}, instrumented {b:?}"
        ),
    };
    let (la, lb) = (nat.take_log(), ins.take_log());
    assert_eq!(la, lb, "REQ-WEB-006 {at} {cb:?}: host-call logs differ");
    used
}

fn run(table: &str, seed: u64) -> Stats {
    let bin = std::fs::read(table_dir(table).join("rules.wasm")).expect("rules.wasm");
    let switches = switch_list(table);
    assert!(
        !switches.is_empty(),
        "{table}: no [[switches]] in table.toml"
    );
    let (mut nat, mut ins) = Harness::pair(&bin, seed, &switches);
    assert!(!nat.is_instrumented() && ins.is_instrumented());
    let mut st = Stats::default();
    let note = |u: u64, st: &mut Stats| {
        st.callbacks += 1;
        st.total += u;
        st.max = st.max.max(u);
    };
    let at = |t: i64| format!("{table} seed {seed:#x} tick {t}");
    let u = both(&mut nat, &mut ins, Cb::Init, &at(0));
    note(u, &mut st);
    let numbers: Vec<i32> = switches.iter().map(|s| s.1).collect();
    let mut traffic = Pcg32::seed_from_u64(seed ^ 0x0171_0171_0171_0171);
    let mut closed = [false; 256];
    for t in 1..=TICKS {
        nat.set_tick(t);
        ins.set_tick(t);
        for _ in 0..traffic.next_u32() % 4 {
            let r = traffic.next_u32();
            let id = if r & 1 == 0 {
                numbers[(r >> 1) as usize % numbers.len()]
            } else {
                ((r >> 1) & 0xff) as i32
            };
            let slot = (id & 0xff) as usize;
            // Mostly alternating edges; one in eight repeats the last one.
            if (r >> 9) & 7 != 0 {
                closed[slot] = !closed[slot];
            }
            let u = both(
                &mut nat,
                &mut ins,
                Cb::Edge(id, i32::from(closed[slot])),
                &at(t),
            );
            note(u, &mut st);
        }
        let u = both(&mut nat, &mut ins, Cb::Tick, &at(t));
        note(u, &mut st);
        if t % 1_000 == 0 || t == TICKS {
            assert_eq!(
                nat.memory_digest(),
                ins.memory_digest(),
                "REQ-WEB-006 {}: guest memory differs",
                at(t)
            );
        }
    }
    st
}

fn check(table: &str) {
    for seed in SEEDS {
        let st = run(table, seed);
        assert!(
            st.callbacks > TICKS as u64,
            "{table} seed {seed:#x}: {st:?}"
        );
        assert!(st.total > 0, "{table} seed {seed:#x}: no fuel used: {st:?}");
        assert!(
            st.max < BUDGET,
            "{table} seed {seed:#x}: a callback used the whole budget: {st:?}"
        );
    }
}

/// REQ-WEB-006, SPEC 3.4, D10: every callback of `apex_circuit`'s rules
/// module uses exactly the same fuel instrumented as on native wasmtime.
#[test]
fn apex_circuit_instrumented_fuel_equals_wasmtime_req_web_006() {
    check("apex_circuit");
}

/// REQ-WEB-006, SPEC 3.4, D10: as above for `sky_deck`.
#[test]
fn sky_deck_instrumented_fuel_equals_wasmtime_req_web_006() {
    check("sky_deck");
}

/// REQ-WEB-006, SPEC 3.4, D10: as above for `feature_lab`.
#[test]
fn feature_lab_instrumented_fuel_equals_wasmtime_req_web_006() {
    check("feature_lab");
}

/// REQ-WEB-006: the `table.toml` switch scan finds the tables' switches
/// (the traffic's game-like half depends on it).
#[test]
fn switch_lists_are_read_req_web_006() {
    for t in TABLES {
        let s = switch_list(t);
        assert!(s.len() >= 4, "{t}: {s:?}");
        assert!(
            s.iter()
                .all(|(n, k)| !n.is_empty() && (0..=65_535).contains(k))
        );
    }
}
