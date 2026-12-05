#![cfg(feature = "lua")]
//! KP-137 (#296) black-box spec test: D9 (determinism, amended) and
//! REQ-WEB-005 (Lua gives the same lines on every target). KHZ 37: the API
//! string cache behind `tostring`/`__name` is indexed by content, so budget
//! units and the accounted heap (`used_memory()`) must not depend on the order
//! in which the same set of strings was created.
//!
//! The probe builds `N` objects whose metatable `__name` has `L` bytes,
//! creates them in a chosen order (Forward, Reverse, Strided, or a fixed-seed
//! integer-LCG permutation computed inside the script), and folds the lengths
//! of `tostring` results into integer result slots. Every order runs the same
//! bytecode and the same number of instructions: all four permutations are
//! computed and one is selected, so only the creation order differs.
//!
//! The tests spawn no processes or threads, so they run unchanged on
//! wasm32-wasip1 under node:wasi with `--test-threads=1`.

mod spec_support;

use pin_script::lua::{LuaConfig, LuaScriptBackend};
use spec_support::{Host, cfg, names, persisted};
use std::hint::black_box;

/// Objects per probe.
const N: usize = 60;
/// Ticks run before the heap is compared.
const TICKS: usize = 5;

#[derive(Copy, Clone, Debug, PartialEq)]
enum Order {
    Forward = 1,
    Reverse = 2,
    Strided = 3,
    Lcg = 4,
}

const ORDERS: [Order; 4] = [Order::Forward, Order::Reverse, Order::Strided, Order::Lcg];

#[derive(Copy, Clone, Debug)]
enum Style {
    /// Names share their first bytes and differ only in the tail.
    Tail,
    /// Names differ in their first bytes.
    Head,
    /// Name `i` has `L + i` bytes (every object a different size class) and
    /// differs only in the tail.
    Mixed,
}

#[derive(Copy, Clone, Debug)]
enum Pass {
    /// Strided rounds over the objects (slot 0 fold, slot 1 count).
    Rounds,
    /// Two full passes over the objects (slots 0 and 1 fold, slot 2 count).
    Twice,
}

fn script(len: usize, style: Style, order: Order, n: usize, pass: Pass) -> String {
    let name = match style {
        Style::Tail => format!(
            "local t = string.format('%03d', i) local s = string.rep('N', {len}) .. t \
             return string.sub(s, #s - {len} + 1)"
        ),
        Style::Mixed => String::new(),
        Style::Head => format!(
            "local t = string.format('%03d', i) local s = t .. string.rep('N', {len}) \
             return string.sub(s, 1, {len})"
        ),
    };
    let name = if let Style::Mixed = style {
        format!("return string.rep('N', {len} - 3 + i) .. string.format('%03d', i)")
    } else {
        name
    };
    let body = match pass {
        Pass::Rounds => {
            r"
function on_tick()
  local h, c = 7, 0
  for r = 1, 6 do
    for i = 1, N, (r % 7) + 1 do
      h = (h * 131 + #tostring(objs[i])) % 2147483647
      c = c + 1
    end
  end
  pinball.persist_set(0, h)
  pinball.persist_set(1, c)
end"
        }
        Pass::Twice => {
            r"
function on_tick()
  local h1, h2, c, z = 7, 7, 0, 0
  -- filler: makes the tick, not the chunk, the larger budget consumer
  for k = 1, 6000 do z = z + k end
  for i = 1, N do h1 = (h1 * 131 + #tostring(objs[i])) % 2147483647 c = c + 1 end
  for i = 1, N do h2 = (h2 * 131 + #tostring(objs[i])) % 2147483647 c = c + 1 end
  pinball.persist_set(0, h1)
  pinball.persist_set(1, h2)
  pinball.persist_set(2, c + z - z)
end"
        }
    };
    format!(
        r"
local N = {n}
local ORD = {ord}
local function mkname(i) {name} end
{pre}
local function perms()
  local f, r, s, x = {{}}, {{}}, {{}}, {{}}
  for j = 1, N do f[j] = j r[j] = N + 1 - j s[j] = ((j - 1) * 7) % N + 1 x[j] = j end
  local seed = 12345
  for i = N, 2, -1 do
    seed = (seed * 1103515245 + 12345) % 2147483648
    local k = seed % i + 1
    x[i], x[k] = x[k], x[i]
  end
  return ({{f, r, s, x}})[ORD]
end
-- objs has the same array shape whatever order the objects are created in.
local objs = {{}}
for i = 1, N do objs[i] = false end
local PERM = perms()
for j = 1, N do
  local i = PERM[j]
  objs[i] = setmetatable({{}}, {{__name = {get}}})
end
PERM = nil
{body}",
        ord = order as u8,
        // Mixed names are built up front in index order: their temporaries
        // differ in size per object, so building them in creation order would
        // change garbage-collector timing (a legitimate heap difference that
        // is not the string cache). Only the objects' creation order varies.
        pre = if let Style::Mixed = style {
            "local NM = {} for i = 1, N do NM[i] = mkname(i) end"
        } else {
            ""
        },
        get = if let Style::Mixed = style {
            "NM[i]"
        } else {
            "mkname(i)"
        },
    )
}

/// Rust-side heap noise: assorted live boxes of varying sizes, some freed.
fn heap_noise(seed: u64, count: usize) -> Vec<Box<[u8]>> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut keep: Vec<Box<[u8]>> = Vec::new();
    for k in 0..count {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        keep.push(vec![(x & 0xff) as u8; 1 + (x % 3000) as usize].into_boxed_slice());
        if k % 3 == 2 {
            keep.remove((x % keep.len() as u64) as usize);
        }
    }
    keep
}

fn passes(src: &str, budget: u32, noise: u64) -> bool {
    let keep = heap_noise(noise, if noise == 0 { 0 } else { 97 });
    let ok = match LuaScriptBackend::new(src.as_bytes(), &names(), cfg(16 << 20, budget)) {
        Err(_) => false,
        Ok(mut b) => {
            let mut h = Host::new(7);
            h.tick(&mut b);
            !b.is_faulted()
        }
    };
    black_box(&keep);
    ok
}

/// Smallest `instruction_budget` under which the chunk and one tick do not fault.
fn units(src: &str, noise: u64) -> u32 {
    let (mut lo, mut hi) = (1u32, 4_000_000u32);
    assert!(passes(src, hi, noise), "probe faults even at budget {hi}");
    assert!(!passes(src, lo, noise), "probe passes at budget {lo}");
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if passes(src, mid, noise) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

#[derive(Debug, PartialEq)]
struct Report {
    units: u32,
    /// `used_memory()` after the chunk, then after each tick.
    mem: Vec<usize>,
    /// Result slots 0..3 after each tick.
    slots: Vec<[Option<i64>; 3]>,
}

fn report(src: &str, noise: u64) -> Report {
    let units = units(src, noise);
    let keep = heap_noise(noise ^ 0x55, if noise == 0 { 0 } else { 53 });
    let mut b = LuaScriptBackend::new(src.as_bytes(), &names(), LuaConfig::default())
        .unwrap_or_else(|e| panic!("{e}"));
    let mut mem = vec![b.used_memory()];
    let mut slots = Vec::new();
    let mut h = Host::new(7);
    for _ in 0..TICKS {
        h.tick(&mut b);
        slots.push([0, 1, 2].map(|k| persisted(&h.cmd, k)));
        mem.push(b.used_memory());
    }
    black_box(&keep);
    assert!(!b.is_faulted(), "probe faulted: {:?}", b.last_error());
    Report { units, mem, slots }
}

const LENGTHS: [usize; 12] = [1, 39, 40, 41, 45, 63, 64, 65, 100, 128, 500, 3000];

/// Compares one probe with the Forward reference and records every
/// difference in `fails` (so a single run lists every failing L and order).
fn compare(
    len: usize,
    style: Style,
    pass: Pass,
    order: Order,
    noise: u64,
    reference: &Report,
    fails: &mut Vec<String>,
) {
    let got = report(&script(len, style, order, N, pass), noise);
    let tag = format!("KHZ 37 L={len} {style:?} {pass:?} order={order:?} noise={noise}");
    if got.units != reference.units {
        fails.push(format!(
            "{tag}: units {} vs Forward {}",
            got.units, reference.units
        ));
    }
    if got.mem != reference.mem {
        fails.push(format!(
            "{tag}: used_memory {:?} vs Forward {:?}",
            got.mem, reference.mem
        ));
    }
    if got.slots != reference.slots {
        fails.push(format!(
            "{tag}: result slots {:?} vs Forward {:?}",
            got.slots, reference.slots
        ));
    }
}

fn assert_no_failures(fails: &[String]) {
    for f in fails {
        println!("FAIL {f}");
    }
    assert!(
        fails.is_empty(),
        "{} mismatches:\n{}",
        fails.len(),
        fails.join("\n")
    );
}

/// D9 / REQ-WEB-005 / KHZ 37: units, accounted heap after 5 ticks and the
/// folded result are the same in every creation order, for names on both
/// sides of the 40-byte short-string limit and the 64-byte cache prefix.
#[test]
fn creation_order_does_not_change_units_or_heap() {
    let mut fails = Vec::new();
    for len in LENGTHS {
        for style in [Style::Tail, Style::Head, Style::Mixed] {
            let fwd = report(&script(len, style, Order::Forward, N, Pass::Rounds), 0);
            println!(
                "L={len} {style:?} Forward units={} mem={:?}",
                fwd.units, fwd.mem
            );
            for order in &ORDERS[1..] {
                compare(len, style, Pass::Rounds, *order, 0, &fwd, &mut fails);
            }
        }
    }
    assert_no_failures(&fails);
}

/// D9 / KHZ 37: Forward and Reverse give the same units and heap with and
/// without Rust-heap noise around the state's construction.
#[test]
fn creation_order_independent_of_rust_heap_noise() {
    let mut fails = Vec::new();
    for len in [49usize, 64, 65, 3000] {
        for style in [Style::Tail, Style::Head, Style::Mixed] {
            let fwd = report(&script(len, style, Order::Forward, N, Pass::Rounds), 0);
            for noise in [1u64, 0xdead_beef, 77] {
                for order in [Order::Forward, Order::Reverse] {
                    compare(len, style, Pass::Rounds, order, noise, &fwd, &mut fails);
                }
            }
        }
    }
    assert_no_failures(&fails);
}

/// D9 / REQ-WEB-005 / KHZ 37: guards against vacuous equality.
#[test]
fn probe_is_meaningful() {
    let r49 = report(&script(49, Style::Tail, Order::Forward, N, Pass::Rounds), 0);
    let r45 = report(&script(45, Style::Tail, Order::Forward, N, Pass::Rounds), 0);
    let r3000 = report(
        &script(3000, Style::Tail, Order::Forward, N, Pass::Rounds),
        0,
    );
    let small = report(
        &script(49, Style::Tail, Order::Forward, 20, Pass::Rounds),
        0,
    );
    let fold = r49.slots[0][0];
    let count = r49.slots[0][1].expect("count slot written");
    assert!(
        fold.is_some_and(|v| v != 0),
        "L=49 fold slot must be nonzero, got {fold:?}"
    );
    assert!(
        count > N as i64,
        "L=49: tostring count {count} must exceed N={N}"
    );
    assert_ne!(
        fold, small.slots[0][0],
        "L=49: fold slot must depend on N (N={N}: {fold:?}, N=20: {:?})",
        small.slots[0][0]
    );
    assert!(
        r3000.units > r45.units + 1000,
        "KHZ 37: units L=3000 {} must exceed units L=45 {} by more than 1000",
        r3000.units,
        r45.units
    );
}

/// KHZ 37: in one state, `tostring` of the same named objects twice in a tick
/// costs the same whichever order the objects were created in (the second
/// pass hits the cache).
#[test]
fn same_names_twice_in_one_state_hit_the_cache_independent_of_order() {
    let mut fails = Vec::new();
    for len in [49usize, 64, 65, 3000] {
        for style in [Style::Tail, Style::Head, Style::Mixed] {
            let fwd = report(&script(len, style, Order::Forward, N, Pass::Twice), 0);
            for order in &ORDERS[1..] {
                compare(len, style, Pass::Twice, *order, 0, &fwd, &mut fails);
            }
        }
    }
    assert_no_failures(&fails);
    // The tick (not the chunk) sets these units: long names are charged on
    // their first (miss) pass, so 3000-byte names cost more than 45-byte ones.
    let long = units(
        &script(3000, Style::Head, Order::Forward, N, Pass::Twice),
        0,
    );
    let short = units(&script(45, Style::Head, Order::Forward, N, Pass::Twice), 0);
    println!("Twice units L=3000 {long}, L=45 {short}");
    assert!(
        long > short + 1000,
        "KHZ 37: two-pass units L=3000 {long} vs L=45 {short}"
    );
}
