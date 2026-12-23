//! Headless replay: the same Rust code
//! natively (`pin_web_headless`, the tests) and inside the wasm32 module
//! (the Node parity check).
//!
//! [`replay`] loads a bundle with the web limits ([`crate::loader`]) and the
//! recording's seed and session, then steps the simulation through a recording and
//! emits one [`TickDigest`] for tick 0 (after the load) and one after each
//! tick through the recording's last tick: [`Simulation::state_hash`],
//! [`ext_hash`] and [`queue_hash`] of the command queue applied at that
//! tick. [`format_digests`] is the text both sides compare line by line.
//!
//! Recordings ([`RecordingKind`]) are the production formats of
//! `pin_sim::replay`: a recorded bot game ([`GameRecording`], the
//! operations applied between ticks) or an input-event [`Recording`]. Either
//! may start with a [`SpawnPrelude`] block (balls put on the table through
//! the simulation's spawn API before given ticks), which is how the
//! multiball fixture puts 8 balls in play: neither production format can.
//!
//! The replay does not compare the recording's table hash with the bundle:
//! one recording is replayed against a table's Lua bundle and its
//! `rules.wasm` bundle, whose hashes differ.
//!
//! Also here: [`alloc_check`] (0 allocations in `step_1ms`, R4), the Lua
//! per-step stream check ([`stream_check`]) and the corpora of
//! [`corpus`] / [`wasm_corpus`].
#![forbid(unsafe_code)]

#[cfg(feature = "lua")]
pub mod corpus;
pub mod stream;
#[cfg(feature = "wasmi")]
pub mod wasm_corpus;

pub use stream::{StreamReport, stream_check};

use core::fmt;
use pin_core::HostCommandQueue;
use pin_core::input::InputEvent;
use pin_core::profiles::BUILTIN_PROFILE_NAMES;
use pin_core::sim::SimStep;
use pin_core::snapshot::FrameStateSnapshot;
use pin_sim::hash::{Fnv64, fnv1a64};
use pin_sim::replay::{
    GameOp, GameRecording, MAX_TICKS, Recording, ReplayError, apply_game_op, check_settings,
};
use pin_sim::{SimConfig, SimError, Simulation};
use std::fmt::Write as _;

use crate::engine::Engine;
use crate::loader::{LoadError, load_bundle_with};

/// FNV-1a 64 offset basis: the [`queue_hash`] of an empty queue.
pub const EMPTY_QUEUE_HASH: u64 = 0xcbf2_9ce4_8422_2325;

/// Most input events one tick of a recording may feed (more is an error).
pub const MAX_INPUTS_PER_TICK: usize = 256;

/// The hashes of one tick.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TickDigest {
    /// The tick (0 = right after the load).
    pub tick: u64,
    /// [`Simulation::state_hash`].
    pub state_hash: u64,
    /// [`ext_hash`].
    pub ext_hash: u64,
    /// [`queue_hash`] of `Simulation::last_commands`.
    pub queue_hash: u64,
}

impl TickDigest {
    /// The digest of `sim` now (`scratch` is the queue encoding buffer,
    /// reused between ticks).
    #[must_use]
    pub fn of(sim: &Simulation, scratch: &mut Vec<u8>) -> TickDigest {
        TickDigest {
            tick: sim.tick(),
            state_hash: sim.state_hash(),
            ext_hash: ext_hash(sim),
            queue_hash: queue_hash_with(sim.last_commands(), scratch),
        }
    }
}

/// Which production recording format the bytes are.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RecordingKind {
    /// `pin_sim::replay::GameRecording` bytes (`KHZGAME`).
    Game,
    /// `pin_sim::replay::Recording` (input events) bytes (`KHZREPL`).
    Input,
}

impl RecordingKind {
    /// `0` → [`Game`](Self::Game), `1` → [`Input`](Self::Input) (the
    /// module's `kind` argument), anything else `None`.
    #[must_use]
    pub fn from_u8(v: u8) -> Option<RecordingKind> {
        match v {
            0 => Some(RecordingKind::Game),
            1 => Some(RecordingKind::Input),
            _ => None,
        }
    }

    /// `game` or `input`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            RecordingKind::Game => "game",
            RecordingKind::Input => "input",
        }
    }
}

/// Why a headless run failed.
#[derive(Clone, Debug, PartialEq)]
pub enum HeadlessError {
    /// The recording bytes are malformed (the `pin_sim` replay text).
    Recording(ReplayError),
    /// The spawn prelude is malformed.
    Prelude(String),
    /// The bundle did not load.
    Load(LoadError),
    /// A recorded operation could not be applied before `tick`.
    Op {
        /// The tick the operation belongs to.
        tick: u64,
        /// Why.
        error: SimError,
    },
    /// A tick carries more than [`MAX_INPUTS_PER_TICK`] input events.
    TooManyInputs(u64),
    /// A check could not run (for example no counting allocator).
    Check(String),
}

impl fmt::Display for HeadlessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HeadlessError::Recording(e) => write!(f, "recording: {e}"),
            HeadlessError::Prelude(m) => write!(f, "spawn prelude: {m}"),
            HeadlessError::Load(e) => write!(f, "{e}"),
            HeadlessError::Op { tick, error } => write!(f, "tick {tick}: {error}"),
            HeadlessError::TooManyInputs(t) => {
                write!(f, "tick {t}: more than {MAX_INPUTS_PER_TICK} input events")
            }
            HeadlessError::Check(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for HeadlessError {}

impl From<LoadError> for HeadlessError {
    fn from(e: LoadError) -> Self {
        HeadlessError::Load(e)
    }
}

impl From<ReplayError> for HeadlessError {
    fn from(e: ReplayError) -> Self {
        HeadlessError::Recording(e)
    }
}

/// S1's supplementary hash over everything the simulation publishes: FNV-1a 64, little-endian
/// writes, floats as exact bits
/// through `Fnv64::write_f32` (NaN canonical, KP-067). In order:
/// `state_hash`; the snapshot's tick and ball count; per ball position,
/// velocity, angular velocity, orientation, profile and layer; per flipper
/// id, angle, angular velocity and zipper offset; every dynamic mesh's
/// position and orientation; the lamps; the GI; each ball's
/// magnetisation; seven counters; the 64 persistent values; the last
/// command queue's coil pulses, holds, magnets, lamps and scores (each list
/// closed by a tag byte `0xA0`..`0xA4`), scenes and sounds; the haptic
/// events. Every accessor of the definition exists on `Simulation`; none
/// is substituted.
#[must_use]
pub fn ext_hash(sim: &Simulation) -> u64 {
    let mut h = Fnv64::new();
    h.write_u64(sim.state_hash());
    let s = sim.snapshot();
    h.write_u64(s.tick);
    h.write_u8(s.ball_count);
    for b in s.balls() {
        for v in b
            .position_m
            .iter()
            .chain(&b.velocity_m_s)
            .chain(&b.angular_velocity_rad_s)
        {
            h.write_f32(*v);
        }
        for v in b.orientation {
            h.write_f32(v);
        }
        h.write_u32(u32::from(b.profile.0));
        h.write_u8(b.layer);
    }
    for f in s.flippers() {
        h.write_u32(u32::from(f.id.0));
        h.write_f32(f.angle_rad);
        h.write_f32(f.angular_velocity_rad_s);
        h.write_f32(f.zipper_offset_m);
    }
    for m in s.dynamic_meshes() {
        for v in m.position_m.iter().chain(&m.orientation) {
            h.write_f32(*v);
        }
    }
    for l in s.lamps {
        h.write_f32(l);
    }
    for g in s.gi {
        h.write_f32(g);
    }
    for bh in sim.ball_handles() {
        h.write_f32(sim.magnetisation(bh));
    }
    let c = sim.counters();
    for v in [
        c.edges_dropped,
        c.haptics_dropped,
        c.inputs_dropped,
        c.spawns_failed,
        c.ball_events_dropped,
        c.balls_drained,
        c.balls_escaped,
    ] {
        h.write_u32(v);
    }
    for k in 0..64u16 {
        h.write_i64(sim.persist(k));
    }
    hash_queue_part(&mut h, sim.last_commands());
    for e in sim.haptic_events() {
        h.write_u64(e.tick);
        h.write_u32(u32::from(e.source));
        h.write_f32(e.strength);
    }
    h.finish()
}

/// The command-queue part of [`ext_hash`].
fn hash_queue_part(h: &mut Fnv64, q: &HostCommandQueue) {
    for &(c, ms) in &q.coil_pulses {
        h.write_u32(u32::from(c.0) << 16 | u32::from(ms));
    }
    h.write_u8(0xA0);
    for &(c, on) in &q.coil_holds {
        h.write_u32(u32::from(c.0) << 1 | u32::from(on));
    }
    h.write_u8(0xA1);
    for &(m, p) in &q.magnets {
        h.write_u32(u32::from(m.0));
        h.write_f32(p);
    }
    h.write_u8(0xA2);
    for &(l, i) in &q.lamps {
        h.write_u32(u32::from(l.0));
        h.write_f32(i);
    }
    h.write_u8(0xA3);
    for &(p, s) in &q.scores {
        h.write_u8(p);
        h.write_i64(s);
    }
    h.write_u8(0xA4);
    for s in &q.display_scenes {
        h.write_u32(u32::from(s.0));
    }
    for &(s, g) in &q.sounds {
        h.write_u32(u32::from(s.0));
        h.write_f32(g);
    }
}

/// Appends the encoding of `q` (all little-endian; each list a `u16`
/// length then its items): coil pulses (u16 id, u16 ms); coil holds (u16
/// id, u8 on); magnets (u16 id, f32 bits); zippers (u16 id, u8 on);
/// diverters (u16 id, u8 on); ball spawns (u16 dispenser, u16 profile);
/// lamps (u16 id, f32 bits); GI tint `1` + 4 f32 bits or `0`; scores (u8
/// player, i64); scenes (u16); sounds (u16 id, f32 bits); persistent
/// writes (u16 key, i64). The field names are `HostCommandQueue`'s; the
/// GI tint is `[r, g, b, intensity]`, so all four of its values are written.
pub fn encode_queue(q: &HostCommandQueue, out: &mut Vec<u8>) {
    fn n(out: &mut Vec<u8>, len: usize) {
        let len = u16::try_from(len).unwrap_or(u16::MAX);
        out.extend_from_slice(&len.to_le_bytes());
    }
    fn u16v(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn f(out: &mut Vec<u8>, v: f32) {
        // Every NaN is the canonical pattern, as `Fnv64::write_f32`
        // (its constant is private to `pin_sim`).
        let bits = if v.is_nan() { 0x7fc0_0000 } else { v.to_bits() };
        out.extend_from_slice(&bits.to_le_bytes());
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

/// FNV-1a 64 of [`encode_queue`]`(q)`; an empty queue contributes no bytes,
/// so its hash is [`EMPTY_QUEUE_HASH`].
#[must_use]
pub fn queue_hash(q: &HostCommandQueue) -> u64 {
    queue_hash_with(q, &mut Vec::new())
}

/// [`queue_hash`] with a caller-owned encoding buffer (cleared first).
pub fn queue_hash_with(q: &HostCommandQueue, scratch: &mut Vec<u8>) -> u64 {
    scratch.clear();
    if !q.is_empty() {
        encode_queue(q, scratch);
    }
    fnv1a64(scratch)
}

/// One line per digest: `"{tick} {state_hash:016x} {ext_hash:016x}
/// {queue_hash:016x}\n"`.
#[must_use]
pub fn format_digests(d: &[TickDigest]) -> String {
    let mut s = String::with_capacity(d.len() * 58);
    for x in d {
        let _ = writeln!(
            s,
            "{} {:016x} {:016x} {:016x}",
            x.tick, x.state_hash, x.ext_hash, x.queue_hash
        );
    }
    s
}

// ---------------------------------------------------------------------------
// The spawn prelude.

/// Magic of a [`SpawnPrelude`].
pub const PRELUDE_MAGIC: [u8; 8] = *b"KHZSPWN\0";
/// Current prelude version.
pub const PRELUDE_VERSION: u32 = 1;
/// Bytes of one prelude spawn record.
pub const PRELUDE_SPAWN_BYTES: usize = 36;
/// Most spawns one prelude may hold (the ball arena's size).
pub const PRELUDE_MAX_SPAWNS: usize = pin_core::snapshot::MAX_BALLS;

/// A ball put on the table through `Simulation::spawn_ball_on_layer`
/// before tick `tick`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Spawn {
    /// The tick the ball is spawned before (1-based).
    pub tick: u64,
    /// Index into `pin_core::profiles::BUILTIN_PROFILE_NAMES`.
    pub profile: u16,
    /// Collision layer (0..=7).
    pub layer: u8,
    /// Centre, table frame, m (finite).
    pub position_m: [f32; 3],
    /// Velocity, m/s (finite).
    pub velocity_m_s: [f32; 3],
}

/// The optional block in front of a recording that spawns balls (version
/// 1, little-endian):
///
/// | offset | size | field |
/// |---|---|---|
/// | 0 | 8 | magic `b"KHZSPWN\0"` |
/// | 8 | 4 | version `u32` = 1 |
/// | 12 | 4 | spawn count `n` `u32` (at most 16) |
/// | 16 | 36·n | spawns: tick `u64` (≥ 1, non-decreasing), profile `u16`, layer `u8` (≤ 7), a zero byte, position 3 × `f32`, velocity 3 × `f32` (finite) |
/// | 16 + 36·n | 8 | FNV-1a 64 of every byte before it |
///
/// The production recording follows directly. The parser never panics
/// and allocates at most 16 spawns.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpawnPrelude {
    /// The spawns, in application order.
    pub spawns: Vec<Spawn>,
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

impl SpawnPrelude {
    /// The prelude bytes (format in the type documentation).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24 + PRELUDE_SPAWN_BYTES * self.spawns.len());
        out.extend_from_slice(&PRELUDE_MAGIC);
        out.extend_from_slice(&PRELUDE_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.spawns.len() as u32).to_le_bytes());
        for s in &self.spawns {
            out.extend_from_slice(&s.tick.to_le_bytes());
            out.extend_from_slice(&s.profile.to_le_bytes());
            out.extend_from_slice(&[s.layer, 0]);
            for v in s.position_m.iter().chain(&s.velocity_m_s) {
                out.extend_from_slice(&v.to_bits().to_le_bytes());
            }
        }
        let sum = fnv1a64(&out);
        out.extend_from_slice(&sum.to_le_bytes());
        out
    }

    /// Splits `bytes` into an optional prelude and the recording bytes that
    /// follow it. Bytes that do not start with [`PRELUDE_MAGIC`] have no
    /// prelude.
    ///
    /// # Errors
    /// [`HeadlessError::Prelude`] for a malformed prelude.
    pub fn split(bytes: &[u8]) -> Result<(Option<SpawnPrelude>, &[u8]), HeadlessError> {
        if !bytes.starts_with(&PRELUDE_MAGIC) {
            return Ok((None, bytes));
        }
        let bad = |m: &str| HeadlessError::Prelude(m.to_owned());
        let version = u32_at(bytes, 8).ok_or_else(|| bad("truncated header"))?;
        if version != PRELUDE_VERSION {
            return Err(HeadlessError::Prelude(format!(
                "unsupported version {version} (expected {PRELUDE_VERSION})"
            )));
        }
        let n = u32_at(bytes, 12).ok_or_else(|| bad("truncated header"))? as usize;
        if n > PRELUDE_MAX_SPAWNS {
            return Err(HeadlessError::Prelude(format!(
                "{n} spawns (at most {PRELUDE_MAX_SPAWNS})"
            )));
        }
        let body = 16 + n * PRELUDE_SPAWN_BYTES;
        let sum = u64_at(bytes, body).ok_or_else(|| bad("truncated"))?;
        if fnv1a64(&bytes[..body]) != sum {
            return Err(bad("checksum mismatch"));
        }
        let mut spawns = Vec::with_capacity(n);
        let mut last = 1u64;
        for i in 0..n {
            let at = 16 + i * PRELUDE_SPAWN_BYTES;
            let r = &bytes[at..at + PRELUDE_SPAWN_BYTES];
            let bad_spawn = || HeadlessError::Prelude(format!("spawn {i} is malformed"));
            let tick = u64_at(r, 0).ok_or_else(bad_spawn)?;
            let profile = u16::from_le_bytes([r[8], r[9]]);
            let (layer, pad) = (r[10], r[11]);
            let f = |k: usize| {
                u32_at(r, 12 + 4 * k)
                    .map(f32::from_bits)
                    .unwrap_or(f32::NAN)
            };
            let position_m = [f(0), f(1), f(2)];
            let velocity_m_s = [f(3), f(4), f(5)];
            let finite = position_m
                .iter()
                .chain(&velocity_m_s)
                .all(|v| v.is_finite());
            if tick < last
                || tick > MAX_TICKS
                || usize::from(profile) >= BUILTIN_PROFILE_NAMES.len()
                || layer > 7
                || pad != 0
                || !finite
            {
                return Err(bad_spawn());
            }
            last = tick;
            spawns.push(Spawn {
                tick,
                profile,
                layer,
                position_m,
                velocity_m_s,
            });
        }
        Ok((Some(SpawnPrelude { spawns }), &bytes[body + 8..]))
    }
}

// ---------------------------------------------------------------------------
// Parsed recordings and the driver.

/// A parsed recording: the production recording plus an optional spawn
/// prelude.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedRecording {
    /// The recording.
    pub body: RecordingBody,
    /// The prelude's spawns (empty without one).
    pub spawns: Vec<Spawn>,
}

/// The production recording inside a [`ParsedRecording`].
#[derive(Clone, Debug, PartialEq)]
pub enum RecordingBody {
    /// A recorded bot game.
    Game(GameRecording),
    /// Recorded input events.
    Input(Recording),
}

impl ParsedRecording {
    /// Parses `bytes` as `kind`, with an optional spawn prelude. Never
    /// panics (both production parsers are bounded by the input length).
    ///
    /// # Errors
    /// [`HeadlessError::Prelude`] or [`HeadlessError::Recording`].
    pub fn parse(bytes: &[u8], kind: RecordingKind) -> Result<ParsedRecording, HeadlessError> {
        let (prelude, rest) = SpawnPrelude::split(bytes)?;
        let body = match kind {
            RecordingKind::Game => RecordingBody::Game(GameRecording::from_bytes(rest)?),
            RecordingKind::Input => RecordingBody::Input(Recording::from_bytes(rest)?),
        };
        let parsed = ParsedRecording {
            body,
            spawns: prelude.map(|p| p.spawns).unwrap_or_default(),
        };
        if parsed.spawns.iter().any(|s| s.tick > parsed.ticks()) {
            return Err(HeadlessError::Prelude(
                "a spawn is after the recording's last tick".into(),
            ));
        }
        Ok(parsed)
    }

    /// The recording's seed.
    #[must_use]
    pub fn seed(&self) -> u64 {
        match &self.body {
            RecordingBody::Game(g) => g.seed,
            RecordingBody::Input(r) => r.seed,
        }
    }

    /// The recording's last tick.
    #[must_use]
    pub fn ticks(&self) -> u64 {
        match &self.body {
            RecordingBody::Game(g) => g.ticks,
            RecordingBody::Input(r) => r.ticks,
        }
    }

    /// [`SimConfig::default`] with the recording's seed and session.
    #[must_use]
    pub fn config(&self) -> SimConfig {
        SimConfig {
            seed: self.seed(),
            session: match &self.body {
                RecordingBody::Game(g) => g.session,
                RecordingBody::Input(r) => r.session,
            },
            ..SimConfig::default()
        }
    }
}

/// Steps a simulation through a [`ParsedRecording`]. All buffers are
/// allocated up front, so [`step`](Self::step) is exactly one `step_1ms`.
pub struct Player<'a> {
    rec: &'a ParsedRecording,
    next_op: usize,
    next_spawn: usize,
    inputs: Vec<InputEvent>,
    out: Box<FrameStateSnapshot>,
}

impl<'a> Player<'a> {
    /// A player at the start of `rec`.
    #[must_use]
    pub fn new(rec: &'a ParsedRecording) -> Player<'a> {
        Player {
            rec,
            next_op: 0,
            next_spawn: 0,
            inputs: Vec::with_capacity(MAX_INPUTS_PER_TICK),
            out: Box::default(),
        }
    }

    /// Whether `sim` has reached the recording's last tick.
    #[must_use]
    pub fn done(&self, sim: &Simulation) -> bool {
        sim.tick() >= self.rec.ticks()
    }

    /// Applies what the recording does before the next tick (spawns, then
    /// bot operations) and collects that tick's input events; returns the
    /// tick number.
    ///
    /// # Errors
    /// [`HeadlessError::Recording`] if the session differs, before any state changes.
    /// [`HeadlessError::Op`] when a bot operation fails,
    /// [`HeadlessError::TooManyInputs`].
    pub fn prepare(&mut self, sim: &mut Simulation) -> Result<u64, HeadlessError> {
        check_settings(self.rec.config().session, sim.config().session)?;
        let tick = sim.tick() + 1;
        self.inputs.clear();
        while let Some(s) = self.rec.spawns.get(self.next_spawn) {
            if s.tick > tick {
                break;
            }
            self.next_spawn += 1;
            if s.tick == tick {
                let name = BUILTIN_PROFILE_NAMES[usize::from(s.profile)];
                // A full arena or a spawn inside geometry is part of the
                // recorded run: the result is the same on every target.
                let _ = sim.spawn_ball_on_layer(name, s.layer, s.position_m, s.velocity_m_s);
            }
        }
        match &self.rec.body {
            RecordingBody::Game(g) => {
                while let Some(&(t, op)) = g.ops.get(self.next_op) {
                    if t > tick {
                        break;
                    }
                    self.next_op += 1;
                    if t == tick {
                        apply_op(sim, op, tick)?;
                    }
                }
            }
            RecordingBody::Input(r) => {
                for (_, e) in r.events_on(tick) {
                    if self.inputs.len() == MAX_INPUTS_PER_TICK {
                        return Err(HeadlessError::TooManyInputs(tick));
                    }
                    self.inputs.push(*e);
                }
            }
        }
        Ok(tick)
    }

    /// Runs tick `tick` (from [`prepare`](Self::prepare)): one
    /// `step_1ms` with the collected inputs. Allocation-free.
    pub fn step(&mut self, sim: &mut Simulation, tick: u64) {
        sim.step_1ms(tick, &self.inputs, &mut self.out);
    }

    /// [`prepare`](Self::prepare) then [`step`](Self::step).
    ///
    /// # Errors
    /// As [`prepare`](Self::prepare).
    pub fn advance(&mut self, sim: &mut Simulation) -> Result<u64, HeadlessError> {
        let t = self.prepare(sim)?;
        self.step(sim, t);
        Ok(t)
    }
}

fn apply_op(sim: &mut Simulation, op: GameOp, tick: u64) -> Result<(), HeadlessError> {
    apply_game_op(sim, op).map_err(|error| HeadlessError::Op { tick, error })
}

/// Parses `recording` and loads `bundle_zip` with its seed and session (web limits).
///
/// # Errors
/// [`HeadlessError::Recording`], [`HeadlessError::Prelude`],
/// [`HeadlessError::Load`].
pub fn load_for(
    bundle_zip: &[u8],
    recording: &[u8],
    kind: RecordingKind,
) -> Result<(ParsedRecording, Engine), HeadlessError> {
    let rec = ParsedRecording::parse(recording, kind)?;
    let engine = load_bundle_with(bundle_zip.to_vec(), rec.config())?;
    Ok((rec, engine))
}

/// Replays `recording` (`kind`) on `bundle_zip` and returns one digest for
/// tick 0 and one after each tick through the recording's last tick.
///
/// # Errors
/// [`HeadlessError`]: malformed recording or prelude, a bundle that does
/// not load under the web limits, an operation that cannot be applied.
pub fn replay(
    bundle_zip: &[u8],
    recording: &[u8],
    kind: RecordingKind,
) -> Result<Vec<TickDigest>, HeadlessError> {
    let (rec, mut engine) = load_for(bundle_zip, recording, kind)?;
    let ticks = rec.ticks();
    let cap = usize::try_from(ticks.saturating_add(1)).map_or(1 << 20, |n| n.min(1 << 20));
    let mut out = Vec::with_capacity(cap);
    let mut scratch = Vec::with_capacity(4096);
    let sim = engine.sim_mut();
    out.push(TickDigest::of(sim, &mut scratch));
    let mut player = Player::new(&rec);
    while !player.done(sim) {
        player.advance(sim)?;
        out.push(TickDigest::of(sim, &mut scratch));
    }
    Ok(out)
}

/// Replays `recording` with every `step_1ms` inside the allocation guard
/// (`pin_sim::alloc_guard::count_allocs_split`) and returns `ticks=<N>
/// allocs=<M>`: `M` counts the allocations made inside `step_1ms` over the
/// whole recording, outside the Lua arena's exempt scopes (R4;
/// must be 0). Needs `pin_sim`'s counting allocator installed (the module's
/// global allocator wraps it; a native test binary installs it itself).
///
/// # Errors
/// As [`replay`]; [`HeadlessError::Check`] when no counting allocator is
/// installed.
pub fn alloc_check(
    bundle_zip: &[u8],
    recording: &[u8],
    kind: RecordingKind,
) -> Result<String, HeadlessError> {
    if !pin_sim::alloc_guard::is_installed() {
        return Err(HeadlessError::Check(
            "the counting allocator (pin_sim::alloc_guard::CountingAlloc) is not installed".into(),
        ));
    }
    let (rec, mut engine) = load_for(bundle_zip, recording, kind)?;
    let sim = engine.sim_mut();
    let mut player = Player::new(&rec);
    let (mut ticks, mut allocs) = (0u64, 0u64);
    while !player.done(sim) {
        let t = player.prepare(sim)?;
        let ((), n, _exempt) = pin_sim::alloc_guard::count_allocs_split(|| player.step(sim, t));
        allocs += n;
        ticks += 1;
    }
    Ok(format!("ticks={ticks} allocs={allocs}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_core::ids::{CoilId, DiverterId, FlipperId, LampId, SceneId, SoundId};
    use pin_core::{DispenserId, MagnetId, PersistKey, ProfileId};

    fn full_queue() -> HostCommandQueue {
        let mut q = HostCommandQueue::default();
        q.pulse_coil(CoilId(3), 20).unwrap();
        q.hold_coil(CoilId(4), true).unwrap();
        q.set_magnet(MagnetId(1), 0.5).unwrap();
        q.set_zipper(FlipperId(2), true).unwrap();
        q.set_diverter(DiverterId(5), false).unwrap();
        q.spawn_ball(DispenserId(6), ProfileId(1)).unwrap();
        q.set_lamp(LampId(7), 0.25).unwrap();
        q.set_gi_tint([1.0, 0.5, 0.25, 0.75]);
        q.set_score(0, 1234).unwrap();
        q.show_scene(SceneId(9)).unwrap();
        q.play_sound(SoundId(8), 0.8).unwrap();
        q.write_persist(PersistKey(10), -5).unwrap();
        q
    }

    /// An empty queue hashes to the FNV offset basis.
    #[test]
    fn empty_queue_hash_is_offset_basis() {
        assert_eq!(queue_hash(&HostCommandQueue::default()), EMPTY_QUEUE_HASH);
        assert_eq!(EMPTY_QUEUE_HASH, 0xcbf2_9ce4_8422_2325);
    }

    /// The encoding has the documented byte layout and every
    /// field of every list changes the hash.
    #[test]
    fn queue_hash_covers_every_field() {
        let q = full_queue();
        let mut b = Vec::new();
        encode_queue(&q, &mut b);
        // 12 lists: 11 u16 lengths + the GI flag; items as documented.
        let want = 11 * 2 + 1 + 4 + 3 + 6 + 3 + 3 + 4 + 6 + 16 + 9 + 2 + 6 + 10;
        assert_eq!(b.len(), want);
        assert_eq!(&b[..6], &[1, 0, 3, 0, 20, 0]);
        let base = queue_hash(&q);
        assert_eq!(base, fnv1a64(&b));
        type Edit = Box<dyn Fn(&mut HostCommandQueue)>;
        let edits: Vec<Edit> = vec![
            Box::new(|q| q.coil_pulses[0].1 = 21),
            Box::new(|q| q.coil_pulses[0].0 = CoilId(30)),
            Box::new(|q| q.coil_holds[0].1 = false),
            Box::new(|q| q.magnets[0].1 = 0.6),
            Box::new(|q| q.zippers[0].1 = false),
            Box::new(|q| q.diverters[0].1 = true),
            Box::new(|q| q.ball_spawns[0].1 = ProfileId(2)),
            Box::new(|q| q.lamps[0].1 = 0.3),
            Box::new(|q| q.gi_tint = Some([1.0, 0.5, 0.25, 0.7])),
            Box::new(|q| q.gi_tint = None),
            Box::new(|q| q.scores[0].1 = 1235),
            Box::new(|q| q.scores[0].0 = 1),
            Box::new(|q| q.display_scenes[0] = SceneId(1)),
            Box::new(|q| q.sounds[0].1 = 0.9),
            Box::new(|q| q.persist_writes[0].1 = 5),
            Box::new(|q| q.persist_writes[0].0 = PersistKey(11)),
        ];
        for (i, e) in edits.iter().enumerate() {
            let mut q2 = q.clone();
            e(&mut q2);
            assert_ne!(queue_hash(&q2), base, "edit {i} must change the hash");
        }
        for _ in 0..10 {
            assert_eq!(queue_hash(&q), base, "stable");
        }
    }

    /// The digest text format.
    #[test]
    fn format_digests_lines() {
        let d = [
            TickDigest {
                tick: 0,
                state_hash: 1,
                ext_hash: 0xab,
                queue_hash: EMPTY_QUEUE_HASH,
            },
            TickDigest {
                tick: 1,
                state_hash: u64::MAX,
                ext_hash: 0,
                queue_hash: 2,
            },
        ];
        assert_eq!(
            format_digests(&d),
            "0 0000000000000001 00000000000000ab cbf29ce484222325\n\
             1 ffffffffffffffff 0000000000000000 0000000000000002\n"
        );
        assert_eq!(format_digests(&[]), "");
    }

    /// The kind byte of the module exports.
    #[test]
    fn recording_kind_from_u8() {
        assert_eq!(RecordingKind::from_u8(0), Some(RecordingKind::Game));
        assert_eq!(RecordingKind::from_u8(1), Some(RecordingKind::Input));
        assert_eq!(RecordingKind::from_u8(2), None);
        assert_eq!(RecordingKind::Game.name(), "game");
        assert_eq!(RecordingKind::Input.name(), "input");
    }

    fn spawn(tick: u64) -> Spawn {
        Spawn {
            tick,
            profile: 0,
            layer: 0,
            position_m: [0.1, 0.6, 0.0155],
            velocity_m_s: [0.0, -0.4, 0.0],
        }
    }

    /// R11: the prelude round-trips and every malformed field is refused.
    #[test]
    fn prelude_round_trip_and_refusals_r11() {
        let p = SpawnPrelude {
            spawns: vec![spawn(1), spawn(1), spawn(5)],
        };
        let mut b = p.to_bytes();
        assert_eq!(b.len(), 16 + 3 * PRELUDE_SPAWN_BYTES + 8);
        b.extend_from_slice(b"rest");
        let (got, rest) = SpawnPrelude::split(&b).unwrap();
        assert_eq!(got, Some(p.clone()));
        assert_eq!(rest, b"rest");
        assert_eq!(
            SpawnPrelude::split(b"other").unwrap(),
            (None, &b"other"[..])
        );
        let reseal = |mut b: Vec<u8>| {
            let body = b.len() - 8;
            let s = fnv1a64(&b[..body]);
            b[body..].copy_from_slice(&s.to_le_bytes());
            b
        };
        let good = p.to_bytes();
        let r0 = 16;
        for (at, v) in [
            (r0, 0u8),       // tick 0 < 1
            (r0 + 8, 200),   // profile out of range
            (r0 + 10, 8),    // layer 8
            (r0 + 11, 1),    // padding
            (r0 + 15, 0x7f), // position x NaN-ish exponent
            (8, 2),          // version
            (12, 17),        // too many spawns
        ] {
            let mut b = good.clone();
            b[at] = v;
            if at == r0 + 15 {
                b[r0 + 12..r0 + 16].copy_from_slice(&f32::NAN.to_bits().to_le_bytes());
            }
            assert!(SpawnPrelude::split(&reseal(b)).is_err(), "edit at {at}");
        }
        let mut bad_sum = good.clone();
        bad_sum[20] ^= 1;
        assert!(SpawnPrelude::split(&bad_sum).is_err());
        assert!(SpawnPrelude::split(&good[..10]).is_err());
        // Decreasing ticks.
        let dec = SpawnPrelude {
            spawns: vec![spawn(5), spawn(1)],
        };
        assert!(SpawnPrelude::split(&dec.to_bytes()).is_err());
    }

    /// The parsed recording: seed, ticks, and spawns past the end refused.
    #[test]
    fn parsed_recording_accessors() {
        let mut r = Recording::new(42, 7);
        r.ticks = 10;
        let pr = ParsedRecording::parse(&r.to_bytes(), RecordingKind::Input).unwrap();
        assert_eq!((pr.seed(), pr.ticks()), (42, 10));
        assert_eq!(pr.config().seed, 42);
        let mut g = GameRecording::new(9, 1);
        g.ticks = 4;
        let pg = ParsedRecording::parse(&g.to_bytes(), RecordingKind::Game).unwrap();
        assert_eq!((pg.seed(), pg.ticks()), (9, 4));
        let mut b = SpawnPrelude {
            spawns: vec![spawn(5)],
        }
        .to_bytes();
        b.extend_from_slice(&g.to_bytes());
        assert!(matches!(
            ParsedRecording::parse(&b, RecordingKind::Game),
            Err(HeadlessError::Prelude(_))
        ));
        assert!(matches!(
            ParsedRecording::parse(&g.to_bytes(), RecordingKind::Input),
            Err(HeadlessError::Recording(ReplayError::BadMagic))
        ));
    }

    /// Error texts.
    #[test]
    fn headless_error_texts() {
        let e = HeadlessError::Op {
            tick: 3,
            error: SimError::UnknownSwitch("x".into()),
        };
        assert_eq!(e.to_string(), "tick 3: unknown switch \"x\"");
        assert!(
            HeadlessError::TooManyInputs(2)
                .to_string()
                .contains("tick 2")
        );
        assert_eq!(HeadlessError::Check("c".into()).to_string(), "c");
        assert!(
            HeadlessError::from(ReplayError::Checksum)
                .to_string()
                .starts_with("recording: ")
        );
        assert!(HeadlessError::Prelude("p".into()).to_string().contains("p"));
        let l = HeadlessError::from(LoadError::FileTooLarge { size: 1 });
        assert_eq!(
            l.to_string(),
            LoadError::FileTooLarge { size: 1 }.to_string()
        );
    }
}
