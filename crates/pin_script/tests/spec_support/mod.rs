//! Shared harness for the black-box spec tests of subphase 4.2.
//!
//! Everything here goes through the fixed public API only: `NameTables`,
//! `lua::{LuaConfig, LuaScriptBackend}` and the `pin_core` scripting contract.
#![allow(dead_code)]

use pin_core::{
    CoilId, DispenserId, DiverterId, FlipperId, HostCommandQueue, HostCtx, HostView, LampId,
    MagnetId, Pcg32, PersistKey, ProfileId, SceneId, SeedableRng, SoundId, SwitchEdge, SwitchId,
    TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};

/// The world a backend sees: view, seeded generator and command queue.
pub struct Host {
    pub view: HostView,
    pub rng: Pcg32,
    pub cmd: HostCommandQueue,
}

impl Host {
    pub fn new(seed: u64) -> Self {
        Self {
            view: HostView::default(),
            rng: Pcg32::seed_from_u64(seed),
            cmd: HostCommandQueue::default(),
        }
    }

    pub fn ctx(&mut self) -> HostCtx<'_> {
        HostCtx {
            view: &self.view,
            rng: &mut self.rng,
            cmd: &mut self.cmd,
        }
    }

    /// Calls `on_init` without clearing the queue first.
    pub fn init(&mut self, b: &mut dyn TableScriptBackend) {
        b.on_init(&mut self.ctx());
    }

    /// Clears the queue (as the sim does every tick), advances time, calls `on_tick`.
    pub fn tick(&mut self, b: &mut dyn TableScriptBackend) {
        self.cmd.clear();
        self.view.tick += 1;
        b.on_tick(&mut self.ctx());
    }

    /// Clears the queue, updates the switch bitset and delivers the edge.
    pub fn edge(&mut self, b: &mut dyn TableScriptBackend, switch: u16, closed: bool) {
        self.cmd.clear();
        self.view.set_switch(SwitchId(switch), closed);
        let edge = if closed {
            SwitchEdge::Closed
        } else {
            SwitchEdge::Opened
        };
        b.on_switch_edge(SwitchId(switch), edge, &mut self.ctx());
    }

    /// Delivers a closing edge for `switch` without touching the bitset: used
    /// by fixtures that dispatch test cases on the switch id.
    pub fn case(&mut self, b: &mut dyn TableScriptBackend, switch: u16) {
        self.cmd.clear();
        b.on_switch_edge(SwitchId(switch), SwitchEdge::Closed, &mut self.ctx());
    }
}

fn named<T>(items: &[(&str, u16)], make: impl Fn(u16) -> T) -> Vec<(String, T)> {
    items
        .iter()
        .map(|&(n, id)| (n.to_owned(), make(id)))
        .collect()
}

/// Name tables with distinctive, non-contiguous ids so mix-ups are visible.
pub fn names() -> NameTables {
    NameTables {
        switches: named(
            &[
                ("start", 0),
                ("left_sling", 7),
                ("right_sling", 8),
                ("trough_1", 20),
                ("spinner", 63),
                ("far", 255),
            ],
            SwitchId,
        ),
        coils: named(
            &[("trough_eject", 1), ("left_sling", 3), ("knocker", 31)],
            CoilId,
        ),
        lamps: named(&[("shoot_again", 2), ("jackpot", 200)], LampId),
        magnets: named(&[("center", 4)], MagnetId),
        diverters: named(&[("ramp_gate", 5)], DiverterId),
        flippers: named(&[("left", 0), ("right", 1), ("upper", 6)], FlipperId),
        dispensers: named(&[("trough", 9)], DispenserId),
        profiles: named(&[("steel", 0), ("ceramic", 11)], ProfileId),
        sounds: named(&[("bell", 12), ("drain", 13)], SoundId),
        scenes: named(&[("attract", 14), ("multiball", 15)], SceneId),
        persist: named(
            &[("high_score_1", 0), ("credits", 16), ("last", 63)],
            PersistKey,
        ),
    }
}

pub fn cfg(memory_limit_bytes: usize, instruction_budget: u32) -> LuaConfig {
    LuaConfig {
        memory_limit_bytes,
        instruction_budget,
    }
}

/// Builds a backend with the shared name tables and default limits; panics on error.
pub fn backend(source: &[u8]) -> LuaScriptBackend {
    backend_with(source, LuaConfig::default())
}

pub fn backend_with(source: &[u8], cfg: LuaConfig) -> LuaScriptBackend {
    match LuaScriptBackend::new(source, &names(), cfg) {
        Ok(b) => b,
        Err(e) => panic!("fixture failed to load: {e}"),
    }
}

/// Lamp intensities as a `lamp id -> value` lookup (last write wins).
pub fn lamp(cmd: &HostCommandQueue, id: u16) -> Option<f32> {
    cmd.lamps
        .iter()
        .rev()
        .find(|(l, _)| *l == LampId(id))
        .map(|&(_, v)| v)
}

/// Persist writes as a `key -> value` lookup (last write wins).
pub fn persisted(cmd: &HostCommandQueue, key: u16) -> Option<i64> {
    cmd.persist_writes
        .iter()
        .rev()
        .find(|(k, _)| *k == PersistKey(key))
        .map(|&(_, v)| v)
}

/// The score reported for 0-based `player` (last write wins).
pub fn score(cmd: &HostCommandQueue, player: u8) -> Option<i64> {
    cmd.scores
        .iter()
        .rev()
        .find(|(p, _)| *p == player)
        .map(|&(_, v)| v)
}

/// FNV-1a 64 of `bytes` (the spike's `pin_sim::hash::Fnv64`: offset basis
/// `0xcbf2_9ce4_8422_2325`, prime `0x0000_0100_0000_01b3`). Added for #168
/// KP-074 (`spec_lua_platform`, `spec_lua_corpus`).
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    fnv1a64_extend(0xcbf2_9ce4_8422_2325, bytes)
}

/// Continues an FNV-1a 64 hash `h` over `bytes`.
pub fn fnv1a64_extend(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Appends the byte encoding of `q` used by the web spikes' command digests
/// (`s1_harness::io::encode_queue` of the S1 tooling patch, ported verbatim
/// in behaviour): every list as a `u16` length then its items, little-endian,
/// `f32` as bits. Added for #168 KP-074.
pub fn encode_queue(q: &HostCommandQueue, out: &mut Vec<u8>) {
    fn n(out: &mut Vec<u8>, len: usize) {
        let len = u16::try_from(len).unwrap_or(u16::MAX);
        out.extend_from_slice(&len.to_le_bytes());
    }
    fn u16v(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn f(out: &mut Vec<u8>, v: f32) {
        out.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    n(out, q.coil_pulses.len());
    for &(c, ms) in &q.coil_pulses {
        u16v(out, c.0);
        u16v(out, ms);
    }
    n(out, q.coil_holds.len());
    for &(c, on) in &q.coil_holds {
        u16v(out, c.0);
        out.push(u8::from(on));
    }
    n(out, q.magnets.len());
    for &(m, p) in &q.magnets {
        u16v(out, m.0);
        f(out, p);
    }
    n(out, q.zippers.len());
    for &(z, on) in &q.zippers {
        u16v(out, z.0);
        out.push(u8::from(on));
    }
    n(out, q.diverters.len());
    for &(d, on) in &q.diverters {
        u16v(out, d.0);
        out.push(u8::from(on));
    }
    n(out, q.ball_spawns.len());
    for &(d, p) in &q.ball_spawns {
        u16v(out, d.0);
        u16v(out, p.0);
    }
    n(out, q.lamps.len());
    for &(l, i) in &q.lamps {
        u16v(out, l.0);
        f(out, i);
    }
    match q.gi_tint {
        Some(t) => {
            out.push(1);
            for v in t {
                f(out, v);
            }
        }
        None => out.push(0),
    }
    n(out, q.scores.len());
    for &(p, s) in &q.scores {
        out.push(p);
        out.extend_from_slice(&s.to_le_bytes());
    }
    n(out, q.display_scenes.len());
    for s in &q.display_scenes {
        u16v(out, s.0);
    }
    n(out, q.sounds.len());
    for &(s, g) in &q.sounds {
        u16v(out, s.0);
        f(out, g);
    }
    n(out, q.persist_writes.len());
    for &(k, v) in &q.persist_writes {
        u16v(out, k.0);
        out.extend_from_slice(&v.to_le_bytes());
    }
}

/// Run-length compresses comma-free event tokens the way the web spikes'
/// harnesses print them: `ok,ok,ok,M` becomes `ok*3,M`. Added for #168 KP-074.
pub fn compress_events<S: AsRef<str>>(events: &[S]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < events.len() {
        let mut j = i;
        while j < events.len() && events[j].as_ref() == events[i].as_ref() {
            j += 1;
        }
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(events[i].as_ref());
        if j - i > 1 {
            out.push('*');
            out.push_str(&(j - i).to_string());
        }
        i = j;
    }
    out
}
