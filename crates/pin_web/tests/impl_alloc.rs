//! #177 KP-083 implementer test: 0 heap allocations in `step_1ms` over
//! 60 000 ticks per included table with the Lua and the wasmi backend
//! (REQ-WEB-003, R4, D5), natively with `pin_sim`'s counting allocator
//! installed. The Lua VM's own arena is exempt exactly as
//! `ExternalScript::alloc_exempt` encodes it.

mod impl_support;

use impl_support::{on_big_stack, table};
use pin_web::engine::RulesKind;
use pin_web::fixtures::{self, Table};
use pin_web::headless::{self, ParsedRecording, Player, RecordingKind};

#[global_allocator]
static GLOBAL: pin_sim::alloc_guard::CountingAlloc = pin_sim::alloc_guard::CountingAlloc;

fn check_table(t: Table) {
    assert!(pin_sim::alloc_guard::is_installed());
    let b = table(t);
    let name = format!("{}_bot60", t.name());
    let rec = fixtures::committed_recording(&name).expect("recording");
    for backend in [RulesKind::Lua, RulesKind::Wasm] {
        let line = headless::alloc_check(b.zip(backend), &rec, RecordingKind::Game)
            .unwrap_or_else(|e| panic!("{name} {}: {e}", backend.name()));
        assert_eq!(line, "ticks=60000 allocs=0", "{name} {}", backend.name());
    }
}

/// REQ-WEB-003, R4: Apex Circuit, both backends.
#[test]
fn apex_circuit_step_1ms_allocates_nothing_req_web_003() {
    on_big_stack(|| check_table(Table::ApexCircuit));
}

/// REQ-WEB-003, R4: Sky Deck, both backends.
#[test]
fn sky_deck_step_1ms_allocates_nothing_req_web_003() {
    on_big_stack(|| check_table(Table::SkyDeck));
}

/// REQ-WEB-003, R4: Feature Lab, both backends.
#[test]
fn feature_lab_step_1ms_allocates_nothing_req_web_003() {
    on_big_stack(|| check_table(Table::FeatureLab));
}

/// R4: the guard sees allocations: a tick of a script that builds a table
/// is counted only as exempt Lua arena allocations, and the guard itself
/// is live (`assert_no_alloc` around each `Player::step`, pattern input).
#[test]
fn guard_wraps_each_step_r4() {
    on_big_stack(|| {
        let b = table(Table::ApexCircuit);
        let rec = fixtures::committed_recording("apex_circuit_pat60").expect("recording");
        let parsed = ParsedRecording::parse(&rec, RecordingKind::Input).expect("parse");
        let mut e =
            pin_web::loader::load_bundle_with(b.lua_zip.clone(), parsed.config()).expect("load");
        let sim = e.sim_mut();
        let mut p = Player::new(&parsed);
        for _ in 0..5_000 {
            let t = p.prepare(sim).expect("prepare");
            pin_sim::alloc_guard::assert_no_alloc("step_1ms", || p.step(sim, t));
        }
        let ((), n) = pin_sim::alloc_guard::count_allocs(|| drop(vec![0u8; 16]));
        assert_eq!(n, 1, "the guard counts");
    });
}
