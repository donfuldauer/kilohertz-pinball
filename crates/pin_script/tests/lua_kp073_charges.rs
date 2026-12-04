#![cfg(feature = "lua")]
//! KP-073 (#167), REQ-WEB-005 (SPEC §4 Phase 9), SPEC §3.4: KHZ 30, 32 and 36
//! change how numbers become text, how hex numerals are read and which library
//! computes the transcendental functions, but not what any of it costs. The
//! budget charges of patch 15 (number -> string: 256 for a float, 16 for an
//! integer) and patch 5 (`string.format`: 256 per `%a %e %f %g`) must be the
//! same as before the change. For each operation the test finds the largest
//! loop count `N` whose single `on_tick` does not fault under
//! `LuaConfig::engine()` and asserts the value measured on the tree BEFORE
//! KHZ 30/32/36 were applied (main at 8c26080, x86_64-linux).

use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32, SeedableRng, TableScriptBackend};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};

/// Upper end of the doubling search (2^24).
const LIMIT: u64 = 1 << 24;

/// Name, loop body (uses the local `N`), and `n_max` measured before the change.
const OPS: [(&str, &str, u64); 17] = [
    (
        "tostring_float",
        "for i=1,N do local r=tostring(1.5) end",
        343,
    ),
    (
        "tostring_int",
        "for i=1,N do local r=tostring(15) end",
        2781,
    ),
    (
        "tostring_nan",
        "local x=0/0 for i=1,N do local r=tostring(x) end",
        343,
    ),
    (
        "concat_float",
        "local x=1.5 for i=1,N do local r=x..'' end",
        386,
    ),
    (
        "format_a",
        "for i=1,N do local r=string.format('%a', 1.5) end",
        340,
    ),
    (
        "format_dot3a",
        "for i=1,N do local r=string.format('%.3a', 5e-324) end",
        339,
    ),
    (
        "format_f",
        "for i=1,N do local r=string.format('%f', 1.5) end",
        340,
    ),
    (
        "format_g_nan",
        "local x=0/0 for i=1,N do local r=string.format('%g', x) end",
        340,
    ),
    (
        "tonumber_hex",
        "for i=1,N do local r=tonumber('0x1.8p0') end",
        1709,
    ),
    ("math_sin", "for i=1,N do local r=math.sin(0.5) end", 2718),
    (
        "math_log10",
        "for i=1,N do local r=math.log(0.5, 10) end",
        2656,
    ),
    ("pow", "local x=1.5 for i=1,N do local r=x^0.5 end", 50496),
    (
        "format_a_str",
        "for i=1,N do local r=string.format('%a', '1.5') end",
        322,
    ),
    (
        "format_e_str",
        "for i=1,N do local r=string.format('%e', '1.5') end",
        322,
    ),
    (
        "format_q_float",
        "for i=1,N do local r=string.format('%q', 1.5) end",
        340,
    ),
    (
        "concat_nan",
        "local x=-(0/0) for i=1,N do local r=x..'' end",
        386,
    ),
    ("loop_only", "for i=1,N do local r=i end", 50496),
];

/// Runs `function on_tick() local N=<n> <body> end` once on a fresh engine
/// backend; returns whether the callback faulted.
fn faults(body: &str, n: u64) -> bool {
    let src = format!("function on_tick() local N={n} {body} end");
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
        .expect("the probe script must load");
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(1);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    b.is_faulted()
}

/// Largest `n` in `0..=LIMIT` for which `body` does not fault.
fn n_max(body: &str) -> u64 {
    if faults(body, 1) {
        return 0;
    }
    let mut ok = 1;
    let mut bad = 0;
    while ok < LIMIT {
        let next = ok * 2;
        if faults(body, next) {
            bad = next;
            break;
        }
        ok = next;
    }
    if bad == 0 {
        return ok;
    }
    while bad - ok > 1 {
        let mid = ok + (bad - ok) / 2;
        if faults(body, mid) {
            bad = mid;
        } else {
            ok = mid;
        }
    }
    ok
}

/// REQ-WEB-005, KHZ patches 5 and 15: the budget edge of each number <-> text
/// and math operation equals the value measured before KHZ 30/32/36.
#[test]
fn req_web_005_kp073_charges_are_unchanged() {
    let mut mismatches = Vec::new();
    for (name, body, want) in OPS {
        let got = n_max(body);
        println!("{name} n_max={got}");
        if got != want {
            mismatches.push(format!("{name}: n_max={got}, before the change {want}"));
        }
    }
    assert!(mismatches.is_empty(), "charges changed: {mismatches:?}");
}
