//! Latency trace (`pin_app --latency-trace <file>`, REQ-LAT-003, KP-002).
//!
//! The trace records, for every button event the sim loop delivers to the
//! step, the SDL timestamp, the tick that applied it, the tick the bat first
//! moved, the first presented frame that drew it and that frame's present
//! time, so the windowed harness (`crates/pin_app/tests/windowed/`) can check
//! REQ-LAT-001 (key to photon, in presented frames), REQ-LAT-002 (dropped
//! ticks) and REQ-LAT-004 (key to coil) on the real windowed app.
//!
//! # Real-time constraints (D5, R4)
//!
//! [`latency_trace`] allocates every buffer before the threads start: one
//! [`pin_core::spsc`] ring per producer (input rows and bat-move rows from
//! the sim thread, frame rows from the render thread). The sim thread
//! ([`SimTraceWriter`], driven by [`SimLoop`](super::SimLoop)) and the
//! render thread ([`FrameTraceWriter`]) only push fixed-size records; a
//! full ring is a counted overflow ([`TraceOverflows`]), never a panic, a
//! block or an allocation. The main thread drains the rings with
//! [`TraceCollector::collect`] after every thread was joined and writes the
//! file ([`CollectedTrace::to_csv`]). The trace file is created on the main
//! thread at startup and written on the main thread after every sim, render
//! and audio thread was joined; no thread that runs a tick or draws a frame
//! touches the filesystem (the same class as the startup table load).
//! Without `--latency-trace` none of this exists: no writer is installed and
//! the loops run their default paths.
//!
//! # Bat angles and the raised direction
//!
//! [`FlipperState::angle_rad`](pin_core::snapshot::FlipperState::angle_rad)
//! is the bat's angle relative to its rest angle, signed like the flipper's
//! `sweep_angle_deg` (`pin_physics`' `FlipperSet::relative_angle_rad` is
//! `sign * q`, where the travel `q` runs from 0 at the rest stop to the
//! sweep at the end stop and `sign` is the sign of `sweep_angle_deg`). The
//! energised direction, the one that raises the bat, is therefore the sign
//! of the sweep: increasing `angle_rad` for a positive sweep, decreasing for
//! a negative one (the grey-box table's right flipper). [`FlipperBindings`]
//! carries that sign per flipper ([`FlipperBindings::of_flippers`]).
//!
//! # File format (version 1)
//!
//! UTF-8 text, `\n` line ends, comma separated, integers only (ns, ticks,
//! frame indices); an empty field means "none". Three parts, in order:
//!
//! 1. The **event table**: the header line
//!    [`EVENT_HEADER`] followed by one row per delivered button event, in
//!    delivery order:
//!    * `event_seq`: 0-based sequence number of the recorded button event
//!      (a ring overflow leaves a gap);
//!    * `input`: the cabinet input ([`CabinetInput::name`], e.g.
//!      `left_flipper`);
//!    * `down`: `1` press, `0` release;
//!    * `sdl_ts_ns`: the raw SDL event timestamp (`SDL_GetTicksNS` clock);
//!    * `apply_tick`: the tick whose sim-loop iteration delivered the event
//!      to the step;
//!    * `apply_tick_end_sdl_ns`: that tick's end on the SDL clock,
//!      `tick_end_ns(epoch at that tick, apply_tick)`;
//!    * `prev_tick_end_sdl_ns`: the end of the previous executed tick on the
//!      SDL clock (its epoch; the sim start for the first tick);
//!    * `drain_sdl_ns`: the SDL clock read when the applying tick started
//!      (when it drained the input ring); for a row with `stall = 1`, the
//!      end of the stall instead (the start of the first tick after it);
//!    * `prev_drain_sdl_ns`: the same for the previous executed tick (the
//!      sim start for the first tick); for a row with `stall = 1`, the
//!      start of the stall (the start of the last tick before it), so
//!      `drain_sdl_ns - prev_drain_sdl_ns` is the stall's length;
//!    * `dropped_ticks_at_apply`: ticks dropped by the catch-up cap so far;
//!    * `stall`: `1` when the event was stamped inside a stall, that is at or
//!      after the stall's start and before its end: a tick
//!      started more than [`STALL_GAP_NS`] after the previous executed tick,
//!      or ticks were dropped since it, and the applying tick is that tick
//!      or a later tick while the catch-up goes on (a later tick of the same
//!      scheduler batch, the ticks one wake of the sim thread runs in one
//!      [`SimLoop::run_ticks`](super::SimLoop::run_ticks) call, or an
//!      on-time tick of a later batch that was already due when the tick
//!      before it started; see below), and `sdl_ts_ns` is at or after the
//!      stall's start and before its end (an event stamped before the start
//!      reached the ring late and keeps the ordinary bound). A tick of the
//!      same batch that is itself late again (more than [`STALL_GAP_NS`]
//!      after the tick before it, or after newly dropped ticks) extends the
//!      stall to its own drain and keeps the stall's start, so a delay
//!      inside the batch never erases the original window. The first tick
//!      of a new batch never extends the old window: when it is late itself
//!      it starts a new one; on time, it keeps the old one only while the
//!      catch-up goes on (it was already due when the tick before it
//!      started) and otherwise ends it. It is derived only from the sim
//!      thread's own scheduling and the timestamp, never from the event's
//!      lateness;
//!    * `move_tick`: for a press of an input bound to flippers
//!      ([`FlipperBindings`]), the first executed tick from the applying
//!      tick on at whose end one of those bats is raised by at least
//!      [`RAISE_THRESHOLD_RAD`] (1 degree) from its angle at the applying
//!      tick's start, in its energised direction (see above). Motion the
//!      other way (a bat still returning from an earlier release) never sets
//!      it. A press's watch ends at its release: a raise at the release tick
//!      still counts, a later one (another press's) never does. Empty
//!      otherwise (a release, an unbound input, no such raise before the
//!      release, or none within [`MOVE_TIMEOUT_TICKS`]);
//!    * `frame`: the index of the first presented frame, in present order,
//!      whose snapshot tick is `>= move_tick` and `<= release_tick` (the
//!      `apply_tick` of the next release, `down = 0`, of the same input
//!      after this press; unbounded when there is none; `< release_tick`
//!      when that release is followed, in delivery order, by a press of the
//!      same input in the same tick, whose bat that tick's snapshot shows)
//!      and whose snapshot shows one of the press's bats raised by at least
//!      1 degree from its angle at the applying tick's start, in its
//!      energised direction (the same test as `move_tick`): the first frame
//!      that showed the bat displaced while the key was held. A bat that
//!      crossed 1 degree and fell back below it (a ball impact, a stop
//!      rebound) is matched only to a later frame that shows it raised
//!      again; a frame drawn at the release tick counts only when it still
//!      shows the bat raised (and never after a same-tick re-press).
//!      `move_tick` only selects the earliest candidate frame. Empty without
//!      a move or such a frame;
//!    * `frame_snap_tick`, `present_ns`: that frame's snapshot tick and
//!      present time (see the frame table);
//!    * `frames_to_photon`: `frame - F0`, where `F0` is the index of the
//!      last presented frame whose `present_ns <= sdl_ts_ns`: the raw count
//!      from the press. A press before the first presented frame counts from
//!      frame index 0 (`frame + 1`). In a trace of several engines (a table
//!      swap, [`CollectedTrace::append`]) `F0` is taken from the whole
//!      frame table, so a press stamped under an earlier engine counts that
//!      engine's later frames too;
//!    * `received_sdl_ns` (#147, appended after `frames_to_photon`): the SDL
//!      clock read by the main-thread forwarder when it pushed the event
//!      into the input ring (for a release the ring first rejected and the
//!      forwarder retained, the time of the retry push that succeeded; see
//!      "Receipt stamp" below). Without a stamp source (no forwarder
//!      stamping, e.g. a headless or test loop) or should the stamp ring be
//!      unexpectedly empty, it is `sdl_ts_ns` (documented fallback; nothing
//!      is counted);
//!    * `first_eligible_tick`: the first executed tick `E` that could see
//!      the event in the input ring and whose end is not before its
//!      timestamp (REQ-LAT-004): `drain_E >= published` and
//!      `end_E >= sdl_ts_ns`, where `published` is the event's publish
//!      stamp (#374, "Receipt stamp" below: the clock read after the event
//!      push; `received_sdl_ns` when no publish-stamp source is installed),
//!      and
//!      `drain_E` is the SDL clock read when tick `E` started (its **true**
//!      drain, also for a row with `stall = 1`, whose `drain_sdl_ns` /
//!      `prev_drain_sdl_ns` columns carry the stall window instead) and
//!      `end_E` its end on the SDL clock (like `apply_tick_end_sdl_ns`). It
//!      is at most `apply_tick` (an event pushed after the applying tick's
//!      drain clock read but before its pop is first eligible in the
//!      applying tick; so is an event the sim popped before its publish
//!      stamp was pushed). Derived from a fixed history of the most recent
//!      [`FIRST_ELIGIBLE_HISTORY_TICKS`] executed ticks; should the first
//!      eligible tick be older than the history, the oldest tick in it is
//!      used (not reachable with the app's 1,024-slot input ring: a backlog
//!      spans at most 4 ticks);
//!    * `buffer_deferred`: `1` when `first_eligible_tick < apply_tick` and
//!      every executed tick from `first_eligible_tick` to `apply_tick - 1`
//!      delivered exactly `INPUT_BUFFER_CAPACITY` (256) events (buttons and
//!      axes, including sim-clock expirations): the per-tick input buffer
//!      was full, so the event waited its
//!      turn in the ring (the trace's record of an input overflow); else
//!      `0`;
//!    * `coil_tick` (#148, REQ-LAT-005, appended after `buffer_deferred`):
//!      for a press of an input bound to flippers ([`FlipperBindings`]), the
//!      first executed tick from the applying tick on (inclusive) whose
//!      published snapshot (the `after` snapshot of
//!      [`SimTraceWriter::end_tick`]) shows at least one of those flippers
//!      with [`FlipperState::coil_energised`](pin_core::snapshot::FlipperState::coil_energised)
//!      set: the tick the press energised the coil. Its watch ends like
//!      `move_tick`'s: at the release of that input (a coil seen at the
//!      release tick still counts; a same-tick re-press takes that tick
//!      over) or [`MOVE_TIMEOUT_TICKS`] after the applying tick. It is
//!      recorded whether or not the bat later moves (a blocked bat still
//!      gets its coil tick). Empty for a release, an unbound input, and a
//!      press whose flippers were never energised within the watch.
//! 2. One empty line, then the **frame table**: the header line
//!    [`FRAME_HEADER`] (`frame,snap_tick,present_ns`) and one row per
//!    presented playfield frame (0-based index in present order, the
//!    snapshot tick it drew, its present time). On both presenters
//!    `present_ns` is the SDL clock read immediately after the playfield
//!    `queue.present` returned, before a suboptimal surface is reconfigured
//!    and before any other surface (backglass, score display) is drawn. The
//!    table presenter (every run with a table whose playfield can be drawn
//!    directly, the windowed harness included; `--debug-overlay` only adds
//!    debug lines over the PBR image and does not change the presenter)
//!    reads it in
//!    [`AppSurfaces::render_with_playfield_hook`](super::AppSurfaces::render_with_playfield_hook)'s
//!    hook; the debug presenter (`pin_render::gpu::SurfaceSet`, used only
//!    when no table is loaded or the table presenter cannot be used, the
//!    playfield offering no 8-bit format) in the callback of
//!    `SurfaceSet::render_with_present_hook`, which for a presenter-thread
//!    playfield fires right after the frame was handed to that thread. A
//!    frame counts only when the playfield
//!    surface presented (a backglass-only present is not a frame here). The
//!    bat angles each frame drew are kept in memory for the join and are
//!    not written.
//! 3. The **trailer**: two lines,
//!    `# overflows: input=<n> move=<n> frame=<n> pending=<n>` (the rows lost
//!    to full rings, [`TraceOverflows`]; each counter exactly once; a lost
//!    coil record counts under `move`), then
//!    `# run_end_ns=<n>`: the SDL clock read on the main thread when the
//!    run loop ended, before the threads were joined (the run's end in the
//!    trace's own clock domain).
//!
//! A run that swaps tables in the table browser runs several engines one
//! after another; the file then holds each engine's trace in run order,
//! joined per engine, with frame numbers and `event_seq` continuing across
//! engines and tick numbers engine-local ([`CollectedTrace::append`]).
//!
//! Column names are stable (later units read this file: Gate A3, KP-043).
//! The three receipt columns (`received_sdl_ns`, `first_eligible_tick`,
//! `buffer_deferred`, #147) were appended after `frames_to_photon`, and
//! `coil_tick` (#148) after `buffer_deferred` ([`EVENT_FIELDS`] = 20); every
//! earlier column keeps its name and position.
//!
//! # Coil tick (#148, REQ-LAT-005)
//!
//! The sim publishes, per flipper and per tick, whether its coil is
//! energised (`FlipperState::coil_energised`, CR-016). The sim thread's
//! writer watches each press of a bound input in a second fixed-capacity
//! table ([`MAX_PENDING_MOVES`] entries, beside the bat-move table, so the
//! `move_tick` watch is exactly as before) and pushes a [`CoilRecord`] into
//! its own preallocated ring when the coil is first seen energised. A coil
//! record lost to a full ring counts under the trailer's `move` counter; a
//! press that finds either watch table full counts once under `pending`.
//! The collector fills [`TraceRow::coil_tick`] by `event_seq`
//! ([`fill_coil_ticks`]) after the frame join.
//!
//! # Receipt stamp (#147, REQ-LAT-003, REQ-LAT-004)
//!
//! With `--latency-trace` the main-thread forwarder
//! ([`EventForwarder::enable_receipt_stamps`](crate::platform::EventForwarder::enable_receipt_stamps))
//! reads the SDL clock when it pushes each event into the input ring and
//! pushes that stamp, first, into a parallel fixed-capacity side ring of
//! `u64` (`InputEvent` is unchanged), then the event. The sim thread's
//! writer ([`SimTraceWriter::set_receipt_stamps`]) pops one stamp for every
//! event the loop delivers ([`SimTraceWriter::delivered`], buttons and axes
//! alike, before the button-only filter), so a popped event's stamp is
//! always already in the side ring. The pop and the first-eligible-tick
//! bookkeeping are allocation-, lock- and I/O-free (R4).
//!
//! That receipt stamp (t0) is `received_sdl_ns`, but only a lower bound on
//! when the sim could see the event: the main thread can be pre-empted
//! between the clock read and the event push (#374, seen up to 1.25 ms on
//! a shared runner), and a tick that drained in that gap could not have
//! applied the event. So the forwarder reads the clock again after the
//! event push and pushes that publish stamp (t1) into a second side ring
//! (order: t0, event, t1;
//! [`EventForwarder::take_publish_stamps`](crate::platform::EventForwarder::take_publish_stamps)).
//! With [`SimTraceWriter::set_publish_stamps`] the writer pops one publish
//! stamp per delivered event too, and the first eligible tick needs
//! `drain_E >= t1`. Sound for a genuine skip: `drain_E >= t1` means the
//! event was in the ring when tick `E` peeked it, so an event visible to
//! `E` but applied later still has `first_eligible_tick < apply_tick`. The
//! sim may pop an event before its t1 is pushed (the main thread is
//! between the event push and the t1 push): that event is first eligible
//! in its applying tick and its t1 is owed, discarded before the next
//! event's t1 is popped. At most one stamp is owed at a time (t1 of event
//! `k` is pushed before event `k + 1`; popping `k + 1` makes it visible),
//! but the counter saturates and the discard loop tolerates more. A full
//! publish ring (never expected) drops t1 rather than block the main
//! thread; the sim then counts it as owed.

use pin_core::spsc::{SpscConsumer, SpscProducer, channel};
use pin_core::{
    CabinetInput, FrameStateSnapshot, InputEvent, InputEventKind, flipper::FlipperConfig,
    flipper::FlipperStagingMode, snapshot::MAX_FLIPPERS,
};
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Default capacity of the input-row ring (and of the bat-move and coil
/// rings).
pub const INPUT_TRACE_CAPACITY: usize = 65_536;
/// Default capacity of the frame-row ring.
pub const FRAME_TRACE_CAPACITY: usize = 262_144;
/// Presses waiting for their bat to move at once (and, in a table of the
/// same size, for their coil to be energised); more are counted as
/// `pending` overflows (their `move_tick` and `coil_tick` stay empty).
pub const MAX_PENDING_MOVES: usize = 32;
/// A press whose bat has not moved (or whose coil was not energised) this
/// many ticks after it was applied stops being watched for it (`move_tick`
/// or `coil_tick` empty).
pub const MOVE_TIMEOUT_TICKS: u64 = 5_000;
/// A gap between the starts of two executed ticks longer than this (2 ms:
/// two tick periods) marks the later tick as applied after a stall.
pub const STALL_GAP_NS: u64 = 2_000_000;
/// The raise that counts as the bat having moved: 1 degree
/// (0.017 453 292 rad), REQ-LAT-001's "moved at least 1°".
pub const RAISE_THRESHOLD_RAD: f32 = 0.017_453_292;
/// Executed ticks the sim writer remembers (end, true drain, events
/// delivered) to derive `first_eligible_tick` and `buffer_deferred` (#147).
/// The app's input ring holds 1,024 events and a tick delivers at most
/// [`INPUT_BUFFER_CAPACITY`](super::INPUT_BUFFER_CAPACITY) (256), so an
/// eligible event waits at most 3 ticks beyond its first eligible tick;
/// 16 leaves a wide margin (and still bounds a genuine skip of up to 15
/// ticks exactly).
pub const FIRST_ELIGIBLE_HISTORY_TICKS: usize = 16;

/// Header line of the event table (format version 1).
pub const EVENT_HEADER: &str = "event_seq,input,down,sdl_ts_ns,apply_tick,apply_tick_end_sdl_ns,\
prev_tick_end_sdl_ns,drain_sdl_ns,prev_drain_sdl_ns,dropped_ticks_at_apply,stall,move_tick,\
frame,frame_snap_tick,present_ns,frames_to_photon,received_sdl_ns,first_eligible_tick,\
buffer_deferred,coil_tick";
/// Fields of an event-table row (the columns of [`EVENT_HEADER`]).
pub const EVENT_FIELDS: usize = 20;
/// Header line of the frame table.
pub const FRAME_HEADER: &str = "frame,snap_tick,present_ns";
/// Prefix of the trailer's overflow line.
pub const TRAILER_PREFIX: &str = "# overflows:";
/// Prefix of the trailer's run-end line (`# run_end_ns=<n>`).
pub const RUN_END_PREFIX: &str = "# run_end_ns=";

/// Which flippers (bit `i` = `FlipperId(i)`) each cabinet input drives, and
/// which flippers raise towards a negative angle (a negative sweep).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FlipperBindings {
    masks: [u16; CabinetInput::COUNT],
    negative: u16,
}

impl FlipperBindings {
    /// No bindings (no press is watched for a bat move).
    pub const fn new() -> Self {
        Self {
            masks: [0; CabinetInput::COUNT],
            negative: 0,
        }
    }

    /// Declares flipper `flipper`'s energised direction: `negative` when
    /// its sweep is negative (its raised angles are below 0), else
    /// positive (the default). Ids `>= MAX_FLIPPERS` are ignored.
    pub fn set_negative_sweep(&mut self, flipper: u16, negative: bool) {
        if usize::from(flipper) < MAX_FLIPPERS {
            if negative {
                self.negative |= 1 << flipper;
            } else {
                self.negative &= !(1 << flipper);
            }
        }
    }

    /// The sign of flipper `flipper`'s energised direction: `-1.0` for a
    /// negative sweep, else `1.0`.
    pub fn raise_sign(&self, flipper: u16) -> f32 {
        if usize::from(flipper) < MAX_FLIPPERS && self.negative & (1 << flipper) != 0 {
            -1.0
        } else {
            1.0
        }
    }

    /// Binds `input` to flipper id `flipper` (ids `>= MAX_FLIPPERS` are
    /// ignored).
    pub fn bind(&mut self, input: CabinetInput, flipper: u16) {
        if usize::from(flipper) < MAX_FLIPPERS {
            self.masks[input.index()] |= 1 << flipper;
        }
    }

    /// The flippers `input` drives, as a bit mask.
    pub fn mask(&self, input: CabinetInput) -> u16 {
        self.masks[input.index()]
    }

    /// The bindings of a table's flippers: a `DedicatedButton` or
    /// `ParallelLinked` flipper is bound to its button, and every flipper's
    /// energised direction is the sign of its `sweep_angle_deg`.
    pub fn of_flippers(flippers: &[FlipperConfig]) -> Self {
        let mut b = Self::new();
        for f in flippers {
            b.set_negative_sweep(u16::from(f.id), f.sweep_angle_deg < 0.0);
            match f.staging {
                FlipperStagingMode::DedicatedButton(i) | FlipperStagingMode::ParallelLinked(i) => {
                    b.bind(i, u16::from(f.id));
                }
                _ => {}
            }
        }
        b
    }
}

/// One delivered button event, as the sim thread records it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InputRecord {
    /// `event_seq`.
    pub seq: u64,
    /// `input`.
    pub input: CabinetInput,
    /// `down`.
    pub down: bool,
    /// `sdl_ts_ns`.
    pub sdl_ts_ns: u64,
    /// `apply_tick`.
    pub apply_tick: u64,
    /// `apply_tick_end_sdl_ns`.
    pub apply_tick_end_sdl_ns: u64,
    /// `prev_tick_end_sdl_ns`.
    pub prev_tick_end_sdl_ns: u64,
    /// `drain_sdl_ns`.
    pub drain_sdl_ns: u64,
    /// `prev_drain_sdl_ns`.
    pub prev_drain_sdl_ns: u64,
    /// `dropped_ticks_at_apply`.
    pub dropped_ticks_at_apply: u64,
    /// `stall`.
    pub stall: bool,
    /// `received_sdl_ns`: when the forwarder pushed the event into the
    /// input ring (SDL clock; `sdl_ts_ns` without a stamp source).
    pub received_sdl_ns: u64,
    /// `first_eligible_tick`: the first executed tick that had received the
    /// event and whose end is not before its timestamp (at most
    /// `apply_tick`).
    pub first_eligible_tick: u64,
    /// `buffer_deferred`: applied after its first eligible tick only because
    /// every tick in between delivered a full per-tick input buffer.
    pub buffer_deferred: bool,
}

/// A stall the sim thread observed: the drain times of the last tick before
/// it and of the first tick after it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Stall {
    start_drain: u64,
    end_drain: u64,
}

/// The first tick a press's bat moved at, with what the frame join needs
/// to find the first frame that showed it.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MoveRecord {
    /// `event_seq` of the press.
    pub seq: u64,
    /// `move_tick`.
    pub move_tick: u64,
    /// The flippers the press drives (bit `i` = `FlipperId(i)`).
    pub mask: u16,
    /// Every bat's angle at the applying tick's start (by flipper id): the
    /// base the raise is measured from.
    pub base: [f32; MAX_FLIPPERS],
}

/// The first tick a press's coil was seen energised (#148, REQ-LAT-005): the
/// first executed tick from the applying tick on whose published snapshot
/// shows one of the press's flippers with `coil_energised` set.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CoilRecord {
    /// `event_seq` of the press.
    pub seq: u64,
    /// `coil_tick`.
    pub coil_tick: u64,
}

/// One presented frame.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct FrameRecord {
    /// 0-based index in present order.
    pub frame: u64,
    /// The snapshot tick the frame drew.
    pub snap_tick: u64,
    /// The trace clock read right after the playfield present, ns (see the
    /// module documentation for the limits).
    pub present_ns: u64,
    /// The bats' angles in the snapshot the frame drew, by flipper id (0
    /// for a flipper not in it). Not written to the file: parsed frames
    /// carry zeros.
    pub angles: [f32; MAX_FLIPPERS],
}

/// One event-table row: the sim's record joined with its bat move and the
/// frame that drew it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TraceRow {
    /// The sim thread's record.
    pub input: InputRecord,
    /// `move_tick`.
    pub move_tick: Option<u64>,
    /// `frame`.
    pub frame: Option<u64>,
    /// `frame_snap_tick`.
    pub frame_snap_tick: Option<u64>,
    /// `present_ns`.
    pub present_ns: Option<u64>,
    /// `frames_to_photon`.
    pub frames_to_photon: Option<u64>,
    /// `coil_tick` (#148): the first tick the press's coil was energised.
    pub coil_tick: Option<u64>,
}

/// Rows lost to full rings or a full pending-move table.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TraceOverflows {
    /// Input rows lost (input ring full).
    pub input: u64,
    /// Bat-move rows and coil rows lost (move or coil ring full).
    pub moves: u64,
    /// Frame rows lost (frame ring full).
    pub frames: u64,
    /// Presses not watched for a move or their coil ([`MAX_PENDING_MOVES`]
    /// were pending in either table); one per press.
    pub pending: u64,
}

impl TraceOverflows {
    /// Sum of every counter.
    pub fn total(&self) -> u64 {
        self.input + self.moves + self.frames + self.pending
    }
}

#[derive(Debug, Default)]
struct Counters {
    input: AtomicU64,
    moves: AtomicU64,
    frames: AtomicU64,
    pending: AtomicU64,
    /// Playfield frames counted by the render thread (recorded or lost).
    presented: AtomicU64,
}

impl Counters {
    fn read(&self) -> TraceOverflows {
        TraceOverflows {
            input: self.input.load(Ordering::Relaxed),
            moves: self.moves.load(Ordering::Relaxed),
            frames: self.frames.load(Ordering::Relaxed),
            pending: self.pending.load(Ordering::Relaxed),
        }
    }
}

/// Scheduling marks of one executed tick.
#[derive(Copy, Clone, Debug, Default)]
struct TickMark {
    drain_ns: u64,
    end_ns: u64,
    dropped: u64,
}

/// One executed tick as the first-eligible-tick rule needs it.
#[derive(Copy, Clone, Debug, Default)]
struct PastTick {
    tick: u64,
    end_ns: u64,
    /// The true drain (the trace clock at the tick's start), never the
    /// stall window.
    drain_ns: u64,
    /// Events (buttons and axes) the tick delivered.
    delivered: usize,
}

/// The most recent executed ticks, oldest overwritten first. Fixed
/// capacity: recording never allocates.
#[derive(Copy, Clone, Debug)]
struct TickHistory {
    ticks: [PastTick; FIRST_ELIGIBLE_HISTORY_TICKS],
    /// Slot the next tick is written to.
    next: usize,
    len: usize,
}

impl TickHistory {
    const fn new() -> Self {
        Self {
            ticks: [PastTick {
                tick: 0,
                end_ns: 0,
                drain_ns: 0,
                delivered: 0,
            }; FIRST_ELIGIBLE_HISTORY_TICKS],
            next: 0,
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.next = 0;
        self.len = 0;
    }

    fn push(&mut self, t: PastTick) {
        self.ticks[self.next] = t;
        self.next = (self.next + 1) % FIRST_ELIGIBLE_HISTORY_TICKS;
        self.len = (self.len + 1).min(FIRST_ELIGIBLE_HISTORY_TICKS);
    }

    /// The remembered ticks, newest first.
    fn newest_first(&self) -> impl Iterator<Item = &PastTick> {
        (1..=self.len).map(move |k| {
            &self.ticks
                [(self.next + FIRST_ELIGIBLE_HISTORY_TICKS - k) % FIRST_ELIGIBLE_HISTORY_TICKS]
        })
    }

    /// `(first_eligible_tick, buffer_deferred)` of an event stamped `ts`
    /// and visible in the ring no later than `received` (its publish stamp,
    /// or its receipt stamp without one), delivered in tick `tick`: the oldest
    /// remembered tick of the newest-first run whose drain is `>=
    /// received` and whose end is `>= ts` (drains and ends never decrease,
    /// so the eligible ticks are a suffix of the history), else `tick`;
    /// deferred when that tick is older than `tick` and every remembered
    /// tick from it on delivered `full` events.
    fn first_eligible(&self, tick: u64, ts: u64, received: u64, full: usize) -> (u64, bool) {
        let mut first = tick;
        let mut all_full = true;
        for p in self.newest_first() {
            if p.drain_ns < received || p.end_ns < ts {
                break;
            }
            first = p.tick;
            all_full &= p.delivered == full;
        }
        (first, first < tick && all_full)
    }
}

/// A press waiting for its bat to move. Its watch ends at its first raise,
/// at the end of the tick that delivered its release (`released_at`), or at
/// `deadline`, whichever comes first.
#[derive(Copy, Clone, Debug)]
struct PendingMove {
    seq: u64,
    /// The pressed input (its release ends this watch).
    input: CabinetInput,
    mask: u16,
    base: [f32; MAX_FLIPPERS],
    deadline: u64,
    /// The tick that delivered the release of `input` after this press.
    released_at: Option<u64>,
}

/// A press waiting for its coil to be energised (#148). Its watch ends at
/// the first tick that shows the coil energised, at the end of the tick that
/// delivered its release (`released_at`), or at `deadline`, whichever comes
/// first: the same window as [`PendingMove`].
#[derive(Copy, Clone, Debug)]
struct PendingCoil {
    seq: u64,
    input: CabinetInput,
    mask: u16,
    deadline: u64,
    released_at: Option<u64>,
}

/// The flippers whose coil `snap` shows energised, as a bit mask (bit `i` =
/// `FlipperId(i)`; ids `>= MAX_FLIPPERS` are ignored).
fn energised_mask(snap: &FrameStateSnapshot) -> u16 {
    let mut m = 0u16;
    for st in snap.flippers() {
        let id = u16::from(st.id);
        if st.coil_energised && usize::from(id) < MAX_FLIPPERS {
            m |= 1 << id;
        }
    }
    m
}

/// Bat angles of `snap` by flipper id (0 for a flipper not in it).
fn angles(snap: &FrameStateSnapshot) -> [f32; MAX_FLIPPERS] {
    let mut a = [0.0; MAX_FLIPPERS];
    for st in snap.flippers() {
        if let Some(slot) = a.get_mut(usize::from(u16::from(st.id))) {
            *slot = st.angle_rad;
        }
    }
    a
}

/// Whether one of `mask`'s bats at `angles` (by flipper id, [`angles`]) is
/// raised by at least [`RAISE_THRESHOLD_RAD`] from `base`, in its
/// energised direction ([`FlipperBindings::raise_sign`]). Motion the other
/// way never counts. The one predicate for `move_tick` and the frame join.
fn raised(
    angles: &[f32; MAX_FLIPPERS],
    mask: u16,
    bindings: &FlipperBindings,
    base: &[f32; MAX_FLIPPERS],
) -> bool {
    (0..MAX_FLIPPERS).any(|i| {
        // `i < MAX_FLIPPERS <= 16`: the id fits a `u16` bit of `mask`.
        let id = i as u16;
        mask & (1 << id) != 0
            && (angles[i] - base[i]) * bindings.raise_sign(id) >= RAISE_THRESHOLD_RAD
    })
}

/// The sim thread's half of the trace, installed with
/// [`SimLoop::set_latency_trace`](super::SimLoop::set_latency_trace). Every
/// method is allocation-, lock- and I/O-free (D5).
pub struct SimTraceWriter {
    inputs: SpscProducer<InputRecord>,
    moves: SpscProducer<MoveRecord>,
    coils: SpscProducer<CoilRecord>,
    counters: Arc<Counters>,
    clock: fn() -> u64,
    bindings: FlipperBindings,
    next_seq: u64,
    dropped: u64,
    prev: TickMark,
    cur: TickMark,
    stall: Option<Stall>,
    base: [f32; MAX_FLIPPERS],
    pending: arrayvec::ArrayVec<PendingMove, MAX_PENDING_MOVES>,
    /// Presses waiting for their coil to be energised (#148).
    pending_coils: arrayvec::ArrayVec<PendingCoil, MAX_PENDING_MOVES>,
    /// The forwarder's receipt stamps, one per ring event (#147).
    stamps: Option<SpscConsumer<u64>>,
    /// The forwarder's publish stamps, one per ring event, each pushed
    /// after its event (#374).
    published: Option<SpscConsumer<u64>>,
    /// Publish stamps of already delivered events that were not yet in the
    /// publish ring when their event was delivered; discarded before the
    /// next event's stamp is popped (#374).
    owed: u64,
    /// Events (buttons and axes) delivered in the current tick.
    delivered_now: usize,
    /// The most recent executed ticks (first eligible tick).
    history: TickHistory,
}

impl SimTraceWriter {
    /// The sim starts at `epoch_ns` (SDL clock): the "previous tick" marks
    /// of the first executed tick. No tick before it is remembered for
    /// `first_eligible_tick`.
    pub fn start(&mut self, epoch_ns: u64) {
        self.prev = TickMark {
            drain_ns: epoch_ns,
            end_ns: epoch_ns,
            dropped: self.dropped,
        };
        self.stall = None;
        self.history.clear();
    }

    /// Installs the consumer end of the forwarder's receipt-stamp ring
    /// ([`EventForwarder::take_receipt_stamps`](crate::platform::EventForwarder::take_receipt_stamps)):
    /// from now on [`delivered`](Self::delivered) pops one stamp per
    /// delivered event and records it as `received_sdl_ns`. The forwarder
    /// pushes each stamp before its event, so a delivered event's stamp is
    /// always in the ring. Call it before the sim thread starts.
    pub fn set_receipt_stamps(&mut self, stamps: SpscConsumer<u64>) {
        self.stamps = Some(stamps);
    }

    /// Installs the consumer end of the forwarder's publish-stamp ring
    /// ([`EventForwarder::take_publish_stamps`](crate::platform::EventForwarder::take_publish_stamps),
    /// #374, REQ-LAT-004): from now on [`delivered`](Self::delivered) pops
    /// one publish stamp per delivered event (the clock read after the
    /// forwarder pushed the event) and computes `first_eligible_tick` from
    /// it instead of the receipt stamp; `received_sdl_ns` stays the receipt
    /// stamp. An event delivered before its publish stamp was pushed is
    /// first eligible in its applying tick and its stamp is owed: it is
    /// discarded before the next event's stamp is popped (module docs).
    /// Without it the first eligible tick comes from the receipt stamp, as
    /// before. Call it before the sim thread starts.
    pub fn set_publish_stamps(&mut self, stamps: SpscConsumer<u64>) {
        self.published = Some(stamps);
        self.owed = 0;
    }

    /// This event's publish stamp (#374), after discarding the stamps owed
    /// by earlier events; `None` when no publish ring is installed or the
    /// stamp is not pushed yet (then it is owed). Wait-free, no allocation.
    fn pop_publish_stamp(&mut self) -> Option<Option<u64>> {
        let ring = self.published.as_mut()?;
        while self.owed > 0 {
            if ring.pop().is_none() {
                break;
            }
            self.owed -= 1;
        }
        self.owed = 0;
        let t1 = ring.pop();
        if t1.is_none() {
            self.owed = self.owed.saturating_add(1);
        }
        Some(t1)
    }

    /// `ticks` more ticks were dropped by the catch-up cap.
    pub fn ticks_dropped(&mut self, ticks: u64) {
        self.dropped = self.dropped.saturating_add(ticks);
    }

    /// A tick ending at `end_ns` (SDL clock) starts; `batch_start` is true
    /// for the first tick of a scheduler batch (the ticks one wake of the
    /// sim thread runs, one [`SimLoop::run_ticks`](super::SimLoop::run_ticks)
    /// call) and false for its later ticks; `before` is the snapshot of the
    /// previous tick (the bats at this tick's start). Reads the trace clock
    /// once.
    ///
    /// Stall tracking: a tick that starts more than [`STALL_GAP_NS`] after
    /// the previous executed tick, or after dropped ticks, is late. A late
    /// later tick of a batch (`batch_start = false`) extends the batch's
    /// record (the original start, its own drain as the new end), so a
    /// press stamped in the original stall keeps it however the batch is
    /// delayed; with no record yet it starts one. A late first tick of a
    /// batch always starts a new record (the previous tick's drain to its
    /// own drain) and never extends the previous batch's, whatever its
    /// tick's end (REQ-LAT-004, gate review round 14). A tick that is not
    /// late keeps the record while the catch-up goes on: a later tick of
    /// the batch, or a first tick that was already due when the previous
    /// tick started (`end_ns <=` the previous drain); the first tick of a
    /// batch that was not yet due then ends the catch-up and clears the
    /// record. An event is in the stall when it is stamped at or after the
    /// stall's start and before its end (`delivered`).
    pub fn begin_tick(&mut self, end_ns: u64, batch_start: bool, before: &FrameStateSnapshot) {
        let drain_ns = (self.clock)();
        self.delivered_now = 0;
        self.cur = TickMark {
            drain_ns,
            end_ns,
            dropped: self.dropped,
        };
        if drain_ns.saturating_sub(self.prev.drain_ns) > STALL_GAP_NS
            || self.dropped > self.prev.dropped
        {
            self.stall = match self.stall {
                // A further delay inside the batch extends its stall: a
                // press stamped in the original window keeps its allowance.
                Some(s) if !batch_start => Some(Stall {
                    start_drain: s.start_drain,
                    end_drain: drain_ns,
                }),
                _ => Some(Stall {
                    start_drain: self.prev.drain_ns,
                    end_drain: drain_ns,
                }),
            };
        } else if batch_start && end_ns > self.prev.drain_ns {
            // A new batch on time whose first tick was not yet due when the
            // previous tick started: the catch-up is over.
            self.stall = None;
        }
        self.base = angles(before);
    }

    /// Sim-clock expirations consume buffer space but have no SDL stamps.
    pub(super) fn scheduled_axes(&mut self, count: usize) {
        self.delivered_now += count;
    }

    /// The current tick (`tick`) delivers `ev` (raw SDL stamp) to the step.
    /// Button events are recorded; a press of a bound input is watched for
    /// its bat to move, until its release: a release marks every pending
    /// watch of the same input released at `tick` (retired at the end of
    /// `tick` unless that tick raised the bat, [`end_tick`](Self::end_tick)).
    /// A press of an input retires, before it is watched itself, every
    /// pending watch of the same input released in this same `tick`: the
    /// step runs once per tick, so this tick's raise belongs to the new
    /// press, never to the superseded one. A watch released in `tick` with
    /// no later press of its input in `tick` keeps its inclusive release
    /// tick. Allocation-free (`retain` on the fixed-capacity list). The
    /// coil watches (#148, `coil_tick`) are retired and released the same
    /// way; a press that finds either watch table full counts once under
    /// `pending`.
    ///
    /// Every delivered event (buttons and axes, before the button filter)
    /// pops its receipt stamp when a stamp source is installed
    /// ([`set_receipt_stamps`](Self::set_receipt_stamps)), its publish
    /// stamp when a publish source is installed
    /// ([`set_publish_stamps`](Self::set_publish_stamps), after discarding
    /// owed stamps) and counts towards this tick's delivered events; a
    /// button row gets `received_sdl_ns` (the receipt stamp, or `sdl_ts_ns`
    /// without one), `first_eligible_tick` (from the publish stamp; this
    /// tick when it is not pushed yet; from `received_sdl_ns` without a
    /// publish source) and `buffer_deferred` (module documentation).
    pub fn delivered(&mut self, tick: u64, ev: &InputEvent) {
        let stamp = self.stamps.as_mut().and_then(SpscConsumer::pop);
        let published = self.pop_publish_stamp();
        self.delivered_now = self.delivered_now.saturating_add(1);
        let InputEventKind::Button { input, pressed } = ev.kind else {
            return;
        };
        let received_sdl_ns = stamp.unwrap_or(ev.timestamp_ns);
        // The current tick is always eligible (it popped the event): it
        // caps the result, the history finds an earlier one. With publish
        // stamps (#374) a tick is eligible only when its drain is not
        // before the publish stamp; an event delivered before its publish
        // stamp was pushed is first eligible in this tick.
        let (first_eligible_tick, buffer_deferred) = match published {
            Some(None) => (tick, false),
            Some(Some(t1)) => {
                self.history
                    .first_eligible(tick, ev.timestamp_ns, t1, super::INPUT_BUFFER_CAPACITY)
            }
            None => self.history.first_eligible(
                tick,
                ev.timestamp_ns,
                received_sdl_ns,
                super::INPUT_BUFFER_CAPACITY,
            ),
        };
        if pressed {
            // CodeRabbit round 12 finding 15: a same-tick re-press supersedes
            // the released press, which must not claim the re-press's raise.
            self.pending
                .retain(|p| !(p.input == input && p.released_at == Some(tick)));
            self.pending_coils
                .retain(|p| !(p.input == input && p.released_at == Some(tick)));
        } else {
            for p in self.pending.iter_mut() {
                if p.input == input && p.released_at.is_none() {
                    p.released_at = Some(tick);
                }
            }
            for p in self.pending_coils.iter_mut() {
                if p.input == input && p.released_at.is_none() {
                    p.released_at = Some(tick);
                }
            }
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        let stall = self
            .stall
            .filter(|s| (s.start_drain..s.end_drain).contains(&ev.timestamp_ns));
        let rec = InputRecord {
            seq,
            input,
            down: pressed,
            sdl_ts_ns: ev.timestamp_ns,
            apply_tick: tick,
            apply_tick_end_sdl_ns: self.cur.end_ns,
            prev_tick_end_sdl_ns: self.prev.end_ns,
            drain_sdl_ns: stall.map_or(self.cur.drain_ns, |s| s.end_drain),
            prev_drain_sdl_ns: stall.map_or(self.prev.drain_ns, |s| s.start_drain),
            dropped_ticks_at_apply: self.cur.dropped,
            stall: stall.is_some(),
            received_sdl_ns,
            first_eligible_tick,
            buffer_deferred,
        };
        if self.inputs.push(rec).is_err() {
            self.counters.input.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mask = self.bindings.mask(input);
        if pressed && mask != 0 {
            let deadline = tick.saturating_add(MOVE_TIMEOUT_TICKS);
            let p = PendingMove {
                seq,
                input,
                mask,
                base: self.base,
                deadline,
                released_at: None,
            };
            let c = PendingCoil {
                seq,
                input,
                mask,
                deadline,
                released_at: None,
            };
            let move_full = self.pending.try_push(p).is_err();
            let coil_full = self.pending_coils.try_push(c).is_err();
            if move_full || coil_full {
                self.counters.pending.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// The current tick (`tick`) was stepped; `after` is its snapshot.
    /// Records the presses whose bat is now raised by at least
    /// [`RAISE_THRESHOLD_RAD`] in its energised direction (a raise at the
    /// release tick still counts, like the join's `snap_tick <=
    /// release_tick`), then stops watching the presses that were not raised
    /// and were released at or before `tick`, or reached their deadline, so
    /// a later press's raise is never recorded for an earlier press.
    ///
    /// Likewise (#148) records the presses one of whose flippers `after`
    /// shows with `coil_energised` set (`coil_tick` = `tick`, also at the
    /// release tick), then stops watching the coil of the presses that were
    /// released at or before `tick` or reached their deadline. Independent of
    /// the bat: a coil energised with the bat blocked is still recorded.
    pub fn end_tick(&mut self, tick: u64, after: &FrameStateSnapshot) {
        let (coils, counters) = (&mut self.coils, &self.counters);
        let on = energised_mask(after);
        self.pending_coils.retain(|p| {
            if p.mask & on != 0 {
                let c = CoilRecord {
                    seq: p.seq,
                    coil_tick: tick,
                };
                if coils.push(c).is_err() {
                    counters.moves.fetch_add(1, Ordering::Relaxed);
                }
                false
            } else {
                tick < p.deadline && !p.released_at.is_some_and(|r| tick >= r)
            }
        });
        let (moves, counters, bindings) = (&mut self.moves, &self.counters, &self.bindings);
        let now = angles(after);
        self.pending.retain(|p| {
            if raised(&now, p.mask, bindings, &p.base) {
                let m = MoveRecord {
                    seq: p.seq,
                    move_tick: tick,
                    mask: p.mask,
                    base: p.base,
                };
                if moves.push(m).is_err() {
                    counters.moves.fetch_add(1, Ordering::Relaxed);
                }
                false
            } else {
                tick < p.deadline && !p.released_at.is_some_and(|r| tick >= r)
            }
        });
        self.history.push(PastTick {
            tick,
            end_ns: self.cur.end_ns,
            drain_ns: self.cur.drain_ns,
            delivered: self.delivered_now,
        });
        self.prev = self.cur;
    }
}

/// The render thread's half of the trace ([`RenderConfig::latency_trace`](super::RenderConfig::latency_trace)).
/// Allocation-, lock- and I/O-free (D5).
pub struct FrameTraceWriter {
    frames: SpscProducer<FrameRecord>,
    counters: Arc<Counters>,
    clock: fn() -> u64,
    next_frame: u64,
}

impl FrameTraceWriter {
    /// The trace clock (the SDL event clock), read now. Both presenter paths
    /// read it inside their playfield present hook (through
    /// [`stamp_playfield`](Self::stamp_playfield)): the table presenter in
    /// [`AppSurfaces::render_with_playfield_hook`](super::AppSurfaces::render_with_playfield_hook)'s,
    /// the debug presenter in `pin_render::gpu::SurfaceSet::render_with_present_hook`'s
    /// (for a presenter-thread playfield, right after the hand-off), each
    /// immediately after the playfield `queue.present` returned and before
    /// any reconfigure, and pass it to [`presented_at`](Self::presented_at).
    /// The render loop reads it directly only as the unused fallback of a
    /// frame whose playfield did not present.
    pub fn now_ns(&self) -> u64 {
        (self.clock)()
    }

    /// The playfield present hook's body on both presenter paths: when
    /// `status` is [`SurfaceStatus::Presented`](pin_render::gpu::SurfaceStatus::Presented)
    /// (the playfield slot presented, the predicate of
    /// `pin_render::gpu::paced_by`) and `stamp` is still empty, stores
    /// [`now_ns`](Self::now_ns) in it; otherwise reads no clock. The first
    /// presented playfield slot of the frame sets the present time.
    pub fn stamp_playfield(&self, stamp: &mut Option<u64>, status: pin_render::gpu::SurfaceStatus) {
        if stamp.is_none() && status == pin_render::gpu::SurfaceStatus::Presented {
            *stamp = Some(self.now_ns());
        }
    }

    /// Records one render-loop iteration that drew `snap`, presented now:
    /// reads the trace clock and calls [`presented_at`](Self::presented_at)
    /// with it. The render loop does not use it: both presenters (table
    /// and debug) stamp the playfield's present in their present hook
    /// ([`stamp_playfield`](Self::stamp_playfield)) and call
    /// `presented_at`. It serves callers that have no present hook and
    /// call it at the present itself.
    pub fn presented(&mut self, playfield_presented: bool, snap: &FrameStateSnapshot) -> bool {
        let present_ns = (self.clock)();
        self.presented_at(playfield_presented, snap, present_ns)
    }

    /// Records one render-loop iteration that drew `snap`, presented at
    /// `present_ns` (trace clock; this does not read the clock). When
    /// `playfield_presented` (the playfield surface presented, e.g.
    /// `pin_render::gpu::paced_by` of the frame's statuses) a frame row with
    /// `snap`'s tick, that time and `snap`'s bat angles is pushed. A
    /// backglass- or score-only present is not a frame. Returns whether a
    /// frame was counted.
    pub fn presented_at(
        &mut self,
        playfield_presented: bool,
        snap: &FrameStateSnapshot,
        present_ns: u64,
    ) -> bool {
        if !playfield_presented {
            return false;
        }
        let rec = FrameRecord {
            frame: self.next_frame,
            snap_tick: snap.tick,
            present_ns,
            angles: angles(snap),
        };
        self.next_frame += 1;
        self.counters.presented.fetch_add(1, Ordering::Relaxed);
        if self.frames.push(rec).is_err() {
            self.counters.frames.fetch_add(1, Ordering::Relaxed);
        }
        true
    }
}

/// The main thread's half: drains the rings after the threads were joined.
pub struct TraceCollector {
    inputs: SpscConsumer<InputRecord>,
    moves: SpscConsumer<MoveRecord>,
    coils: SpscConsumer<CoilRecord>,
    frames: SpscConsumer<FrameRecord>,
    counters: Arc<Counters>,
    bindings: FlipperBindings,
}

/// A latency trace with the default capacities ([`INPUT_TRACE_CAPACITY`],
/// [`FRAME_TRACE_CAPACITY`]): the collector, the sim thread's writer and
/// the render thread's writer, every buffer allocated now. `clock` is the
/// SDL event clock (the app passes `SDL_GetTicksNS`).
pub fn latency_trace(
    bindings: FlipperBindings,
    clock: fn() -> u64,
) -> (TraceCollector, SimTraceWriter, FrameTraceWriter) {
    latency_trace_with_capacity(bindings, clock, INPUT_TRACE_CAPACITY, FRAME_TRACE_CAPACITY)
}

/// [`latency_trace`] with explicit ring capacities (each at least 1).
pub fn latency_trace_with_capacity(
    bindings: FlipperBindings,
    clock: fn() -> u64,
    input_capacity: usize,
    frame_capacity: usize,
) -> (TraceCollector, SimTraceWriter, FrameTraceWriter) {
    let (itx, irx) = channel(input_capacity.max(1));
    let (mtx, mrx) = channel(input_capacity.max(1));
    let (ctx, crx) = channel(input_capacity.max(1));
    let (ftx, frx) = channel(frame_capacity.max(1));
    let counters = Arc::new(Counters::default());
    let sim = SimTraceWriter {
        inputs: itx,
        moves: mtx,
        coils: ctx,
        counters: Arc::clone(&counters),
        clock,
        bindings,
        next_seq: 0,
        dropped: 0,
        prev: TickMark::default(),
        cur: TickMark::default(),
        stall: None,
        base: [0.0; MAX_FLIPPERS],
        pending: arrayvec::ArrayVec::new(),
        pending_coils: arrayvec::ArrayVec::new(),
        stamps: None,
        published: None,
        owed: 0,
        delivered_now: 0,
        history: TickHistory::new(),
    };
    let render = FrameTraceWriter {
        frames: ftx,
        counters: Arc::clone(&counters),
        clock,
        next_frame: 0,
    };
    let collector = TraceCollector {
        inputs: irx,
        moves: mrx,
        coils: crx,
        frames: frx,
        counters,
        bindings,
    };
    (collector, sim, render)
}

impl TraceCollector {
    /// Playfield frames the render thread has counted so far (readable
    /// while the threads run; the readiness line `pin_app: latency trace:
    /// first frame presented` waits for the first). A backglass-only
    /// present never counts.
    pub fn frames_presented(&self) -> u64 {
        self.counters.presented.load(Ordering::Relaxed)
    }

    /// Drains every ring and joins the rows ([`join_trace`], then
    /// [`fill_coil_ticks`]). Call it after
    /// the writers' threads were joined; `run_end_ns` is the trace clock
    /// read when the run loop ended (the trailer's `run_end_ns`).
    pub fn collect(mut self, run_end_ns: u64) -> CollectedTrace {
        let mut inputs = Vec::with_capacity(self.inputs.len());
        while let Some(r) = self.inputs.pop() {
            inputs.push(r);
        }
        let mut moves = Vec::with_capacity(self.moves.len());
        while let Some(m) = self.moves.pop() {
            moves.push(m);
        }
        let mut coils = Vec::with_capacity(self.coils.len());
        while let Some(c) = self.coils.pop() {
            coils.push(c);
        }
        let mut frames = Vec::with_capacity(self.frames.len());
        while let Some(f) = self.frames.pop() {
            frames.push(f);
        }
        let mut rows = join_trace(&inputs, &moves, &frames, &self.bindings);
        fill_coil_ticks(&mut rows, &coils);
        CollectedTrace {
            rows,
            frames,
            overflows: self.counters.read(),
            run_end_ns,
        }
    }
}

/// Index of the last frame of `frames` (in present order) presented at or
/// before `t_ns`, or `None` when no frame was.
pub fn last_frame_at_or_before(frames: &[FrameRecord], t_ns: u64) -> Option<u64> {
    let n = frames.partition_point(|f| f.present_ns <= t_ns);
    n.checked_sub(1).map(|i| frames[i].frame)
}

/// `frames_to_photon` of a press stamped `t_ns` whose bat was first shown
/// raised in frame `frame`: the presented frames from the press up to and
/// including that one, `frame - F0` with `F0` the last frame presented at or
/// before the press ([`last_frame_at_or_before`]), or `frame + 1` when no
/// frame was presented before the press (frames 0..=frame all count).
pub fn frames_to_photon(frames: &[FrameRecord], t_ns: u64, frame: u64) -> u64 {
    match last_frame_at_or_before(frames, t_ns) {
        Some(f0) => frame.saturating_sub(f0),
        None => frame.saturating_add(1),
    }
}

/// For each of `inputs` (in delivery order), the `apply_tick` of the next
/// release of the same input after it (`None` when there is none). The
/// join ([`join_trace`]) bounds a press's frames by it: inclusively, or
/// exclusively when the same input is pressed again in that release's tick.
pub fn release_ticks(inputs: &[InputRecord]) -> Vec<Option<u64>> {
    release_bounds(inputs)
        .into_iter()
        .map(|b| b.map(|b| b.tick))
        .collect()
}

/// The next release of a press's input after it, as the frame join uses it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct ReleaseBound {
    /// The release's `apply_tick`.
    tick: u64,
    /// Whether a press of the same input follows the release, in delivery
    /// order, in that same tick (a same-tick re-press).
    re_pressed: bool,
}

impl ReleaseBound {
    /// Whether a frame drawn at `snap_tick` is still inside the press's
    /// hold: `snap_tick <= tick`, or `snap_tick < tick` after a same-tick
    /// re-press (the release tick's snapshot then shows the re-press's bat,
    /// gate 163 round 13 finding 6). `None` (no release) is unbounded.
    fn admits(bound: Option<Self>, snap_tick: u64) -> bool {
        match bound {
            None => true,
            Some(Self {
                tick,
                re_pressed: false,
            }) => snap_tick <= tick,
            Some(Self {
                tick,
                re_pressed: true,
            }) => snap_tick < tick,
        }
    }
}

/// [`release_ticks`] with, for each release, whether the same input is
/// pressed again in the release's tick. Deliveries are in tick order, so the
/// next press of the input after the release is the only one that can share
/// its tick.
fn release_bounds(inputs: &[InputRecord]) -> Vec<Option<ReleaseBound>> {
    let mut next_release = [None; CabinetInput::COUNT];
    let mut next_press: [Option<u64>; CabinetInput::COUNT] = [None; CabinetInput::COUNT];
    let mut out = vec![None; inputs.len()];
    for (i, r) in inputs.iter().enumerate().rev() {
        let k = r.input.index();
        out[i] = next_release[k];
        if r.down {
            next_press[k] = Some(r.apply_tick);
        } else {
            next_release[k] = Some(ReleaseBound {
                tick: r.apply_tick,
                re_pressed: next_press[k] == Some(r.apply_tick),
            });
        }
    }
    out
}

/// Joins the sim's input and move records with the frame table: each row
/// gets its `move_tick` and the first frame, in present order, whose
/// snapshot tick is `>= move_tick` and `<= release_tick` (the next release
/// of the same input, [`release_ticks`]; unbounded without one; `<
/// release_tick` when that release is followed, in delivery order, by a
/// press of the same input in the same tick: that tick's snapshot shows the
/// re-press's bat, never the released press's, gate 163 round 13 finding 6)
/// and whose snapshot shows one of the press's bats raised by at least
/// [`RAISE_THRESHOLD_RAD`] (1 degree) from the press's base (its applying
/// tick's start) in the energised direction of `bindings`: the same
/// predicate as `move_tick`, so a bat that crossed 1 degree and fell back
/// (a ball impact, a stop rebound) is matched only to a later frame that
/// shows it raised again, and a frame at the release tick counts only when
/// it still shows the bat raised. A press no eligible frame shows raised
/// gets no frame. Then that frame's snapshot tick and present time, and
/// [`frames_to_photon`]: `frame - F0` ([`last_frame_at_or_before`] the
/// press's SDL timestamp; `frame + 1` for a press before the first
/// presented frame: the raw count starts from the press, `move_tick` only
/// selects the frame). `frames` must be in present order.
///
/// Complexity: moves are looked up through an index by `seq` (the first
/// record of a duplicated `seq` wins), and each press searches only the
/// frames from the first with `snap_tick >= move_tick` up to the first the
/// release bound no longer admits. Both cuts need `frames` non-decreasing
/// in `snap_tick`, which is checked once per call; otherwise the join falls
/// back to a full linear scan per press. The output is identical either way.
///
/// `coil_tick` is left empty here; [`fill_coil_ticks`] sets it from the coil
/// records (the collector calls both).
pub fn join_trace(
    inputs: &[InputRecord],
    moves: &[MoveRecord],
    frames: &[FrameRecord],
    bindings: &FlipperBindings,
) -> Vec<TraceRow> {
    let releases = release_bounds(inputs);
    let mut index: std::collections::BTreeMap<u64, &MoveRecord> = std::collections::BTreeMap::new();
    for m in moves {
        // Lookup-only; the first record of a `seq` wins, as `find` did.
        index.entry(m.seq).or_insert(m);
    }
    let sorted = frames.windows(2).all(|w| w[0].snap_tick <= w[1].snap_tick);
    inputs
        .iter()
        .zip(releases)
        .map(|(r, release)| {
            let mv = index.get(&r.seq).copied();
            let move_tick = mv.map(|m| m.move_tick);
            let drawn = mv.and_then(|m| {
                let eligible = |f: &&FrameRecord| {
                    f.snap_tick >= m.move_tick
                        && ReleaseBound::admits(release, f.snap_tick)
                        && raised(&f.angles, m.mask, bindings, &m.base)
                };
                if sorted {
                    let start = frames.partition_point(|f| f.snap_tick < m.move_tick);
                    frames[start..]
                        .iter()
                        .take_while(|f| ReleaseBound::admits(release, f.snap_tick))
                        .find(eligible)
                } else {
                    frames.iter().find(eligible)
                }
            });
            TraceRow {
                input: *r,
                move_tick,
                frame: drawn.map(|f| f.frame),
                frame_snap_tick: drawn.map(|f| f.snap_tick),
                present_ns: drawn.map(|f| f.present_ns),
                frames_to_photon: drawn.map(|f| frames_to_photon(frames, r.sdl_ts_ns, f.frame)),
                coil_tick: None,
            }
        })
        .collect()
}

/// Sets each row's `coil_tick` (#148) from `coils`, matched by `event_seq`:
/// the first record of a `seq` wins (as for moves in [`join_trace`]); a row
/// with no record gets `None`. Lookup through an ordered index, so the cost
/// is `O((rows + coils) log coils)`.
pub fn fill_coil_ticks(rows: &mut [TraceRow], coils: &[CoilRecord]) {
    let mut index: std::collections::BTreeMap<u64, u64> = std::collections::BTreeMap::new();
    for c in coils {
        index.entry(c.seq).or_insert(c.coil_tick);
    }
    for r in rows {
        r.coil_tick = index.get(&r.input.seq).copied();
    }
}

/// A complete trace: the event rows, the frame table and the overflows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CollectedTrace {
    /// The event table.
    pub rows: Vec<TraceRow>,
    /// The frame table, in present order.
    pub frames: Vec<FrameRecord>,
    /// Rows lost to full rings.
    pub overflows: TraceOverflows,
    /// The trace clock when the run loop ended (`# run_end_ns=`).
    pub run_end_ns: u64,
}

fn opt(v: Option<u64>) -> String {
    v.map_or_else(String::new, |v| v.to_string())
}

impl CollectedTrace {
    /// Button events recorded.
    pub fn events(&self) -> usize {
        self.rows.len()
    }

    /// Appends the trace of a later engine of the same run (the table
    /// browser's swap restarts the engine threads, each with its own
    /// collector; gate 163 round 9, review thread 4703749460). Each part
    /// was joined on its own ([`TraceCollector::collect`]), so an event of
    /// one engine is never matched to a frame of another. Here:
    ///
    /// * `later`'s frames follow `self`'s, renumbered so the frame numbers
    ///   stay unique and ascending: each is offset by one past `self`'s last
    ///   frame (the number of frames accumulated, as every engine numbers
    ///   its recorded frames from 0 without gaps), and so is the `frame`
    ///   field of `later`'s rows;
    /// * `frames_to_photon` of every `later` row with a frame is recomputed
    ///   over the combined frame table ([`frames_to_photon`] of its SDL
    ///   timestamp and renumbered frame; gate 163 round 13 finding 7): a
    ///   press stamped before the earlier engine's last present but applied
    ///   by the later engine also counts the earlier engine's frames
    ///   presented after it, as one table that the windowed verdict checks.
    ///   The matched frame, `move_tick`, `frame_snap_tick` and `present_ns`
    ///   stay the later engine's own; `self`'s rows and rows without a frame
    ///   keep their value. Every engine's present times are read from the
    ///   one monotonic SDL clock and the later engine starts presenting
    ///   after the earlier one's threads were joined, so the combined table
    ///   is in present order. Should a later present time still be earlier
    ///   than an earlier one, `F0` is the last frame of the longest leading
    ///   run of the table presented at or before the press (the windowed
    ///   verdict's rule; the same frame as [`last_frame_at_or_before`] on a
    ///   table in present order), never a panic;
    /// * `later`'s rows follow `self`'s, their `event_seq` offset the same
    ///   way (one past `self`'s last `event_seq`) so it stays unique;
    /// * tick numbers (`apply_tick`, `move_tick`, `frame_snap_tick` and the
    ///   frame table's `snap_tick`) stay engine-local: each engine counts
    ///   from tick 0, so a tick number repeats across engines;
    /// * `received_sdl_ns` (SDL clock) and `buffer_deferred` are kept;
    ///   `first_eligible_tick` is a tick number and stays engine-local like
    ///   `apply_tick` (each engine has its own forwarder stamp ring);
    /// * `coil_tick` (#148) is a tick number and stays engine-local too;
    /// * the overflow counters are summed and `run_end_ns` is `later`'s.
    ///
    /// The file format (version 1) is unchanged.
    pub fn append(&mut self, later: CollectedTrace) {
        let frame_offset = self.frames.last().map_or(0, |f| f.frame + 1);
        let seq_offset = self.rows.last().map_or(0, |r| r.input.seq + 1);
        self.frames
            .extend(later.frames.into_iter().map(|f| FrameRecord {
                frame: f.frame + frame_offset,
                ..f
            }));
        // `horizon[i]` is the latest present time among frames 0..=i: equal
        // to `present_ns` on a table in present order and non-decreasing
        // always, so `partition_point` on it finds the end of the leading
        // run presented at or before a press (see the doc comment).
        let horizon: Vec<u64> = self
            .frames
            .iter()
            .scan(0u64, |m, f| {
                *m = (*m).max(f.present_ns);
                Some(*m)
            })
            .collect();
        let frames = &self.frames;
        self.rows.extend(later.rows.into_iter().map(|mut r| {
            r.input.seq += seq_offset;
            r.frame = r.frame.map(|f| f + frame_offset);
            if let Some(f) = r.frame {
                let n = horizon.partition_point(|&p| p <= r.input.sdl_ts_ns);
                r.frames_to_photon = Some(match n.checked_sub(1) {
                    Some(i) => f.saturating_sub(frames[i].frame),
                    None => f.saturating_add(1),
                });
            }
            r
        }));
        let (o, l) = (&mut self.overflows, later.overflows);
        o.input += l.input;
        o.moves += l.moves;
        o.frames += l.frames;
        o.pending += l.pending;
        self.run_end_ns = later.run_end_ns;
    }

    /// The file text (format version 1, see the module documentation).
    pub fn to_csv(&self) -> String {
        let mut s = String::with_capacity(160 * (self.rows.len() + 2) + 40 * self.frames.len());
        s.push_str(EVENT_HEADER);
        s.push('\n');
        for r in &self.rows {
            let i = &r.input;
            let _ = writeln!(
                s,
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                i.seq,
                i.input.name(),
                u8::from(i.down),
                i.sdl_ts_ns,
                i.apply_tick,
                i.apply_tick_end_sdl_ns,
                i.prev_tick_end_sdl_ns,
                i.drain_sdl_ns,
                i.prev_drain_sdl_ns,
                i.dropped_ticks_at_apply,
                u8::from(i.stall),
                opt(r.move_tick),
                opt(r.frame),
                opt(r.frame_snap_tick),
                opt(r.present_ns),
                opt(r.frames_to_photon),
                i.received_sdl_ns,
                i.first_eligible_tick,
                u8::from(i.buffer_deferred),
                opt(r.coil_tick),
            );
        }
        s.push('\n');
        s.push_str(FRAME_HEADER);
        s.push('\n');
        for f in &self.frames {
            let _ = writeln!(s, "{},{},{}", f.frame, f.snap_tick, f.present_ns);
        }
        let o = &self.overflows;
        let _ = writeln!(
            s,
            "{TRAILER_PREFIX} input={} move={} frame={} pending={}",
            o.input, o.moves, o.frames, o.pending
        );
        let _ = writeln!(s, "{RUN_END_PREFIX}{}", self.run_end_ns);
        s
    }

    /// Parses a file written by [`to_csv`](Self::to_csv).
    ///
    /// # Errors
    /// A missing header (the 20-column [`EVENT_HEADER`]; an older 19-column
    /// header is rejected) or trailer, a row with the wrong number of fields
    /// (exactly [`EVENT_FIELDS`]),
    /// a field that is not an unsigned integer (or empty where allowed), an
    /// unknown input name or a flag that is not `0` / `1`. Never panics.
    pub fn parse(text: &str) -> Result<CollectedTrace, String> {
        let mut lines = text.split('\n');
        if lines.next() != Some(EVENT_HEADER) {
            return Err("missing event header".to_owned());
        }
        let mut out = CollectedTrace::default();
        let mut section_done = false;
        for (n, line) in lines.by_ref().enumerate() {
            if line.is_empty() {
                section_done = true;
                break;
            }
            out.rows
                .push(parse_row(line).map_err(|e| format!("event row {}: {e}", n + 1))?);
        }
        if !section_done || lines.next() != Some(FRAME_HEADER) {
            return Err("missing frame header".to_owned());
        }
        let mut trailer = None;
        for (n, line) in lines.by_ref().enumerate() {
            if let Some(rest) = line.strip_prefix(TRAILER_PREFIX) {
                trailer = Some(rest);
                break;
            }
            let f = fields::<3>(line).map_err(|e| format!("frame row {}: {e}", n + 1))?;
            out.frames.push(FrameRecord {
                frame: int(f[0])?,
                snap_tick: int(f[1])?,
                present_ns: int(f[2])?,
                angles: [0.0; MAX_FLIPPERS],
            });
        }
        let trailer = trailer.ok_or_else(|| "missing trailer".to_owned())?;
        out.overflows = parse_trailer(trailer)?;
        out.run_end_ns = lines
            .next()
            .and_then(|l| l.strip_prefix(RUN_END_PREFIX))
            .ok_or_else(|| "missing run_end_ns line".to_owned())
            .and_then(int)?;
        if lines.any(|l| !l.is_empty()) {
            return Err("text after the trailer".to_owned());
        }
        Ok(out)
    }
}

fn fields<const N: usize>(line: &str) -> Result<[&str; N], String> {
    let mut out = [""; N];
    let mut it = line.split(',');
    for slot in &mut out {
        *slot = it.next().ok_or_else(|| format!("expected {N} fields"))?;
    }
    if it.next().is_some() {
        return Err(format!("expected {N} fields"));
    }
    Ok(out)
}

fn int(s: &str) -> Result<u64, String> {
    s.parse::<u64>().map_err(|e| format!("{s:?}: {e}"))
}

fn opt_int(s: &str) -> Result<Option<u64>, String> {
    if s.is_empty() {
        Ok(None)
    } else {
        int(s).map(Some)
    }
}

fn flag(s: &str) -> Result<bool, String> {
    match s {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(format!("{s:?}: not 0 or 1")),
    }
}

fn parse_row(line: &str) -> Result<TraceRow, String> {
    let f = fields::<EVENT_FIELDS>(line)?;
    let input = CabinetInput::from_name(f[1]).ok_or_else(|| format!("input {:?}", f[1]))?;
    Ok(TraceRow {
        input: InputRecord {
            seq: int(f[0])?,
            input,
            down: flag(f[2])?,
            sdl_ts_ns: int(f[3])?,
            apply_tick: int(f[4])?,
            apply_tick_end_sdl_ns: int(f[5])?,
            prev_tick_end_sdl_ns: int(f[6])?,
            drain_sdl_ns: int(f[7])?,
            prev_drain_sdl_ns: int(f[8])?,
            dropped_ticks_at_apply: int(f[9])?,
            stall: flag(f[10])?,
            received_sdl_ns: int(f[16])?,
            first_eligible_tick: int(f[17])?,
            buffer_deferred: flag(f[18])?,
        },
        move_tick: opt_int(f[11])?,
        frame: opt_int(f[12])?,
        frame_snap_tick: opt_int(f[13])?,
        present_ns: opt_int(f[14])?,
        frames_to_photon: opt_int(f[15])?,
        coil_tick: opt_int(f[19])?,
    })
}

fn parse_trailer(rest: &str) -> Result<TraceOverflows, String> {
    let mut o = TraceOverflows::default();
    let mut seen = 0u8;
    for kv in rest.split_whitespace() {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("trailer field {kv:?}"))?;
        let v = int(v)?;
        let (bit, slot) = match k {
            "input" => (1u8, &mut o.input),
            "move" => (2, &mut o.moves),
            "frame" => (4, &mut o.frames),
            "pending" => (8, &mut o.pending),
            _ => return Err(format!("trailer field {k:?}")),
        };
        if seen & bit != 0 {
            return Err(format!("trailer field {k:?} twice"));
        }
        seen |= bit;
        *slot = v;
    }
    if seen != 15 {
        return Err("trailer needs input, move, frame and pending".to_owned());
    }
    Ok(o)
}

/// The line `pin_app` prints after its shutdown lines when tracing:
/// `pin_app: latency trace: <path>, <n> events, <m> frames, <k> overflows`.
pub fn summary_line(path: &std::path::Path, trace: &CollectedTrace) -> String {
    format!(
        "pin_app: latency trace: {}, {} events, {} frames, {} overflows",
        path.display(),
        trace.events(),
        trace.frames.len(),
        trace.overflows.total()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::SimLoop;
    use pin_core::sim::tick_end_ns;
    use pin_core::snapshot::FlipperState;
    use pin_core::spsc::SpscProducer;
    use pin_core::{FlipperId, SimStep, TICK_NS, TripleBuffer};
    use std::cell::Cell;

    thread_local! { static NOW: Cell<u64> = const { Cell::new(0) }; }

    /// The controlled trace clock (per test thread).
    fn now() -> u64 {
        NOW.with(Cell::get)
    }

    fn set_now(t: u64) {
        NOW.with(|c| c.set(t));
    }

    fn rec(seq: u64, ts: u64, tick: u64) -> InputRecord {
        InputRecord {
            seq,
            input: CabinetInput::LeftFlipper,
            down: true,
            sdl_ts_ns: ts,
            apply_tick: tick,
            apply_tick_end_sdl_ns: tick * TICK_NS,
            prev_tick_end_sdl_ns: (tick - 1) * TICK_NS,
            drain_sdl_ns: tick * TICK_NS + 10,
            prev_drain_sdl_ns: (tick - 1) * TICK_NS + 10,
            dropped_ticks_at_apply: 0,
            stall: false,
            received_sdl_ns: ts,
            first_eligible_tick: tick,
            buffer_deferred: false,
        }
    }

    /// A frame as the file holds it (no bat angles).
    fn frame(frame: u64, snap_tick: u64, present_ns: u64) -> FrameRecord {
        FrameRecord {
            frame,
            snap_tick,
            present_ns,
            angles: [0.0; MAX_FLIPPERS],
        }
    }

    /// A frame whose snapshot shows flipper 0 raised 0.5 rad (above 1
    /// degree from a zero base, positive direction).
    fn shown(f: u64, snap_tick: u64, present_ns: u64) -> FrameRecord {
        let mut r = frame(f, snap_tick, present_ns);
        r.angles[0] = 0.5;
        r
    }

    /// The move of press `seq` at `move_tick`: flipper 0, zero base.
    fn mv0(seq: u64, move_tick: u64) -> MoveRecord {
        MoveRecord {
            seq,
            move_tick,
            mask: 1,
            base: [0.0; MAX_FLIPPERS],
        }
    }

    /// Bindings of the join tests: left flipper to flipper 0, positive.
    fn left0() -> FlipperBindings {
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::LeftFlipper, 0);
        b
    }

    /// The pre-#199 join, verbatim, as the reference for the indexed one.
    fn join_trace_linear(
        inputs: &[InputRecord],
        moves: &[MoveRecord],
        frames: &[FrameRecord],
        bindings: &FlipperBindings,
    ) -> Vec<TraceRow> {
        let releases = release_bounds(inputs);
        inputs
            .iter()
            .zip(releases)
            .map(|(r, release)| {
                let mv = moves.iter().find(|m| m.seq == r.seq);
                let move_tick = mv.map(|m| m.move_tick);
                let drawn = mv.and_then(|m| {
                    frames.iter().find(|f| {
                        f.snap_tick >= m.move_tick
                            && ReleaseBound::admits(release, f.snap_tick)
                            && raised(&f.angles, m.mask, bindings, &m.base)
                    })
                });
                TraceRow {
                    input: *r,
                    move_tick,
                    frame: drawn.map(|f| f.frame),
                    frame_snap_tick: drawn.map(|f| f.snap_tick),
                    present_ns: drawn.map(|f| f.present_ns),
                    frames_to_photon: drawn.map(|f| frames_to_photon(frames, r.sdl_ts_ns, f.frame)),
                    coil_tick: None,
                }
            })
            .collect()
    }

    /// A small deterministic generator (splitmix64).
    struct Gen(u64);

    impl Gen {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_C7C4);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        /// An angle in [-0.5, 0.5) rad.
        fn angle(&mut self) -> f32 {
            (self.below(1000) as f32) / 1000.0 - 0.5
        }
    }

    /// Bindings of the large traces: three inputs, one negative sweep.
    fn mixed_bindings() -> FlipperBindings {
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::LeftFlipper, 0);
        b.bind(CabinetInput::RightFlipper, 1);
        b.bind(CabinetInput::LeftUpper, 2);
        b.set_negative_sweep(2, true);
        b
    }

    /// A deterministic synthetic trace: `presses` inputs of three kinds over
    /// ticks that advance by 0..3 (same-tick re-presses included), moves for
    /// most presses (some missing, some with a duplicate seq), and `n_frames`
    /// frames with random angles so bats rise and fall back. With
    /// `monotone == false` the frame snapshot ticks are shuffled locally.
    fn synthetic(
        seed: u64,
        presses: usize,
        n_frames: usize,
        monotone: bool,
    ) -> (Vec<InputRecord>, Vec<MoveRecord>, Vec<FrameRecord>) {
        let mut g = Gen(seed);
        let kinds = [
            CabinetInput::LeftFlipper,
            CabinetInput::RightFlipper,
            CabinetInput::LeftUpper,
        ];
        let mut inputs = Vec::new();
        let mut moves = Vec::new();
        let mut tick = 1u64;
        let mut held = [false; 3];
        for seq in 0..(presses * 2) as u64 {
            tick += g.below(3);
            let k = g.below(3) as usize;
            // Mostly alternate press/release per input; sometimes repeat.
            let down = if g.below(8) == 0 { held[k] } else { !held[k] };
            held[k] = down;
            let mut r = rec(seq, seq * 1000 + g.below(900), tick);
            r.input = kinds[k];
            r.down = down;
            inputs.push(r);
            if down && g.below(10) != 0 {
                let mut base = [0.0; MAX_FLIPPERS];
                for b in base.iter_mut().take(3) {
                    *b = g.angle() * 0.1;
                }
                let m = MoveRecord {
                    seq,
                    move_tick: tick + g.below(3),
                    mask: (1 + g.below(7)) as u16,
                    base,
                };
                moves.push(m);
                if g.below(20) == 0 {
                    // A duplicate seq with different contents, later.
                    let mut d = m;
                    d.move_tick += 5;
                    d.mask = 7;
                    moves.push(d);
                }
            }
        }
        let mut frames = Vec::new();
        let mut snap = 1u64;
        for f in 0..n_frames as u64 {
            snap += g.below(2);
            let mut angles = [0.0; MAX_FLIPPERS];
            for a in angles.iter_mut().take(3) {
                *a = g.angle();
            }
            frames.push(FrameRecord {
                frame: f,
                snap_tick: snap,
                present_ns: f * 16_000_000 + 5,
                angles,
            });
        }
        if !monotone {
            for i in 1..frames.len() {
                if g.below(7) == 0 {
                    let t = frames[i - 1].snap_tick;
                    frames[i].snap_tick = t.saturating_sub(g.below(4));
                }
            }
        }
        (inputs, moves, frames)
    }

    /// REQ-LAT-003: the indexed join equals the linear reference, row for
    /// row, on a large synthetic trace.
    #[test]
    fn join_trace_matches_linear_reference_on_large_trace() {
        let b = mixed_bindings();
        for seed in 1..=3 {
            let (inputs, moves, frames) = synthetic(seed, 2500, 30_000, true);
            assert!(frames.windows(2).all(|w| w[0].snap_tick <= w[1].snap_tick));
            let rows = join_trace(&inputs, &moves, &frames, &b);
            assert_eq!(rows, join_trace_linear(&inputs, &moves, &frames, &b));
            assert_eq!(rows.len(), inputs.len());
            // The trace exercises both matched and unmatched presses.
            assert!(rows.iter().any(|r| r.frame.is_some()));
            assert!(rows.iter().any(|r| r.move_tick.is_none()));
            assert!(
                rows.iter()
                    .any(|r| r.move_tick.is_some() && r.frame.is_none())
            );
        }
    }

    /// REQ-LAT-003: with the first record of a duplicated move `seq` winning,
    /// the indexed join equals the linear reference.
    #[test]
    fn join_trace_duplicate_move_seq_first_wins() {
        let inputs = vec![rec(5, 100, 10)];
        let moves = vec![mv0(5, 10), mv0(5, 99)];
        let frames = vec![shown(0, 10, 1), shown(1, 99, 2)];
        let b = left0();
        let rows = join_trace(&inputs, &moves, &frames, &b);
        assert_eq!(rows[0].move_tick, Some(10));
        assert_eq!(rows[0].frame, Some(0));
        assert_eq!(rows, join_trace_linear(&inputs, &moves, &frames, &b));
    }

    /// REQ-LAT-003: frames whose `snap_tick` is not non-decreasing take the
    /// linear fallback and still equal the reference.
    #[test]
    fn join_trace_non_monotone_frames_use_fallback() {
        let b = mixed_bindings();
        for seed in 11..=13 {
            let (inputs, moves, frames) = synthetic(seed, 400, 4000, false);
            assert!(frames.windows(2).any(|w| w[0].snap_tick > w[1].snap_tick));
            let rows = join_trace(&inputs, &moves, &frames, &b);
            assert_eq!(rows, join_trace_linear(&inputs, &moves, &frames, &b));
            assert!(rows.iter().any(|r| r.frame.is_some()));
        }
    }

    /// REQ-LAT-003: empty inputs, moves or frames give the reference result.
    #[test]
    fn join_trace_empty_inputs_moves_frames() {
        let b = left0();
        let inputs = vec![rec(1, 100, 10)];
        let moves = vec![mv0(1, 10)];
        let frames = vec![shown(0, 10, 1)];
        assert!(join_trace(&[], &[], &[], &b).is_empty());
        assert!(join_trace(&[], &moves, &frames, &b).is_empty());
        for (m, f) in [
            (&moves[..], &[][..]),
            (&[][..], &frames[..]),
            (&[][..], &[][..]),
        ] {
            let rows = join_trace(&inputs, m, f, &b);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows, join_trace_linear(&inputs, m, f, &b));
            assert_eq!(rows[0].frame, None);
        }
    }

    /// A snapshot at `tick` without bats.
    fn at(tick: u64) -> FrameStateSnapshot {
        FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        }
    }

    /// REQ-LAT-003: the CSV round-trips every documented column, with the
    /// header, the frame table and the trailer.
    #[test]
    fn req_lat_003_csv_round_trip() {
        let mut rows = join_trace(
            &[rec(0, 1_500_000, 2), rec(1, 7_000_000, 7)],
            &[mv0(0, 3)],
            &[
                shown(0, 1, 1_000_000),
                shown(1, 2, 2_000_000),
                shown(2, 4, 3_000_000),
            ],
            &left0(),
        );
        rows[1].input.input = CabinetInput::RightFlipper;
        rows[1].input.down = false;
        rows[1].input.stall = true;
        rows[1].input.dropped_ticks_at_apply = 12;
        rows[1].input.received_sdl_ns = 7_200_000;
        rows[1].input.first_eligible_tick = 5;
        rows[1].input.buffer_deferred = true;
        rows[0].coil_tick = Some(2);
        let t = CollectedTrace {
            rows,
            frames: vec![
                frame(0, 1, 1_000_000),
                frame(1, 2, 2_000_000),
                frame(2, 4, 3_000_000),
            ],
            overflows: TraceOverflows {
                input: 1,
                moves: 2,
                frames: 3,
                pending: 4,
            },
            run_end_ns: 9_000_000,
        };
        let text = t.to_csv();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some(EVENT_HEADER));
        assert_eq!(
            lines.next(),
            Some(
                "0,left_flipper,1,1500000,2,2000000,1000000,2000010,1000010,0,0,3,2,4,3000000,2,\
                 1500000,2,0,2"
            )
        );
        assert_eq!(
            lines.next(),
            Some(
                "1,right_flipper,0,7000000,7,7000000,6000000,7000010,6000010,12,1,,,,,,7200000,5,1,"
            )
        );
        assert_eq!(lines.next(), Some(""));
        assert_eq!(lines.next(), Some(FRAME_HEADER));
        assert_eq!(lines.next(), Some("0,1,1000000"));
        let mut tail = text.lines().rev();
        assert_eq!(tail.next(), Some("# run_end_ns=9000000"));
        assert_eq!(
            tail.next(),
            Some("# overflows: input=1 move=2 frame=3 pending=4")
        );
        assert!(text.ends_with('\n') && !text.contains('\r'));
        assert_eq!(CollectedTrace::parse(&text).unwrap(), t);
        assert_eq!(t.overflows.total(), 10);
        assert_eq!(EVENT_HEADER.split(',').count(), EVENT_FIELDS);
        assert_eq!(EVENT_FIELDS, 20);
        // The receipt columns are appended after the KP-002 columns (#147),
        // and `coil_tick` after them (#148).
        assert!(EVENT_HEADER.ends_with(
            ",frames_to_photon,received_sdl_ns,first_eligible_tick,buffer_deferred,coil_tick"
        ));
    }

    /// REQ-LAT-003: an empty trace is a header, an empty frame table and
    /// the trailer, and parses back.
    #[test]
    fn req_lat_003_empty_trace() {
        let t = CollectedTrace::default();
        let text = t.to_csv();
        assert_eq!(
            text,
            format!(
                "{EVENT_HEADER}\n\n{FRAME_HEADER}\n# overflows: input=0 move=0 frame=0 pending=0\n\
                 # run_end_ns=0\n"
            )
        );
        assert_eq!(CollectedTrace::parse(&text).unwrap(), t);
        assert_eq!(t.events(), 0);
    }

    /// REQ-LAT-003: a press that never moved its bat leaves `move_tick`,
    /// `frame` and the frame columns empty.
    #[test]
    fn req_lat_003_unmoved_press_leaves_move_and_frame_empty() {
        let rows = join_trace(&[rec(0, 500, 1)], &[], &[shown(0, 5, 10)], &left0());
        assert_eq!(rows[0].move_tick, None);
        assert_eq!(rows[0].frame, None);
        assert_eq!(rows[0].frames_to_photon, None);
        // A move after the last frame: no frame drew it.
        let rows = join_trace(
            &[rec(0, 500, 1)],
            &[mv0(0, 9)],
            &[shown(0, 5, 10)],
            &left0(),
        );
        assert_eq!(rows[0].move_tick, Some(9));
        assert_eq!(rows[0].frame, None);
    }

    /// REQ-LAT-001: the join picks the first frame whose snapshot tick is
    /// `>= move_tick`, and `frames_to_photon = frame - F0` with F0 the last
    /// frame presented at or before the press (`frame + 1` when none: a
    /// press before the first presented frame counts from frame index 0).
    #[test]
    fn req_lat_001_join_first_frame_at_or_after_the_move() {
        let frames = [
            shown(0, 1, 100),
            shown(1, 3, 200),
            shown(2, 6, 300),
            shown(3, 7, 400),
        ];
        let mv = |t| mv0(0, t);
        for (ts, mt, want_frame, want_f2p) in [
            (250u64, 4u64, 2u64, 1u64),
            (250, 6, 2, 1),
            (250, 7, 3, 2),
            (200, 7, 3, 2), // present at exactly the press counts as F0
            (50, 2, 1, 2),  // no frame before the press: frames 0 and 1 count
        ] {
            let r = join_trace(&[rec(0, ts, 1)], &[mv(mt)], &frames, &left0());
            assert_eq!(r[0].frame, Some(want_frame), "ts {ts} move {mt}");
            assert_eq!(r[0].frames_to_photon, Some(want_f2p), "ts {ts} move {mt}");
            assert_eq!(
                r[0].frame_snap_tick,
                Some(frames[want_frame as usize].snap_tick)
            );
            assert_eq!(
                r[0].present_ns,
                Some(frames[want_frame as usize].present_ns)
            );
        }
        // O1: "no frame before the press" is not "frame 0 was".
        assert_eq!(last_frame_at_or_before(&frames, 99), None);
        assert_eq!(last_frame_at_or_before(&frames, 100), Some(0));
        assert_eq!(last_frame_at_or_before(&frames, 1000), Some(3));
        assert_eq!(last_frame_at_or_before(&[], 1000), None);
    }

    /// REQ-LAT-001, REQ-LAT-003 (O1): a press before the first presented
    /// frame whose bat is first shown raised in the frame with index 2
    /// counts frames 0, 1 and 2: `frames_to_photon` 3. A press after frame
    /// 0 was presented, raised in frame 2, counts frames 1 and 2: 2.
    #[test]
    fn req_lat_001_press_before_the_first_frame_counts_from_frame_zero() {
        let frames = [frame(0, 1, 100), frame(1, 2, 200), shown(2, 3, 300)];
        let r = join_trace(&[rec(0, 50, 1)], &[mv0(0, 1)], &frames, &left0());
        assert_eq!(r[0].frame, Some(2));
        assert_eq!(r[0].frames_to_photon, Some(3));
        let r = join_trace(&[rec(0, 150, 1)], &[mv0(0, 1)], &frames, &left0());
        assert_eq!(r[0].frame, Some(2));
        assert_eq!(r[0].frames_to_photon, Some(2));
        assert_eq!(frames_to_photon(&frames, 50, 2), 3);
        assert_eq!(frames_to_photon(&frames, 100, 2), 2);
        assert_eq!(frames_to_photon(&[], 0, 0), 1);
    }

    /// Flipper 0 at `angle` (radians) at `tick`.
    fn bat0(tick: u64, angle: f32) -> FrameStateSnapshot {
        let mut s = at(tick);
        assert!(s.push_flipper(FlipperState {
            id: FlipperId(0),
            angle_rad: angle,
            ..FlipperState::default()
        }));
        s
    }

    /// REQ-LAT-001, REQ-LAT-003 (C6): a press whose bat never rose 1 degree
    /// before its release stops being watched at the release, so the raise
    /// of a later press of the same input is recorded only for that later
    /// press (press A: no `move_tick`; press B: its own).
    #[test]
    fn req_lat_003_unraised_press_does_not_take_a_later_press_move() {
        set_now(0);
        let (c, mut sim, _fw) = latency_trace_with_capacity(left0(), now, 64, 1);
        let l = CabinetInput::LeftFlipper;
        let mut prev = bat0(0, 0.0);
        let mut step = |sim: &mut SimTraceWriter, tick: u64, evs: &[InputEvent], a: f32| {
            sim.begin_tick(tick * TICK_NS, true, &prev);
            for e in evs {
                sim.delivered(tick, e);
            }
            prev = bat0(tick, a);
            sim.end_tick(tick, &prev);
        };
        step(&mut sim, 1, &[InputEvent::button(1, l, true)], 0.0); // A
        step(&mut sim, 2, &[], 0.0);
        step(&mut sim, 3, &[InputEvent::button(3, l, false)], 0.0);
        step(&mut sim, 4, &[InputEvent::button(4, l, true)], 0.0); // B
        step(&mut sim, 5, &[], 0.5);
        let t = c.collect(0);
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.rows[0].move_tick, None, "A never rose");
        assert_eq!(t.rows[1].move_tick, None, "a release");
        assert_eq!(t.rows[2].move_tick, Some(5), "B's own move");
    }

    /// REQ-LAT-001, REQ-LAT-003 (C6): a rise at the release tick still
    /// counts for the press (inclusive like the join's `snap_tick <=
    /// release_tick`), also for a press and release in the same tick.
    #[test]
    fn req_lat_003_rise_on_the_release_tick_still_counts() {
        set_now(0);
        let l = CabinetInput::LeftFlipper;
        let (c, mut sim, _fw) = latency_trace_with_capacity(left0(), now, 64, 1);
        let rest = bat0(0, 0.0);
        sim.begin_tick(TICK_NS, true, &rest);
        sim.delivered(1, &InputEvent::button(1, l, true));
        sim.end_tick(1, &bat0(1, 0.0));
        sim.begin_tick(2 * TICK_NS, true, &bat0(1, 0.0));
        sim.delivered(2, &InputEvent::button(2, l, false));
        sim.end_tick(2, &bat0(2, 0.5));
        // Press and release in one tick, raised at that tick's end.
        sim.begin_tick(3 * TICK_NS, true, &rest);
        sim.delivered(3, &InputEvent::button(3, l, true));
        sim.delivered(3, &InputEvent::button(3, l, false));
        sim.end_tick(3, &bat0(3, 0.5));
        // Press and release in one tick, not raised: retired at once, so
        // the next press's raise is its own.
        sim.begin_tick(4 * TICK_NS, true, &rest);
        sim.delivered(4, &InputEvent::button(4, l, true));
        sim.delivered(4, &InputEvent::button(4, l, false));
        sim.end_tick(4, &rest);
        sim.begin_tick(5 * TICK_NS, true, &rest);
        sim.delivered(5, &InputEvent::button(5, l, true));
        sim.end_tick(5, &bat0(5, 0.5));
        let t = c.collect(0);
        let moves: Vec<Option<u64>> = t.rows.iter().map(|r| r.move_tick).collect();
        assert_eq!(
            moves,
            vec![Some(2), None, Some(3), None, None, None, Some(5)]
        );
    }

    /// REQ-LAT-003, gate 163 round 12 finding 15: press A, release A and
    /// re-press B of one input in one tick, with the bat raised at that
    /// tick's end: the raise is B's alone (exactly one move record), A
    /// keeps its input row.
    #[test]
    fn req_lat_003_same_tick_re_press_supersedes_the_released_press() {
        set_now(0);
        let l = CabinetInput::LeftFlipper;
        let (c, mut sim, _fw) = latency_trace_with_capacity(left0(), now, 64, 4);
        sim.begin_tick(TICK_NS, true, &bat0(0, 0.0));
        sim.delivered(1, &InputEvent::button(1, l, true)); // A
        sim.delivered(1, &InputEvent::button(1, l, false));
        sim.delivered(1, &InputEvent::button(1, l, true)); // B
        sim.end_tick(1, &bat0(1, RAISE_THRESHOLD_RAD));
        let t = c.collect(0);
        let moves: Vec<Option<u64>> = t.rows.iter().map(|r| r.move_tick).collect();
        assert_eq!(moves, vec![None, None, Some(1)], "only B moved");
        assert_eq!(t.rows.iter().filter(|r| r.move_tick.is_some()).count(), 1);
        assert_eq!(t.rows[0].input.apply_tick, 1, "A keeps its input row");
        assert!(t.rows[0].input.down);
    }

    /// REQ-LAT-003, gate 163 round 12 finding 15: press and release in one
    /// tick with no re-press keeps the inclusive release tick: that tick's
    /// raise is the press's move.
    #[test]
    fn req_lat_003_release_tick_raise_counts_without_a_re_press() {
        set_now(0);
        let l = CabinetInput::LeftFlipper;
        let (c, mut sim, _fw) = latency_trace_with_capacity(left0(), now, 64, 4);
        sim.begin_tick(TICK_NS, true, &bat0(0, 0.0));
        sim.delivered(1, &InputEvent::button(1, l, true));
        sim.delivered(1, &InputEvent::button(1, l, false));
        sim.end_tick(1, &bat0(1, RAISE_THRESHOLD_RAD));
        let t = c.collect(0);
        let moves: Vec<Option<u64>> = t.rows.iter().map(|r| r.move_tick).collect();
        assert_eq!(moves, vec![Some(1), None]);
    }

    /// REQ-LAT-003, gate 163 round 12 finding 15: a re-press in a later
    /// tick than the release leaves the released press's record alone (it
    /// was raised at its release tick) and gets its own.
    #[test]
    fn req_lat_003_re_press_in_a_later_tick_is_unaffected() {
        set_now(0);
        let l = CabinetInput::LeftFlipper;
        let (c, mut sim, _fw) = latency_trace_with_capacity(left0(), now, 64, 4);
        sim.begin_tick(TICK_NS, true, &bat0(0, 0.0));
        sim.delivered(1, &InputEvent::button(1, l, true)); // A
        sim.end_tick(1, &bat0(1, 0.0));
        sim.begin_tick(2 * TICK_NS, true, &bat0(1, 0.0));
        sim.delivered(2, &InputEvent::button(2, l, false));
        sim.end_tick(2, &bat0(2, 0.5));
        sim.begin_tick(3 * TICK_NS, true, &bat0(2, 0.5));
        sim.end_tick(3, &bat0(3, 0.0));
        sim.begin_tick(4 * TICK_NS, true, &bat0(3, 0.0));
        sim.delivered(4, &InputEvent::button(4, l, true)); // B
        sim.end_tick(4, &bat0(4, 0.5));
        let t = c.collect(0);
        let moves: Vec<Option<u64>> = t.rows.iter().map(|r| r.move_tick).collect();
        assert_eq!(moves, vec![Some(2), None, Some(4)]);
    }

    /// REQ-LAT-003, gate 163 round 12 finding 15: a press of one input
    /// never retires another input's watch released in the same tick: left
    /// down, left up, right down in one tick, with the left bat raised at
    /// its end, is the left press's move (inclusive release tick); the
    /// right press, whose bat did not rise, has none.
    #[test]
    fn req_lat_003_re_press_of_another_input_does_not_retire() {
        set_now(0);
        let (l, r) = (CabinetInput::LeftFlipper, CabinetInput::RightFlipper);
        let mut b = left0();
        b.bind(r, 1);
        let (c, mut sim, _fw) = latency_trace_with_capacity(b, now, 64, 4);
        let bats = |tick: u64, a0: f32, a1: f32| {
            let mut s = bat0(tick, a0);
            assert!(s.push_flipper(FlipperState {
                id: FlipperId(1),
                angle_rad: a1,
                ..FlipperState::default()
            }));
            s
        };
        sim.begin_tick(TICK_NS, true, &bats(0, 0.0, 0.0));
        sim.delivered(1, &InputEvent::button(1, l, true));
        sim.delivered(1, &InputEvent::button(1, l, false));
        sim.delivered(1, &InputEvent::button(1, r, true));
        sim.end_tick(1, &bats(1, 0.5, 0.0));
        // Right down, right up, left down: the right release is not
        // superseded by the left press; the right bat rises at tick 2.
        sim.begin_tick(2 * TICK_NS, true, &bats(1, 0.0, 0.0));
        sim.delivered(2, &InputEvent::button(2, r, false));
        sim.delivered(2, &InputEvent::button(2, l, true));
        sim.end_tick(2, &bats(2, 0.0, 0.5));
        let t = c.collect(0);
        let moves: Vec<Option<u64>> = t.rows.iter().map(|r| r.move_tick).collect();
        assert_eq!(moves, vec![Some(1), None, Some(2), None, None]);
    }

    /// REQ-LAT-001, REQ-LAT-003 (C6): overlapping presses of different
    /// inputs keep separate watches: releasing one does not end the other's.
    #[test]
    fn req_lat_003_overlapping_presses_of_different_inputs_are_independent() {
        set_now(0);
        let (l, r) = (CabinetInput::LeftFlipper, CabinetInput::RightFlipper);
        let mut b = left0();
        b.bind(r, 1);
        let (c, mut sim, _fw) = latency_trace_with_capacity(b, now, 64, 1);
        let bats = |tick: u64, a0: f32, a1: f32| {
            let mut s = bat0(tick, a0);
            assert!(s.push_flipper(FlipperState {
                id: FlipperId(1),
                angle_rad: a1,
                ..FlipperState::default()
            }));
            s
        };
        sim.begin_tick(TICK_NS, true, &bats(0, 0.0, 0.0));
        sim.delivered(1, &InputEvent::button(1, l, true));
        sim.delivered(1, &InputEvent::button(1, r, true));
        sim.end_tick(1, &bats(1, 0.0, 0.0));
        // Right released unraised; left still watched and rises at 3.
        sim.begin_tick(2 * TICK_NS, true, &bats(1, 0.0, 0.0));
        sim.delivered(2, &InputEvent::button(2, r, false));
        sim.end_tick(2, &bats(2, 0.0, 0.0));
        sim.begin_tick(3 * TICK_NS, true, &bats(2, 0.0, 0.0));
        sim.end_tick(3, &bats(3, 0.5, 0.5));
        let t = c.collect(0);
        let moves: Vec<Option<u64>> = t.rows.iter().map(|r| r.move_tick).collect();
        assert_eq!(moves, vec![Some(3), None, None]);
    }

    /// REQ-LAT-003: full rings are counted overflows (trailer), never a
    /// panic or a block.
    #[test]
    fn req_lat_003_overflows_are_counted_in_the_trailer() {
        set_now(0);
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::LeftFlipper, 0);
        let (c, mut sim, mut fw) = latency_trace_with_capacity(b, now, 2, 1);
        let snap = FrameStateSnapshot::default();
        sim.begin_tick(TICK_NS, true, &snap);
        for i in 0..5 {
            sim.delivered(1, &InputEvent::button(i, CabinetInput::LeftFlipper, true));
        }
        sim.end_tick(1, &snap);
        for _ in 0..3 {
            assert!(fw.presented(true, &at(1)));
        }
        assert!(!fw.presented(false, &at(1)));
        let t = c.collect(0);
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.frames.len(), 1);
        assert_eq!(
            t.overflows,
            TraceOverflows {
                input: 3,
                moves: 0,
                frames: 2,
                pending: 0
            }
        );
        assert!(
            t.to_csv()
                .ends_with("# overflows: input=3 move=0 frame=2 pending=0\n# run_end_ns=0\n")
        );
    }

    /// More pending presses than [`MAX_PENDING_MOVES`] are counted, and a press that never moves stops
    /// being watched after [`MOVE_TIMEOUT_TICKS`].
    #[test]
    fn req_lat_003_pending_and_move_overflows() {
        set_now(0);
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::LeftFlipper, 0);
        let (c, mut sim, _fw) = latency_trace_with_capacity(b, now, 64, 1);
        let rest = FrameStateSnapshot::default();
        sim.begin_tick(TICK_NS, true, &rest);
        for i in 0..(MAX_PENDING_MOVES as u64 + 3) {
            sim.delivered(1, &InputEvent::button(i, CabinetInput::LeftFlipper, true));
        }
        sim.end_tick(1, &rest);
        let mut up = FrameStateSnapshot::default();
        // The bat raised with its coil on, as the sim publishes it (#148):
        // tick 2 resolves both watches of the first 32 presses.
        assert!(up.push_flipper(FlipperState {
            id: FlipperId(0),
            angle_rad: 0.5,
            coil_energised: true,
            ..FlipperState::default()
        }));
        sim.begin_tick(2 * TICK_NS, true, &rest);
        sim.end_tick(2, &up);
        // A press that never moves: watched until the timeout.
        sim.begin_tick(3 * TICK_NS, true, &up);
        sim.delivered(3, &InputEvent::button(5, CabinetInput::LeftFlipper, true));
        for k in 3..(3 + MOVE_TIMEOUT_TICKS + 2) {
            sim.end_tick(k, &up);
            sim.begin_tick((k + 1) * TICK_NS, true, &up);
        }
        // A raise past the press's 0.5 rad base in the energised direction:
        // it would be recorded if the watch had outlived its deadline.
        let mut moved_later = up;
        moved_later.flippers[0].angle_rad = 0.6;
        sim.end_tick(10_000, &moved_later);
        let t = c.collect(0);
        assert_eq!(t.overflows.pending, 3);
        assert_eq!(t.overflows.moves, 0);
        let with_move: Vec<u64> = t.rows.iter().filter_map(|r| r.move_tick).collect();
        assert_eq!(with_move, vec![2; MAX_PENDING_MOVES]);
        assert_eq!(t.rows.len(), MAX_PENDING_MOVES + 4);
        assert_eq!(t.rows.last().unwrap().move_tick, None, "timed out");
    }

    /// Bindings come from a table's flipper staging; out-of-range ids are
    /// ignored.
    #[test]
    fn bindings_of_flippers_and_bind() {
        let mut cfg = FlipperConfig {
            id: FlipperId(0),
            coil: pin_core::CoilId(1),
            eos_switch: pin_core::SwitchId(2),
            collision_layer: 0,
            base_position_mm: [0.0; 3],
            surface_normal: [0.0, 0.0, 1.0],
            rest_angle_deg: 0.0,
            sweep_angle_deg: 50.0,
            eos_angle_fraction: 0.9,
            shape: pin_core::FlipperShape::StraightCapsule {
                length_mm: 80.0,
                base_radius_mm: 10.0,
                tip_radius_mm: 6.0,
            },
            inertia_kg_m2: 1.0e-4,
            power_torque_nm: 1.2,
            hold_torque_nm: 0.15,
            return_spring_torque_nm: 0.03,
            stop_restitution: 0.15,
            rubber_restitution: 0.65,
            rubber_damping: 0.35,
            staging: FlipperStagingMode::DedicatedButton(CabinetInput::LeftFlipper),
            zipper_slide_axis_mm: None,
            zipper_slide_speed_mm_s: 0.0,
        };
        let mut cfgs = Vec::new();
        for (id, staging) in [
            (
                0u16,
                FlipperStagingMode::DedicatedButton(CabinetInput::LeftFlipper),
            ),
            (
                1,
                FlipperStagingMode::ParallelLinked(CabinetInput::RightFlipper),
            ),
            (
                2,
                FlipperStagingMode::ParallelLinked(CabinetInput::RightFlipper),
            ),
            (
                3,
                FlipperStagingMode::DualStageThreshold {
                    axis: pin_core::CabinetAxis::Plunger,
                    lower_threshold: 0.2,
                    upper_threshold: 0.8,
                },
            ),
        ] {
            cfg.id = FlipperId(id);
            cfg.staging = staging;
            cfgs.push(cfg.clone());
        }
        let b = FlipperBindings::of_flippers(&cfgs);
        assert_eq!(b.mask(CabinetInput::LeftFlipper), 0b1);
        assert_eq!(b.mask(CabinetInput::RightFlipper), 0b110);
        assert_eq!(b.mask(CabinetInput::Launch), 0);
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::Launch, MAX_FLIPPERS as u16);
        assert_eq!(b, FlipperBindings::default());
    }

    /// Records each step's delivered stamps (on the tick clock).
    #[derive(Default)]
    struct Seen(Vec<(u64, usize)>);

    impl SimStep for Seen {
        fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
            if !inputs.is_empty() {
                self.0.push((tick, inputs.len()));
            }
            out.tick = tick;
        }
    }

    /// REQ-LAT-003, REQ-LAT-004: the recorded `apply_tick` is the tick the
    /// sim loop delivered the event in, with epoch 0 and with a nonzero
    /// epoch plus dropped ticks; tick ends, drains, dropped ticks and the
    /// stall flag come from the loop's own scheduling.
    #[test]
    fn req_lat_004_apply_tick_is_the_delivering_tick() {
        for (epoch, drops) in [(0u64, 0u64), (2_000_000_000, 0), (2_000_000_000, 37)] {
            let (mut tx, rx): (SpscProducer<InputEvent>, _) = pin_core::spsc::channel(64);
            let (w, _r) = TripleBuffer::new(FrameStateSnapshot::default());
            let mut l = SimLoop::new(Seen::default(), rx, w);
            let (c, sim, _fw) = latency_trace(FlipperBindings::new(), now);
            l.set_latency_trace(sim);
            l.set_epoch_ns(epoch);
            // Ticks run on time: the clock at tick k's start is its end
            // plus 50 us (the loop runs a tick once it is due).
            let run = |l: &mut SimLoop<Seen>, k: u64| {
                set_now(tick_end_ns(l.epoch_ns(), k) + 50_000);
                l.run_ticks(1);
            };
            for k in 1..=3 {
                run(&mut l, k);
            }
            l.skip_ticks(drops);
            let e = l.epoch_ns();
            // Mid tick 5, exactly tick 6's end, mid tick 7, and a release
            // stamped before the epoch.
            for (ts, down) in [
                (e + 4 * TICK_NS + 1, true),
                (e + 6 * TICK_NS, false),
                (e + 6 * TICK_NS + 400_000, true),
                (0, false),
            ] {
                tx.push(InputEvent::button(ts, CabinetInput::LeftFlipper, down))
                    .unwrap();
            }
            for k in 4..=8 {
                run(&mut l, k);
            }
            let t = c.collect(0);
            let ticks: Vec<u64> = t.rows.iter().map(|r| r.input.apply_tick).collect();
            let seen: Vec<u64> = l
                .sim()
                .0
                .iter()
                .flat_map(|(k, n)| std::iter::repeat_n(*k, *n))
                .collect();
            assert_eq!(ticks, seen, "epoch {epoch} drops {drops}");
            assert_eq!(ticks, vec![5, 6, 7, 7]);
            for r in &t.rows {
                let i = &r.input;
                assert_eq!(i.apply_tick_end_sdl_ns, tick_end_ns(e, i.apply_tick));
                assert_eq!(i.drain_sdl_ns, tick_end_ns(e, i.apply_tick) + 50_000);
                assert_eq!(i.prev_tick_end_sdl_ns, tick_end_ns(e, i.apply_tick - 1));
                assert!(i.apply_tick_end_sdl_ns >= i.sdl_ts_ns);
                assert_eq!(i.dropped_ticks_at_apply, drops);
            }
            // Tick 4 (the first after the drop) is a stall when ticks were
            // dropped; ticks 5..7 run on time.
            assert!(t.rows.iter().all(|r| !r.input.stall));
            let seqs: Vec<u64> = t.rows.iter().map(|r| r.input.seq).collect();
            assert_eq!(seqs, vec![0, 1, 2, 3]);
        }
    }

    /// The stall flag comes from the drain gap or dropped ticks before the
    /// applying tick, never from the event's lateness.
    #[test]
    fn req_lat_004_stall_flag_from_scheduling_gaps() {
        let (mut tx, rx) = pin_core::spsc::channel::<InputEvent>(64);
        let (w, _r) = TripleBuffer::new(FrameStateSnapshot::default());
        let mut l = SimLoop::new(Seen::default(), rx, w);
        let (c, sim, _fw) = latency_trace(FlipperBindings::new(), now);
        l.set_epoch_ns(1_000_000_000);
        l.set_latency_trace(sim);
        set_now(1_000_000_000 + TICK_NS);
        l.run_ticks(1);
        // An event 700 ms old, applied by an on-time tick: no stall.
        tx.push(InputEvent::button(
            300_000_000,
            CabinetInput::RightFlipper,
            true,
        ))
        .unwrap();
        set_now(1_000_000_000 + 2 * TICK_NS);
        l.run_ticks(1);
        // A 20 ms gap: stall (8 ticks run, 12 dropped).
        tx.push(InputEvent::button(
            1_000_000_000 + 7 * TICK_NS,
            CabinetInput::RightFlipper,
            false,
        ))
        .unwrap();
        set_now(1_000_000_000 + 22 * TICK_NS);
        l.skip_ticks(12);
        l.run_ticks(8);
        // Only dropped ticks (no long gap): still a stall.
        tx.push(InputEvent::button(
            1_000_000_000 + 22 * TICK_NS,
            CabinetInput::RightFlipper,
            true,
        ))
        .unwrap();
        l.skip_ticks(1);
        set_now(1_000_000_000 + 22 * TICK_NS + 10);
        l.run_ticks(1);
        let t = c.collect(0);
        let stalls: Vec<bool> = t.rows.iter().map(|r| r.input.stall).collect();
        assert_eq!(stalls, vec![false, true, true]);
        assert_eq!(
            t.rows[1].input.drain_sdl_ns - t.rows[1].input.prev_drain_sdl_ns,
            20 * TICK_NS
        );
        assert_eq!(t.rows[2].input.dropped_ticks_at_apply, 13);
    }

    /// A bat that rises 0.01 rad per tick, `lag` ticks after the press.
    struct Bat {
        lag: u64,
        pressed_at: Option<u64>,
    }

    impl SimStep for Bat {
        fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
            if inputs.iter().any(|e| {
                matches!(
                    e.kind,
                    InputEventKind::Button {
                        input: CabinetInput::RightFlipper,
                        pressed: true
                    }
                )
            }) {
                self.pressed_at = Some(tick);
            }
            *out = FrameStateSnapshot {
                tick,
                ..FrameStateSnapshot::default()
            };
            let a = match self.pressed_at {
                Some(p) if tick >= p + self.lag => 0.01 * (tick - p - self.lag + 1) as f32,
                _ => 0.0,
            };
            for id in 0..2u16 {
                out.push_flipper(FlipperState {
                    id: FlipperId(id),
                    angle_rad: if id == 1 { a } else { 0.0 },
                    ..FlipperState::default()
                });
            }
        }
    }

    /// REQ-LAT-003: `move_tick` is the first tick the bound bat is raised
    /// by at least 1 degree; the joined frame and `frames_to_photon`
    /// follow from the frame table.
    #[test]
    fn req_lat_003_move_tick_and_frame_join_on_the_loop() {
        for lag in [0u64, 3] {
            let (mut tx, rx) = pin_core::spsc::channel::<InputEvent>(64);
            let (w, mut r) = TripleBuffer::new(FrameStateSnapshot::default());
            let mut l = SimLoop::new(
                Bat {
                    lag,
                    pressed_at: None,
                },
                rx,
                w,
            );
            let mut b = FlipperBindings::new();
            b.bind(CabinetInput::RightFlipper, 1);
            let (c, sim, mut fw) = latency_trace(b, now);
            l.set_latency_trace(sim);
            set_now(0);
            for k in 1..=10u64 {
                if k == 4 {
                    tx.push(InputEvent::button(
                        3 * TICK_NS + 5,
                        CabinetInput::RightFlipper,
                        true,
                    ))
                    .unwrap();
                    // An unbound press: recorded, never watched.
                    tx.push(InputEvent::button(
                        3 * TICK_NS + 6,
                        CabinetInput::Start,
                        true,
                    ))
                    .unwrap();
                }
                set_now(k * TICK_NS);
                l.run_ticks(1);
                // A frame every 2 ticks, drawing the latest snapshot (its
                // real bat angles).
                if k % 2 == 0 {
                    let snap = r.read();
                    assert_eq!(snap.tick, k);
                    fw.presented(true, snap);
                }
            }
            let t = c.collect(0);
            assert_eq!(t.rows.len(), 2);
            let r = t.rows[0];
            assert_eq!(r.input.apply_tick, 4);
            // The bat rises 0.01 rad per tick from tick 4 + lag: 0.01 rad
            // (under 1 degree) at its end, 0.02 rad one tick later.
            assert_eq!(r.move_tick, Some(4 + lag + 1), "lag {lag}");
            let f = t.frames.iter().find(|f| f.snap_tick > 4 + lag).unwrap();
            // The frame carries the drawn snapshot's angles: bat 1 raised.
            assert!(f.angles[1] >= RAISE_THRESHOLD_RAD, "{f:?}");
            assert_eq!(f.angles[0], 0.0);
            assert_eq!(r.frame, Some(f.frame));
            // Press at 3 ms + 5 ns: F0 is frame 0 (presented at 2 ms).
            assert_eq!(r.frames_to_photon, Some(f.frame));
            assert_eq!(t.rows[1].move_tick, None);
        }
    }

    /// R11: the parser survives bounded random bytes and truncations of a
    /// valid trace without panicking.
    #[test]
    fn parse_survives_random_bytes_and_truncation() {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..2000 {
            let len = (next() % 300) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            let _ = CollectedTrace::parse(&String::from_utf8_lossy(&bytes));
        }
        let t = CollectedTrace {
            rows: join_trace(&[rec(0, 1_500_000, 2)], &[], &[frame(0, 1, 1)], &left0()),
            frames: vec![frame(0, 1, 1)],
            overflows: TraceOverflows::default(),
            run_end_ns: 5,
        };
        let text = t.to_csv();
        // (Dropping only the final newline leaves a complete trace.)
        for cut in 0..text.len() - 1 {
            let r = CollectedTrace::parse(&text[..cut]);
            assert!(r.is_err(), "truncated at {cut} parsed");
        }
        // Mutated fields are errors, not panics.
        for bad in [
            text.replace("left_flipper", "nope"),
            text.replace(",1,1500000", ",2,1500000"),
            text.replace("0,1,1\n", "0,1\n"),
            text.replace("pending=0", "pending=x"),
            text.replace("pending=0", "other=0"),
            text.replace(" pending=0", ""),
            format!("{text}junk\n"),
        ] {
            assert!(CollectedTrace::parse(&bad).is_err(), "{bad}");
        }
    }

    /// The summary line names the path and the counts.
    #[test]
    fn req_lat_003_summary_line() {
        let t = CollectedTrace {
            rows: join_trace(&[rec(0, 1, 1)], &[], &[], &left0()),
            frames: vec![frame(0, 1, 1), frame(1, 2, 2)],
            overflows: TraceOverflows {
                frames: 2,
                ..TraceOverflows::default()
            },
            run_end_ns: 0,
        };
        assert_eq!(
            summary_line(std::path::Path::new("/tmp/t.csv"), &t),
            "pin_app: latency trace: /tmp/t.csv, 1 events, 2 frames, 2 overflows"
        );
    }

    /// A snapshot with bats `(id, angle_rad)`.
    fn bats(tick: u64, a: &[(u16, f32)]) -> FrameStateSnapshot {
        let mut s = FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        };
        for &(id, angle_rad) in a {
            assert!(s.push_flipper(FlipperState {
                id: FlipperId(id),
                angle_rad,
                ..FlipperState::default()
            }));
        }
        s
    }

    /// Drives a writer directly: a press of the left flipper (bound to
    /// flipper 0, sweep sign `neg`) applied in tick 1 whose bat is at
    /// `angles[0]` at the tick's start and at `angles[k]` at the end of tick
    /// `k`. Returns the recorded `move_tick`.
    fn move_tick_of(neg: bool, angles: &[f32]) -> Option<u64> {
        set_now(0);
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::LeftFlipper, 0);
        b.set_negative_sweep(0, neg);
        let (c, mut sim, _fw) = latency_trace_with_capacity(b, now, 16, 1);
        let mut before = bats(0, &[(0, angles[0])]);
        for (k, &a) in angles.iter().enumerate().skip(1) {
            let k = k as u64;
            sim.begin_tick(k * TICK_NS, true, &before);
            if k == 1 {
                sim.delivered(
                    1,
                    &InputEvent::button(500_000, CabinetInput::LeftFlipper, true),
                );
            }
            let after = bats(k, &[(0, a)]);
            sim.end_tick(k, &after);
            before = after;
        }
        c.collect(0).rows[0].move_tick
    }

    const DEG: f32 = 0.017_453_292;

    /// REQ-LAT-001, REQ-LAT-005: `move_tick` needs a raise of at least 1
    /// degree from the applying tick's start, in the energised direction:
    /// 0.2 degree then still is no move; 1.5 degree in steps sets it at the
    /// first tick at or beyond 1 degree; a negative sweep raises towards
    /// negative angles.
    #[test]
    fn req_lat_001_move_tick_needs_one_degree_raised() {
        assert_eq!(
            move_tick_of(false, &[0.0, 0.1 * DEG, 0.2 * DEG, 0.2 * DEG, 0.2 * DEG]),
            None
        );
        assert_eq!(
            move_tick_of(false, &[0.0, 0.5 * DEG, 0.99 * DEG, 1.0 * DEG, 1.5 * DEG]),
            Some(3)
        );
        assert_eq!(move_tick_of(false, &[0.0, 0.0, 1.5 * DEG]), Some(2));
        // Negative sweep: raising is decreasing the angle.
        assert_eq!(move_tick_of(true, &[0.0, -0.5 * DEG, -1.5 * DEG]), Some(2));
        assert_eq!(
            move_tick_of(true, &[0.0, 0.5 * DEG, 1.5 * DEG, 3.0 * DEG]),
            None
        );
        // The threshold is 1 degree in radians.
        assert_eq!(RAISE_THRESHOLD_RAD, DEG);
        assert!((RAISE_THRESHOLD_RAD - 1.0f32.to_radians()).abs() < 1e-9);
    }

    /// REQ-LAT-001, REQ-LAT-003: a bat still returning from an earlier
    /// release when the press is applied (moving the other way) sets no
    /// `move_tick`; the genuine raise that follows does, at the first tick
    /// 1 degree above the applying tick's start.
    #[test]
    fn req_lat_003_return_motion_never_sets_move_tick() {
        let base = 20.0 * DEG;
        // Positive sweep: returning = decreasing.
        let up = [
            base,
            base - 2.0 * DEG,
            base - 3.0 * DEG,
            base - 1.0 * DEG,
            base + 0.5 * DEG,
            base + 1.2 * DEG,
        ];
        assert_eq!(move_tick_of(false, &up), Some(5));
        assert_eq!(move_tick_of(false, &up[..5]), None, "return only");
        // Negative sweep, mirrored.
        let down: Vec<f32> = up.iter().map(|a| -a).collect();
        assert_eq!(move_tick_of(true, &down), Some(5));
    }

    /// REQ-LAT-003: only a playfield present is a trace frame: a frame
    /// whose only present was the backglass's records nothing and raises
    /// no readiness; a playfield present records one frame.
    #[test]
    fn req_lat_003_backglass_only_present_is_not_a_frame() {
        use pin_render::gpu::{SurfaceStatus as S, paced_by};
        use pin_render::topology::SurfaceRole as R;
        set_now(77);
        let (c, _sim, mut fw) = latency_trace(FlipperBindings::new(), now);
        let roles = [R::Playfield, R::Backglass];
        assert!(!fw.presented(paced_by(roles, &[S::Skipped, S::Presented]), &at(3)));
        assert!(!fw.presented(paced_by(roles, &[S::Occluded, S::Presented]), &at(4)));
        assert_eq!(c.frames_presented(), 0, "no readiness from the backglass");
        assert!(fw.presented(paced_by(roles, &[S::Presented, S::Skipped]), &at(5)));
        assert_eq!(c.frames_presented(), 1);
        let t = c.collect(0);
        assert_eq!(t.frames, vec![frame(0, 5, 77)]);
    }

    /// REQ-LAT-001: a frame drawn after the press's release was applied
    /// does not show the bat raised while held: the join takes the first
    /// frame with `move_tick <= snap_tick <= release_tick`, and none when
    /// every later frame is past the release.
    #[test]
    fn req_lat_001_frame_after_release_does_not_count() {
        let mut release = rec(1, 9 * TICK_NS, 10);
        release.down = false;
        let mut other = rec(2, 9 * TICK_NS, 11);
        other.input = CabinetInput::RightFlipper;
        other.down = false;
        let inputs = [rec(0, 1_500_000, 2), release, other];
        let mv = [mv0(0, 3)];
        // A frame at snap 10 (the release tick itself) still counts.
        let rows = join_trace(
            &inputs,
            &mv,
            &[shown(0, 1, 1_000_000), shown(1, 10, 20_000_000)],
            &left0(),
        );
        assert_eq!(rows[0].frame, Some(1));
        assert_eq!(rows[0].frames_to_photon, Some(1));
        // Only frames after the release: none showed it.
        let rows = join_trace(
            &inputs,
            &mv,
            &[shown(0, 1, 1_000_000), shown(1, 11, 20_000_000)],
            &left0(),
        );
        assert_eq!(rows[0].move_tick, Some(3));
        assert_eq!(rows[0].frame, None);
        assert_eq!(rows[0].frames_to_photon, None);
        assert_eq!(release_ticks(&inputs), vec![Some(10), None, None]);
    }

    /// REQ-LAT-001 (F4): the trailer's `run_end_ns` line round-trips and is
    /// required; each overflow counter must appear exactly once.
    #[test]
    fn req_lat_003_trailer_run_end_and_strict_counters() {
        let t = CollectedTrace {
            run_end_ns: 123_456_789,
            ..CollectedTrace::default()
        };
        let text = t.to_csv();
        assert!(
            text.ends_with("pending=0\n# run_end_ns=123456789\n"),
            "{text}"
        );
        assert_eq!(CollectedTrace::parse(&text).unwrap(), t);
        for bad in [
            text.replace("# run_end_ns=123456789\n", ""),
            text.replace("run_end_ns=123456789", "run_end_ns=x"),
            text.replace("move=0", "input=0"),
            text.replace(" pending=0", " pending=0 pending=0"),
            text.replace("input=0 move=0 frame=0 pending=0", "input=0"),
        ] {
            assert!(CollectedTrace::parse(&bad).is_err(), "{bad}");
        }
    }

    /// A step that scripts the scheduler inside one
    /// [`SimLoop::run_ticks`] call (one scheduler batch): at the end of
    /// tick `k` it sets the trace clock to the drain of tick `k + 1`
    /// (`drains`) and pushes the events that reach the ring before tick
    /// `k + 1` starts (`pushes`). Simulated time only (R6).
    struct Feeder {
        tx: SpscProducer<InputEvent>,
        drains: Vec<(u64, u64)>,
        pushes: Vec<(u64, InputEvent)>,
    }

    impl SimStep for Feeder {
        fn step_1ms(&mut self, tick: u64, _inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
            out.tick = tick;
            let next = tick + 1;
            for &(k, t) in &self.drains {
                if k == next {
                    set_now(t);
                }
            }
            for &(k, e) in &self.pushes {
                if k == next {
                    self.tx.push(e).unwrap();
                }
            }
        }
    }

    /// A sim loop on a [`Feeder`] with a latency trace (no bindings).
    fn fed_loop() -> (SimLoop<Feeder>, TraceCollector) {
        let (tx, rx) = pin_core::spsc::channel::<InputEvent>(64);
        let (w, _r) = TripleBuffer::new(FrameStateSnapshot::default());
        let feeder = Feeder {
            tx,
            drains: Vec::new(),
            pushes: Vec::new(),
        };
        let mut l = SimLoop::new(feeder, rx, w);
        let (c, sim, _fw) = latency_trace(FlipperBindings::new(), now);
        l.set_latency_trace(sim);
        (l, c)
    }

    /// `(apply_tick, stall, prev_drain_sdl_ns, drain_sdl_ns)` per row.
    fn stall_rows(t: &CollectedTrace) -> Vec<(u64, bool, u64, u64)> {
        t.rows
            .iter()
            .map(|r| {
                let i = &r.input;
                (i.apply_tick, i.stall, i.prev_drain_sdl_ns, i.drain_sdl_ns)
            })
            .collect()
    }

    /// REQ-LAT-004 (F7): a press stamped inside a stall but applied in a
    /// later tick of the catch-up batch is still marked `stall = 1`, with
    /// the stall's start and end as its drain columns, so its allowance is
    /// the stall; a press stamped after the stall ended is not marked, and
    /// the first on-time tick of the next batch ends the stall. A press
    /// stamped before the stall's start, delivered by a batch tick, is not
    /// stalled either (it keeps the ordinary tick gap). The batch is one
    /// `run_ticks` call, as the scheduler runs it (gate round 14).
    #[test]
    fn req_lat_004_stall_kept_across_the_catch_up_batch() {
        let ms = TICK_NS;
        let (mut l, c) = fed_loop();
        // Ticks 1..=10 on time: tick k drains at k ms.
        for k in 1..=10u64 {
            set_now(k * ms);
            l.run_ticks(1);
        }
        // The sim thread wakes at 30 ms: 8 ticks run in one batch, 12 are
        // dropped (the epoch moves to 12 ms; tick 11 ends at 23 ms, tick 18
        // at 30 ms). Tick k drains at 30 ms + (k - 11) * 10 us.
        l.skip_ticks(12);
        let f = l.sim_mut();
        f.drains = (12..=18u64)
            .map(|k| (k, 30 * ms + (k - 11) * 10_000))
            .collect();
        f.pushes = vec![
            // Stamped at 12 ms (inside the stall), it reaches the ring only
            // before tick 13: applied in tick 13 (ends 25 ms).
            (
                13,
                InputEvent::button(12 * ms, CabinetInput::LeftFlipper, true),
            ),
            // Stamped at 25.5 ms, applied in tick 14 (ends 26 ms).
            (
                14,
                InputEvent::button(25 * ms + 500_000, CabinetInput::RightFlipper, true),
            ),
            // Stamped at 9 ms, before the stall started (10 ms): it reached
            // the ring late and is not inside the stall, so it gets the
            // ordinary tick gap, not the stall length.
            (
                15,
                InputEvent::button(9 * ms, CabinetInput::LeftFlipper, false),
            ),
        ];
        set_now(30 * ms);
        l.run_ticks(8);
        // Tick 19 on time (31 ms), a new batch: the stall is over. A press
        // stamped after the stall ended is not stalled, nor is one stamped
        // inside the stall that reaches the ring only after the batch.
        let f = l.sim_mut();
        f.pushes.clear();
        f.drains.clear();
        f.tx.push(InputEvent::button(
            30 * ms + 20_000,
            CabinetInput::RightFlipper,
            false,
        ))
        .unwrap();
        f.tx.push(InputEvent::button(
            15 * ms,
            CabinetInput::LeftFlipper,
            false,
        ))
        .unwrap();
        set_now(31 * ms + 50_000);
        l.run_ticks(1);
        let t = c.collect(0);
        assert_eq!(
            stall_rows(&t),
            vec![
                (13, true, 10 * ms, 30 * ms),
                (14, true, 10 * ms, 30 * ms),
                (15, false, 30 * ms + 30_000, 30 * ms + 40_000),
                (19, false, 30 * ms + 70_000, 31 * ms + 50_000),
                (19, false, 30 * ms + 70_000, 31 * ms + 50_000),
            ]
        );
        // The applying tick's end and the lateness the verdict sees.
        assert_eq!(t.rows[0].input.apply_tick_end_sdl_ns, 25 * ms);
        assert_eq!(t.rows[1].input.apply_tick_end_sdl_ns, 26 * ms);
    }

    /// REQ-LAT-003, REQ-LAT-004 (gate 30, I2): a catch-up tick that is
    /// itself delayed again (the sim thread preempted between two ticks of
    /// the batch) extends the batch's stall instead of replacing it, so a
    /// press stamped in the original window and delivered after the delay
    /// keeps `stall = 1` with the original start; a late first tick of the
    /// next batch starts a new record. The batch is one `run_ticks` call
    /// (gate round 14).
    #[test]
    fn req_lat_003_stall_window_survives_the_catch_up_batch() {
        let ms = TICK_NS;
        let (mut l, c) = fed_loop();
        // Ticks 1..=10 on time: tick k drains at k ms.
        for k in 1..=10u64 {
            set_now(k * ms);
            l.run_ticks(1);
        }
        // Wake at 30 ms: 12 ticks dropped (tick k now ends at k + 12 ms).
        // One batch of ticks 11..=21: tick 11 drains at 30 ms (stall
        // 10..30 ms). Preempted 3 ms: tick 12 (ends 24 ms) drains at 33 ms;
        // a press stamped at 12 ms reaches the ring only before it. Ticks
        // 13..=21 (end 25..33 ms) drain 10 us apart; a press stamped at
        // 31 ms (inside the extended window), in the ring from tick 13, is
        // applied in tick 19 (the first ending at or after its stamp).
        l.skip_ticks(12);
        let f = l.sim_mut();
        f.drains = core::iter::once((12, 33 * ms))
            .chain((13..=21u64).map(|k| (k, 33 * ms + (k - 12) * 10_000)))
            .collect();
        f.pushes = vec![
            (
                12,
                InputEvent::button(12 * ms, CabinetInput::LeftFlipper, true),
            ),
            (
                13,
                InputEvent::button(31 * ms, CabinetInput::RightFlipper, true),
            ),
        ];
        set_now(30 * ms);
        l.run_ticks(11);
        // Tick 22 (ends 34 ms), the next batch, starts at 37 ms: a new
        // stall, which replaces the record (33.09..37 ms). A press stamped
        // at 12 ms is not in it; one stamped at 33.5 ms is.
        let f = l.sim_mut();
        f.pushes.clear();
        f.drains.clear();
        f.tx.push(InputEvent::button(
            12 * ms,
            CabinetInput::LeftFlipper,
            false,
        ))
        .unwrap();
        f.tx.push(InputEvent::button(
            33 * ms + 500_000,
            CabinetInput::RightFlipper,
            false,
        ))
        .unwrap();
        set_now(37 * ms);
        l.run_ticks(1);
        let t = c.collect(0);
        assert_eq!(
            stall_rows(&t),
            vec![
                (12, true, 10 * ms, 33 * ms),
                (19, true, 10 * ms, 33 * ms),
                (22, false, 33 * ms + 90_000, 37 * ms),
                (22, true, 33 * ms + 90_000, 37 * ms),
            ]
        );
    }

    /// REQ-LAT-004, REQ-LAT-003 (gate review round 14, thread
    /// r4713880938): the scheduler's batch boundary, not the previous
    /// tick's drain, ends a stall window. Wake at 30 ms after a stall from
    /// 10 ms; that batch's last tick drains at 39.9 ms. The next wake at
    /// 40 ms drops two more ticks and starts a new batch with a tick ending
    /// at 33 ms (already before 39.9 ms). A press stamped at 15 ms but
    /// forwarded after the 39.9 ms drain gets the new batch's own window
    /// (39.9..40 ms, so `stall = 0` and the ordinary bound), not the old
    /// batch's 30 ms (10..40 ms). A press stamped inside the new window
    /// and applied by a later tick of the new batch keeps that window.
    #[test]
    fn req_lat_004_new_batch_after_a_late_drain_starts_its_own_stall() {
        let ms = TICK_NS;
        let us = 1_000;
        let (mut l, c) = fed_loop();
        for k in 1..=10u64 {
            set_now(k * ms);
            l.run_ticks(1);
        }
        // Wake at 30 ms: 12 dropped, ticks 11..=18 (ends 23..30 ms) in one
        // batch, each drain under STALL_GAP_NS after the one before; the
        // last drains at 39.9 ms.
        l.skip_ticks(12);
        let f = l.sim_mut();
        f.drains = (12..=17u64)
            .map(|k| (k, 30 * ms + (k - 11) * 1_400 * us))
            .chain(core::iter::once((18, 39 * ms + 900 * us)))
            .collect();
        set_now(30 * ms);
        l.run_ticks(8);
        // Wake at 40 ms: two more ticks dropped (epoch 14 ms), so tick 19
        // ends at 33 ms <= 39.9 ms. Ticks 19..=26 (ends 33..40 ms) run in
        // one batch, 10 us apart.
        l.skip_ticks(2);
        let f = l.sim_mut();
        f.drains = (20..=26u64)
            .map(|k| (k, 40 * ms + (k - 19) * 10 * us))
            .collect();
        f.tx.push(InputEvent::button(15 * ms, CabinetInput::LeftFlipper, true))
            .unwrap();
        f.tx.push(InputEvent::button(
            39 * ms + 950 * us,
            CabinetInput::RightFlipper,
            true,
        ))
        .unwrap();
        set_now(40 * ms);
        l.run_ticks(8);
        let t = c.collect(0);
        let window = 39 * ms + 900 * us;
        assert_eq!(
            stall_rows(&t),
            vec![(19, false, window, 40 * ms), (26, true, window, 40 * ms)]
        );
        // The allowance the verdict derives is the 0.1 ms gap, not 30 ms.
        let i = &t.rows[0].input;
        assert_eq!(i.drain_sdl_ns - i.prev_drain_sdl_ns, 100 * us);
        assert_eq!(i.apply_tick_end_sdl_ns, 33 * ms);
    }

    /// REQ-LAT-004 (gate review round 14, thread r4713880938), on the
    /// writer: a delay between two ticks of the same batch
    /// (`batch_start = false`) keeps and extends the window; the same delay
    /// on the first tick of a new batch starts a new window instead. An
    /// on-time first tick of a new batch keeps the window while it was
    /// already due when the previous tick started (the catch-up goes on)
    /// and clears it otherwise.
    #[test]
    fn req_lat_004_batch_start_flag_bounds_the_stall_window() {
        let ms = TICK_NS;
        let l = CabinetInput::LeftFlipper;
        let run = |third_starts_batch: bool, fourth_end: u64| {
            let (c, mut sim, _fw) = latency_trace_with_capacity(left0(), now, 64, 1);
            sim.start(0);
            let snap = FrameStateSnapshot::default();
            // Tick 1 on time; tick 2 starts 20 ms late (stall 1..21 ms);
            // tick 3 starts 5 ms after it (late again) and applies a press
            // stamped at 5 ms; tick 4, a new batch, starts on time and
            // applies a press stamped at 6 ms.
            for (tick, end, drain, batch_start, press) in [
                (1u64, ms, ms, true, None),
                (2, 2 * ms, 21 * ms, true, None),
                (3, 3 * ms, 26 * ms, third_starts_batch, Some(5 * ms)),
                (4, fourth_end, 26 * ms + 100_000, true, Some(6 * ms)),
            ] {
                set_now(drain);
                sim.begin_tick(end, batch_start, &snap);
                if let Some(ts) = press {
                    sim.delivered(tick, &InputEvent::button(ts, l, true));
                }
                sim.end_tick(tick, &snap);
            }
            stall_rows(&c.collect(0))
        };
        let after = 26 * ms + 100_000;
        // Same batch: the window keeps its start (1 ms) and ends at 26 ms;
        // tick 4 (ends 27 ms, not yet due at 26 ms) ends the catch-up.
        assert_eq!(
            run(false, 27 * ms),
            vec![(3, true, ms, 26 * ms), (4, false, 26 * ms, after)]
        );
        // Tick 4 ends at 4 ms, already due: the catch-up goes on.
        assert_eq!(
            run(false, 4 * ms),
            vec![(3, true, ms, 26 * ms), (4, true, ms, 26 * ms)]
        );
        // New batch: a new window (21..26 ms) the 5 ms press is not in.
        assert_eq!(
            run(true, 27 * ms),
            vec![(3, false, 21 * ms, 26 * ms), (4, false, 26 * ms, after)]
        );
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// REQ-LAT-004 invariant (gate review round 14): whatever the drain
        /// gaps, drops, tick ends and batch boundaries, a row's stall
        /// window never starts before the drain preceding the last batch
        /// that was late or not yet due when it started (a later batch only
        /// carries a window on while the catch-up goes on), and a row is
        /// stalled only when its stamp lies in the window.
        #[test]
        fn req_lat_004_stall_window_never_spans_batches(
            steps in proptest::collection::vec(
                (
                    0u64..5_000_000,
                    proptest::bool::ANY,
                    0u64..3,
                    0u64..40_000_000,
                    0u64..40_000_000,
                ),
                1..40,
            )
        ) {
            let (c, mut sim, _fw) =
                latency_trace_with_capacity(FlipperBindings::new(), now, 64, 1);
            sim.start(0);
            let snap = FrameStateSnapshot::default();
            let mut drain = 0u64;
            let mut prev_drain = 0u64;
            let mut floor = 0u64;
            let mut floors = Vec::new();
            for (k, &(gap, batch_start, drops, ts, end)) in steps.iter().enumerate() {
                let tick = k as u64 + 1;
                // The first tick is always a batch's first tick.
                let batch_start = batch_start || tick == 1;
                let late = gap > STALL_GAP_NS || drops > 0;
                if batch_start && (late || end > prev_drain) {
                    floor = prev_drain;
                }
                sim.ticks_dropped(drops);
                drain += gap;
                set_now(drain);
                sim.begin_tick(end, batch_start, &snap);
                sim.delivered(tick, &InputEvent::button(ts, CabinetInput::LeftFlipper, true));
                sim.end_tick(tick, &snap);
                floors.push(floor);
                prev_drain = drain;
            }
            let t = c.collect(0);
            proptest::prop_assert_eq!(t.rows.len(), steps.len());
            for (r, floor) in t.rows.iter().zip(floors) {
                let i = &r.input;
                if i.stall {
                    proptest::prop_assert!(i.prev_drain_sdl_ns >= floor);
                    proptest::prop_assert!(
                        i.sdl_ts_ns >= i.prev_drain_sdl_ns && i.sdl_ts_ns < i.drain_sdl_ns
                    );
                }
            }
        }
    }

    /// Drives a writer and a frame writer: a press of the left flipper
    /// (bound to flipper 0, sweep sign `neg`) applied in tick 1, the bat at
    /// `angles[0]` at the tick's start and at `angles[k]` at the end of tick
    /// `k`; a frame presented right after each tick in `frames_at`
    /// (drawing that tick's snapshot); a release applied in `release_at`.
    /// Returns the press's joined row.
    fn joined(neg: bool, angles: &[f32], frames_at: &[u64], release_at: Option<u64>) -> TraceRow {
        set_now(0);
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::LeftFlipper, 0);
        b.set_negative_sweep(0, neg);
        let (c, mut sim, mut fw) = latency_trace_with_capacity(b, now, 16, 16);
        let mut before = bats(0, &[(0, angles[0])]);
        for (k, &a) in angles.iter().enumerate().skip(1) {
            let k = k as u64;
            set_now(k * TICK_NS);
            sim.begin_tick(k * TICK_NS, true, &before);
            if k == 1 {
                sim.delivered(
                    1,
                    &InputEvent::button(500_000, CabinetInput::LeftFlipper, true),
                );
            }
            if release_at == Some(k) {
                sim.delivered(
                    k,
                    &InputEvent::button(k * TICK_NS - 1, CabinetInput::LeftFlipper, false),
                );
            }
            let after = bats(k, &[(0, a)]);
            sim.end_tick(k, &after);
            if frames_at.contains(&k) {
                set_now(k * TICK_NS + 100);
                assert!(fw.presented(true, &after));
            }
            before = after;
        }
        c.collect(0).rows[0]
    }

    /// The bat crosses 1 degree at tick 3, falls back (a rebound) to 0.3
    /// degree by tick 5 and is raised again (1.5 degree) at tick 8.
    const CROSS_AND_FALL: [f32; 9] = [
        0.0,
        0.5 * DEG,
        0.9 * DEG,
        1.2 * DEG,
        0.5 * DEG,
        0.3 * DEG,
        0.6 * DEG,
        0.8 * DEG,
        1.5 * DEG,
    ];

    /// REQ-LAT-001, REQ-LAT-003 (B3): a bat that crosses 1 degree at tick T
    /// (`move_tick = T`) and is back below it in the frame drawn at T+2 is
    /// matched to the frame at T+5 that shows it raised, not to the T+2
    /// frame; the raw count still starts from the press.
    #[test]
    fn req_lat_001_join_skips_a_frame_that_shows_the_bat_fallen_back() {
        let r = joined(false, &CROSS_AND_FALL, &[5, 8], None);
        assert_eq!(r.move_tick, Some(3));
        assert_eq!(r.frame, Some(1));
        assert_eq!(r.frame_snap_tick, Some(8));
        assert_eq!(r.present_ns, Some(8 * TICK_NS + 100));
        // No frame before the press at 0.5 ms (O1): frames 0 and 1 count.
        assert_eq!(r.frames_to_photon, Some(2));
    }

    /// REQ-LAT-001, REQ-LAT-003 (B3): without a later frame that shows the
    /// bat raised, the press has no frame (a failing check b).
    #[test]
    fn req_lat_001_no_frame_when_no_eligible_frame_shows_the_bat_raised() {
        let r = joined(false, &CROSS_AND_FALL, &[5], None);
        assert_eq!(r.move_tick, Some(3));
        assert_eq!(
            (r.frame, r.frame_snap_tick, r.present_ns, r.frames_to_photon),
            (None, None, None, None)
        );
    }

    /// REQ-LAT-001, REQ-LAT-003 (B3): a frame drawn at the release tick is
    /// eligible when its snapshot still shows the bat raised and is not
    /// when the bat is below 1 degree there; frames after the release never
    /// count.
    #[test]
    fn req_lat_001_frame_at_the_release_tick_needs_the_bat_raised() {
        let r = joined(false, &CROSS_AND_FALL, &[5, 8], Some(8));
        assert_eq!(r.frame_snap_tick, Some(8), "raised at the release tick");
        let mut low = CROSS_AND_FALL.to_vec();
        low[8] = 0.5 * DEG;
        low.push(1.5 * DEG);
        let r = joined(false, &low, &[5, 8, 9], Some(8));
        assert_eq!(r.move_tick, Some(3));
        assert_eq!(
            r.frame, None,
            "below 1 degree at the release, then released"
        );
    }

    /// REQ-LAT-001, REQ-LAT-003 (B3): the same sequences for a bat whose
    /// energised direction is negative (`raise_sign` -1).
    #[test]
    fn req_lat_001_join_needs_the_bat_raised_negative_direction() {
        let neg: Vec<f32> = CROSS_AND_FALL.iter().map(|a| -a).collect();
        let r = joined(true, &neg, &[5, 8], None);
        assert_eq!((r.move_tick, r.frame_snap_tick), (Some(3), Some(8)));
        let r = joined(true, &neg, &[5], None);
        assert_eq!((r.move_tick, r.frame), (Some(3), None));
        let r = joined(true, &neg, &[5, 8], Some(8));
        assert_eq!(r.frame_snap_tick, Some(8));
        // Positive angles are the wrong direction for this bat: no move.
        let r = joined(true, &CROSS_AND_FALL, &[5, 8], None);
        assert_eq!((r.move_tick, r.frame), (None, None));
    }

    /// REQ-LAT-003 (B3): `end_tick` records the press's mask and base with
    /// its move, and the CSV does not carry frame angles (parsed frames
    /// have zero angles; the format is unchanged).
    #[test]
    fn req_lat_003_move_carries_mask_and_base_and_csv_drops_angles() {
        set_now(0);
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::LeftFlipper, 0);
        let (c, mut sim, mut fw) = latency_trace_with_capacity(b, now, 16, 16);
        let before = bats(0, &[(0, 0.25)]);
        sim.begin_tick(TICK_NS, true, &before);
        sim.delivered(1, &InputEvent::button(1, CabinetInput::LeftFlipper, true));
        let after = bats(1, &[(0, 0.5)]);
        sim.end_tick(1, &after);
        assert!(fw.presented(true, &after));
        let t = c.collect(0);
        assert_eq!(t.frames[0].angles[0], 0.5);
        assert_eq!(t.rows[0].frame, Some(0));
        let text = t.to_csv();
        assert!(
            text.contains(&format!("\n{FRAME_HEADER}\n0,1,0\n")),
            "{text}"
        );
        let back = CollectedTrace::parse(&text).unwrap();
        assert_eq!(back.frames, vec![frame(0, 1, 0)]);
        assert_eq!(back.rows, t.rows);
    }

    static CLOCK_READS: AtomicU64 = AtomicU64::new(0);

    /// A trace clock that counts its reads and returns 999.
    fn counting_clock() -> u64 {
        CLOCK_READS.fetch_add(1, Ordering::SeqCst);
        999
    }

    /// REQ-LAT-003 (B2): `presented_at` records exactly the given stamp and
    /// reads no clock; the playfield hook stamps only on the first
    /// `Presented` playfield status (one clock read), and `presented` reads
    /// the clock once.
    #[test]
    fn req_lat_003_presented_at_records_the_given_stamp_without_the_clock() {
        use pin_render::gpu::SurfaceStatus as S;
        let (c, _sim, mut fw) = latency_trace(FlipperBindings::new(), counting_clock);
        let reads = || CLOCK_READS.load(Ordering::SeqCst);
        let r0 = reads();
        assert!(fw.presented_at(true, &at(7), 1234));
        assert!(!fw.presented_at(false, &at(8), 5678));
        assert_eq!(reads(), r0, "presented_at read the clock");
        let mut stamp = None;
        for st in [S::Skipped, S::Hidden, S::Busy, S::Occluded] {
            fw.stamp_playfield(&mut stamp, st);
        }
        assert_eq!((stamp, reads()), (None, r0), "no stamp without a present");
        fw.stamp_playfield(&mut stamp, S::Presented);
        assert_eq!((stamp, reads()), (Some(999), r0 + 1));
        fw.stamp_playfield(&mut stamp, S::Presented);
        assert_eq!((stamp, reads()), (Some(999), r0 + 1), "first present kept");
        assert_eq!(fw.now_ns(), 999);
        assert_eq!(reads(), r0 + 2);
        assert!(fw.presented(true, &at(9)));
        assert_eq!(reads(), r0 + 3);
        let t = c.collect(0);
        assert_eq!(t.frames, vec![frame(0, 7, 1234), frame(1, 9, 999)]);
    }

    /// REQ-LAT-003 (#198): the render loop's stamp-then-`presented_at`
    /// sequence (both presenters: the present hook stamps, the loop
    /// records after the whole render call) writes the hook's time into the
    /// frame row, not the later clock read at the end of the render call;
    /// a frame whose playfield did not present writes no row.
    #[test]
    fn req_lat_003_frame_row_has_the_present_hook_time() {
        use pin_render::gpu::SurfaceStatus as S;
        // The render loop's tail after the render call (threads.rs).
        fn record(fw: &mut FrameTraceWriter, stamp: Option<u64>, paced: bool, tick: u64) -> bool {
            let present_ns = stamp.unwrap_or_else(|| fw.now_ns());
            fw.presented_at(paced, &at(tick), present_ns)
        }
        set_now(0);
        let (c, _sim, mut fw) = latency_trace(FlipperBindings::new(), now);
        // Frame 0: the playfield presents at 100; the secondary surfaces'
        // work runs on to 500 before the render call returns.
        let mut stamp = None;
        set_now(100);
        fw.stamp_playfield(&mut stamp, S::Presented);
        set_now(500);
        assert!(record(&mut fw, stamp, true, 3));
        // Frame 1: the playfield did not present (no hook call).
        set_now(900);
        assert!(!record(&mut fw, None, false, 4));
        let t = c.collect(1_000);
        assert_eq!(t.frames, vec![frame(0, 3, 100)]);
    }

    /// One engine's collected trace: `presses` presses (seq 0..), press
    /// `i` stamped 500 ns before frame `i`'s present and shown in it (one
    /// frame to photon), of `frames` frames, the run ending at `end`.
    fn engine(presses: u64, frames: u64, base_ns: u64, end: u64) -> CollectedTrace {
        let fr: Vec<FrameRecord> = (0..frames)
            .map(|i| shown(i, 10 + i, base_ns + 1_000 * i))
            .collect();
        let rows = (0..presses)
            .map(|i| TraceRow {
                input: rec(i, base_ns + 1_000 * i - 500, 10 + i),
                move_tick: Some(10 + i),
                frame: (i < frames).then_some(i),
                frame_snap_tick: (i < frames).then_some(10 + i),
                present_ns: (i < frames).then_some(base_ns + 1_000 * i),
                frames_to_photon: (i < frames).then_some(1),
                coil_tick: Some(10 + i),
            })
            .collect();
        CollectedTrace {
            rows,
            frames: fr,
            overflows: TraceOverflows {
                input: 1,
                moves: 2,
                frames: 3,
                pending: 4,
            },
            run_end_ns: end,
        }
    }

    /// Gate 163 round 9 #3 (review thread 4703749460, REQ-LAT-003): the
    /// traces of successive engines concatenate in engine order; frame
    /// numbers (in the frame table and the rows) and `event_seq` stay
    /// unique and ascending, ticks stay engine-local, overflows add up,
    /// the last `run_end_ns` wins, and the CSV (format version 1)
    /// round-trips through `parse`.
    #[test]
    fn append_merges_engines_in_order() {
        let first = engine(2, 3, 1_000_000, 5_000_000);
        let second = engine(3, 4, 9_000_000, 20_000_000);
        // The fixtures are what each engine's own join computes.
        for e in [&first, &second] {
            for r in &e.rows {
                let f = r.frame.unwrap();
                let n = frames_to_photon(&e.frames, r.input.sdl_ts_ns, f);
                assert_eq!(r.frames_to_photon, Some(n));
            }
        }
        let mut all = CollectedTrace::default();
        all.append(first.clone());
        assert_eq!(all, first, "appending to an empty trace is the identity");
        all.append(second.clone());
        all.append(CollectedTrace {
            run_end_ns: 30_000_000,
            ..CollectedTrace::default()
        });
        let frames: Vec<u64> = all.frames.iter().map(|f| f.frame).collect();
        assert_eq!(frames, (0..7).collect::<Vec<_>>(), "unique and ascending");
        let snap: Vec<u64> = all.frames.iter().map(|f| f.snap_tick).collect();
        assert_eq!(snap, [10, 11, 12, 10, 11, 12, 13], "ticks engine-local");
        let seqs: Vec<u64> = all.rows.iter().map(|r| r.input.seq).collect();
        assert_eq!(seqs, [0, 1, 2, 3, 4]);
        let row_frames: Vec<Option<u64>> = all.rows.iter().map(|r| r.frame).collect();
        assert_eq!(row_frames, [Some(0), Some(1), Some(3), Some(4), Some(5)]);
        for (r, f) in all.rows.iter().filter_map(|r| r.frame.map(|f| (r, f))) {
            let fr = all.frames.iter().find(|x| x.frame == f).unwrap();
            assert_eq!(r.frame_snap_tick, Some(fr.snap_tick));
            assert_eq!(r.present_ns, Some(fr.present_ns));
        }
        assert_eq!(all.rows[2].input.apply_tick, 10, "ticks engine-local");
        assert_eq!(all.rows[2].frames_to_photon, Some(1));
        assert_eq!(
            all.overflows,
            TraceOverflows {
                input: 2,
                moves: 4,
                frames: 6,
                pending: 8,
            }
        );
        assert_eq!(all.run_end_ns, 30_000_000);
        let parsed = CollectedTrace::parse(&all.to_csv()).unwrap();
        assert_eq!(parsed.rows, all.rows);
        assert_eq!(
            parsed.frames.iter().map(|f| f.frame).collect::<Vec<_>>(),
            frames
        );
        assert_eq!(parsed.overflows, all.overflows);
        assert_eq!(parsed.run_end_ns, all.run_end_ns);
        // The single-engine file is unchanged by the merge machinery.
        assert_eq!(
            CollectedTrace::parse(&first.to_csv()).unwrap().rows,
            first.rows
        );
    }

    /// A release (`down = 0`) of the left flipper as `seq`, stamped `ts`,
    /// applied at `tick`.
    fn rel(seq: u64, ts: u64, tick: u64) -> InputRecord {
        InputRecord {
            down: false,
            ..rec(seq, ts, tick)
        }
    }

    /// REQ-LAT-001, REQ-LAT-003, gate 163 round 13 finding 6 (review
    /// comment 4712335633): press A (tick 2, move at tick 3) is released
    /// and the same input pressed again (B) in tick 5. A frame drawn at
    /// tick 5 that shows the bat raised shows B's raise, not A's: A's
    /// eligible frames end before the release tick, so A gets no frame
    /// (its `move_tick` stays) and B gets the tick-5 frame. Without the
    /// re-press, or with the re-press at a later tick, the release tick
    /// stays eligible for A.
    #[test]
    fn req_lat_001_same_tick_re_press_frame_is_not_the_released_press() {
        let a = rec(0, 1_500_000, 2);
        let frames = [frame(0, 4, 4_500_000), shown(1, 5, 5_500_000)];
        // Release and re-press in tick 5.
        let rows = join_trace(
            &[a, rel(1, 4_800_000, 5), rec(2, 4_900_000, 5)],
            &[mv0(0, 3), mv0(2, 5)],
            &frames,
            &left0(),
        );
        assert_eq!(rows[0].move_tick, Some(3), "A's move is kept");
        assert_eq!(rows[0].frame, None, "the tick-5 frame is B's");
        assert_eq!(rows[0].frame_snap_tick, None);
        assert_eq!(rows[0].present_ns, None);
        assert_eq!(rows[0].frames_to_photon, None);
        assert_eq!(rows[1].frame, None, "a release");
        assert_eq!(rows[2].move_tick, Some(5));
        assert_eq!(rows[2].frame, Some(1));
        assert_eq!(rows[2].frame_snap_tick, Some(5));
        assert_eq!(rows[2].frames_to_photon, Some(1));
        // No re-press: the release tick stays eligible for A.
        let rows = join_trace(&[a, rel(1, 4_800_000, 5)], &[mv0(0, 3)], &frames, &left0());
        assert_eq!(rows[0].frame, Some(1));
        assert_eq!(rows[0].frame_snap_tick, Some(5));
        assert_eq!(rows[0].frames_to_photon, Some(2));
        // Re-press at a later tick: A keeps the release tick eligible.
        let rows = join_trace(
            &[a, rel(1, 4_800_000, 5), rec(2, 5_200_000, 6)],
            &[mv0(0, 3), mv0(2, 6)],
            &[
                frame(0, 4, 4_500_000),
                shown(1, 5, 5_500_000),
                shown(2, 6, 6_500_000),
            ],
            &left0(),
        );
        assert_eq!(rows[0].frame, Some(1));
        assert_eq!(rows[2].frame, Some(2));
        // A re-press of another input in the release tick changes nothing.
        let mut other = rec(2, 4_900_000, 5);
        other.input = CabinetInput::RightFlipper;
        let rows = join_trace(
            &[a, rel(1, 4_800_000, 5), other],
            &[mv0(0, 3)],
            &frames,
            &left0(),
        );
        assert_eq!(rows[0].frame, Some(1));
        // Release and re-press at tick 0 (no underflow): A has no
        // eligible frame, B gets the tick-0 frame.
        let mut a0 = rec(0, 100, 1);
        a0.apply_tick = 0;
        let mut r0 = rel(1, 200, 1);
        r0.apply_tick = 0;
        let mut b0 = rec(2, 300, 1);
        b0.apply_tick = 0;
        let rows = join_trace(
            &[a0, r0, b0],
            &[mv0(0, 0), mv0(2, 0)],
            &[shown(0, 0, 1_000)],
            &left0(),
        );
        assert_eq!(rows[0].frame, None);
        assert_eq!(rows[2].frame, Some(0));
        // `release_ticks` itself is unchanged: the next release's tick.
        assert_eq!(
            release_ticks(&[a, rel(1, 4_800_000, 5), rec(2, 4_900_000, 5)]),
            vec![Some(5), None, None]
        );
    }

    /// REQ-LAT-001, REQ-LAT-003, gate 163 round 13 finding 7 (review
    /// comment 4712335637): a press carried over an engine swap counts its
    /// frames from its own timestamp across the combined frame table. The
    /// earlier engine presented at 10 and 20, the later one at 30; a
    /// later-engine press stamped 15 and first shown in the frame at 30
    /// counts frames 1 and 2 (`frames_to_photon` 2, the later engine alone
    /// computed 1); a later press stamped 25 stays 1. The matched frame is
    /// renumbered, ticks stay engine-local, the earlier rows are unchanged.
    #[test]
    fn req_lat_001_append_counts_frames_across_the_engine_swap() {
        let earlier_frames = vec![shown(0, 3, 10), shown(1, 4, 20)];
        let mut all = CollectedTrace {
            rows: join_trace(&[rec(0, 5, 2)], &[mv0(0, 3)], &earlier_frames, &left0()),
            frames: earlier_frames,
            ..CollectedTrace::default()
        };
        let before = all.rows.clone();
        assert_eq!(before[0].frames_to_photon, Some(1));
        let later_frames = vec![shown(0, 7, 30)];
        let later_rows = join_trace(
            &[rec(0, 15, 6), rec(1, 25, 6)],
            &[mv0(0, 7), mv0(1, 7)],
            &later_frames,
            &left0(),
        );
        assert_eq!(later_rows[0].frames_to_photon, Some(1), "engine-local");
        all.append(CollectedTrace {
            rows: later_rows,
            frames: later_frames,
            ..CollectedTrace::default()
        });
        assert_eq!(all.rows[0], before[0], "earlier rows unchanged");
        let (p15, p25) = (&all.rows[1], &all.rows[2]);
        assert_eq!(p15.frame, Some(2), "renumbered");
        assert_eq!(p15.frames_to_photon, Some(2), "frames 1 and 2 count");
        assert_eq!(p15.move_tick, Some(7), "engine-local");
        assert_eq!(p15.frame_snap_tick, Some(7), "engine-local");
        assert_eq!(p15.present_ns, Some(30));
        assert_eq!(p15.input.apply_tick, 6);
        assert_eq!(p25.frame, Some(2));
        assert_eq!(p25.frames_to_photon, Some(1));
        for r in &all.rows {
            let f = r.frame.unwrap();
            assert_eq!(
                r.frames_to_photon,
                Some(frames_to_photon(&all.frames, r.input.sdl_ts_ns, f)),
                "agrees with the combined frame table"
            );
        }
        // Guard: a later engine's first present (30) before the earlier
        // engine's last (100) does not panic; `F0` is the last frame of the
        // leading run presented at or before the press: frame 0 for a press
        // at 15 (2 frames), the whole table for a press at 200 (0 frames).
        let mut odd = CollectedTrace {
            frames: vec![shown(0, 3, 10), shown(1, 4, 100)],
            ..CollectedTrace::default()
        };
        let later_frames = vec![shown(0, 7, 30)];
        odd.append(CollectedTrace {
            rows: join_trace(
                &[rec(0, 15, 6), rec(1, 200, 6)],
                &[mv0(0, 7), mv0(1, 7)],
                &later_frames,
                &left0(),
            ),
            frames: later_frames,
            ..CollectedTrace::default()
        });
        let f2p: Vec<Option<u64>> = odd.rows.iter().map(|r| r.frames_to_photon).collect();
        assert_eq!(f2p, [Some(2), Some(0)]);
    }

    const MS: u64 = 1_000_000;

    /// A sim loop (epoch 0) with the trace installed and, when `stamped`,
    /// a receipt-stamp ring: the input ring's producer, the stamp ring's
    /// producer (when stamped) and the collector.
    fn stamped_loop(
        stamped: bool,
    ) -> (
        SimLoop<Seen>,
        SpscProducer<InputEvent>,
        Option<SpscProducer<u64>>,
        TraceCollector,
    ) {
        let (tx, rx) = pin_core::spsc::channel::<InputEvent>(1024);
        let (w, _r) = TripleBuffer::new(FrameStateSnapshot::default());
        let mut l = SimLoop::new(Seen::default(), rx, w);
        let (c, mut sim, _fw) = latency_trace(FlipperBindings::new(), now);
        let stx = stamped.then(|| {
            let (stx, srx) = pin_core::spsc::channel::<u64>(1028);
            sim.set_receipt_stamps(srx);
            stx
        });
        l.set_latency_trace(sim);
        (l, tx, stx, c)
    }

    /// Pushes `ev` as the forwarder does with stamping: the stamp first.
    fn push_stamped(
        tx: &mut SpscProducer<InputEvent>,
        stx: &mut SpscProducer<u64>,
        ev: InputEvent,
        at: u64,
    ) {
        stx.push(at).unwrap();
        tx.push(ev).unwrap();
    }

    /// REQ-LAT-004, REQ-LAT-003 (#147): through `SimLoop` with the stamp
    /// ring: an event already in the ring is applied in its first eligible
    /// tick; a late arrival (stamped after tick T drained, timestamp at or
    /// before T's end) has `first_eligible_tick = T + 1 = apply_tick`; an
    /// event whose timestamp is in a later tick is not eligible before that
    /// tick. `received_sdl_ns` is the stamp.
    #[test]
    fn req_lat_004_first_eligible_tick_on_the_loop() {
        let (mut l, mut tx, stx, c) = stamped_loop(true);
        let mut stx = stx.unwrap();
        let l_in = |ts| InputEvent::button(ts, CabinetInput::LeftFlipper, true);
        let run = |l: &mut SimLoop<Seen>, k: u64| {
            set_now(k * MS + 50_000);
            l.run_ticks(1);
        };
        run(&mut l, 1);
        // In the ring before tick 2's drain (2.05 ms).
        push_stamped(&mut tx, &mut stx, l_in(1_500_000), 1_200_000);
        run(&mut l, 2);
        // Late arrival: stamped after tick 2 drained, timestamp before its
        // end (2 ms).
        push_stamped(&mut tx, &mut stx, l_in(1_900_000), 2_060_000);
        run(&mut l, 3);
        // In the ring early, but stamped for tick 5 (end 5 ms).
        push_stamped(&mut tx, &mut stx, l_in(4_500_000), 3_100_000);
        run(&mut l, 4);
        run(&mut l, 5);
        let t = c.collect(0);
        let got: Vec<(u64, u64, u64, bool)> = t
            .rows
            .iter()
            .map(|r| {
                let i = &r.input;
                (
                    i.apply_tick,
                    i.first_eligible_tick,
                    i.received_sdl_ns,
                    i.buffer_deferred,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (2, 2, 1_200_000, false),
                (3, 3, 2_060_000, false),
                (5, 5, 3_100_000, false),
            ]
        );
        // The late arrival reached the ring after its own tick had run.
        let late = &t.rows[1].input;
        assert!(late.received_sdl_ns > late.prev_drain_sdl_ns);
        assert!(late.sdl_ts_ns <= late.prev_tick_end_sdl_ns);
    }

    /// REQ-LAT-003 (#147): without a stamp source `received_sdl_ns` is the
    /// event's own timestamp (documented fallback), and the first eligible
    /// tick follows from it; an installed but empty stamp ring falls back
    /// the same way.
    #[test]
    fn req_lat_003_received_falls_back_to_the_timestamp() {
        let (mut l, mut tx, _, c) = stamped_loop(false);
        set_now(MS + 50_000);
        l.run_ticks(1);
        tx.push(InputEvent::button(
            1_400_000,
            CabinetInput::RightFlipper,
            true,
        ))
        .unwrap();
        set_now(2 * MS + 50_000);
        l.run_ticks(1);
        let t = c.collect(0);
        let i = &t.rows[0].input;
        assert_eq!(
            (
                i.received_sdl_ns,
                i.first_eligible_tick,
                i.apply_tick,
                i.buffer_deferred
            ),
            (1_400_000, 2, 2, false)
        );
        // Installed but empty: same fallback, no panic.
        set_now(0);
        let (c, mut sim, _fw) = latency_trace(FlipperBindings::new(), now);
        let (_stx, srx) = pin_core::spsc::channel::<u64>(4);
        sim.set_receipt_stamps(srx);
        sim.start(0);
        sim.begin_tick(MS, true, &at(0));
        sim.delivered(1, &InputEvent::button(700, CabinetInput::LeftFlipper, true));
        sim.end_tick(1, &at(1));
        let t = c.collect(0);
        assert_eq!(t.rows[0].input.received_sdl_ns, 700);
    }

    /// REQ-LAT-004 (#147): a stall row's `drain_sdl_ns` / `prev_drain_sdl_ns`
    /// carry the stall window, but the first eligible tick uses each tick's
    /// true drain. Through `SimLoop`: a press stamped inside the stall and
    /// received after the stall's end drain is applied in its first eligible
    /// tick. On the writer directly: a press received before tick 4's true
    /// drain (20.2 ms, later than the window's end, 20.0 ms) but delivered in
    /// tick 5 has first eligible tick 4 (a skip the verdict fails).
    #[test]
    fn req_lat_004_stall_rows_use_the_true_drain() {
        let (mut l, mut tx, stx, c) = stamped_loop(true);
        let mut stx = stx.unwrap();
        set_now(MS + 50_000);
        l.run_ticks(1);
        // Stall: ticks 2 and 3 start at 20.0 and 20.1 ms (one batch).
        set_now(20 * MS);
        l.run_ticks(1);
        set_now(20 * MS + 100_000);
        l.run_ticks(1);
        push_stamped(
            &mut tx,
            &mut stx,
            InputEvent::button(3_500_000, CabinetInput::LeftFlipper, true),
            20 * MS + 150_000,
        );
        set_now(20 * MS + 200_000);
        l.run_ticks(1);
        let t = c.collect(0);
        let i = &t.rows[0].input;
        assert!(i.stall);
        assert_eq!(
            (i.prev_drain_sdl_ns, i.drain_sdl_ns),
            (MS + 50_000, 20 * MS)
        );
        assert!(
            i.received_sdl_ns > i.drain_sdl_ns,
            "received after the window's end"
        );
        assert_eq!((i.apply_tick, i.first_eligible_tick), (4, 4));

        // The writer alone: a skip across a stall batch is detected.
        set_now(0);
        let (c, mut sim, _fw) = latency_trace(FlipperBindings::new(), now);
        let (mut stx, srx) = pin_core::spsc::channel::<u64>(4);
        sim.set_receipt_stamps(srx);
        sim.start(0);
        let snap = at(0);
        for (k, drain) in [
            (1u64, MS + 50_000),
            (2, 20 * MS),
            (3, 20 * MS + 100_000),
            (4, 20 * MS + 200_000),
        ] {
            set_now(drain);
            sim.begin_tick(k * MS, true, &snap);
            sim.end_tick(k, &snap);
        }
        set_now(20 * MS + 300_000);
        sim.begin_tick(5 * MS, true, &snap);
        stx.push(20 * MS + 150_000).unwrap();
        sim.delivered(
            5,
            &InputEvent::button(3_500_000, CabinetInput::LeftFlipper, true),
        );
        sim.end_tick(5, &snap);
        let t = c.collect(0);
        let i = &t.rows[0].input;
        assert!(i.stall);
        assert_eq!(i.drain_sdl_ns, 20 * MS, "the row carries the window");
        assert_eq!(
            (i.apply_tick, i.first_eligible_tick, i.buffer_deferred),
            (5, 4, false)
        );
    }

    /// A sim loop (epoch 0) like [`stamped_loop`]`(true)` that also reads
    /// publish stamps (#374): the input ring's, the receipt-stamp ring's
    /// and the publish-stamp ring's producers, and the collector.
    fn published_loop() -> (
        SimLoop<Seen>,
        SpscProducer<InputEvent>,
        SpscProducer<u64>,
        SpscProducer<u64>,
        TraceCollector,
    ) {
        let (tx, rx) = pin_core::spsc::channel::<InputEvent>(1024);
        let (w, _r) = TripleBuffer::new(FrameStateSnapshot::default());
        let mut l = SimLoop::new(Seen::default(), rx, w);
        let (c, mut sim, _fw) = latency_trace(FlipperBindings::new(), now);
        let (stx, srx) = pin_core::spsc::channel::<u64>(1028);
        let (ptx, prx) = pin_core::spsc::channel::<u64>(1028);
        sim.set_receipt_stamps(srx);
        sim.set_publish_stamps(prx);
        l.set_latency_trace(sim);
        (l, tx, stx, ptx, c)
    }

    /// `(apply_tick, first_eligible_tick, received_sdl_ns, buffer_deferred)`
    /// of every row.
    fn eligibility(t: &CollectedTrace) -> Vec<(u64, u64, u64, bool)> {
        t.rows
            .iter()
            .map(|r| {
                let i = &r.input;
                (
                    i.apply_tick,
                    i.first_eligible_tick,
                    i.received_sdl_ns,
                    i.buffer_deferred,
                )
            })
            .collect()
    }

    /// REQ-LAT-004, REQ-LAT-003 (#374, CI run 47592272367 press #33):
    /// the main thread reads the receipt stamp t0 (1.2 ms), is pre-empted
    /// across tick 2's drain (2.05 ms), then pushes the event and its
    /// publish stamp t1 (2.3 ms). Tick 2 could not see the event, so the
    /// first eligible tick is the applying tick 3 (the old `drain >= t0`
    /// rule gave 2, a false skip); `received_sdl_ns` stays t0.
    #[test]
    fn req_lat_004_first_eligible_uses_the_publish_stamp() {
        let (mut l, mut tx, mut stx, mut ptx, c) = published_loop();
        let run = |l: &mut SimLoop<Seen>, k: u64| {
            set_now(k * MS + 50_000);
            l.run_ticks(1);
        };
        run(&mut l, 1);
        stx.push(1_200_000).unwrap();
        run(&mut l, 2);
        tx.push(InputEvent::button(
            1_150_000,
            CabinetInput::LeftFlipper,
            true,
        ))
        .unwrap();
        ptx.push(2_300_000).unwrap();
        run(&mut l, 3);
        let t = c.collect(0);
        assert_eq!(eligibility(&t), vec![(3, 3, 1_200_000, false)]);
        let i = &t.rows[0].input;
        assert!(
            i.received_sdl_ns < i.prev_drain_sdl_ns,
            "t0 is before tick 2's drain (the CI shape)"
        );
    }

    /// REQ-LAT-004 (#374): an event the sim pops before its publish stamp
    /// is pushed is first eligible in its applying tick and owes that
    /// stamp; the stale stamp (0.99 ms, before tick 1's drain) is
    /// discarded, so the next event B pairs with its own t1 (1.5 ms, after
    /// tick 1's drain): first eligible 2 = apply 2 (the stale stamp would
    /// give 1, a false skip).
    #[test]
    fn req_lat_004_an_owed_publish_stamp_is_discarded() {
        let (mut l, mut tx, mut stx, mut ptx, c) = published_loop();
        let ev = |ts| InputEvent::button(ts, CabinetInput::LeftFlipper, true);
        stx.push(400_000).unwrap();
        tx.push(ev(300_000)).unwrap();
        set_now(MS + 50_000);
        l.run_ticks(1);
        // The stale publish stamp of event A lands after its pop.
        ptx.push(990_000).unwrap();
        stx.push(1_400_000).unwrap();
        tx.push(InputEvent::button(
            600_000,
            CabinetInput::LeftFlipper,
            false,
        ))
        .unwrap();
        ptx.push(1_500_000).unwrap();
        set_now(2 * MS + 50_000);
        l.run_ticks(1);
        let t = c.collect(0);
        assert_eq!(
            eligibility(&t),
            vec![(1, 1, 400_000, false), (2, 2, 1_400_000, false)]
        );
    }

    /// REQ-LAT-004 (#374): the writer alone, with publish stamps that never
    /// arrive (a full publish ring drops them; never expected): the owed
    /// stamp is not in the ring when it is to be discarded, so the discard
    /// stops at the empty ring; each event without its stamp is first
    /// eligible in its applying tick, nothing panics, and pairing resumes
    /// once the stamps are there again.
    #[test]
    fn req_lat_004_missing_publish_stamps_do_not_break_pairing() {
        set_now(0);
        let (c, mut sim, _fw) = latency_trace(FlipperBindings::new(), now);
        let (mut stx, srx) = pin_core::spsc::channel::<u64>(8);
        let (mut ptx, prx) = pin_core::spsc::channel::<u64>(8);
        sim.set_receipt_stamps(srx);
        sim.set_publish_stamps(prx);
        sim.start(0);
        let snap = at(0);
        for k in 1..=3u64 {
            set_now(k * MS + 50_000);
            sim.begin_tick(k * MS, true, &snap);
            stx.push(100).unwrap();
            sim.delivered(
                k,
                &InputEvent::button(100, CabinetInput::LeftFlipper, k % 2 == 1),
            );
            sim.end_tick(k, &snap);
        }
        set_now(4 * MS + 50_000);
        sim.begin_tick(4 * MS, true, &snap);
        // One stamp owed and it arrives: the discard takes it, this event's
        // stamp is missing.
        ptx.push(200).unwrap();
        stx.push(100).unwrap();
        sim.delivered(
            4,
            &InputEvent::button(100, CabinetInput::LeftFlipper, false),
        );
        sim.end_tick(4, &snap);
        set_now(5 * MS + 50_000);
        sim.begin_tick(5 * MS, true, &snap);
        // One owed: the stale stamp and then this event's (before tick 4's
        // drain: first eligible 4, a skip).
        ptx.push(300).unwrap();
        ptx.push(4 * MS).unwrap();
        stx.push(4 * MS).unwrap();
        sim.delivered(
            5,
            &InputEvent::button(3 * MS, CabinetInput::LeftFlipper, true),
        );
        sim.end_tick(5, &snap);
        let t = c.collect(0);
        let got: Vec<(u64, u64)> = eligibility(&t).iter().map(|r| (r.0, r.1)).collect();
        assert_eq!(got, vec![(1, 1), (2, 2), (3, 3), (4, 4), (5, 4)]);
    }

    /// REQ-LAT-004 (#374): a genuine engine skip still shows: the event
    /// and its publish stamp are in the ring before tick 4's drain but the
    /// event is delivered in tick 5: first eligible 4 < apply 5, not
    /// buffer-deferred (check a fails it).
    #[test]
    fn req_lat_004_a_real_skip_is_still_detected_with_publish_stamps() {
        set_now(0);
        let (c, mut sim, _fw) = latency_trace(FlipperBindings::new(), now);
        let (mut stx, srx) = pin_core::spsc::channel::<u64>(4);
        let (mut ptx, prx) = pin_core::spsc::channel::<u64>(4);
        sim.set_receipt_stamps(srx);
        sim.set_publish_stamps(prx);
        sim.start(0);
        let snap = at(0);
        for k in 1..=4u64 {
            set_now(k * MS + 50_000);
            sim.begin_tick(k * MS, true, &snap);
            sim.end_tick(k, &snap);
        }
        set_now(5 * MS + 50_000);
        sim.begin_tick(5 * MS, true, &snap);
        stx.push(3 * MS + 900_000).unwrap();
        ptx.push(3 * MS + 950_000).unwrap();
        sim.delivered(
            5,
            &InputEvent::button(3 * MS + 800_000, CabinetInput::LeftFlipper, true),
        );
        sim.end_tick(5, &snap);
        let t = c.collect(0);
        assert_eq!(eligibility(&t), vec![(5, 4, 3 * MS + 900_000, false)]);
    }

    /// REQ-LAT-004 (#374): a 300-event burst, each with its publish stamp
    /// before tick 1's drain: tick 1 applies 256 (first eligible 1), tick 2
    /// the other 44 (first eligible 1, buffer-deferred).
    #[test]
    fn req_lat_004_burst_with_publish_stamps_is_buffer_deferred() {
        let (mut l, mut tx, mut stx, mut ptx, c) = published_loop();
        for n in 0..300u64 {
            stx.push(800_000).unwrap();
            let input = if n % 2 == 0 {
                CabinetInput::LeftFlipper
            } else {
                CabinetInput::RightFlipper
            };
            tx.push(InputEvent::button(500_000 + n, input, n % 4 < 2))
                .unwrap();
            ptx.push(900_000).unwrap();
        }
        for k in 1..=3u64 {
            set_now(k * MS + 50_000);
            l.run_ticks(1);
        }
        let t = c.collect(0);
        assert_eq!(t.rows.len(), 300);
        for (n, row) in eligibility(&t).into_iter().enumerate() {
            let want = if n < super::super::INPUT_BUFFER_CAPACITY {
                (1, 1, 800_000, false)
            } else {
                (2, 1, 800_000, true)
            };
            assert_eq!(row, want, "row {n}");
        }
    }

    /// REQ-LAT-004 (#374): without a publish-stamp source the first
    /// eligible tick comes from the receipt stamp, as before: the CI shape
    /// of [`req_lat_004_first_eligible_uses_the_publish_stamp`] without a
    /// publish ring gives first eligible 2 for a press applied in tick 3.
    #[test]
    fn req_lat_004_no_publish_source_keeps_the_receipt_rule() {
        let (mut l, mut tx, stx, c) = stamped_loop(true);
        let mut stx = stx.unwrap();
        let run = |l: &mut SimLoop<Seen>, k: u64| {
            set_now(k * MS + 50_000);
            l.run_ticks(1);
        };
        run(&mut l, 1);
        stx.push(1_200_000).unwrap();
        run(&mut l, 2);
        tx.push(InputEvent::button(
            1_150_000,
            CabinetInput::LeftFlipper,
            true,
        ))
        .unwrap();
        run(&mut l, 3);
        let t = c.collect(0);
        assert_eq!(eligibility(&t), vec![(3, 2, 1_200_000, false)]);
    }

    /// REQ-LAT-004 (#147): `buffer_deferred` counts every delivered event
    /// (axes too): a press received before tick 1's drain but delivered in
    /// tick 2 is buffer-deferred when tick 1 delivered 256 events and not
    /// when it delivered 255 (then it is a skip).
    #[test]
    fn req_lat_004_buffer_deferred_needs_a_full_buffer() {
        for (in_tick_1, deferred) in [(256usize, true), (255, false)] {
            set_now(0);
            let (c, mut sim, _fw) = latency_trace(FlipperBindings::new(), now);
            let (mut stx, srx) = pin_core::spsc::channel::<u64>(512);
            sim.set_receipt_stamps(srx);
            sim.start(0);
            let snap = at(0);
            set_now(MS + 50_000);
            sim.begin_tick(MS, true, &snap);
            for n in 0..in_tick_1 {
                stx.push(10).unwrap();
                let ev = if n == 0 {
                    InputEvent::button(5, CabinetInput::LeftFlipper, true)
                } else {
                    InputEvent::axis(5, pin_core::CabinetAxis::NudgeX, 0.5)
                };
                sim.delivered(1, &ev);
            }
            sim.end_tick(1, &snap);
            set_now(2 * MS + 50_000);
            sim.begin_tick(2 * MS, true, &snap);
            stx.push(20).unwrap();
            sim.delivered(2, &InputEvent::button(6, CabinetInput::RightFlipper, true));
            sim.end_tick(2, &snap);
            let t = c.collect(0);
            assert_eq!(t.rows.len(), 2, "axes are not rows");
            let i = &t.rows[1].input;
            assert_eq!(i.received_sdl_ns, 20, "one stamp popped per axis too");
            assert_eq!((i.apply_tick, i.first_eligible_tick), (2, 1));
            assert_eq!(i.buffer_deferred, deferred, "tick 1 delivered {in_tick_1}");
            assert!(!t.rows[0].input.buffer_deferred);
        }
    }

    /// REQ-LAT-004 (#147): a first eligible tick older than the history is
    /// reported as the oldest remembered tick.
    #[test]
    fn req_lat_004_first_eligible_is_bounded_by_the_history() {
        set_now(0);
        let (c, mut sim, _fw) = latency_trace(FlipperBindings::new(), now);
        sim.start(0);
        let snap = at(0);
        for k in 1..=20u64 {
            set_now(k * MS + 50_000);
            sim.begin_tick(k * MS, true, &snap);
            if k == 20 {
                sim.delivered(20, &InputEvent::button(0, CabinetInput::LeftFlipper, true));
            }
            sim.end_tick(k, &snap);
        }
        let t = c.collect(0);
        let oldest = 20 - FIRST_ELIGIBLE_HISTORY_TICKS as u64;
        assert_eq!(t.rows[0].input.first_eligible_tick, oldest);
        const { assert!(FIRST_ELIGIBLE_HISTORY_TICKS >= 8) };
    }

    /// REQ-LAT-003 (#147): `append` keeps the receipt columns (the tick
    /// stays engine-local) and the merged trace round-trips through the CSV.
    #[test]
    fn req_lat_003_append_keeps_the_receipt_columns() {
        let mut a = CollectedTrace {
            rows: join_trace(&[rec(0, 1_500_000, 2)], &[], &[], &left0()),
            ..CollectedTrace::default()
        };
        let mut later = rec(0, 3_000_000, 4);
        later.received_sdl_ns = 2_900_000;
        later.first_eligible_tick = 3;
        later.buffer_deferred = true;
        a.append(CollectedTrace {
            rows: join_trace(&[later], &[], &[], &left0()),
            run_end_ns: 9,
            ..CollectedTrace::default()
        });
        let i = &a.rows[1].input;
        assert_eq!(i.seq, 1);
        assert_eq!(
            (i.received_sdl_ns, i.first_eligible_tick, i.buffer_deferred),
            (2_900_000, 3, true)
        );
        assert_eq!(CollectedTrace::parse(&a.to_csv()).unwrap(), a);
    }

    /// R11 (#147): rows with the wrong field count or a malformed receipt
    /// column are errors, never panics.
    #[test]
    fn req_lat_003_parse_rejects_malformed_receipt_columns() {
        let t = CollectedTrace {
            rows: join_trace(&[rec(0, 1_500_000, 2)], &[], &[], &left0()),
            ..CollectedTrace::default()
        };
        let text = t.to_csv();
        let row = text.lines().nth(1).unwrap().to_owned();
        // The receipt columns, then the empty `coil_tick` (#148).
        assert!(row.ends_with(",1500000,2,0,"), "{row}");
        let stem = row.strip_suffix(",1500000,2,0,").unwrap();
        for bad in [
            stem.to_owned(),
            format!("{stem},1500000,2,"),
            format!("{stem},1500000,2,0,0,"),
            format!("{stem},x,2,0,"),
            format!("{stem},-1,2,0,"),
            format!("{stem},18446744073709551616,2,0,"),
            format!("{stem},1500000,,0,"),
            format!("{stem},1500000,2,2,"),
        ] {
            let bad_text = text.replacen(&row, &bad, 1);
            assert!(CollectedTrace::parse(&bad_text).is_err(), "{bad}");
        }
    }

    // ------------------------------------------------------------ #148 coil_tick

    /// A snapshot of tick `tick` with flippers `(id, angle_rad, coil_energised)`.
    fn coils(tick: u64, a: &[(u16, f32, bool)]) -> FrameStateSnapshot {
        let mut s = FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        };
        for &(id, angle_rad, coil_energised) in a {
            assert!(s.push_flipper(FlipperState {
                id: FlipperId(id),
                angle_rad,
                coil_energised,
                ..FlipperState::default()
            }));
        }
        s
    }

    /// One scripted tick for [`coil_run`]: the events the tick delivers and
    /// the snapshot it publishes.
    struct Scripted {
        events: Vec<InputEvent>,
        after: FrameStateSnapshot,
    }

    /// Drives a writer (left flipper bound to flipper 0, right to flipper 1)
    /// through `ticks` (tick `k` is `ticks[k - 1]`) and returns the rows.
    fn coil_run(ticks: &[Scripted], input_capacity: usize) -> CollectedTrace {
        set_now(0);
        let mut b = FlipperBindings::new();
        b.bind(CabinetInput::LeftFlipper, 0);
        b.bind(CabinetInput::RightFlipper, 1);
        let (c, mut sim, _fw) = latency_trace_with_capacity(b, now, input_capacity, 4);
        let mut before = FrameStateSnapshot::default();
        for (k, t) in ticks.iter().enumerate() {
            let k = k as u64 + 1;
            set_now(k * TICK_NS);
            sim.begin_tick(k * TICK_NS, true, &before);
            for ev in &t.events {
                sim.delivered(k, ev);
            }
            sim.end_tick(k, &t.after);
            before = t.after;
        }
        c.collect(0)
    }

    fn press(input: CabinetInput, tick: u64) -> InputEvent {
        InputEvent::button(tick * TICK_NS - 500_000, input, true)
    }

    fn release(input: CabinetInput, tick: u64) -> InputEvent {
        InputEvent::button(tick * TICK_NS - 400_000, input, false)
    }

    fn idle(after: FrameStateSnapshot) -> Scripted {
        Scripted {
            events: Vec::new(),
            after,
        }
    }

    /// REQ-LAT-005: a press whose coil is energised in its applying tick
    /// gets `coil_tick == apply_tick`; the bat's later raise still sets
    /// `move_tick` as before.
    #[test]
    fn req_lat_005_coil_tick_in_the_applying_tick() {
        let l = CabinetInput::LeftFlipper;
        let t = coil_run(
            &[
                idle(coils(1, &[(0, 0.0, false), (1, 0.0, false)])),
                Scripted {
                    events: vec![press(l, 2)],
                    after: coils(2, &[(0, 0.0, true), (1, 0.0, false)]),
                },
                idle(coils(3, &[(0, 0.01, true), (1, 0.0, false)])),
                idle(coils(4, &[(0, 0.5, true), (1, 0.0, false)])),
            ],
            16,
        );
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.rows[0].input.apply_tick, 2);
        assert_eq!(t.rows[0].coil_tick, Some(2));
        assert_eq!(t.rows[0].move_tick, Some(4));
        assert_eq!(t.overflows, TraceOverflows::default());
    }

    /// REQ-LAT-005: a coil energised some ticks after the applying tick (a
    /// stub step with a coil lag, run through the real sim loop) is
    /// recorded at the first tick whose snapshot shows it.
    #[test]
    fn req_lat_005_coil_tick_later_than_the_applying_tick_on_the_loop() {
        /// Energises flipper 1's coil `lag` ticks after the right-flipper
        /// press it received, and raises the bat 0.5 rad two ticks later.
        struct LateCoil {
            lag: u64,
            pressed_at: Option<u64>,
        }
        impl SimStep for LateCoil {
            fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
                if inputs.iter().any(|e| {
                    matches!(
                        e.kind,
                        InputEventKind::Button {
                            input: CabinetInput::RightFlipper,
                            pressed: true
                        }
                    )
                }) {
                    self.pressed_at = Some(tick);
                }
                *out = FrameStateSnapshot {
                    tick,
                    ..FrameStateSnapshot::default()
                };
                let on = self.pressed_at.is_some_and(|p| tick >= p + self.lag);
                let up = self.pressed_at.is_some_and(|p| tick >= p + self.lag + 2);
                out.push_flipper(FlipperState {
                    id: FlipperId(1),
                    angle_rad: if up { 0.5 } else { 0.0 },
                    coil_energised: on,
                    ..FlipperState::default()
                });
            }
        }
        for lag in [0u64, 3] {
            let (mut tx, rx) = pin_core::spsc::channel::<InputEvent>(64);
            let (w, _r) = TripleBuffer::new(FrameStateSnapshot::default());
            let mut l = SimLoop::new(
                LateCoil {
                    lag,
                    pressed_at: None,
                },
                rx,
                w,
            );
            let mut b = FlipperBindings::new();
            b.bind(CabinetInput::RightFlipper, 1);
            let (c, sim, _fw) = latency_trace(b, now);
            l.set_latency_trace(sim);
            set_now(0);
            for k in 1..=12u64 {
                if k == 4 {
                    tx.push(InputEvent::button(
                        3 * TICK_NS + 5,
                        CabinetInput::RightFlipper,
                        true,
                    ))
                    .unwrap();
                }
                set_now(k * TICK_NS);
                l.run_ticks(1);
            }
            let t = c.collect(0);
            assert_eq!(t.rows.len(), 1);
            let r = t.rows[0];
            assert_eq!(r.input.apply_tick, 4);
            assert_eq!(r.coil_tick, Some(4 + lag), "lag {lag}");
            assert_eq!(r.move_tick, Some(4 + lag + 2), "lag {lag}");
        }
    }

    /// REQ-LAT-005: a coil energised while the bat never moves (blocked)
    /// still gets its `coil_tick`; `move_tick` stays empty.
    #[test]
    fn req_lat_005_coil_tick_without_a_bat_move() {
        let l = CabinetInput::LeftFlipper;
        let mut ticks = vec![Scripted {
            events: vec![press(l, 1)],
            after: coils(1, &[(0, 0.0, false)]),
        }];
        ticks.push(idle(coils(2, &[(0, 0.0, true)])));
        for k in 3..=20 {
            ticks.push(idle(coils(k, &[(0, 0.001, true)])));
        }
        let t = coil_run(&ticks, 16);
        assert_eq!(t.rows[0].coil_tick, Some(2));
        assert_eq!(t.rows[0].move_tick, None);
    }

    /// REQ-LAT-005: `coil_tick` is empty for a release, for an unbound
    /// input, and for a press whose flippers were never energised; a coil
    /// of a flipper the press does not drive never counts.
    #[test]
    fn req_lat_005_coil_tick_empty_cases() {
        let (l, r) = (CabinetInput::LeftFlipper, CabinetInput::RightFlipper);
        let t = coil_run(
            &[
                Scripted {
                    // Left: never energised. Start: unbound.
                    events: vec![press(l, 1), press(CabinetInput::Start, 1)],
                    // Flipper 1 (the right flipper's) is on: not the press's.
                    after: coils(1, &[(0, 0.0, false), (1, 0.0, true)]),
                },
                idle(coils(2, &[(0, 0.0, false), (1, 0.0, true)])),
                Scripted {
                    events: vec![release(l, 3), press(r, 3)],
                    after: coils(3, &[(0, 0.0, false), (1, 0.0, true)]),
                },
                Scripted {
                    events: vec![release(r, 4)],
                    after: coils(4, &[(0, 0.0, true), (1, 0.0, false)]),
                },
            ],
            16,
        );
        let got: Vec<(CabinetInput, bool, Option<u64>)> = t
            .rows
            .iter()
            .map(|x| (x.input.input, x.input.down, x.coil_tick))
            .collect();
        assert_eq!(
            got,
            vec![
                (l, true, None),
                (CabinetInput::Start, true, None),
                (l, false, None),
                (r, true, Some(3)),
                (r, false, None),
            ]
        );
    }

    /// REQ-LAT-005: the coil watch ends at the press's release. A coil seen
    /// at the release tick still counts; a coil seen only after it (a later
    /// press's) never does, and a same-tick re-press takes the release
    /// tick's coil over.
    #[test]
    fn req_lat_005_coil_watch_ends_at_release() {
        let l = CabinetInput::LeftFlipper;
        let off = |k| coils(k, &[(0, 0.0, false)]);
        let on = |k| coils(k, &[(0, 0.0, true)]);
        // Seen at the release tick: counts.
        let t = coil_run(
            &[
                Scripted {
                    events: vec![press(l, 1)],
                    after: off(1),
                },
                Scripted {
                    events: vec![release(l, 2)],
                    after: on(2),
                },
            ],
            16,
        );
        assert_eq!(t.rows[0].coil_tick, Some(2));
        // Seen only after the release tick: empty.
        let t = coil_run(
            &[
                Scripted {
                    events: vec![press(l, 1)],
                    after: off(1),
                },
                Scripted {
                    events: vec![release(l, 2)],
                    after: off(2),
                },
                idle(on(3)),
            ],
            16,
        );
        assert_eq!(t.rows[0].coil_tick, None);
        // A same-tick re-press: the release tick's coil is the re-press's.
        let t = coil_run(
            &[
                Scripted {
                    events: vec![press(l, 1)],
                    after: off(1),
                },
                Scripted {
                    events: vec![release(l, 2), press(l, 2)],
                    after: on(2),
                },
            ],
            16,
        );
        let got: Vec<Option<u64>> = t.rows.iter().map(|x| x.coil_tick).collect();
        assert_eq!(got, vec![None, None, Some(2)]);
    }

    /// REQ-LAT-005: the coil watch also ends [`MOVE_TIMEOUT_TICKS`] after the
    /// applying tick.
    #[test]
    fn req_lat_005_coil_watch_times_out() {
        let l = CabinetInput::LeftFlipper;
        let mut ticks = vec![Scripted {
            events: vec![press(l, 1)],
            after: coils(1, &[(0, 0.0, false)]),
        }];
        for k in 2..=(1 + MOVE_TIMEOUT_TICKS) {
            ticks.push(idle(coils(k, &[(0, 0.0, false)])));
        }
        ticks.push(idle(coils(MOVE_TIMEOUT_TICKS + 2, &[(0, 0.0, true)])));
        let t = coil_run(&ticks, 16);
        assert_eq!(t.rows[0].coil_tick, None);
        // At the deadline itself it still counts.
        let last = ticks.len() - 2;
        ticks[last].after = coils(MOVE_TIMEOUT_TICKS + 1, &[(0, 0.0, true)]);
        let t = coil_run(&ticks, 16);
        assert_eq!(t.rows[0].coil_tick, Some(MOVE_TIMEOUT_TICKS + 1));
    }

    /// REQ-LAT-005: a coil record lost to a full ring counts under the
    /// trailer's `move` counter (the trailer keeps its four counters), and a
    /// press that finds the coil watch table full counts once under
    /// `pending`.
    #[test]
    fn req_lat_005_coil_overflow_counts_under_move_and_pending() {
        let l = CabinetInput::LeftFlipper;
        set_now(0);
        let (c, mut sim, _fw) = latency_trace_with_capacity(left0(), now, 64, 1);
        // The coil ring shares the input capacity, so a recorded press always
        // finds room; swap in a one-slot ring to force the overflow path.
        let (small, _small_rx) = channel::<CoilRecord>(1);
        sim.coils = small;
        let rest = FrameStateSnapshot::default();
        sim.begin_tick(TICK_NS, true, &rest);
        for i in 0..3 {
            sim.delivered(1, &InputEvent::button(i, l, true));
        }
        sim.end_tick(1, &coils(1, &[(0, 0.0, true)]));
        let t = c.collect(0);
        assert_eq!(t.rows.len(), 3);
        // One record fits the swapped ring (not drained by the collector);
        // the other two are counted.
        assert_eq!(
            t.overflows,
            TraceOverflows {
                input: 0,
                moves: 2,
                frames: 0,
                pending: 0
            }
        );
        assert!(
            t.to_csv()
                .contains("# overflows: input=0 move=2 frame=0 pending=0\n")
        );

        // A full coil watch table: MAX_PENDING_MOVES presses never energised
        // and not released fill it; the bat moves (the move watches end), so
        // the next press finds only the coil table full and counts once.
        set_now(0);
        let (c, mut sim, _fw) = latency_trace_with_capacity(left0(), now, 128, 1);
        sim.begin_tick(TICK_NS, true, &rest);
        for i in 0..MAX_PENDING_MOVES as u64 {
            sim.delivered(1, &InputEvent::button(i, l, true));
        }
        sim.end_tick(1, &rest);
        let up = coils(2, &[(0, 0.5, false)]);
        sim.begin_tick(2 * TICK_NS, true, &rest);
        sim.end_tick(2, &up);
        sim.begin_tick(3 * TICK_NS, true, &up);
        sim.delivered(3, &InputEvent::button(3, l, true));
        sim.end_tick(3, &coils(3, &[(0, 1.0, true)]));
        let t = c.collect(0);
        assert_eq!(t.overflows.pending, 1);
        assert_eq!(t.overflows.moves, 0);
        let last = t.rows.last().unwrap();
        // Its move was watched, its coil was not.
        assert_eq!(last.move_tick, Some(3));
        assert_eq!(last.coil_tick, None);
        // The 32 earlier presses got their coil at tick 3 and moved at 2.
        assert!(
            t.rows[..MAX_PENDING_MOVES]
                .iter()
                .all(|r| r.coil_tick == Some(3) && r.move_tick == Some(2))
        );
    }

    /// REQ-LAT-005, REQ-LAT-003: `coil_tick` round-trips through the CSV (20
    /// columns), survives `append` (engine-local, like `apply_tick`), and
    /// the parser rejects a 19-column row or header and a malformed
    /// `coil_tick`.
    #[test]
    fn req_lat_005_coil_tick_csv_round_trip_and_append() {
        let mut rows = join_trace(
            &[rec(0, 1_500_000, 2), rec(1, 7_000_000, 7)],
            &[mv0(0, 3)],
            &[],
            &left0(),
        );
        fill_coil_ticks(
            &mut rows,
            &[CoilRecord {
                seq: 0,
                coil_tick: 2,
            }],
        );
        assert_eq!(rows[0].coil_tick, Some(2));
        assert_eq!(rows[1].coil_tick, None);
        let mut a = CollectedTrace {
            rows,
            ..CollectedTrace::default()
        };
        let text = a.to_csv();
        let row0 = text.lines().nth(1).unwrap();
        assert_eq!(row0.split(',').count(), EVENT_FIELDS);
        assert!(row0.ends_with(",0,2"), "{row0}");
        assert!(text.lines().nth(2).unwrap().ends_with(",0,"));
        assert_eq!(CollectedTrace::parse(&text).unwrap(), a);

        let mut later = join_trace(&[rec(0, 9_000_000, 4)], &[], &[], &left0());
        fill_coil_ticks(
            &mut later,
            &[CoilRecord {
                seq: 0,
                coil_tick: 5,
            }],
        );
        a.append(CollectedTrace {
            rows: later,
            ..CollectedTrace::default()
        });
        assert_eq!(a.rows[2].input.seq, 2);
        assert_eq!(a.rows[2].coil_tick, Some(5), "engine-local tick kept");
        assert_eq!(CollectedTrace::parse(&a.to_csv()).unwrap(), a);

        // A 19-column header (the #147 format) and 19/21-column rows fail.
        let old_header = EVENT_HEADER.strip_suffix(",coil_tick").unwrap();
        assert!(CollectedTrace::parse(&text.replacen(EVENT_HEADER, old_header, 1)).is_err());
        let stem = row0.strip_suffix(",2").unwrap();
        for bad in [
            stem.to_owned(),
            format!("{row0},"),
            format!("{stem},x"),
            format!("{stem},-1"),
            format!("{stem},2.5"),
            format!("{stem},18446744073709551616"),
        ] {
            assert!(
                CollectedTrace::parse(&text.replacen(row0, &bad, 1)).is_err(),
                "{bad}"
            );
        }
        // First record of a duplicated seq wins.
        let mut dup = join_trace(&[rec(0, 1, 2)], &[], &[], &left0());
        fill_coil_ticks(
            &mut dup,
            &[
                CoilRecord {
                    seq: 0,
                    coil_tick: 4,
                },
                CoilRecord {
                    seq: 0,
                    coil_tick: 3,
                },
            ],
        );
        assert_eq!(dup[0].coil_tick, Some(4));
    }

    /// R11, REQ-LAT-003: the 20-column parser survives bounded random bytes,
    /// truncations and random field mutations of a trace with `coil_tick`
    /// values, without panicking.
    #[test]
    fn req_lat_005_parse_survives_random_mutation_with_coil_column() {
        let mut rows = join_trace(
            &[rec(0, 1_500_000, 2), rec(1, 2_500_000, 3)],
            &[mv0(0, 3)],
            &[shown(0, 3, 4_000_000)],
            &left0(),
        );
        fill_coil_ticks(
            &mut rows,
            &[CoilRecord {
                seq: 0,
                coil_tick: 2,
            }],
        );
        let t = CollectedTrace {
            rows,
            frames: vec![frame(0, 3, 4_000_000)],
            overflows: TraceOverflows::default(),
            run_end_ns: 9,
        };
        let text = t.to_csv();
        for cut in 0..text.len() - 1 {
            assert!(CollectedTrace::parse(&text[..cut]).is_err(), "cut {cut}");
        }
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let bytes = text.as_bytes();
        for _ in 0..3000 {
            let mut m = bytes.to_vec();
            for _ in 0..(next() % 4 + 1) {
                let at = (next() % m.len() as u64) as usize;
                m[at] = next() as u8;
            }
            let _ = CollectedTrace::parse(&String::from_utf8_lossy(&m));
            let len = (next() % 400) as usize;
            let junk: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            let _ = CollectedTrace::parse(&format!(
                "{EVENT_HEADER}\n{}",
                String::from_utf8_lossy(&junk)
            ));
        }
    }
}
