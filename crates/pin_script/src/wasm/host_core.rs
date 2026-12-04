//! The `pinball` host functions, engine-neutral (D10, SPEC §3.4, #170
//! KP-076): argument validation, the command-queue writes, the name → id
//! tables ([`IdTables`]), the held-coil bookkeeping ([`Book`]), the
//! command-queue rollback mark ([`QueueMark`]), the host-PCG `random` call
//! and the callback-context lifetime ([`HostCore::enter`] /
//! [`HostCore::leave`]). No engine type appears here: an engine's glue
//! (`host.rs` for wasmtime) converts the guest's arguments, calls one
//! [`HostCore`] method per import and turns a [`HostTrap`] into its own
//! trap carrying [`HostTrap::text`], so every engine reports the same
//! message for the same failure (REQ-WEB-006).
//!
//! Every function validates its arguments exactly as the Lua API does
//! (`crate::lua` `api.rs`): ids must lie in `0..=65535`, booleans must be `0`
//! or `1`, `0..1` quantities must lie in `[0, 1]`, gains must be finite and
//! non-negative, players `1..=4`, persist keys `< 64`, durations
//! `0..=65535`, and `random(m, n)` needs `m <= n`. A violation traps, which
//! faults the script. Commands that do not fit the fixed-capacity queue are
//! dropped and counted ([`Book::overflow`]), never trapped.
//!
//! Functions that read or write the host context (everything except
//! `id_of`) trap when called outside `on_init` / `on_tick` /
//! `on_switch_edge` (in the start function or the state hooks), as the Lua
//! API raises there. Arguments are validated before that check.
//!
//! `id_of` reaches guest memory and the engine's fuel through
//! [`GuestMemory`]; it costs one fuel unit per name byte plus one.
//!
//! The success paths never allocate: a [`HostTrap`] holds only copied
//! values, and its text is built only on the trap path (which faults the
//! script).

use crate::NameTables;
use crate::rng::range;
use pin_core::ids::{
    CoilId, DispenserId, DiverterId, FlipperId, LampId, MagnetId, PersistKey, ProfileId, SceneId,
    SoundId, SwitchId,
};
use pin_core::script::{MAX_PERSIST, QueueOverflow};
use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// Number of name kinds `id_of` accepts (`0..KINDS`).
pub(crate) const KINDS: usize = 11;

/// Words in the coil-hold bitset (one bit per possible `CoilId`).
const HOLD_WORDS: usize = (u16::MAX as usize + 1) / 64;

/// The text of [`HostTrap::OutsideCallback`].
const OUTSIDE_CALLBACK: &str =
    "the pinball API is only available inside on_init, on_tick and on_switch_edge";

/// Why a host function traps. Every variant holds only copied values (no
/// allocation on any path); [`HostTrap::text`] turns it into the one fixed
/// message every engine reports. `func` is the import's name, `what` the
/// argument's description.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum HostTrap {
    /// An id argument outside `0..=65535` (also a persist key below 0 or
    /// above 65535).
    IdOutOfRange {
        func: &'static str,
        what: &'static str,
        value: i32,
    },
    /// A boolean argument other than 0 or 1.
    NotBoolean {
        func: &'static str,
        what: &'static str,
        value: i32,
    },
    /// A float argument that is NaN or infinite.
    NotFinite {
        func: &'static str,
        what: &'static str,
    },
    /// A finite float argument outside `[0, 1]`.
    OutsideUnit {
        func: &'static str,
        what: &'static str,
        value: f32,
    },
    /// A persist key in `64..=65535`.
    PersistKeyOutOfRange { func: &'static str, key: u16 },
    /// `pulse_coil` with a duration outside `0..=65535`.
    DurationOutOfRange { ms: i32 },
    /// `set_score` with a player outside `1..=4`.
    PlayerOutOfRange { player: i32 },
    /// `play_sound` with a finite, negative gain.
    NegativeGain { gain: f32 },
    /// `random(m, n)` with `m > n`.
    EmptyInterval { m: i64, n: i64 },
    /// `id_of` with a kind outside `0..KINDS`.
    IdOfKindOutOfRange { kind: i32 },
    /// `id_of` called while the module has no memory to read the name from.
    IdOfNoMemory,
    /// `id_of` with a name not inside guest memory (`start`, `len`: the
    /// guest's unsigned pointer and length).
    IdOfOutOfBounds { start: u32, len: u32 },
    /// A context function called outside the three callbacks.
    OutsideCallback,
}

impl HostTrap {
    /// The fixed message for this trap: `pinball.<function>: <argument
    /// description>`, or the outside-a-callback sentence. Engines report it
    /// verbatim; it allocates only for traps that carry a value.
    pub(crate) fn text(&self) -> Cow<'static, str> {
        match *self {
            Self::IdOutOfRange { func, what, value } => {
                format!("pinball.{func}: {what} id {value} out of range 0..=65535").into()
            }
            Self::NotBoolean { func, what, value } => {
                format!("pinball.{func}: {what} must be a boolean (0 or 1), got {value}").into()
            }
            Self::NotFinite { func, what } => {
                format!("pinball.{func}: {what} must be a finite number").into()
            }
            Self::OutsideUnit { func, what, value } => {
                format!("pinball.{func}: {what} {value} outside 0..1").into()
            }
            Self::PersistKeyOutOfRange { func, key } => {
                format!("pinball.{func}: persist key {key} out of range 0..{MAX_PERSIST}").into()
            }
            Self::DurationOutOfRange { ms } => {
                format!("pinball.pulse_coil: duration {ms} out of range 0..=65535").into()
            }
            Self::PlayerOutOfRange { player } => {
                format!("pinball.set_score: player {player} out of range 1..=4").into()
            }
            Self::NegativeGain { gain } => {
                format!("pinball.play_sound: gain {gain} is negative").into()
            }
            Self::EmptyInterval { m, n } => {
                format!("pinball.random: interval is empty ([{m}, {n}])").into()
            }
            Self::IdOfKindOutOfRange { kind } => {
                format!("pinball.id_of: kind {kind} out of range 0..={}", KINDS - 1).into()
            }
            Self::IdOfNoMemory => Cow::Borrowed("pinball.id_of: the module exports no memory"),
            Self::IdOfOutOfBounds { start, len } => {
                format!("pinball.id_of: name at {start}+{len} is out of bounds of guest memory")
                    .into()
            }
            Self::OutsideCallback => Cow::Borrowed(OUTSIDE_CALLBACK),
        }
    }
}

impl fmt::Display for HostTrap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text())
    }
}

/// The name tables in their fixed kind order (the `id_of` kinds: 0 sw,
/// 1 coil, 2 lamp, 3 magnet, 4 diverter, 5 flipper, 6 dispenser, 7 profile,
/// 8 sound, 9 scene, 10 persist_key): the order of the Lua tables.
#[cfg(any(feature = "lua", feature = "wasmtime"))]
fn kinds(names: &NameTables) -> [Vec<(&str, u16)>; KINDS] {
    names.lua_tables().map(|(_, t)| t)
}

/// The name tables in their fixed kind order, for builds without a native
/// backend (where [`NameTables`] has no Lua-table view).
#[cfg(not(any(feature = "lua", feature = "wasmtime")))]
fn kinds(names: &NameTables) -> [Vec<(&str, u16)>; KINDS] {
    fields(names)
}

/// [`kinds`] from the public fields of [`NameTables`] (same order).
#[cfg(any(test, not(any(feature = "lua", feature = "wasmtime"))))]
fn fields(names: &NameTables) -> [Vec<(&str, u16)>; KINDS] {
    fn conv<I: Copy>(v: &[(String, I)], id: impl Fn(I) -> u16) -> Vec<(&str, u16)> {
        v.iter().map(|(n, i)| (n.as_str(), id(*i))).collect()
    }
    [
        conv(&names.switches, |i| i.0),
        conv(&names.coils, |i| i.0),
        conv(&names.lamps, |i| i.0),
        conv(&names.magnets, |i| i.0),
        conv(&names.diverters, |i| i.0),
        conv(&names.flippers, |i| i.0),
        conv(&names.dispensers, |i| i.0),
        conv(&names.profiles, |i| i.0),
        conv(&names.sounds, |i| i.0),
        conv(&names.scenes, |i| i.0),
        conv(&names.persist, |i| i.0),
    ]
}

/// Name → id lookup per kind, sorted by name for allocation-free binary
/// search. Built from [`NameTables`] in its fixed kind order; when a name
/// repeats within a kind the last entry wins (as in the Lua tables).
#[derive(Debug, Default)]
pub(crate) struct IdTables {
    kinds: [Vec<(Box<[u8]>, u16)>; KINDS],
}

impl IdTables {
    /// Builds the tables from `names`.
    pub(crate) fn new(names: &NameTables) -> Self {
        let mut tables: [Vec<(Box<[u8]>, u16)>; KINDS] = Default::default();
        for (slot, entries) in tables.iter_mut().zip(kinds(names)) {
            let mut map = BTreeMap::new();
            for (name, id) in entries {
                map.insert(name.as_bytes(), id);
            }
            *slot = map.into_iter().map(|(n, id)| (n.into(), id)).collect();
        }
        Self { kinds: tables }
    }

    /// The id of `name` in table `kind` (`kind < KINDS`).
    pub(crate) fn lookup(&self, kind: usize, name: &[u8]) -> Option<u16> {
        let t = self.kinds.get(kind)?;
        t.binary_search_by(|(n, _)| n.as_ref().cmp(name))
            .ok()
            .map(|i| t[i].1)
    }
}

/// Host bookkeeping that survives hot swaps: dropped-command counter, the
/// set of coils the script holds, and the set of coils whose tilt release is
/// still queued for a later callback (kept apart from `holds` so a reload in
/// the middle of the drain neither stops it nor hands those coils to the new
/// script).
#[derive(Clone)]
pub(crate) struct Book {
    /// Commands dropped because their queue was full.
    pub(crate) overflow: u32,
    holds: [u64; HOLD_WORDS],
    releasing: [u64; HOLD_WORDS],
}

impl Book {
    fn new() -> Self {
        Self {
            overflow: 0,
            holds: [0; HOLD_WORDS],
            releasing: [0; HOLD_WORDS],
        }
    }

    /// Counts a dropped command; true if the command was queued.
    pub(crate) fn note(&mut self, r: Result<(), QueueOverflow>) -> bool {
        match r {
            Ok(()) => true,
            Err(QueueOverflow) => {
                self.overflow = self.overflow.saturating_add(1);
                false
            }
        }
    }

    /// Records the hold state of `coil`. The script now owns the coil
    /// again, so any tilt release still pending for it is dropped.
    pub(crate) fn set_held(&mut self, coil: CoilId, on: bool) {
        let i = coil.index();
        let bit = 1u64 << (i % 64);
        let w = &mut self.holds[i / 64];
        *w = if on { *w | bit } else { *w & !bit };
        self.releasing[i / 64] &= !bit;
    }

    /// True if the script currently holds `coil`.
    #[cfg(test)]
    pub(crate) fn is_held(&self, coil: CoilId) -> bool {
        let i = coil.index();
        self.holds[i / 64] & (1u64 << (i % 64)) != 0
    }

    /// True while any coil is marked held.
    #[cfg(test)]
    pub(crate) fn any_held(&self) -> bool {
        self.holds.iter().any(|w| *w != 0)
    }

    /// True while tilt releases are still waiting for queue room.
    pub(crate) fn releases_pending(&self) -> bool {
        self.releasing.iter().any(|w| *w != 0)
    }

    /// Starts the tilt release: every held coil moves to the pending-release
    /// set, then as many releases are queued as fit ([`Self::drain_releases`]).
    pub(crate) fn release_holds(&mut self, cmd: &mut HostCommandQueue) {
        for (r, h) in self.releasing.iter_mut().zip(self.holds.iter_mut()) {
            *r |= *h;
            *h = 0;
        }
        self.drain_releases(cmd);
    }

    /// Queues `(coil, false)` for every coil pending release while the queue
    /// has room; coils that do not fit stay pending for the next call.
    pub(crate) fn drain_releases(&mut self, cmd: &mut HostCommandQueue) {
        for (wi, w) in self.releasing.iter_mut().enumerate() {
            while *w != 0 {
                let b = w.trailing_zeros() as usize;
                // `wi * 64 + b` ≤ u16::MAX by construction of HOLD_WORDS.
                let coil = CoilId((wi * 64 + b) as u16);
                if cmd.hold_coil(coil, false).is_err() {
                    return;
                }
                *w &= *w - 1;
            }
        }
    }
}

/// Lengths of every command list at the start of a callback, so a faulting
/// callback's commands can be dropped (allocation-free).
pub(crate) struct QueueMark {
    lens: [usize; 11],
    gi_tint: Option<[f32; 4]>,
    overflow: u32,
}

impl QueueMark {
    /// Marks `q` and the overflow count `overflow`.
    pub(crate) fn new(q: &HostCommandQueue, overflow: u32) -> Self {
        Self {
            lens: [
                q.coil_pulses.len(),
                q.coil_holds.len(),
                q.magnets.len(),
                q.zippers.len(),
                q.diverters.len(),
                q.ball_spawns.len(),
                q.lamps.len(),
                q.scores.len(),
                q.display_scenes.len(),
                q.sounds.len(),
                q.persist_writes.len(),
            ],
            gi_tint: q.gi_tint,
            overflow,
        }
    }

    /// Drops what the callback queued. Every coil named by a dropped hold
    /// command is marked held, so the tilt release that follows emits
    /// `(coil, false)` for it (as in the Lua backend).
    pub(crate) fn rollback(&self, q: &mut HostCommandQueue, book: &mut Book) {
        let l = &self.lens;
        for &(coil, _) in &q.coil_holds[l[1].min(q.coil_holds.len())..] {
            book.set_held(coil, true);
        }
        book.overflow = self.overflow;
        q.coil_pulses.truncate(l[0]);
        q.coil_holds.truncate(l[1]);
        q.magnets.truncate(l[2]);
        q.zippers.truncate(l[3]);
        q.diverters.truncate(l[4]);
        q.ball_spawns.truncate(l[5]);
        q.lamps.truncate(l[6]);
        q.scores.truncate(l[7]);
        q.display_scenes.truncate(l[8]);
        q.sounds.truncate(l[9]);
        q.persist_writes.truncate(l[10]);
        q.gi_tint = self.gi_tint;
    }
}

fn id(value: i32, func: &'static str, what: &'static str) -> Result<u16, HostTrap> {
    u16::try_from(value).map_err(|_| HostTrap::IdOutOfRange { func, what, value })
}

fn flag(value: i32, func: &'static str, what: &'static str) -> Result<bool, HostTrap> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HostTrap::NotBoolean { func, what, value }),
    }
}

fn finite(v: f32, func: &'static str, what: &'static str) -> Result<f32, HostTrap> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err(HostTrap::NotFinite { func, what })
    }
}

fn unit(v: f32, func: &'static str, what: &'static str) -> Result<f32, HostTrap> {
    let v = finite(v, func, what)?;
    if (0.0..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err(HostTrap::OutsideUnit {
            func,
            what,
            value: v,
        })
    }
}

fn persist_key(v: i32, func: &'static str) -> Result<PersistKey, HostTrap> {
    let key = id(v, func, "persist key")?;
    if usize::from(key) < MAX_PERSIST {
        Ok(PersistKey(key))
    } else {
        Err(HostTrap::PersistKeyOutOfRange { func, key })
    }
}

#[derive(Copy, Clone)]
struct RawCtx {
    view: *const HostView,
    rng: *mut Pcg32,
    cmd: *mut HostCommandQueue,
}

// SAFETY: the pointers are only set for the duration of one guest call made
// through `&mut WasmScriptBackend` (see `HostCore::enter`) and cleared
// before that call returns, so they never outlive the borrow they came from
// nor are they dereferenced from another thread.
unsafe impl Send for RawCtx {}

/// The engine-neutral host state of one instance: the current callback's
/// context (only between [`Self::enter`] and [`Self::leave`]), the
/// [`Book`] and the name tables. Each import is one method taking the
/// guest's arguments as Wasm values and returning its result or a
/// [`HostTrap`].
pub(crate) struct HostCore {
    ctx: Option<RawCtx>,
    /// Overflow count and held-coil bookkeeping (carried over hot swaps).
    pub(crate) book: Book,
    /// Name → id tables for `id_of`.
    pub(crate) names: Arc<IdTables>,
}

impl HostCore {
    /// Fresh state: no context, nothing held, nothing dropped.
    pub(crate) fn new(names: Arc<IdTables>) -> Self {
        Self {
            ctx: None,
            book: Book::new(),
            names,
        }
    }

    /// Makes `ctx` visible to the imports until [`Self::leave`]. The caller
    /// must not touch `ctx` until then and must call `leave` before the
    /// borrow of `ctx` ends.
    pub(crate) fn enter(&mut self, ctx: &mut HostCtx<'_>) {
        self.ctx = Some(RawCtx {
            view: std::ptr::from_ref(ctx.view),
            rng: std::ptr::from_mut(&mut *ctx.rng),
            cmd: std::ptr::from_mut(&mut *ctx.cmd),
        });
    }

    /// Hides the context again.
    pub(crate) fn leave(&mut self) {
        self.ctx = None;
    }

    /// Runs `f` on the current callback's context, or fails with
    /// [`HostTrap::OutsideCallback`] when the API is used outside one.
    fn with_ctx<R>(
        &mut self,
        f: impl FnOnce(&HostView, &mut Pcg32, &mut HostCommandQueue, &mut Book) -> R,
    ) -> Result<R, HostTrap> {
        match self.ctx {
            // SAFETY: the pointers come from a live `&mut HostCtx` in `enter`
            // and are cleared by `leave` before that borrow ends; the backend
            // does not touch the context in between, and imports run one at a
            // time on the calling thread.
            Some(raw) => Ok(unsafe { f(&*raw.view, &mut *raw.rng, &mut *raw.cmd, &mut self.book) }),
            None => Err(HostTrap::OutsideCallback),
        }
    }

    /// `pulse_coil(coil, ms)`.
    pub(crate) fn pulse_coil(&mut self, coil: i32, ms: i32) -> Result<(), HostTrap> {
        let coil = CoilId(id(coil, "pulse_coil", "coil")?);
        let ms = u16::try_from(ms).map_err(|_| HostTrap::DurationOutOfRange { ms })?;
        self.with_ctx(|_, _, q, b| b.note(q.pulse_coil(coil, ms)))
            .map(drop)
    }

    /// `hold_coil(coil, on)`.
    pub(crate) fn hold_coil(&mut self, coil: i32, on: i32) -> Result<(), HostTrap> {
        let coil = CoilId(id(coil, "hold_coil", "coil")?);
        let on = flag(on, "hold_coil", "on")?;
        self.with_ctx(|_, _, q, b| {
            if b.note(q.hold_coil(coil, on)) {
                b.set_held(coil, on);
            }
        })
    }

    /// `set_magnet(magnet, power)`.
    pub(crate) fn set_magnet(&mut self, m: i32, p: f32) -> Result<(), HostTrap> {
        let m = MagnetId(id(m, "set_magnet", "magnet")?);
        let p = unit(p, "set_magnet", "power")?;
        self.with_ctx(|_, _, q, b| b.note(q.set_magnet(m, p)))
            .map(drop)
    }

    /// `set_zipper(flipper, closed)`.
    pub(crate) fn set_zipper(&mut self, fl: i32, closed: i32) -> Result<(), HostTrap> {
        let fl = FlipperId(id(fl, "set_zipper", "flipper")?);
        let closed = flag(closed, "set_zipper", "closed")?;
        self.with_ctx(|_, _, q, b| b.note(q.set_zipper(fl, closed)))
            .map(drop)
    }

    /// `set_diverter(diverter, on)`.
    pub(crate) fn set_diverter(&mut self, d: i32, on: i32) -> Result<(), HostTrap> {
        let d = DiverterId(id(d, "set_diverter", "diverter")?);
        let on = flag(on, "set_diverter", "on")?;
        self.with_ctx(|_, _, q, b| b.note(q.set_diverter(d, on)))
            .map(drop)
    }

    /// `spawn_ball(dispenser, profile)`.
    pub(crate) fn spawn_ball(&mut self, d: i32, p: i32) -> Result<(), HostTrap> {
        let d = DispenserId(id(d, "spawn_ball", "dispenser")?);
        let p = ProfileId(id(p, "spawn_ball", "profile")?);
        self.with_ctx(|_, _, q, b| b.note(q.spawn_ball(d, p)))
            .map(drop)
    }

    /// `set_lamp(lamp, intensity)`.
    pub(crate) fn set_lamp(&mut self, lamp: i32, i: f32) -> Result<(), HostTrap> {
        let lamp = LampId(id(lamp, "set_lamp", "lamp")?);
        let i = unit(i, "set_lamp", "intensity")?;
        self.with_ctx(|_, _, q, b| b.note(q.set_lamp(lamp, i)))
            .map(drop)
    }

    /// `set_gi_tint(r, g, b, a)`.
    pub(crate) fn set_gi_tint(&mut self, r: f32, g: f32, bl: f32, a: f32) -> Result<(), HostTrap> {
        let tint = [
            unit(r, "set_gi_tint", "r")?,
            unit(g, "set_gi_tint", "g")?,
            unit(bl, "set_gi_tint", "b")?,
            unit(a, "set_gi_tint", "intensity")?,
        ];
        self.with_ctx(|_, _, q, _| q.set_gi_tint(tint))
    }

    /// `set_score(player, score)` with `player` in `1..=4`.
    pub(crate) fn set_score(&mut self, p: i32, s: i64) -> Result<(), HostTrap> {
        if !(1..=4).contains(&p) {
            return Err(HostTrap::PlayerOutOfRange { player: p });
        }
        // `p` is 1..=4, so `p - 1` fits a u8.
        self.with_ctx(|_, _, q, b| b.note(q.set_score((p - 1) as u8, s)))
            .map(drop)
    }

    /// `show_scene(scene)`.
    pub(crate) fn show_scene(&mut self, s: i32) -> Result<(), HostTrap> {
        let s = SceneId(id(s, "show_scene", "scene")?);
        self.with_ctx(|_, _, q, b| b.note(q.show_scene(s)))
            .map(drop)
    }

    /// `play_sound(sound, gain)`.
    pub(crate) fn play_sound(&mut self, s: i32, g: f32) -> Result<(), HostTrap> {
        let s = SoundId(id(s, "play_sound", "sound")?);
        let g = finite(g, "play_sound", "gain")?;
        if g < 0.0 {
            return Err(HostTrap::NegativeGain { gain: g });
        }
        self.with_ctx(|_, _, q, b| b.note(q.play_sound(s, g)))
            .map(drop)
    }

    /// `persist_set(key, value)`.
    pub(crate) fn persist_set(&mut self, k: i32, v: i64) -> Result<(), HostTrap> {
        let k = persist_key(k, "persist_set")?;
        self.with_ctx(|_, _, q, b| b.note(q.write_persist(k, v)))
            .map(drop)
    }

    /// `persist_get(key) -> i64`.
    pub(crate) fn persist_get(&mut self, k: i32) -> Result<i64, HostTrap> {
        let k = persist_key(k, "persist_get")?;
        self.with_ctx(|v, _, _, _| v.persist_value(k))
    }

    /// `switch(id) -> i32` (0 or 1).
    pub(crate) fn switch(&mut self, s: i32) -> Result<i32, HostTrap> {
        let s = SwitchId(id(s, "switch", "switch")?);
        self.with_ctx(|v, _, _, _| i32::from(v.switch_closed(s)))
    }

    /// `tick() -> i64`.
    pub(crate) fn tick(&mut self) -> Result<i64, HostTrap> {
        self.with_ctx(|v, _, _, _| v.tick as i64)
    }

    /// `balls_in_play() -> i32`.
    pub(crate) fn balls_in_play(&mut self) -> Result<i32, HostTrap> {
        self.with_ctx(|v, _, _, _| i32::from(v.balls_in_play))
    }

    /// `random(m, n) -> i64`: uniform in `[m, n]` from the host PCG, the
    /// draw sequence of Lua's `pinball.random(m, n)` ([`crate::rng::range`]).
    pub(crate) fn random(&mut self, m: i64, n: i64) -> Result<i64, HostTrap> {
        if m > n {
            return Err(HostTrap::EmptyInterval { m, n });
        }
        self.with_ctx(|_, rng, _, _| range(m, n, rng))
    }
}

/// What `id_of` needs from an engine: the guest's linear memory and its
/// fuel. Implemented by each engine's glue over its own caller type.
pub(crate) trait GuestMemory {
    /// The engine's error type (traps and fuel exhaustion).
    type Error;

    /// Converts a host trap into the engine's error (carrying
    /// [`HostTrap::text`]).
    fn trap(t: HostTrap) -> Self::Error;

    /// Size of the guest's linear memory, bytes, or `None` when the module
    /// has no memory to read from.
    fn size(&mut self) -> Option<usize>;

    /// Charges `units` fuel for host work done on the guest's behalf;
    /// exhausting the fuel fails with the engine's out-of-fuel error.
    fn charge(&mut self, units: u64) -> Result<(), Self::Error>;

    /// Runs `f` on guest memory `[start, start + len)` (already checked to
    /// be in bounds) and the instance's name tables.
    fn with_name<R>(
        &mut self,
        start: usize,
        len: usize,
        f: impl FnOnce(&[u8], &IdTables) -> R,
    ) -> R;
}

/// `id_of(kind, name_ptr, name_len) -> i32`: the id of the UTF-8 name at
/// `[ptr, ptr + len)` of guest memory in table `kind`, or −1. Checks, in
/// order: the kind, that there is a memory, that the name is in bounds;
/// then charges one fuel unit per name byte plus one for the call and looks
/// the name up. Usable outside the callbacks; never allocates on success.
pub(crate) fn id_of<M: GuestMemory>(
    m: &mut M,
    kind: i32,
    ptr: i32,
    len: i32,
) -> Result<i32, M::Error> {
    let k = usize::try_from(kind)
        .ok()
        .filter(|k| *k < KINDS)
        .ok_or_else(|| M::trap(HostTrap::IdOfKindOutOfRange { kind }))?;
    let size = m.size().ok_or_else(|| M::trap(HostTrap::IdOfNoMemory))?;
    // Pointers and lengths are unsigned 32-bit values in the guest.
    let (ptr, len) = (ptr as u32, len as u32);
    let (start, n) = (ptr as usize, len as usize);
    let in_bounds = start.checked_add(n).is_some_and(|end| end <= size);
    if !in_bounds {
        return Err(M::trap(HostTrap::IdOfOutOfBounds { start: ptr, len }));
    }
    // One fuel unit per name byte plus one for the call.
    m.charge(n as u64 + 1)?;
    Ok(m.with_name(start, n, |name, names| {
        names.lookup(k, name).map_or(-1, i32::from)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_core::SeedableRng;
    use proptest::prelude::*;

    #[test]
    fn holds_release_in_order_and_resume_after_overflow() {
        let mut b = Book::new();
        for c in 0..40u16 {
            b.set_held(CoilId(c * 3), true);
        }
        b.set_held(CoilId(u16::MAX), true);
        assert!(b.is_held(CoilId(u16::MAX)));
        let mut q = HostCommandQueue::default();
        b.release_holds(&mut q);
        assert_eq!(q.coil_holds.len(), 32);
        assert_eq!(q.coil_holds[0], (CoilId(0), false));
        assert_eq!(q.coil_holds[31], (CoilId(93), false));
        assert!(!b.any_held());
        assert!(b.releases_pending());
        q.clear();
        b.drain_releases(&mut q);
        assert_eq!(q.coil_holds.len(), 9);
        assert_eq!(q.coil_holds[8], (CoilId(u16::MAX), false));
        assert!(!b.releases_pending());
        b.set_held(CoilId(7), true);
        b.set_held(CoilId(7), false);
        assert!(!b.is_held(CoilId(7)));
        assert!(b.note(Ok(())));
        assert!(!b.note(Err(QueueOverflow)));
        assert_eq!(b.overflow, 1);
    }

    #[test]
    fn id_tables_sort_and_last_duplicate_wins() {
        let names = NameTables {
            switches: vec![("b".into(), SwitchId(2)), ("a".into(), SwitchId(1))],
            coils: vec![("kick".into(), CoilId(4)), ("kick".into(), CoilId(9))],
            persist: vec![("hs".into(), PersistKey(63))],
            ..NameTables::default()
        };
        let t = IdTables::new(&names);
        assert_eq!(t.lookup(0, b"a"), Some(1));
        assert_eq!(t.lookup(0, b"b"), Some(2));
        assert_eq!(t.lookup(0, b"c"), None);
        assert_eq!(t.lookup(1, b"kick"), Some(9));
        assert_eq!(t.lookup(10, b"hs"), Some(63));
        assert_eq!(t.lookup(2, b"kick"), None);
        assert_eq!(t.lookup(KINDS, b"a"), None);
    }

    #[test]
    fn validators() {
        assert!(id(-1, "t", "x").is_err());
        assert!(id(65536, "t", "x").is_err());
        assert_eq!(id(65535, "t", "x").unwrap(), 65535);
        assert!(flag(2, "t", "x").is_err());
        assert!(flag(-1, "t", "x").is_err());
        assert!(flag(1, "t", "x").unwrap());
        assert!(unit(f32::NAN, "t", "x").is_err());
        assert!(unit(1.0001, "t", "x").is_err());
        assert!(unit(-0.0001, "t", "x").is_err());
        assert_eq!(unit(1.0, "t", "x").unwrap(), 1.0);
        assert!(finite(f32::INFINITY, "t", "x").is_err());
        assert!(persist_key(64, "t").is_err());
        assert!(persist_key(-1, "t").is_err());
        assert_eq!(persist_key(63, "t").unwrap(), PersistKey(63));
        // Every message is `pinball.<function>: <argument description>`.
        let e = id(-1, "pulse_coil", "coil").unwrap_err().to_string();
        assert_eq!(e, "pinball.pulse_coil: coil id -1 out of range 0..=65535");
    }

    #[test]
    fn ctx_only_inside_callbacks() {
        let mut st = HostCore::new(Arc::default());
        assert!(st.with_ctx(|_, _, _, _| ()).is_err());
        let view = HostView::default();
        let mut rng = Pcg32::seed_from_u64(0);
        let mut cmd = HostCommandQueue::default();
        let mut ctx = HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        };
        st.enter(&mut ctx);
        st.with_ctx(|_, _, q, b| b.note(q.pulse_coil(CoilId(1), 5)))
            .unwrap();
        st.leave();
        assert!(st.with_ctx(|_, _, _, _| ()).is_err());
        assert_eq!(cmd.coil_pulses.as_slice(), &[(CoilId(1), 5)]);
    }

    // ---- #170 KP-076: the 18 functions through the engine-neutral API ----

    /// A callback context owned by the test.
    struct Ctx {
        view: HostView,
        rng: Pcg32,
        cmd: HostCommandQueue,
    }

    impl Ctx {
        fn new() -> Self {
            Self {
                view: HostView::default(),
                rng: Pcg32::seed_from_u64(7),
                cmd: HostCommandQueue::default(),
            }
        }

        /// Runs `f` on `core` inside a callback over this context.
        fn run<R>(&mut self, core: &mut HostCore, f: impl FnOnce(&mut HostCore) -> R) -> R {
            let mut ctx = HostCtx {
                view: &self.view,
                rng: &mut self.rng,
                cmd: &mut self.cmd,
            };
            core.enter(&mut ctx);
            let r = f(core);
            core.leave();
            r
        }
    }

    fn core() -> HostCore {
        HostCore::new(Arc::default())
    }

    /// SPEC §3.4, REQ-WEB-006: each command import writes its command, and
    /// a full list drops the command and counts it instead of trapping.
    #[test]
    fn commands_are_written_and_overflow_is_counted_spec_3_4() {
        let mut c = core();
        let mut x = Ctx::new();
        x.run(&mut c, |c| {
            c.pulse_coil(3, 40).unwrap();
            c.hold_coil(4, 1).unwrap();
            c.set_magnet(1, 0.5).unwrap();
            c.set_zipper(2, 1).unwrap();
            c.set_diverter(5, 0).unwrap();
            c.spawn_ball(1, 2).unwrap();
            c.set_lamp(9, 1.0).unwrap();
            c.set_gi_tint(0.0, 0.25, 0.5, 1.0).unwrap();
            c.set_score(4, -7).unwrap();
            c.show_scene(6).unwrap();
            c.play_sound(8, 2.5).unwrap();
            c.persist_set(63, 99).unwrap();
        });
        let q = &x.cmd;
        assert_eq!(q.coil_pulses.as_slice(), &[(CoilId(3), 40)]);
        assert_eq!(q.coil_holds.as_slice(), &[(CoilId(4), true)]);
        assert_eq!(q.magnets.as_slice(), &[(MagnetId(1), 0.5)]);
        assert_eq!(q.zippers.as_slice(), &[(FlipperId(2), true)]);
        assert_eq!(q.diverters.as_slice(), &[(DiverterId(5), false)]);
        assert_eq!(q.ball_spawns.as_slice(), &[(DispenserId(1), ProfileId(2))]);
        assert_eq!(q.lamps.as_slice(), &[(LampId(9), 1.0)]);
        assert_eq!(q.gi_tint, Some([0.0, 0.25, 0.5, 1.0]));
        assert_eq!(q.scores.as_slice(), &[(3, -7)]);
        assert_eq!(q.display_scenes.as_slice(), &[SceneId(6)]);
        assert_eq!(q.sounds.as_slice(), &[(SoundId(8), 2.5)]);
        assert_eq!(q.persist_writes.as_slice(), &[(PersistKey(63), 99)]);
        assert!(c.book.is_held(CoilId(4)));
        assert_eq!(c.book.overflow, 0);

        // Fill every list, then one more of each: dropped and counted.
        let mut c = core();
        let mut x = Ctx::new();
        x.run(&mut c, |c| {
            for _ in 0..256 {
                c.pulse_coil(1, 1).unwrap();
                c.hold_coil(2, 1).unwrap();
                c.set_magnet(1, 1.0).unwrap();
                c.set_zipper(1, 0).unwrap();
                c.set_diverter(1, 1).unwrap();
                c.spawn_ball(1, 1).unwrap();
                c.set_lamp(1, 0.0).unwrap();
                c.set_score(1, 1).unwrap();
                c.show_scene(1).unwrap();
                c.play_sound(1, 0.0).unwrap();
                c.persist_set(0, 1).unwrap();
            }
        });
        let q = &x.cmd;
        let kept = q.coil_pulses.len()
            + q.coil_holds.len()
            + q.magnets.len()
            + q.zippers.len()
            + q.diverters.len()
            + q.ball_spawns.len()
            + q.lamps.len()
            + q.scores.len()
            + q.display_scenes.len()
            + q.sounds.len()
            + q.persist_writes.len();
        assert_eq!(q.coil_holds.len(), 32);
        assert_eq!(q.lamps.len(), 256);
        assert_eq!(c.book.overflow as usize, 11 * 256 - kept);

        // A hold that does not fit does not change the hold bookkeeping.
        let mut c = core();
        let mut x = Ctx::new();
        x.run(&mut c, |c| {
            for coil in 0..33 {
                c.hold_coil(coil, 1).unwrap();
            }
        });
        assert!(c.book.is_held(CoilId(31)));
        assert!(!c.book.is_held(CoilId(32)));
        assert_eq!(c.book.overflow, 1);
    }

    /// SPEC §3.4: the read imports see the host view.
    #[test]
    fn reads_see_the_view_spec_3_4() {
        let mut c = core();
        let mut x = Ctx::new();
        x.view.tick = 1234;
        x.view.balls_in_play = 3;
        x.view.persist[5] = -42;
        x.view.switches[3] = 1 << 8; // switch 200
        x.run(&mut c, |c| {
            assert_eq!(c.tick(), Ok(1234));
            assert_eq!(c.balls_in_play(), Ok(3));
            assert_eq!(c.persist_get(5), Ok(-42));
            assert_eq!(c.switch(200), Ok(1));
            assert_eq!(c.switch(201), Ok(0));
        });
        assert!(x.cmd.is_empty());
    }

    /// SPEC §3.4, R3: `random` draws from the host PCG exactly like the
    /// shared helper (the Lua `pinball.random` sequence); `m > n` traps
    /// without drawing.
    #[test]
    fn random_uses_the_host_pcg_and_rejects_empty_intervals_spec_3_4() {
        let mut c = core();
        let mut x = Ctx::new();
        let mut reference = Pcg32::seed_from_u64(7);
        let got: Vec<i64> = x.run(&mut c, |c| {
            (0..64)
                .map(|i| c.random(-i, i * 1000 + 6).unwrap())
                .collect()
        });
        let want: Vec<i64> = (0..64)
            .map(|i| range(-i, i * 1000 + 6, &mut reference))
            .collect();
        assert_eq!(got, want);
        let before = x.rng.clone();
        let r = x.run(&mut c, |c| c.random(5, 4));
        assert_eq!(r, Err(HostTrap::EmptyInterval { m: 5, n: 4 }));
        assert_eq!(x.rng, before, "a trapping call draws nothing");
        assert_eq!(x.run(&mut c, |c| c.random(3, 3)), Ok(3));
        assert_eq!(
            x.run(&mut c, |c| c.random(i64::MIN, i64::MAX)).map(|_| ()),
            Ok(())
        );
    }

    /// SPEC §3.4: every context import traps outside a callback, after its
    /// arguments are validated.
    #[test]
    fn context_imports_trap_outside_callbacks_spec_3_4() {
        let mut c = core();
        let o = Err(HostTrap::OutsideCallback);
        assert_eq!(c.pulse_coil(1, 1), o);
        assert_eq!(c.hold_coil(1, 1), o);
        assert_eq!(c.set_magnet(1, 1.0), o);
        assert_eq!(c.set_zipper(1, 1), o);
        assert_eq!(c.set_diverter(1, 1), o);
        assert_eq!(c.spawn_ball(1, 1), o);
        assert_eq!(c.set_lamp(1, 1.0), o);
        assert_eq!(c.set_gi_tint(1.0, 1.0, 1.0, 1.0), o);
        assert_eq!(c.set_score(1, 1), o);
        assert_eq!(c.show_scene(1), o);
        assert_eq!(c.play_sound(1, 1.0), o);
        assert_eq!(c.persist_set(1, 1), o);
        assert_eq!(c.persist_get(1), Err(HostTrap::OutsideCallback));
        assert_eq!(c.switch(1), Err(HostTrap::OutsideCallback));
        assert_eq!(c.tick(), Err(HostTrap::OutsideCallback));
        assert_eq!(c.balls_in_play(), Err(HostTrap::OutsideCallback));
        assert_eq!(c.random(1, 2), Err(HostTrap::OutsideCallback));
        // Validation comes first.
        assert!(matches!(
            c.pulse_coil(-1, 1),
            Err(HostTrap::IdOutOfRange { .. })
        ));
    }

    /// SPEC §3.4, REQ-WEB-006: each validation failure of each import is
    /// the expected trap, and nothing is queued.
    #[test]
    fn validation_traps_spec_3_4() {
        use HostTrap as T;
        let mut c = core();
        let mut x = Ctx::new();
        let traps = x.run(&mut c, |c| {
            [
                c.pulse_coil(-1, 1),
                c.pulse_coil(1, 65_536),
                c.hold_coil(65_536, 1),
                c.hold_coil(1, 2),
                c.set_magnet(-2, 0.0),
                c.set_magnet(1, f32::NAN),
                c.set_magnet(1, 1.5),
                c.set_zipper(1, -1),
                c.set_diverter(1, 7),
                c.spawn_ball(-5, 0),
                c.spawn_ball(1, 70_000),
                c.set_lamp(1, f32::INFINITY),
                c.set_lamp(1, -0.5),
                c.set_gi_tint(1.0, 1.0, 2.0, 1.0),
                c.set_gi_tint(1.0, 1.0, 1.0, -1.0),
                c.set_score(0, 1),
                c.set_score(5, 1),
                c.show_scene(-1),
                c.play_sound(99_999, 1.0),
                c.play_sound(1, f32::INFINITY),
                c.play_sound(1, -1.0),
                c.persist_set(64, 1),
                c.persist_get(-1).map(drop),
                c.switch(65_536).map(drop),
                c.random(5, 4).map(drop),
            ]
        });
        let f = |func, what, value| T::IdOutOfRange { func, what, value };
        let b = |func, what, value| T::NotBoolean { func, what, value };
        let u = |func, what, value| T::OutsideUnit { func, what, value };
        let want = [
            f("pulse_coil", "coil", -1),
            T::DurationOutOfRange { ms: 65_536 },
            f("hold_coil", "coil", 65_536),
            b("hold_coil", "on", 2),
            f("set_magnet", "magnet", -2),
            T::NotFinite {
                func: "set_magnet",
                what: "power",
            },
            u("set_magnet", "power", 1.5),
            b("set_zipper", "closed", -1),
            b("set_diverter", "on", 7),
            f("spawn_ball", "dispenser", -5),
            f("spawn_ball", "profile", 70_000),
            T::NotFinite {
                func: "set_lamp",
                what: "intensity",
            },
            u("set_lamp", "intensity", -0.5),
            u("set_gi_tint", "b", 2.0),
            u("set_gi_tint", "intensity", -1.0),
            T::PlayerOutOfRange { player: 0 },
            T::PlayerOutOfRange { player: 5 },
            f("show_scene", "scene", -1),
            f("play_sound", "sound", 99_999),
            T::NotFinite {
                func: "play_sound",
                what: "gain",
            },
            T::NegativeGain { gain: -1.0 },
            T::PersistKeyOutOfRange {
                func: "persist_set",
                key: 64,
            },
            f("persist_get", "persist key", -1),
            f("switch", "switch", 65_536),
            T::EmptyInterval { m: 5, n: 4 },
        ];
        assert_eq!(traps.len(), want.len());
        for (got, want) in traps.iter().zip(want) {
            assert_eq!(*got, Err(want));
        }
        assert!(x.cmd.is_empty());
        assert_eq!(c.book.overflow, 0);
    }

    /// SPEC §3.4: `QueueMark` drops what a faulting callback queued, keeps
    /// what was there before, restores the overflow count and marks every
    /// dropped hold as held so the tilt release covers it.
    #[test]
    fn queue_mark_rolls_back_spec_3_4() {
        let mut c = core();
        let mut x = Ctx::new();
        x.run(&mut c, |c| {
            c.pulse_coil(1, 1).unwrap();
            c.set_gi_tint(0.5, 0.5, 0.5, 0.5).unwrap();
        });
        c.book.overflow = 3;
        let mark = QueueMark::new(&x.cmd, c.book.overflow);
        x.run(&mut c, |c| {
            c.pulse_coil(2, 2).unwrap();
            c.hold_coil(9, 0).unwrap();
            c.set_magnet(1, 1.0).unwrap();
            c.set_zipper(1, 1).unwrap();
            c.set_diverter(1, 1).unwrap();
            c.spawn_ball(1, 1).unwrap();
            c.set_lamp(1, 1.0).unwrap();
            c.set_gi_tint(1.0, 1.0, 1.0, 1.0).unwrap();
            c.set_score(1, 1).unwrap();
            c.show_scene(1).unwrap();
            c.play_sound(1, 1.0).unwrap();
            c.persist_set(1, 1).unwrap();
        });
        c.book.overflow = 10;
        mark.rollback(&mut x.cmd, &mut c.book);
        assert_eq!(x.cmd.coil_pulses.as_slice(), &[(CoilId(1), 1)]);
        assert_eq!(x.cmd.gi_tint, Some([0.5; 4]));
        let mut rest = x.cmd.clone();
        rest.coil_pulses.clear();
        rest.gi_tint = None;
        assert!(rest.is_empty());
        assert_eq!(c.book.overflow, 3);
        assert!(
            c.book.is_held(CoilId(9)),
            "a dropped release counts as held"
        );
        let mut q = HostCommandQueue::default();
        c.book.release_holds(&mut q);
        assert_eq!(q.coil_holds.as_slice(), &[(CoilId(9), false)]);
    }

    /// A test memory with its own fuel.
    struct Mock {
        mem: Option<Vec<u8>>,
        fuel: u64,
        names: IdTables,
    }

    #[derive(Debug, PartialEq)]
    enum MockErr {
        Trap(HostTrap),
        OutOfFuel,
    }

    impl GuestMemory for Mock {
        type Error = MockErr;
        fn trap(t: HostTrap) -> MockErr {
            MockErr::Trap(t)
        }
        fn size(&mut self) -> Option<usize> {
            self.mem.as_ref().map(Vec::len)
        }
        fn charge(&mut self, units: u64) -> Result<(), MockErr> {
            match self.fuel.checked_sub(units) {
                Some(rest) => {
                    self.fuel = rest;
                    Ok(())
                }
                None => {
                    self.fuel = 0;
                    Err(MockErr::OutOfFuel)
                }
            }
        }
        fn with_name<R>(
            &mut self,
            start: usize,
            len: usize,
            f: impl FnOnce(&[u8], &IdTables) -> R,
        ) -> R {
            let mem = self.mem.as_deref().unwrap_or_default();
            f(&mem[start..start + len], &self.names)
        }
    }

    fn mock(fuel: u64) -> Mock {
        let mut mem = vec![0u8; 64];
        mem[10..14].copy_from_slice(b"kick");
        mem[60..64].copy_from_slice(b"left");
        Mock {
            mem: Some(mem),
            fuel,
            names: IdTables::new(&NameTables {
                coils: vec![("kick".into(), CoilId(12))],
                switches: vec![("left".into(), SwitchId(3))],
                ..NameTables::default()
            }),
        }
    }

    /// SPEC §3.4, REQ-WEB-006: `id_of` finds names, returns −1 for unknown
    /// ones and charges exactly `len + 1` fuel per call.
    #[test]
    fn id_of_looks_up_and_charges_len_plus_one_req_web_006() {
        let mut m = mock(1000);
        assert_eq!(id_of(&mut m, 1, 10, 4), Ok(12));
        assert_eq!(m.fuel, 1000 - 5);
        assert_eq!(id_of(&mut m, 0, 10, 4), Ok(-1));
        assert_eq!(id_of(&mut m, 0, 60, 4), Ok(3));
        assert_eq!(id_of(&mut m, 10, 0, 0), Ok(-1));
        assert_eq!(id_of(&mut m, 0, 64, 0), Ok(-1), "empty name at the end");
        assert_eq!(m.fuel, 1000 - 5 - 5 - 5 - 1 - 1);
        // Exactly enough fuel succeeds; one short exhausts it.
        let mut m = mock(5);
        assert_eq!(id_of(&mut m, 1, 10, 4), Ok(12));
        assert_eq!(m.fuel, 0);
        let mut m = mock(4);
        assert_eq!(id_of(&mut m, 1, 10, 4), Err(MockErr::OutOfFuel));
        assert_eq!(m.fuel, 0);
    }

    /// SPEC §3.4: `id_of` traps on a bad kind, a missing memory and a name
    /// outside guest memory, in that order and without charging fuel.
    #[test]
    fn id_of_traps_spec_3_4() {
        let t = |t| Err(MockErr::Trap(t));
        let mut m = mock(100);
        assert_eq!(
            id_of(&mut m, 11, 0, 1),
            t(HostTrap::IdOfKindOutOfRange { kind: 11 })
        );
        assert_eq!(
            id_of(&mut m, -1, 0, 1),
            t(HostTrap::IdOfKindOutOfRange { kind: -1 })
        );
        assert_eq!(
            id_of(&mut m, 0, 63, 2),
            t(HostTrap::IdOfOutOfBounds { start: 63, len: 2 })
        );
        assert_eq!(
            id_of(&mut m, 0, 1, -1),
            t(HostTrap::IdOfOutOfBounds {
                start: 1,
                len: u32::MAX
            })
        );
        assert_eq!(
            id_of(&mut m, 0, -1, 1),
            t(HostTrap::IdOfOutOfBounds {
                start: u32::MAX,
                len: 1
            })
        );
        assert_eq!(m.fuel, 100);
        m.mem = None;
        assert_eq!(id_of(&mut m, 0, 0, 0), t(HostTrap::IdOfNoMemory));
        assert_eq!(
            id_of(&mut m, 12, 0, 0),
            t(HostTrap::IdOfKindOutOfRange { kind: 12 })
        );
    }

    /// SPEC §3.4, REQ-WEB-006: each trap kind has one fixed text (one
    /// assertion per variant), the messages the native backend has always
    /// reported.
    #[test]
    fn trap_texts_are_fixed_req_web_006() {
        use HostTrap as T;
        let cases: [(HostTrap, &str); 13] = [
            (
                T::IdOutOfRange {
                    func: "pulse_coil",
                    what: "coil",
                    value: -1,
                },
                "pinball.pulse_coil: coil id -1 out of range 0..=65535",
            ),
            (
                T::NotBoolean {
                    func: "hold_coil",
                    what: "on",
                    value: 2,
                },
                "pinball.hold_coil: on must be a boolean (0 or 1), got 2",
            ),
            (
                T::NotFinite {
                    func: "play_sound",
                    what: "gain",
                },
                "pinball.play_sound: gain must be a finite number",
            ),
            (
                T::OutsideUnit {
                    func: "set_magnet",
                    what: "power",
                    value: 1.5,
                },
                "pinball.set_magnet: power 1.5 outside 0..1",
            ),
            (
                T::PersistKeyOutOfRange {
                    func: "persist_set",
                    key: 64,
                },
                "pinball.persist_set: persist key 64 out of range 0..64",
            ),
            (
                T::DurationOutOfRange { ms: -1 },
                "pinball.pulse_coil: duration -1 out of range 0..=65535",
            ),
            (
                T::PlayerOutOfRange { player: 5 },
                "pinball.set_score: player 5 out of range 1..=4",
            ),
            (
                T::NegativeGain { gain: -1.0 },
                "pinball.play_sound: gain -1 is negative",
            ),
            (
                T::EmptyInterval { m: 5, n: 4 },
                "pinball.random: interval is empty ([5, 4])",
            ),
            (
                T::IdOfKindOutOfRange { kind: 11 },
                "pinball.id_of: kind 11 out of range 0..=10",
            ),
            (
                T::IdOfNoMemory,
                "pinball.id_of: the module exports no memory",
            ),
            (
                T::IdOfOutOfBounds {
                    start: 65_535,
                    len: 2,
                },
                "pinball.id_of: name at 65535+2 is out of bounds of guest memory",
            ),
            (
                T::OutsideCallback,
                "the pinball API is only available inside on_init, on_tick and on_switch_edge",
            ),
        ];
        for (t, text) in cases {
            assert_eq!(t.text(), text);
            assert_eq!(t.to_string(), text);
        }
        // Value-free traps borrow their text (no allocation).
        assert!(matches!(T::OutsideCallback.text(), Cow::Borrowed(_)));
        assert!(matches!(T::IdOfNoMemory.text(), Cow::Borrowed(_)));
    }

    /// D10: `IdTables::new` uses the kind order of the Lua tables (`id_of`
    /// kind i is the i-th Lua table) in every build, also when it reads the
    /// public fields because no native backend is built.
    #[test]
    fn kind_order_matches_the_lua_tables_d10() {
        let names = NameTables {
            switches: vec![("a".into(), SwitchId(0))],
            coils: vec![("b".into(), CoilId(1))],
            lamps: vec![("c".into(), LampId(2))],
            magnets: vec![("d".into(), MagnetId(3))],
            diverters: vec![("e".into(), DiverterId(4))],
            flippers: vec![("f".into(), FlipperId(5))],
            dispensers: vec![("g".into(), DispenserId(6))],
            profiles: vec![("h".into(), ProfileId(7))],
            sounds: vec![("i".into(), SoundId(8))],
            scenes: vec![("j".into(), SceneId(9))],
            persist: vec![("k".into(), PersistKey(10))],
        };
        let want: Vec<Vec<(&str, u16)>> = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"]
            .iter()
            .zip(0u16..)
            .map(|(n, id)| vec![(*n, id)])
            .collect();
        assert_eq!(kinds(&names).to_vec(), want);
        assert_eq!(fields(&names).to_vec(), want);
        let t = IdTables::new(&names);
        for (kind, (n, id)) in want.iter().map(|v| v[0]).enumerate() {
            assert_eq!(t.lookup(kind, n.as_bytes()), Some(id));
        }
    }

    /// Any trap the validators can produce, with arbitrary values.
    fn any_trap() -> impl Strategy<Value = HostTrap> {
        use HostTrap as T;
        let func = prop::sample::select(vec!["pulse_coil", "set_lamp", "switch", "persist_get"]);
        let what = prop::sample::select(vec!["coil", "intensity", "switch", "persist key"]);
        prop_oneof![
            (func.clone(), what.clone(), any::<i32>())
                .prop_map(|(func, what, value)| T::IdOutOfRange { func, what, value }),
            (func.clone(), what.clone(), any::<i32>())
                .prop_map(|(func, what, value)| T::NotBoolean { func, what, value }),
            (func.clone(), what.clone()).prop_map(|(func, what)| T::NotFinite { func, what }),
            (func.clone(), what, any::<f32>()).prop_map(|(func, what, value)| T::OutsideUnit {
                func,
                what,
                value
            }),
            (func, any::<u16>()).prop_map(|(func, key)| T::PersistKeyOutOfRange { func, key }),
            any::<i32>().prop_map(|ms| T::DurationOutOfRange { ms }),
            any::<i32>().prop_map(|player| T::PlayerOutOfRange { player }),
            any::<f32>().prop_map(|gain| T::NegativeGain { gain }),
            (any::<i64>(), any::<i64>()).prop_map(|(m, n)| T::EmptyInterval { m, n }),
            any::<i32>().prop_map(|kind| T::IdOfKindOutOfRange { kind }),
            Just(T::IdOfNoMemory),
            (any::<u32>(), any::<u32>()).prop_map(|(start, len)| T::IdOfOutOfBounds { start, len }),
            Just(T::OutsideCallback),
        ]
    }

    proptest! {
        /// REQ-WEB-006: a trap's text depends only on the trap: the same on
        /// every call, through `Display` as through `text`, and an engine
        /// whose error is built from it (the mock here, wasmtime in
        /// `host.rs`) reports exactly it.
        #[test]
        fn trap_text_is_a_pure_function_of_the_trap_req_web_006(t in any_trap()) {
            let a = t.text();
            prop_assert_eq!(&a, &t.text());
            prop_assert_eq!(a.as_ref(), t.to_string());
            let copy = t;
            prop_assert_eq!(a.as_ref(), copy.text());
            let first_line_ok = a.starts_with("pinball.") || t == HostTrap::OutsideCallback;
            prop_assert!(first_line_ok, "{}", a);
            match Mock::trap(t) {
                MockErr::Trap(back) => prop_assert_eq!(back.text(), a),
                MockErr::OutOfFuel => prop_assert!(false),
            }
        }

        /// SPEC §3.4, R11: `id_of` never panics and charges `len + 1` fuel
        /// exactly when it gets past the bounds check, for any arguments.
        #[test]
        fn id_of_never_panics_and_charges_exactly_r11(
            kind in -2i32..14, ptr in any::<i32>(), len in any::<i32>(), mem in prop::bool::ANY,
        ) {
            let mut m = mock(1 << 40);
            if !mem {
                m.mem = None;
            }
            let before = m.fuel;
            let r = id_of(&mut m, kind, ptr, len);
            let spent = before - m.fuel;
            match r {
                Ok(_) => prop_assert_eq!(spent, u64::from(len as u32) + 1),
                Err(_) => prop_assert_eq!(spent, 0),
            }
        }
    }
}
