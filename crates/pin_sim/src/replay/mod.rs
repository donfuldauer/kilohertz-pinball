//! Record and replay.
//!
//! Owner: Subphase 2.5. Stub created by Subphase 1.1.
//!
//! A [`Recording`] is everything needed to reproduce a run on the same
//! binary and machine: the RNG seed and session settings, the bundle's
//! [`table_hash`](crate::Simulation::table_hash), the number of ticks, and
//! every input event with the tick it was fed to. [`Recorder`] produces one
//! while stepping a [`Simulation`]; [`replay`] loads the bundle with the
//! recorded seed and session, refuses a different table, feeds the same events on the
//! same ticks and returns the final [`state_hash`](crate::Simulation::state_hash).
//! State injected through the test API while recording is not recorded.
//!
//! # File format (little-endian)
//!
//! Writers emit v2. Readers also accept v1, whose 44-byte header ends
//! after the count. A v1 recording gets [`SessionSettings::default`]
//! (Standard, one player, Normal difficulty, Realistic physics). Saving
//! it upgrades the header and checksum while preserving every payload bit.
//! In v2, tags use their stable `index()` values. Invalid tags, nonzero
//! reserved bytes or any [`SessionSettings::new`] correction are errors,
//! including for inactive parameters and Tournament overrides.
//!
//! | offset | size | field |
//! |---|---|---|
//! | 0 | 8 | magic `b"KHZREPL\0"` |
//! | 8 | 4 | version `u32` = 2 |
//! | 12 | 8 | seed `u64` |
//! | 20 | 8 | table hash `u64` |
//! | 28 | 8 | ticks `u64` |
//! | 36 | 8 | event count `n` `u64` |
//! | 44 | 4 | mode, players, player limit, difficulty (each `u8`) |
//! | 48 | 4 | preset, Practice minutes (0 untimed), Time minutes, Arcade ball-save seconds (each `u8`) |
//! | 52 | 4 | flips, distance in metres (each `u16`) |
//! | 56 | 4 | Arcade score step `u32` |
//! | 60 | 4 | Arcade switch hits, slow scale in per mille (each `u16`) |
//! | 64 | 2 | slow duration in seconds, reserved zero (each `u8`) |
//! | 66 | 2 | Tournament pitch raise in millidegrees `u16` |
//! | 68 | 10 | flipper strength, flipper rubber liveliness, bumper/sling strength, rolling friction, rubber restitution (each `u16` per mille) |
//! | 78 | 2 | pitch offset in millidegrees `i16` |
//! | 80 | 4 | nudge strength, tilt sensitivity (each `u16` per mille) |
//! | 84 | 24·n | events |
//! | 84 + 24·n | 8 | FNV-1a 64 of every byte before it |
//!
//! An event is 24 bytes: tick `u64`, timestamp (ns) `u64`, kind `u8`
//! (0 button, 1 axis), code `u8` (`CabinetInput` / `CabinetAxis` index in
//! their `ALL` order), two zero bytes, then for a button the `u32` 0/1 and
//! for an axis the `f32` bits (finite). Ticks are 1-based, non-decreasing
//! and at most `ticks`, and `ticks` is at most [`MAX_TICKS`] (2³² ticks,
//! about 49.7 days of simulated time) so a valid-looking file cannot ask for
//! a practically endless replay.
//!
//! [`Recording::from_bytes`] never panics, and allocates at most one
//! event vector sized from a count it has checked against the input length.
//!
//! # Recorded bot games
//!
//! [`game`] holds the separate [`GameRecording`] format: the operations an
//! autoplay bot applied between ticks (forced cabinet switches and nudges),
//! replayed without the bot by [`replay_game`] (`pin_sim soak
//! --record-games`, `pin_sim <bundle> --replay-game FILE`).

pub mod game;
mod header;

use header::Header;
pub use header::check_settings;

pub use game::{
    GameOp, GameOpSink, GameRecording, GameReplay, apply_game_op, replay_game,
    replay_game_with_settings,
};

use core::fmt;
use pin_core::SessionSettings;
use pin_core::input::{CabinetAxis, CabinetInput, InputEvent, InputEventKind};
use pin_core::sim::SimStep;
use std::path::Path;

use crate::hash::fnv1a64;
use crate::{SimConfig, SimError, Simulation};

/// File magic.
pub const MAGIC: [u8; 8] = *b"KHZREPL\0";
/// Current format version.
pub const VERSION: u32 = 2;
/// Header size, bytes.
pub const HEADER_BYTES: usize = 84;
/// Size of one event, bytes.
pub const EVENT_BYTES: usize = 24;
/// Largest `ticks` a recording may declare (2³² ticks ≈ 49.7 days of
/// simulated time); [`Recording::from_bytes`] and [`replay`] refuse more
/// with [`ReplayError::TooManyTicks`].
pub const MAX_TICKS: u64 = 1 << 32;
/// Size of the checksum trailer, bytes.
pub const TRAILER_BYTES: usize = 8;

/// A recorded run (see the [module documentation](self)).
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    /// RNG seed of the run ([`SimConfig::seed`]).
    pub seed: u64,
    /// [`Simulation::table_hash`] of the bundle.
    pub table_hash: u64,
    /// Game-start settings. Version 1 recordings use [`SessionSettings::default`].
    pub session: SessionSettings,
    /// Number of ticks run.
    pub ticks: u64,
    /// `(tick, event)` in feeding order (ticks non-decreasing).
    pub events: Vec<(u64, InputEvent)>,
}

/// Why a recording could not be read or replayed.
#[derive(Clone, Debug, PartialEq)]
pub enum ReplayError {
    /// The bytes do not start with [`MAGIC`].
    BadMagic,
    /// A version this build cannot read.
    UnsupportedVersion(u32),
    /// The bytes end early, or carry trailing data, for the declared event
    /// count.
    BadLength {
        /// Bytes the header implies (saturating).
        expected: u64,
        /// Bytes given.
        actual: u64,
    },
    /// The checksum trailer does not match.
    Checksum,
    /// Event `index` is malformed (unknown kind or code, a non-0/1 button
    /// value, a non-finite axis value, a tick of 0, above `ticks` or
    /// decreasing).
    BadEvent {
        /// Event index.
        index: u64,
    },
    /// The recording declares more than [`MAX_TICKS`] ticks.
    TooManyTicks(u64),
    /// A v2 recording contains a noncanonical session.
    BadSettings {
        /// Invalid setting or reserved byte.
        field: &'static str,
    },
    /// The recorded and requested sessions differ.
    SettingsMismatch {
        /// First differing setting in wire order.
        field: &'static str,
    },
    /// The bundle is not the recorded table.
    TableMismatch {
        /// The recording's table hash.
        recorded: u64,
        /// The bundle's table hash.
        bundle: u64,
    },
    /// Loading the bundle failed.
    Sim(SimError),
    /// Reading or writing a file failed.
    Io(String),
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplayError::BadMagic => f.write_str("not a replay file (bad magic)"),
            ReplayError::UnsupportedVersion(v) => {
                write!(
                    f,
                    "unsupported replay version {v} (expected 1 or {VERSION})"
                )
            }
            ReplayError::BadLength { expected, actual } => write!(
                f,
                "replay file length {actual} does not match its header ({expected} bytes)"
            ),
            ReplayError::Checksum => f.write_str("replay file checksum mismatch"),
            ReplayError::TooManyTicks(t) => {
                write!(f, "replay declares {t} ticks (at most {MAX_TICKS})")
            }
            ReplayError::BadEvent { index } => write!(f, "replay event {index} is malformed"),
            ReplayError::BadSettings { field } => write!(f, "invalid replay setting {field}"),
            ReplayError::SettingsMismatch { field } => {
                write!(f, "replay settings mismatch at {field}")
            }
            ReplayError::TableMismatch { recorded, bundle } => write!(
                f,
                "recording is for table {recorded:016x}, bundle is {bundle:016x} (table hash mismatch)"
            ),
            ReplayError::Sim(e) => write!(f, "{e}"),
            ReplayError::Io(m) => write!(f, "I/O error: {m}"),
        }
    }
}

impl std::error::Error for ReplayError {}

impl From<SimError> for ReplayError {
    fn from(e: SimError) -> Self {
        ReplayError::Sim(e)
    }
}

fn input_code(i: CabinetInput) -> u8 {
    i.index() as u8
}

fn axis_code(a: CabinetAxis) -> u8 {
    CabinetAxis::ALL.iter().position(|&x| x == a).unwrap_or(0) as u8
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(a)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    let mut a = [0u8; 4];
    a.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(a)
}

impl Recording {
    /// An empty recording for `seed` and `table_hash` with the default session.
    #[must_use]
    pub fn new(seed: u64, table_hash: u64) -> Self {
        Self {
            seed,
            table_hash,
            session: SessionSettings::default(),
            ticks: 0,
            events: Vec::new(),
        }
    }

    /// The version 2 file bytes (format in the [module documentation](self)).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Header {
            seed: self.seed,
            table_hash: self.table_hash,
            ticks: self.ticks,
            session: self.session,
        }
        .encode(&MAGIC, self.events.len());
        for (tick, e) in &self.events {
            out.extend_from_slice(&tick.to_le_bytes());
            out.extend_from_slice(&e.timestamp_ns.to_le_bytes());
            let (kind, code, value) = match e.kind {
                InputEventKind::Button { input, pressed } => {
                    (0u8, input_code(input), u32::from(pressed))
                }
                InputEventKind::Axis { axis, value } => (1u8, axis_code(axis), value.to_bits()),
            };
            out.extend_from_slice(&[kind, code, 0, 0]);
            out.extend_from_slice(&value.to_le_bytes());
        }
        let sum = fnv1a64(&out);
        out.extend_from_slice(&sum.to_le_bytes());
        out
    }

    /// Parses v1 (default session) or v2 (validated session) bytes. Never panics; the only allocation is the event
    /// vector, sized from a count already checked against `bytes.len()`.
    ///
    /// # Errors
    /// See [`ReplayError`] (`BadMagic`, `UnsupportedVersion`, `BadLength`,
    /// `Checksum`, `TooManyTicks`, `BadSettings`, `BadEvent`).
    pub fn from_bytes(bytes: &[u8]) -> Result<Recording, ReplayError> {
        let (
            Header {
                seed,
                table_hash,
                ticks,
                session,
            },
            payload,
        ) = Header::parse(bytes, &MAGIC)?;
        let records = payload.chunks_exact(EVENT_BYTES);
        let mut events = Vec::with_capacity(records.len());
        let mut last_tick = 0u64;
        for (index, bytes) in records.enumerate() {
            let bad = || ReplayError::BadEvent {
                index: index as u64,
            };
            let tick = u64_at(bytes, 0);
            let timestamp_ns = u64_at(bytes, 8);
            let (kind, code) = (bytes[16], usize::from(bytes[17]));
            if bytes[18] != 0 || bytes[19] != 0 {
                return Err(bad());
            }
            let value = u32_at(bytes, 20);
            if tick == 0 || tick > ticks || tick < last_tick {
                return Err(bad());
            }
            last_tick = tick;
            let ev = match kind {
                0 => {
                    let input = *CabinetInput::ALL.get(code).ok_or_else(bad)?;
                    if value > 1 {
                        return Err(bad());
                    }
                    InputEvent::button(timestamp_ns, input, value == 1)
                }
                1 => {
                    let axis = *CabinetAxis::ALL.get(code).ok_or_else(bad)?;
                    let v = f32::from_bits(value);
                    if !v.is_finite() {
                        return Err(bad());
                    }
                    InputEvent::axis(timestamp_ns, axis, v)
                }
                _ => return Err(bad()),
            };
            events.push((tick, ev));
        }
        Ok(Recording {
            seed,
            table_hash,
            session,
            ticks,
            events,
        })
    }

    /// Writes [`to_bytes`](Self::to_bytes) to `path`.
    ///
    /// # Errors
    /// [`ReplayError::Io`].
    pub fn save(&self, path: &Path) -> Result<(), ReplayError> {
        std::fs::write(path, self.to_bytes()).map_err(|e| ReplayError::Io(e.to_string()))
    }

    /// Reads and parses `path` (at most 1 GiB).
    ///
    /// # Errors
    /// [`ReplayError::Io`] and the [`from_bytes`](Self::from_bytes) errors.
    pub fn load(path: &Path) -> Result<Recording, ReplayError> {
        const MAX_FILE: u64 = 1 << 30;
        let file = std::fs::File::open(path).map_err(|e| ReplayError::Io(e.to_string()))?;
        Recording::from_bytes(&read_capped(file, MAX_FILE)?)
    }

    /// The events fed on `tick`, in order (`events` is sorted by tick).
    #[must_use]
    pub fn events_on(&self, tick: u64) -> &[(u64, InputEvent)] {
        let lo = self.events.partition_point(|(t, _)| *t < tick);
        let hi = self.events.partition_point(|(t, _)| *t <= tick);
        &self.events[lo..hi]
    }
}

/// Reads all of `r`, but at most `max + 1` bytes: more than `max` is an
/// error, whatever size the source claimed beforehand.
fn read_capped(r: impl std::io::Read, max: u64) -> Result<Vec<u8>, ReplayError> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    r.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| ReplayError::Io(e.to_string()))?;
    if bytes.len() as u64 > max {
        return Err(ReplayError::Io(format!(
            "more than {max} bytes is too large"
        )));
    }
    Ok(bytes)
}

/// Steps a [`Simulation`] and records every tick's input events.
///
/// Recording appends to a `Vec` (it allocates); it is a tool around the
/// simulation, not part of the sim-thread tick.
pub struct Recorder {
    sim: Simulation,
    rec: Recording,
    /// The current tick's inputs after [`replay_safe`].
    scratch: Vec<InputEvent>,
}

/// The form of `e` a recording can hold, with the same effect on input
/// ingestion (`pin_input::InputIngest`): an axis value of ±∞ is clamped to
/// the axis range (ingestion clamps it the same way), and a NaN axis event,
/// which ingestion ignores, is dropped (`None`). The file format only holds
/// finite axis values.
fn replay_safe(e: InputEvent) -> Option<InputEvent> {
    match e.kind {
        InputEventKind::Axis { axis, value } if !value.is_finite() => {
            if value.is_nan() {
                return None;
            }
            let (lo, hi) = pin_input::events::axis_range(axis);
            Some(InputEvent::axis(e.timestamp_ns, axis, value.clamp(lo, hi)))
        }
        _ => Some(e),
    }
}

impl Recorder {
    /// Starts recording `sim`, which must be at tick 0 (just loaded; the
    /// seed, session and table hash are taken from it).
    /// [`replay`] starts from a fresh load, so a run
    /// that already advanced could not be reproduced. For the same reason
    /// `sim` must run with the default script limits
    /// ([`SimConfig::default`]'s `lua` and `wasm`), which [`replay`] uses:
    /// the recording does not store limits.
    ///
    /// # Panics
    /// When `sim` has already run a tick, or runs with non-default script
    /// limits.
    #[must_use]
    pub fn new(sim: Simulation) -> Self {
        assert_eq!(
            sim.tick(),
            0,
            "Recorder::new needs a simulation at tick 0 (a recording replays from load)"
        );
        let (cfg, default) = (sim.config(), SimConfig::default());
        assert!(
            cfg.lua == default.lua && cfg.wasm == default.wasm,
            "Recorder::new needs the default script limits (a recording replays with \
             SimConfig::default()'s limits): lua {:?}, wasm {:?}",
            cfg.lua,
            cfg.wasm
        );
        let rec = Recording {
            session: cfg.session,
            ..Recording::new(cfg.seed, sim.table_hash())
        };
        Self {
            sim,
            rec,
            scratch: Vec::new(),
        }
    }

    /// Records `inputs` for the next tick, then runs that tick.
    ///
    /// Non-finite axis values cannot be stored, so `inputs` are first put in
    /// their replay-safe form (NaN axis events dropped, ±∞ clamped to the
    /// axis range; ingestion would ignore and clamp them the same way), and
    /// the tick runs on exactly the recorded events: the replay feeds the
    /// same events and reaches the same state hash.
    pub fn step(&mut self, inputs: &[InputEvent]) {
        let tick = self.sim.tick() + 1;
        self.scratch.clear();
        self.scratch
            .extend(inputs.iter().copied().filter_map(replay_safe));
        for e in &self.scratch {
            self.rec.events.push((tick, *e));
        }
        self.rec.ticks = tick;
        let mut out = *self.sim.snapshot();
        self.sim.step_1ms(tick, &self.scratch, &mut out);
    }

    /// The simulation.
    #[must_use]
    pub fn sim(&self) -> &Simulation {
        &self.sim
    }

    /// The recording so far.
    #[must_use]
    pub fn recording(&self) -> &Recording {
        &self.rec
    }

    /// Ends recording.
    #[must_use]
    pub fn finish(self) -> (Simulation, Recording) {
        (self.sim, self.rec)
    }

    /// Plays a trusted recording. Use [`Self::try_play`] for untrusted data.
    ///
    /// # Panics
    /// If the tick count exceeds [`MAX_TICKS`] or the table or session differs.
    pub fn play(sim: &mut Simulation, rec: &Recording) -> u64 {
        Self::try_play(sim, rec).expect("recording must match the simulation")
    }

    /// Feed recorded inputs from the next tick through `rec.ticks` and return
    /// the final state hash. Normally `sim` starts at tick zero with `rec.seed`.
    ///
    /// # Errors
    /// [`ReplayError::TooManyTicks`], [`ReplayError::TableMismatch`] or
    /// [`ReplayError::SettingsMismatch`] before any tick, even on a continuation.
    pub fn try_play(sim: &mut Simulation, rec: &Recording) -> Result<u64, ReplayError> {
        check_playback(sim, rec.table_hash, rec.session, rec.ticks)?;
        let mut scratch = Vec::new();
        let mut out = *sim.snapshot();
        let mut next = 0usize;
        for tick in (sim.tick() + 1)..=rec.ticks {
            scratch.clear();
            while next < rec.events.len() && rec.events[next].0 <= tick {
                if rec.events[next].0 == tick {
                    scratch.push(rec.events[next].1);
                }
                next += 1;
            }
            sim.step_1ms(tick, &scratch, &mut out);
        }
        Ok(sim.state_hash())
    }
}

/// Checks the bundle's table hash against `rec` (before building anything or
/// running `on_init`), loads it with the recorded seed and session, replays `rec` and
/// returns the final [`Simulation::state_hash`].
///
/// The script runs with the default engine limits
/// ([`SimConfig::default`]: `LuaConfig::engine()` / `WasmConfig::engine()`);
/// the recording omits script limits, so a run recorded with other limits
/// does not replay identically.
///
/// Run it on a thread with enough stack for a Wasm script (see
/// [`Simulation`]).
///
/// # Errors
/// [`ReplayError::TooManyTicks`] above [`MAX_TICKS`];
/// [`ReplayError::Sim`] when the bundle cannot be opened or read;
/// [`ReplayError::TableMismatch`] when it is not the recorded table (even if
/// it would not load); [`ReplayError::Sim`] when the recorded table does not
/// load.
pub fn replay(bundle: &Path, rec: &Recording) -> Result<u64, ReplayError> {
    let config = checked_config(bundle, rec.seed, rec.table_hash, rec.session, rec.ticks)?;
    let mut sim = Simulation::load(bundle, config)?;
    Recorder::try_play(&mut sim, rec)
}

/// Replay only if the complete recorded session matches `expected`.
///
/// # Errors
/// [`ReplayError::SettingsMismatch`] before opening the bundle or initializing
/// scripts, otherwise the same errors as [`replay`].
pub fn replay_with_settings(
    bundle: &Path,
    rec: &Recording,
    expected: SessionSettings,
) -> Result<u64, ReplayError> {
    check_settings(rec.session, expected)?;
    replay(bundle, rec)
}

fn check_ticks(ticks: u64) -> Result<(), ReplayError> {
    if ticks > MAX_TICKS {
        return Err(ReplayError::TooManyTicks(ticks));
    }
    Ok(())
}

fn check_table(recorded: u64, bundle: u64) -> Result<(), ReplayError> {
    if recorded != bundle {
        return Err(ReplayError::TableMismatch { recorded, bundle });
    }
    Ok(())
}

// Pre-load check prevents script initialization on the wrong table.
fn checked_config(
    bundle: &Path,
    seed: u64,
    table_hash: u64,
    session: SessionSettings,
    ticks: u64,
) -> Result<SimConfig, ReplayError> {
    check_ticks(ticks)?;
    let vfs = pin_assets::Vfs::open(bundle).map_err(SimError::from)?;
    check_table(table_hash, crate::load::bundle_hash(&vfs)?)?;
    Ok(SimConfig {
        seed,
        session,
        ..SimConfig::default()
    })
}

// Also check the actual load, including callers supplying their own simulation.
fn check_playback(
    sim: &Simulation,
    table_hash: u64,
    session: SessionSettings,
    ticks: u64,
) -> Result<(), ReplayError> {
    check_ticks(ticks)?;
    check_table(table_hash, sim.table_hash())?;
    check_settings(session, sim.config().session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_capped_enforces_the_limit_on_the_bytes_read() {
        // A source longer than the cap is rejected after reading cap + 1
        // bytes, whatever its size looked like beforehand.
        let big = std::io::repeat(7u8);
        assert!(matches!(read_capped(big, 16), Err(ReplayError::Io(_))));
        assert_eq!(read_capped(&[1u8; 16][..], 16).unwrap(), vec![1u8; 16]);
        assert!(read_capped(&[1u8; 17][..], 16).is_err());
        assert!(read_capped(&[][..], 16).unwrap().is_empty());
    }
}
