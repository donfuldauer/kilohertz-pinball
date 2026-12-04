#![cfg(feature = "lua")]
//! KP-072 (#166) black-box spec test, REQ-WEB-005: the `luaL_Buffer` growth
//! charge (KHZ patch 20, new size / 64) must be platform independent, which
//! needs `LUAL_BUFFERSIZE` = 1024 on every target. Two behaviours whose budget
//! edge depends on that charge are pinned to the native reference: a
//! `table.concat` of a 700-byte string (its result outgrows the initial
//! buffer) and `string.rep('y', 900)`.

use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32, SeedableRng, TableScriptBackend};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};

/// Runs `body` in a loop of `n` iterations inside one `on_tick` under
/// `LuaConfig::engine()`; returns whether the callback faulted (budget).
fn faults_after(setup: &str, body: &str, n: u64) -> bool {
    let src = format!("function on_tick() {setup} for i=1,{n} do {body} end end");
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
    let faulted = b.is_faulted();
    assert_eq!(b.fault_count(), u32::from(faulted), "one fault at most");
    faulted
}

/// REQ-WEB-005: `table.concat` of a 700-byte string runs 2091 iterations and
/// faults (budget exceeded) at 2092.
#[test]
fn req_web_005_table_concat_700_faults_between_2091_and_2092() {
    let setup = "local s=string.rep('x',700) local t={s}";
    let body = "local r=table.concat(t)";
    assert!(!faults_after(setup, body, 2091), "2091 iterations must fit");
    assert!(
        faults_after(setup, body, 2092),
        "2092 iterations must fault"
    );
}

/// REQ-WEB-005: `string.rep('y', 900)` runs 1483 iterations and faults at 1484.
#[test]
fn req_web_005_string_rep_900_faults_between_1483_and_1484() {
    let body = "local r=string.rep('y', 900)";
    assert!(!faults_after("", body, 1483), "1483 iterations must fit");
    assert!(faults_after("", body, 1484), "1484 iterations must fault");
}
