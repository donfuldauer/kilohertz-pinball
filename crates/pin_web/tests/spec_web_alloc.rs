//! #177 KP-083 Independent Tester: REQ-WEB-003, R4, D5. Through the public
//! `pin_web` loader and engine path (`headless::load_for`, the per-tick
//! `headless::Player`), every `step_1ms` of a 60 000-tick bot game makes 0
//! heap allocations, for each included table with `rules.lua` (the Lua VM's
//! capped arena is exempt exactly where `ExternalScript::alloc_exempt` says
//! so, through `pin_sim`'s guard) and with `rules.wasm` on wasmi; and
//! `headless::alloc_check` reports `allocs=0` for the same runs.

#[path = "spec_fixtures/support.rs"]
mod support;

use pin_sim::alloc_guard::{CountingAlloc, count_allocs, is_installed};
use pin_web::headless::{Player, alloc_check, load_for};
use support::*;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Steps `rec` through the engine with every step inside the guard;
/// returns (ticks stepped, allocations, first allocating tick).
fn guarded_run(zip: &[u8], rec: &[u8], kind: Kind) -> (u64, u64, Option<u64>) {
    let (parsed, mut engine) = load_for(zip, rec, kind.web()).expect("load_for");
    let mut player = Player::new(&parsed);
    let (mut ticks, mut allocs, mut first) = (0u64, 0u64, None);
    while !player.done(engine.sim()) {
        let t = player.prepare(engine.sim_mut()).expect("prepare");
        let ((), n) = count_allocs(|| player.step(engine.sim_mut(), t));
        if n > 0 && first.is_none() {
            first = Some(t);
        }
        allocs += n;
        ticks += 1;
    }
    assert_eq!(engine.sim().tick(), ticks, "the engine stepped every tick");
    (ticks, allocs, first)
}

/// The guard is really installed and counts (self-check: a vacuous guard
/// would pass every test below).
#[test]
fn r4_guard_is_installed_and_counts() {
    assert!(is_installed());
    let ((), n) = count_allocs(|| drop(std::hint::black_box(vec![1u8; 64])));
    assert!(n >= 1, "an allocation inside the guard is counted");
}

/// REQ-WEB-003, R4: 0 allocations in `step_1ms` over 60 000 ticks of a bot
/// game, per included table, with the Lua and the wasmi backend.
#[test]
fn req_web_003_zero_allocations_per_step_60000_ticks_every_table_both_backends() {
    big_stack(|| {
        for table in TABLES {
            let rec = bot_recording(table, 60_000, SEED + 20);
            for rules in Rules::BOTH {
                let zip = &bundle(table, rules).zip;
                let (ticks, allocs, first) = guarded_run(zip, &rec, Kind::Game);
                assert_eq!(ticks, 60_000, "{table}/{}", rules.name());
                assert_eq!(
                    allocs,
                    0,
                    "REQ-WEB-003 {table}/{}: {allocs} allocation(s) inside step_1ms, first at \
                     tick {first:?}",
                    rules.name()
                );
                let line = alloc_check(zip, &rec, Kind::Game.web()).expect("alloc_check");
                assert_eq!(line, "ticks=60000 allocs=0", "{table}/{}", rules.name());
            }
        }
    });
}

/// REQ-WEB-003, R4: the same for input recordings and the multiball
/// recording (input ingestion and 8 more balls).
#[test]
fn req_web_003_zero_allocations_input_and_multiball() {
    big_stack(|| {
        for table in TABLES {
            let inp = input_recording(table, 20_000, SEED + 21);
            let mb = mb8(table, 8_000, SEED + 22);
            for rules in Rules::BOTH {
                let zip = &bundle(table, rules).zip;
                for (what, rec, kind) in [("input", &inp, Kind::Input), ("mb8", &mb, Kind::Game)] {
                    let (ticks, allocs, first) = guarded_run(zip, rec, kind);
                    assert_eq!(ticks, ticks_of(rec));
                    assert_eq!(
                        allocs,
                        0,
                        "REQ-WEB-003 {table}/{}/{what}: first allocating tick {first:?}",
                        rules.name()
                    );
                    let line = alloc_check(zip, rec, kind.web()).expect("alloc_check");
                    assert_eq!(line, format!("ticks={ticks} allocs=0"));
                }
            }
        }
    });
}
