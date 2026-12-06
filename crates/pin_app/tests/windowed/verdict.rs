//! The windowed harness's verdict (KP-002): a pure function of the latency
//! trace text (`pin_app --latency-trace`, format version 1, documented in
//! `pin_app::orchestrator::trace`) and the app's stderr (the shutdown line
//! `pin_app: N sim ticks (D dropped), F frames, ...`). No display, clock or
//! file is touched here, so every rule is unit-tested in plain `cargo test`.
//!
//! The parser is written independently of the app's own
//! (`CollectedTrace::parse`) so a formatting bug in the app cannot hide
//! behind a shared parser.
//!
//! # Checks (DECISIONS "#82 — Windowed latency check definitions")
//!
//! Only presses are checked: down events of the four flipper inputs.
//! `move_tick` (the app's trace) is the first tick at whose end a bound bat
//! is raised at least 1 degree (0.01745 rad) from its angle at the applying
//! tick's start, in its energised direction.
//!
//! `coil_tick` (#148) is the first tick from the applying tick on whose
//! published snapshot shows one of the press's flippers with its coil
//! energised (`FlipperState::coil_energised`).
//!
//! * **a. Key to coil (REQ-LAT-004, REQ-LAT-005).** For every press:
//!   `apply_tick_end_sdl_ns >= sdl_ts_ns` (never applied before its
//!   timestamp); the lateness is split at the press's receipt
//!   (`received_sdl_ns`, the main-thread forwarder's push into the input
//!   ring; #243, DECISIONS "#243 — Windowed check a attributes forwarding
//!   delay separately (KP-114)"): the **engine part**
//!   `apply_tick_end_sdl_ns - max(sdl_ts_ns, received_sdl_ns)` (saturating,
//!   [`engine_late_ns`]) is at most [`TICK_NS`] + [`Params::tolerance_ns`]
//!   (the sim thread's wake-up latency and the last share of forwarding),
//!   plus, for a press with `stall = 1`, the observed stall `drain_sdl_ns -
//!   prev_drain_sdl_ns` and no more (a press marked `stall = 1` whose
//!   `sdl_ts_ns` is not in the stall window `[prev_drain_sdl_ns,
//!   drain_sdl_ns)` fails and gets no allowance: the press predates or
//!   follows the stall); a failure says `after receipt`. The **forwarding
//!   part** `received_sdl_ns - sdl_ts_ns` (saturating, [`forwarding_ns`]:
//!   the main thread's forwarding delay, which REQ-LAT-004 adds on top of
//!   the 1 ms engine bound) is at most [`Params::forwarding_bound_ns`]; a
//!   failure says `forwarding delay`. A row without a receipt stamp
//!   (`received_sdl_ns == sdl_ts_ns`) has no forwarding part and its engine
//!   part is the whole lateness, as before #243. Both parts' max, p99 and
//!   p99.9 over all presses are reported (check a's third info line and the
//!   summary table); and the press took
//!   effect in the applying tick, in two legs (#148; DECISIONS "#148 — Check
//!   a splits into apply-to-coil and coil-to-move"): (i) apply to coil:
//!   `coil_tick` is present, `coil_tick >= apply_tick` and `coil_tick -
//!   apply_tick <= `[`Params::coil_energise_ticks`] (0: the coil is
//!   energised in the applying tick); (ii) coil to move: `move_tick` is
//!   present, `move_tick >= coil_tick` (a bat raised before its coil was
//!   energised is an inconsistent trace) and `move_tick - coil_tick <=
//!   `[`Params::coil_to_move_ticks`] (8). Both are tick counts of the sim,
//!   so a stall adds no allowance to them. A press with no `coil_tick`
//!   fails ("the coil was never energised"), and one with a `coil_tick` but
//!   no `move_tick` fails ("the bat never moved", as before #148), unless its applying tick
//!   ended within `coil_energise_ticks + coil_to_move_ticks + 2` ticks of
//!   the run's end (`run_end_ns`) and the press is stamped at or before
//!   `run_end_ns` (see check d).
//!   **First eligible tick** (#147, REQ-LAT-004; DECISIONS "#147 — Receipt
//!   stamp and first eligible tick in the windowed trace"): a press with
//!   `first_eligible_tick > apply_tick` fails (inconsistent); one with
//!   `apply_tick > first_eligible_tick` fails unless `buffer_deferred = 1`
//!   (it was applied after the first executed tick that could see it in
//!   the input ring and whose end was not before its timestamp). Since
//!   #374 (DECISIONS "#374 — First eligible tick uses a post-push publish
//!   stamp (KP-159)") "could see it" is `drain >= t1`, the forwarder's
//!   publish stamp: the clock read right after the event push. The
//!   receipt stamp `received_sdl_ns` (t0, read before the push) is only a
//!   lower bound on publication: a main-thread pre-emption between that
//!   read and the push let a tick drain in the gap, and `drain >=
//!   received_sdl_ns` then named a tick that could not have applied the
//!   press (a false skip). `drain >= t1` still implies the event was in the
//!   ring when the tick peeked it, so a genuine skip still fails; an event
//!   the sim popped before its t1 was pushed is first eligible in its
//!   applying tick. The CSV carries t0 as `received_sdl_ns` only (the
//!   forwarding / engine split above uses it); t1 is not a column.
//!   A `buffer_deferred` press passes this sub-check only when
//!   `apply_tick - first_eligible_tick` is 1 to [`MAX_BUFFER_DEFER_TICKS`]
//!   (the per-tick input buffer of 256 events was full; the app's 1,024-slot
//!   input ring cannot hold a longer wait) and is counted in
//!   [`Summary::buffer_deferred_presses`], reported on its own
//!   `buffer-deferred` line. A late arrival (received after its own tick
//!   drained) has `first_eligible_tick == apply_tick` and passes.
//! * **b. Key to photon in frames (REQ-LAT-001, CI form).** For every press
//!   except those stamped within [`Params::end_exclusion_ns`] of `run_end_ns`
//!   (excluded and counted): `frame` is the first presented frame whose
//!   snapshot tick is in `[move_tick, release_tick]` (the next release of the
//!   same input; unbounded without one; `[move_tick, release_tick)` when the
//!   same input is pressed again after that release in the release's own
//!   tick, whose snapshot then belongs to the re-press, [`ReleaseBound`])
//!   and whose snapshot shows the bat
//!   displaced by at least 1 degree in the energised direction from the
//!   press's applying-tick base (the app's join; the angles are not in the
//!   file, so the verdict checks that the trace's frame exists, matches the
//!   frame table and is such a candidate, not before the first one); a
//!   press without such a frame fails, and so does one whose frame was
//!   presented before `sdl_ts_ns`, or before `drain_sdl_ns` (the sim had
//!   not drained the press yet, so the frame cannot show its snapshot; for
//!   a stalled row the stall's end, which is at or before the applying
//!   tick's drain), fails once and is not counted (equal times pass);
//!   a press stamped after `run_end_ns` is never excluded;
//!   `n_raw = frame - F0`, `F0` the last
//!   frame presented at or before `sdl_ts_ns` (the raw count starts from
//!   the press; `move_tick` only selects the frame; `n_raw = frame + 1` for
//!   a press before the first presented frame); pass when `n_raw <= 2`.
//!   The raw count is the only gate: there is no in-flight allowance (#149;
//!   the app latches its snapshot late, so the frame after the one in
//!   flight at the press shows it).
//! * **c. Real time (REQ-LAT-002, CI form).** From the shutdown line:
//!   `D / (N + D) <= 0.001`, and `N` within 1 % of the expected run length
//!   (so a run that died early cannot pass).
//! * **d. Completeness.** No trace overflow; without one, `event_seq`
//!   starts at 0 and rises by 1 per row (the first missing or unexpected id
//!   fails: a lost interior row, such as a release, would otherwise go
//!   unseen; an empty event table is valid); at least
//!   [`Params::min_presses`] presses, no input event dropped by the main
//!   thread, and (when the driver passes it) as many presses traced as were
//!   injected. Without overflows, the frame table has exactly as many rows
//!   as the shutdown line's `F frames` (a missing last row has no other
//!   trace); this holds for the windowed run only, which drives one
//!   playfield surface, so `F` (render iterations that presented any
//!   surface) counts exactly the playfield presents the table records. No
//!   press may be stamped after `run_end_ns`: the marker is read after the
//!   last SDL pump, so such a press shows the marker is wrong, and the row
//!   gets neither end-of-run exception (checks a and b).

use std::fmt::Write as _;

/// One tick, ns.
pub const TICK_NS: u64 = 1_000_000;

/// The flipper inputs whose presses are checked.
pub const FLIPPER_INPUTS: [&str; 4] =
    ["left_flipper", "right_flipper", "left_upper", "right_upper"];

/// Event-table header (format version 1).
pub const EVENT_HEADER: &str = "event_seq,input,down,sdl_ts_ns,apply_tick,apply_tick_end_sdl_ns,\
prev_tick_end_sdl_ns,drain_sdl_ns,prev_drain_sdl_ns,dropped_ticks_at_apply,stall,move_tick,\
frame,frame_snap_tick,present_ns,frames_to_photon,received_sdl_ns,first_eligible_tick,\
buffer_deferred,coil_tick";
/// Fields of an event row (the columns of [`EVENT_HEADER`]).
pub const EVENT_FIELDS: usize = 20;
/// The longest wait, in executed ticks after its first eligible tick, of a
/// press deferred only by full per-tick input buffers: the app's input ring
/// holds 1,024 events and a tick takes 256, so a backlog spans at most 4
/// ticks (#147).
pub const MAX_BUFFER_DEFER_TICKS: u64 = 3;
/// Frame-table header.
pub const FRAME_HEADER: &str = "frame,snap_tick,present_ns";
/// Prefix of the trailer's overflow line.
pub const OVERFLOW_PREFIX: &str = "# overflows:";
/// Prefix of the trailer's run-end line.
pub const RUN_END_PREFIX: &str = "# run_end_ns=";

/// One event row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub seq: u64,
    pub input: String,
    pub down: bool,
    pub sdl_ts_ns: u64,
    pub apply_tick: u64,
    pub apply_tick_end_sdl_ns: u64,
    pub prev_tick_end_sdl_ns: u64,
    pub drain_sdl_ns: u64,
    pub prev_drain_sdl_ns: u64,
    pub dropped_ticks_at_apply: u64,
    pub stall: bool,
    pub move_tick: Option<u64>,
    pub frame: Option<u64>,
    pub frame_snap_tick: Option<u64>,
    pub present_ns: Option<u64>,
    pub frames_to_photon: Option<u64>,
    /// When the forwarder pushed the event into the input ring (#147).
    pub received_sdl_ns: u64,
    /// The first executed tick that had received the event and whose end
    /// is not before its timestamp (#147).
    pub first_eligible_tick: u64,
    /// Deferred only by full per-tick input buffers (#147).
    pub buffer_deferred: bool,
    /// The first tick, from the applying tick on, whose snapshot shows one
    /// of the press's flippers with its coil energised (#148).
    pub coil_tick: Option<u64>,
}

impl Row {
    /// A checked press: a down event of a flipper input.
    pub fn is_flipper_press(&self) -> bool {
        self.down && FLIPPER_INPUTS.contains(&self.input.as_str())
    }
}

/// One frame row.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub frame: u64,
    pub snap_tick: u64,
    pub present_ns: u64,
}

/// A parsed trace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    pub rows: Vec<Row>,
    pub frames: Vec<Frame>,
    /// Sum of the trailer's overflow counters.
    pub overflows: u64,
    /// The run loop's end on the trace clock (`# run_end_ns=`).
    pub run_end_ns: u64,
}

/// `r` with the trace line number in its error.
fn at<T>(n: usize, r: Result<T, String>) -> Result<T, String> {
    r.map_err(|e| format!("trace line {n}: {e}"))
}

/// Largest timing value (nanoseconds) a trace may carry: 2^60 ns (about 36
/// years). Larger values are a malformed trace, so no bound, deadline or
/// slack computed from them can wrap.
pub const MAX_TIMING_NS: u64 = 1 << 60;

/// A timing field: an integer of at most [`MAX_TIMING_NS`].
fn ns(name: &str, s: &str) -> Result<u64, String> {
    let v = int(s)?;
    if v > MAX_TIMING_NS {
        return Err(format!("{name} {v} is out of range (limit 2^60 ns)"));
    }
    Ok(v)
}

/// An optional timing field (see [`ns`]).
fn opt_ns(name: &str, s: &str) -> Result<Option<u64>, String> {
    if s.is_empty() {
        Ok(None)
    } else {
        ns(name, s).map(Some)
    }
}

fn int(s: &str) -> Result<u64, String> {
    s.parse::<u64>().map_err(|e| format!("{s:?}: {e}"))
}

fn opt(s: &str) -> Result<Option<u64>, String> {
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
        _ => Err(format!("{s:?} is not 0 or 1")),
    }
}

/// Parses the overflow line's counters (after [`OVERFLOW_PREFIX`]): each
/// of `input`, `move`, `frame`, `pending` exactly once, nothing else.
fn parse_overflows(rest: &str) -> Result<u64, String> {
    let mut seen = [false; 4];
    let mut sum = 0u64;
    for kv in rest.split_whitespace() {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("trailer field {kv:?}"))?;
        let i = ["input", "move", "frame", "pending"]
            .iter()
            .position(|n| *n == k)
            .ok_or_else(|| format!("unknown trailer counter {k:?}"))?;
        if seen[i] {
            return Err(format!("trailer counter {k:?} twice"));
        }
        seen[i] = true;
        sum = sum.saturating_add(int(v)?);
    }
    if seen.contains(&false) {
        return Err("trailer needs input, move, frame and pending".into());
    }
    Ok(sum)
}

/// Parses a trace file's text. Never panics.
///
/// # Errors
/// Missing headers or trailer lines, a frame row or trailer before the
/// frame header, a missing, duplicate or unknown overflow counter, a
/// missing `run_end_ns` line, wrong field counts, non-integer fields, text
/// after the trailer, frame ids that are not consecutive from 0 (a gap, a
/// duplicate, a decrease, or a start other than 0).
pub fn parse_trace(text: &str) -> Result<Trace, String> {
    #[derive(PartialEq)]
    enum Part {
        Events,
        FrameHeader,
        Frames,
        RunEnd,
        Done,
    }
    let mut lines = text.lines();
    if lines.next() != Some(EVENT_HEADER) {
        return Err("trace: missing event header".into());
    }
    let mut t = Trace::default();
    let mut part = Part::Events;
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        match part {
            Part::Events => {
                if line.is_empty() {
                    part = Part::FrameHeader;
                    continue;
                }
                let f: Vec<&str> = line.split(',').collect();
                if f.len() != EVENT_FIELDS {
                    return Err(format!(
                        "trace line {n}: {} fields, want {EVENT_FIELDS}",
                        f.len()
                    ));
                }
                t.rows.push(Row {
                    seq: at(n, int(f[0]))?,
                    input: f[1].to_owned(),
                    down: at(n, flag(f[2]))?,
                    sdl_ts_ns: at(n, ns("sdl_ts_ns", f[3]))?,
                    apply_tick: at(n, int(f[4]))?,
                    apply_tick_end_sdl_ns: at(n, ns("apply_tick_end_sdl_ns", f[5]))?,
                    prev_tick_end_sdl_ns: at(n, ns("prev_tick_end_sdl_ns", f[6]))?,
                    drain_sdl_ns: at(n, ns("drain_sdl_ns", f[7]))?,
                    prev_drain_sdl_ns: at(n, ns("prev_drain_sdl_ns", f[8]))?,
                    dropped_ticks_at_apply: at(n, int(f[9]))?,
                    stall: at(n, flag(f[10]))?,
                    move_tick: at(n, opt(f[11]))?,
                    frame: at(n, opt(f[12]))?,
                    frame_snap_tick: at(n, opt(f[13]))?,
                    present_ns: at(n, opt_ns("present_ns", f[14]))?,
                    frames_to_photon: at(n, opt(f[15]))?,
                    received_sdl_ns: at(n, ns("received_sdl_ns", f[16]))?,
                    first_eligible_tick: at(n, int(f[17]))?,
                    buffer_deferred: at(n, flag(f[18]))?,
                    coil_tick: at(n, opt(f[19]))?,
                });
            }
            Part::FrameHeader => {
                if line.trim().is_empty() {
                    continue;
                }
                if line != FRAME_HEADER {
                    return Err(format!("trace line {n}: frame header missing"));
                }
                part = Part::Frames;
            }
            Part::Frames => {
                if let Some(rest) = line.strip_prefix(OVERFLOW_PREFIX) {
                    t.overflows = at(n, parse_overflows(rest))?;
                    part = Part::RunEnd;
                    continue;
                }
                let f: Vec<&str> = line.split(',').collect();
                if f.len() != 3 {
                    return Err(format!("trace line {n}: frame row needs 3 fields"));
                }
                let frame = at(n, int(f[0]))?;
                let want = t.frames.len() as u64;
                if frame != want {
                    return Err(format!(
                        "trace line {n}: frame id {frame}, expected {want} (frame ids must be \
                         consecutive from 0)"
                    ));
                }
                t.frames.push(Frame {
                    frame,
                    snap_tick: at(n, int(f[1]))?,
                    present_ns: at(n, ns("present_ns", f[2]))?,
                });
            }
            Part::RunEnd => {
                let v = line
                    .strip_prefix(RUN_END_PREFIX)
                    .ok_or_else(|| format!("trace line {n}: run_end_ns line missing"))?;
                t.run_end_ns = at(n, ns("run_end_ns", v))?;
                part = Part::Done;
            }
            Part::Done => {
                if !line.trim().is_empty() {
                    return Err(format!("trace line {n}: text after the trailer"));
                }
            }
        }
    }
    match part {
        Part::Done => Ok(t),
        Part::Events | Part::FrameHeader => Err("trace: missing frame table".into()),
        Part::Frames => Err("trace: missing trailer (truncated file?)".into()),
        Part::RunEnd => Err("trace: missing run_end_ns line (malformed trace)".into()),
    }
}

/// The shutdown counters.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Shutdown {
    /// `N sim ticks`.
    pub ticks: u64,
    /// `(D dropped)`.
    pub dropped: u64,
    /// `F frames`.
    pub frames: u64,
    /// `input dropped N`: input events the main thread could not forward
    /// (each a press or release missing from the trace).
    pub input_dropped: u64,
}

/// Finds and parses `pin_app: N sim ticks (D dropped), F frames, input
/// dropped I, ...` in the app's stderr. Never panics.
///
/// # Errors
/// No such line, or a malformed one (also one without the `input dropped`
/// field, which the app always prints).
pub fn parse_shutdown(stderr: &str) -> Result<Shutdown, String> {
    for line in stderr.lines() {
        let Some(rest) = line.strip_prefix("pin_app: ") else {
            continue;
        };
        let Some((n, rest)) = rest.split_once(" sim ticks (") else {
            continue;
        };
        let bad = || format!("malformed shutdown line {line:?}");
        let (d, rest) = rest.split_once(" dropped), ").ok_or_else(bad)?;
        let (f, rest) = rest.split_once(" frames, input dropped ").ok_or_else(bad)?;
        let i = rest.split_once(',').map_or(rest, |(i, _)| i);
        return Ok(Shutdown {
            ticks: int(n).map_err(|_| bad())?,
            dropped: int(d).map_err(|_| bad())?,
            frames: int(f).map_err(|_| bad())?,
            input_dropped: int(i).map_err(|_| bad())?,
        });
    }
    Err("no shutdown line (`pin_app: N sim ticks (D dropped), F frames, ...`)".into())
}

/// Thresholds of the checks.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Params {
    /// Wake-up tolerance on top of one tick for check a's engine part
    /// (from the press's receipt, or its timestamp when later, to the
    /// applying tick's end).
    pub tolerance_ns: u64,
    /// Cap on check a's forwarding part: `received_sdl_ns - sdl_ts_ns`, the
    /// main thread's delay from SDL's timestamp to the push into the input
    /// ring (#243; REQ-LAT-004 counts it on top of the engine bound).
    pub forwarding_bound_ns: u64,
    /// Ticks after the applying tick within which the press's coil must be
    /// energised (`coil_tick - apply_tick`, #148).
    pub coil_energise_ticks: u64,
    /// Ticks after the coil was energised within which the bat must be
    /// raised 1 degree (`move_tick - coil_tick`, #148).
    pub coil_to_move_ticks: u64,
    /// Most presented frames from the press to the frame showing it.
    pub max_frames: u64,
    /// Presses stamped this close to `run_end_ns` are excluded from check b.
    pub end_exclusion_ns: u64,
    /// The run's expected sim ticks (60 s: 60 000).
    pub expected_ticks: u64,
    /// Fewest presses a run must have.
    pub min_presses: usize,
    /// Presses the driver injected (`None`: not compared).
    pub injected_presses: Option<usize>,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            tolerance_ns: 2_000_000,
            // Over 101 CI runs (16,535 presses) the main thread's largest
            // stamped forwarding delay was 2.40 ms (p99.9 0.55 ms); the cap
            // is over four times that and
            // under a third of REQ-LAT-001's 33 ms, so a starved main thread
            // still fails (DECISIONS "#243 — Windowed check a attributes
            // forwarding delay separately (KP-114)").
            forwarding_bound_ns: 10_000_000,
            // REQ-LAT-005: the coil is energised in the applying tick
            // (DECISIONS "#148 — Check a splits into apply-to-coil and
            // coil-to-move").
            coil_energise_ticks: 0,
            // Measured max 6 ticks (1 degree raise) over 500 presses of
            // three 60 s head runs, plus 2 ticks of margin (DECISIONS "#82 —
            // Windowed latency check definitions"). The sum of the two legs
            // stays at most 8: the render thread's 11 ms late-latch lag is
            // justified by that total press-to-raise bound (#149).
            coil_to_move_ticks: 8,
            max_frames: 2,
            end_exclusion_ns: 500_000_000,
            expected_ticks: 60_000,
            min_presses: 100,
            injected_presses: None,
        }
    }
}

/// One check's outcome: failures (empty = pass) and an info line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Check {
    pub failures: Vec<String>,
    pub info: String,
}

impl Check {
    pub fn passed(&self) -> bool {
        self.failures.is_empty()
    }
}

/// The summary numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub presses: usize,
    pub stalled_presses: usize,
    pub excluded_presses: usize,
    pub late_arrivals: usize,
    /// Presses applied after their first eligible tick only because the
    /// per-tick input buffer was full (`buffer_deferred = 1`, 1 to
    /// [`MAX_BUFFER_DEFER_TICKS`] ticks), check a (#147).
    pub buffer_deferred_presses: usize,
    /// Largest total lateness `apply_tick_end_sdl_ns - sdl_ts_ns` (both
    /// parts; information).
    pub max_lateness_ns: u64,
    /// Smallest slack of check a's engine part (bound minus engine part).
    pub min_slack_ns: i64,
    /// Check a's engine part over all presses ([`engine_late_ns`]): max,
    /// p99 and p99.9 (#243).
    pub max_engine_late_ns: u64,
    /// p99 of the engine part.
    pub p99_engine_late_ns: u64,
    /// p99.9 of the engine part.
    pub p999_engine_late_ns: u64,
    /// Check a's forwarding part over all presses ([`forwarding_ns`]): max,
    /// p99 and p99.9 (#243).
    pub max_forwarding_ns: u64,
    /// p99 of the forwarding part.
    pub p99_forwarding_ns: u64,
    /// p99.9 of the forwarding part.
    pub p999_forwarding_ns: u64,
    /// `n_raw` (frames from the frame presented at or before the press),
    /// the gated count.
    pub max_frames_raw: u64,
    pub p99_frames_raw: u64,
    pub p50_photon_ms: f64,
    pub p99_photon_ms: f64,
    /// Largest `move_tick - apply_tick` (press to 1 degree of raise).
    pub max_coil_ticks: u64,
    /// Largest `coil_tick - apply_tick` (#148).
    pub max_apply_to_coil_ticks: u64,
    /// Largest `move_tick - coil_tick` (#148).
    pub max_coil_to_move_ticks: u64,
    pub max_drain_gap_ns: u64,
    pub p99_drain_gap_ns: u64,
    pub sim_ticks: u64,
    pub dropped_ticks: u64,
    pub dropped_ratio: f64,
    pub sim_to_wall: f64,
    pub frames: usize,
}

/// The four checks and the summary.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verdict {
    pub a: Check,
    pub b: Check,
    pub c: Check,
    pub d: Check,
    pub summary: Summary,
}

/// `p`-th percentile (nearest rank) of sorted `v`; 0 for an empty slice.
pub fn percentile(sorted: &[u64], p: u64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (sorted.len() as u64 * p).div_ceil(100).max(1);
    sorted[(rank - 1) as usize]
}

/// `pm`-th permille (nearest rank) of sorted `v` (999: p99.9); 0 for an
/// empty slice. `percentile_permille(v, 10 * p) == percentile(v, p)`.
pub fn percentile_permille(sorted: &[u64], pm: u64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (sorted.len() as u64)
        .saturating_mul(pm)
        .div_ceil(1000)
        .clamp(1, sorted.len() as u64);
    sorted[(rank - 1) as usize]
}

/// Check a's forwarding part of `r` (#243): `received_sdl_ns -
/// sdl_ts_ns`, saturating, the main thread's delay from SDL's timestamp to
/// the push into the input ring. 0 for a row without a receipt stamp.
pub fn forwarding_ns(r: &Row) -> u64 {
    r.received_sdl_ns.saturating_sub(r.sdl_ts_ns)
}

/// Check a's engine part of `r` (#243): `apply_tick_end_sdl_ns -
/// max(sdl_ts_ns, received_sdl_ns)`, saturating: the time from when the
/// press was both stamped and in the input ring to the applying tick's end.
/// For a row without a receipt stamp it is the whole lateness.
pub fn engine_late_ns(r: &Row) -> u64 {
    r.apply_tick_end_sdl_ns
        .saturating_sub(r.sdl_ts_ns.max(r.received_sdl_ns))
}

/// Whether `r`'s timestamp lies in its stall window
/// `[prev_drain_sdl_ns, drain_sdl_ns)` (half-open). The trace writer marks
/// `stall = 1` only for such a press, also for one delivered in a later
/// catch-up tick of the same batch (same window); the verdict checks it
/// instead of trusting the flag.
pub fn in_stall_window(r: &Row) -> bool {
    r.prev_drain_sdl_ns <= r.sdl_ts_ns && r.sdl_ts_ns < r.drain_sdl_ns
}

/// Check a's bound for `r`'s engine part ([`engine_late_ns`]; for a row
/// without a receipt stamp, its whole lateness): one tick + tolerance, plus the observed stall
/// when the row is marked as stalled and its timestamp lies in the stall
/// window ([`in_stall_window`]); a flagged press outside it gets the
/// ordinary bound.
pub fn coil_bound_ns(r: &Row, p: &Params) -> u64 {
    let stall = if r.stall && in_stall_window(r) {
        r.drain_sdl_ns.saturating_sub(r.prev_drain_sdl_ns)
    } else {
        0
    };
    TICK_NS.saturating_add(p.tolerance_ns).saturating_add(stall)
}

/// Index of the last frame presented at or before `t` (`None` when no frame
/// was).
pub fn last_frame_at_or_before(frames: &[Frame], t: u64) -> Option<u64> {
    frames
        .iter()
        .take_while(|f| f.present_ns <= t)
        .last()
        .map(|f| f.frame)
}

/// The raw count of presented frames from a press at `ts` to `frame`:
/// `frame - F0` ([`last_frame_at_or_before`]), or `frame + 1` when no frame
/// was presented at or before the press (frames 0..=frame all count).
pub fn raw_frames(frames: &[Frame], ts: u64, frame: u64) -> u64 {
    match last_frame_at_or_before(frames, ts) {
        Some(f0) => frame.saturating_sub(f0),
        None => frame.saturating_add(1),
    }
}

/// The next release of a press's input after it, as check b bounds the
/// press's hold with it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ReleaseBound {
    /// The release's `apply_tick`.
    pub tick: u64,
    /// Whether a press of the same input follows the release, in row order,
    /// in that same tick (a same-tick re-press): the release tick's snapshot
    /// then belongs to the re-press, never to the released press.
    pub re_pressed: bool,
}

impl ReleaseBound {
    /// Whether a frame drawn at `snap_tick` is inside the press's hold:
    /// `snap_tick <= tick`, or `snap_tick < tick` after a same-tick re-press
    /// (the app's join, `trace::join_trace`). `None` (no release) is
    /// unbounded.
    pub fn admits(bound: Option<Self>, snap_tick: u64) -> bool {
        match bound {
            None => true,
            Some(b) if b.re_pressed => snap_tick < b.tick,
            Some(b) => snap_tick <= b.tick,
        }
    }
}

/// For each row, the next release (`down = 0`) of the same input after it,
/// with whether the same input is pressed again after that release in the
/// release's own tick (`None` when there is no release). Rows are in
/// delivery order, so only the next press of the input after the release
/// can share its tick.
pub fn release_bounds(rows: &[Row]) -> Vec<Option<ReleaseBound>> {
    let mut out = vec![None; rows.len()];
    for (i, r) in rows.iter().enumerate() {
        out[i] = rows[i + 1..]
            .iter()
            .position(|x| !x.down && x.input == r.input)
            .map(|j| {
                let k = i + 1 + j;
                let tick = rows[k].apply_tick;
                let re_pressed = rows[k + 1..]
                    .iter()
                    .find(|x| x.down && x.input == r.input)
                    .is_some_and(|x| x.apply_tick == tick);
                ReleaseBound { tick, re_pressed }
            });
    }
    out
}

/// For each row, the `apply_tick` of the next release (`down = 0`) of the
/// same input after it (`None` when there is none): [`release_bounds`]
/// without the re-press flag.
pub fn release_ticks(rows: &[Row]) -> Vec<Option<u64>> {
    release_bounds(rows)
        .into_iter()
        .map(|b| b.map(|b| b.tick))
        .collect()
}

/// The first frame whose snapshot tick is at or after `move_tick` and
/// inside the press's hold ([`ReleaseBound::admits`]: up to and including
/// the release tick, excluding it after a same-tick re-press; unbounded
/// without a release): the first candidate for the frame that showed the
/// bat raised while the key was held (the app takes the first candidate
/// whose snapshot shows the bat raised; the angles are not in the file, so
/// the verdict checks the app's choice is a candidate at or after this
/// one).
pub fn frame_showing(
    frames: &[Frame],
    move_tick: u64,
    release: Option<ReleaseBound>,
) -> Option<&Frame> {
    frames
        .iter()
        .find(|f| f.snap_tick >= move_tick && ReleaseBound::admits(release, f.snap_tick))
}

/// Without trace overflows the event table must number its rows `0, 1,
/// 2, ...` in order (`event_seq`, REQ-LAT-003): the first row whose id
/// differs from its position is reported, as a missing id when the row's id
/// is larger (rows were lost before it) and as an unexpected id otherwise
/// (a duplicate or out-of-order row). `None` when the numbering is
/// contiguous, also for an empty table.
pub fn event_seq_gap(rows: &[Row]) -> Option<String> {
    let (i, r) = rows
        .iter()
        .enumerate()
        .find(|&(i, r)| u64::try_from(i).ok() != Some(r.seq))?;
    // `i < rows.len()`, so it fits a u64 on every supported target.
    let want = i as u64;
    Some(if r.seq > want {
        format!(
            "event_seq {want} missing (row {i} has event_seq {}): an event row was lost with no \
             overflow reported",
            r.seq
        )
    } else {
        format!(
            "unexpected event_seq {} at row {i} (expected {want}): a duplicate or out-of-order \
             event row",
            r.seq
        )
    })
}

/// `" (re-pressed in that tick)"` for a release followed by a same-tick
/// re-press, else empty: check b's failure text.
fn re_pressed_note(release: Option<ReleaseBound>) -> &'static str {
    if release.is_some_and(|b| b.re_pressed) {
        " (re-pressed in that tick)"
    } else {
        ""
    }
}

const MAX_LISTED: usize = 10;

fn fail(c: &mut Check, msg: String) {
    if c.failures.len() < MAX_LISTED {
        c.failures.push(msg);
    } else if c.failures.len() == MAX_LISTED {
        c.failures.push("... (more failures not listed)".into());
    }
}

/// Check a's first-eligible-tick rule for the press `r` (tagged `tag`; see
/// the module documentation): fails a press applied after its first
/// eligible tick unless only full per-tick input buffers deferred it, an
/// inconsistent `buffer_deferred` row, and a first eligible tick after the
/// applying tick; counts the accepted buffer-deferred presses.
fn first_eligible(a: &mut Check, s: &mut Summary, r: &Row, tag: &str) {
    let (first, apply) = (r.first_eligible_tick, r.apply_tick);
    if first > apply {
        fail(
            a,
            format!(
                "{tag}: first eligible tick {first} is after the applying tick {apply} \
                 (inconsistent trace)"
            ),
        );
        return;
    }
    let wait = apply - first;
    match (r.buffer_deferred, wait) {
        (false, 0) => {}
        (false, _) => fail(
            a,
            format!(
                "{tag}: received at {} ns, applied in tick {apply}, after its first eligible tick \
                 {first} (the first executed tick drained at or after its receipt whose end was not \
                 before its timestamp); not deferred by a full input buffer",
                r.received_sdl_ns
            ),
        ),
        (true, 1..=MAX_BUFFER_DEFER_TICKS) => s.buffer_deferred_presses += 1,
        (true, _) => fail(
            a,
            format!(
                "{tag}: marked buffer-deferred but applied in tick {apply}, {wait} ticks after \
                 its first eligible tick {first} (1 to {MAX_BUFFER_DEFER_TICKS} possible with a \
                 1,024-event input ring)"
            ),
        ),
    }
}

/// The end-of-run tail of check a: a press applied this close to
/// `run_end_ns` may have had no time to energise its coil or move its bat
/// (`coil_energise_ticks + coil_to_move_ticks + 2` ticks).
pub fn tail_ns(p: &Params) -> u64 {
    p.coil_energise_ticks
        .saturating_add(p.coil_to_move_ticks)
        .saturating_add(2)
        .saturating_mul(TICK_NS)
}

/// Check a's two coil legs for the press `r` (#148; module documentation):
/// apply to coil (`coil_tick - apply_tick <= coil_energise_ticks`) and coil
/// to move (`move_tick - coil_tick <= coil_to_move_ticks`), with the
/// end-of-run tail ([`tail_ns`]) for a missing `coil_tick` or `move_tick`.
/// Records the summary maxima.
fn coil_legs(
    a: &mut Check,
    s: &mut Summary,
    r: &Row,
    p: &Params,
    tag: &str,
    after_end: bool,
    run_end: u64,
) {
    let apply = r.apply_tick;
    if let Some(m) = r.move_tick {
        s.max_coil_ticks = s.max_coil_ticks.max(m.saturating_sub(apply));
    }
    // Only a press applied right before the run ended may have had no time
    // to energise its coil or move its bat.
    let excused = !after_end && run_end.saturating_sub(r.apply_tick_end_sdl_ns) <= tail_ns(p);
    let Some(c) = r.coil_tick else {
        if !excused {
            fail(
                a,
                format!(
                    "{tag}: the coil was never energised after the press was applied (applying \
                     tick {apply}, coil_tick none, move_tick {:?})",
                    r.move_tick
                ),
            );
        }
        return;
    };
    // (i) Apply to coil.
    if c < apply {
        fail(
            a,
            format!(
                "{tag}: coil_tick {c} is before the applying tick {apply} (inconsistent trace)"
            ),
        );
        return;
    }
    let to_coil = c - apply;
    s.max_apply_to_coil_ticks = s.max_apply_to_coil_ticks.max(to_coil);
    if to_coil > p.coil_energise_ticks {
        fail(
            a,
            format!(
                "{tag}: apply to coil: applied in tick {apply} but the coil was first energised \
                 in coil_tick {c} ({to_coil} ticks later; at most {} allowed)",
                p.coil_energise_ticks
            ),
        );
    }
    // (ii) Coil to move.
    let Some(m) = r.move_tick else {
        if !excused {
            fail(
                a,
                format!(
                    "{tag}: the bat never moved after the press was applied (its coil was \
                     energised in coil_tick {c}, applying tick {apply})"
                ),
            );
        }
        return;
    };
    if m < c {
        fail(
            a,
            format!(
                "{tag}: the bat was raised 1 degree in tick {m}, before its coil was energised \
                 in coil_tick {c} (applying tick {apply}; inconsistent trace)"
            ),
        );
        return;
    }
    let to_move = m - c;
    s.max_coil_to_move_ticks = s.max_coil_to_move_ticks.max(to_move);
    if to_move > p.coil_to_move_ticks {
        fail(
            a,
            format!(
                "{tag}: coil to move: coil energised in coil_tick {c} (applying tick {apply}) but \
                 the bat was first raised 1 degree in tick {m} ({to_move} ticks later; at most {} \
                 allowed)",
                p.coil_to_move_ticks
            ),
        );
    }
}

/// Evaluates a parsed trace and shutdown counters.
pub fn evaluate(trace: &Trace, shutdown: &Shutdown, p: &Params) -> Verdict {
    let mut v = Verdict::default();
    let s = &mut v.summary;
    s.frames = trace.frames.len();
    let releases = release_bounds(&trace.rows);
    let presses: Vec<(&Row, Option<ReleaseBound>)> = trace
        .rows
        .iter()
        .zip(releases)
        .filter(|(r, _)| r.is_flipper_press())
        .collect();
    s.presses = presses.len();
    s.min_slack_ns = i64::MAX;
    let run_end = trace.run_end_ns;
    let mut raw = Vec::new();
    let mut photon = Vec::new();
    // Check a's two lateness parts per press (#243), for the distribution.
    let mut engine: Vec<u64> = Vec::with_capacity(presses.len());
    let mut forwarding: Vec<u64> = Vec::with_capacity(presses.len());
    let mut gaps: Vec<u64> = trace
        .rows
        .iter()
        .filter(|r| !r.stall)
        .map(|r| r.drain_sdl_ns.saturating_sub(r.prev_drain_sdl_ns))
        .collect();
    gaps.sort_unstable();
    s.max_drain_gap_ns = gaps.last().copied().unwrap_or(0);
    s.p99_drain_gap_ns = percentile(&gaps, 99);
    for &(r, release) in &presses {
        let tag = format!("press #{} ({} at {} ns)", r.seq, r.input, r.sdl_ts_ns);
        // The run-end marker is read after the last pump polled SDL, so
        // every delivered press is stamped at or before it. A press stamped
        // after it means the marker contradicts the app's own order: the
        // row fails check d and gets neither end-of-run exception (the
        // check-a tail excuse, the check-b end exclusion).
        let after_end = r.sdl_ts_ns > run_end;
        if after_end {
            fail(
                &mut v.d,
                format!(
                    "{tag}: stamped after the run-end marker {run_end} ns (the marker predates a \
                     delivered press; no end-of-run exception applies)"
                ),
            );
        }
        // a. Key to coil.
        if r.stall {
            s.stalled_presses += 1;
        }
        if r.prev_tick_end_sdl_ns >= r.sdl_ts_ns {
            s.late_arrivals += 1;
        }
        first_eligible(&mut v.a, s, r, &tag);
        let bound = coil_bound_ns(r, p);
        // A press marked as stalled must lie in the stall window; one that
        // does not fails here once (with its timing against the ordinary
        // bound) and its timing failures below are not listed again.
        let bad_stall = r.stall && !in_stall_window(r);
        if bad_stall {
            fail(
                &mut v.a,
                format!(
                    "{tag}: marked as stalled but its timestamp is outside the stall window \
                     [{}, {}) ns; no stall allowance (applied in tick {} ending at {} ns, \
                     bound {bound} ns)",
                    r.prev_drain_sdl_ns, r.drain_sdl_ns, r.apply_tick, r.apply_tick_end_sdl_ns
                ),
            );
        }
        // The forwarding part (#243): the main thread's delay from SDL's
        // timestamp to the push into the input ring, capped on its own.
        let fwd = forwarding_ns(r);
        forwarding.push(fwd);
        if fwd > p.forwarding_bound_ns {
            fail(
                &mut v.a,
                format!(
                    "{tag}: forwarding delay {fwd} ns from its timestamp to the input ring \
                     (received at {} ns), cap {} ns: the main thread forwarded it late",
                    r.received_sdl_ns, p.forwarding_bound_ns
                ),
            );
        }
        if r.apply_tick_end_sdl_ns < r.sdl_ts_ns {
            engine.push(0);
            if !bad_stall {
                fail(
                    &mut v.a,
                    format!(
                        "{tag}: applied in tick {} ending at {} ns, before its timestamp",
                        r.apply_tick, r.apply_tick_end_sdl_ns
                    ),
                );
            }
        } else {
            let late = r.apply_tick_end_sdl_ns - r.sdl_ts_ns;
            s.max_lateness_ns = s.max_lateness_ns.max(late);
            // The engine part (#243): from the later of the timestamp and
            // the receipt to the applying tick's end, held to the bound.
            let eng = engine_late_ns(r);
            engine.push(eng);
            let slack = i128::from(bound) - i128::from(eng);
            s.min_slack_ns = s
                .min_slack_ns
                .min(i64::try_from(slack).unwrap_or(if slack < 0 { i64::MIN } else { i64::MAX }));
            if eng > bound && !bad_stall {
                fail(
                    &mut v.a,
                    format!(
                        "{tag}: applied {eng} ns after receipt (tick {}), bound {bound} ns \
                         (stall {}; {late} ns after its timestamp, received {fwd} ns after it)",
                        r.apply_tick,
                        u8::from(r.stall)
                    ),
                );
            }
        }
        coil_legs(&mut v.a, s, r, p, &tag, after_end, run_end);
        // b. Key to photon in frames.
        if !after_end && run_end - r.sdl_ts_ns < p.end_exclusion_ns {
            s.excluded_presses += 1;
            continue;
        }
        let Some(m) = r.move_tick else {
            fail(&mut v.b, format!("{tag}: the bat never moved"));
            continue;
        };
        // The app picks the frame: the first candidate whose snapshot shows
        // the bat raised (the angles are not in the file). Checked here:
        // the frame exists, matches its frame-table row, is a candidate
        // (snapshot tick in `[move_tick, release_tick]`) and is not before
        // the first candidate.
        let Some(fi) = r.frame else {
            fail(
                &mut v.b,
                format!(
                    "{tag}: no presented frame showed the bat raised while held (move tick {m}, \
                     release tick {:?}{})",
                    release.map(|b| b.tick),
                    re_pressed_note(release)
                ),
            );
            continue;
        };
        let Some(f) = trace.frames.iter().find(|f| f.frame == fi) else {
            fail(
                &mut v.b,
                format!("{tag}: trace says frame {fi}, the frame table has none"),
            );
            continue;
        };
        if r.frame_snap_tick != Some(f.snap_tick) || r.present_ns != Some(f.present_ns) {
            fail(
                &mut v.b,
                format!(
                    "{tag}: trace says frame {fi} drew tick {:?} at {:?}, the frame table says \
                     tick {} at {}",
                    r.frame_snap_tick, r.present_ns, f.snap_tick, f.present_ns
                ),
            );
        }
        let first = frame_showing(&trace.frames, m, release).map(|c| c.frame);
        if f.snap_tick < m
            || !ReleaseBound::admits(release, f.snap_tick)
            || first.is_none_or(|c| fi < c)
        {
            fail(
                &mut v.b,
                format!(
                    "{tag}: trace says frame {fi} (snapshot tick {}), not a frame drawn while \
                     held at or after the move (move tick {m}, release tick {:?}{}, first \
                     candidate {first:?})",
                    f.snap_tick,
                    release.map(|b| b.tick),
                    re_pressed_note(release)
                ),
            );
        }
        // A frame cannot show a press it was presented before; counting it
        // would record a zero-latency photon sample. Equal times pass.
        if f.present_ns < r.sdl_ts_ns {
            fail(
                &mut v.b,
                format!(
                    "{tag}: trace says frame {fi} (snapshot tick {}) showed the press, but it \
                     was presented at {} ns, before the press's timestamp {} ns",
                    f.snap_tick, f.present_ns, r.sdl_ts_ns
                ),
            );
            continue;
        }
        // Nor can it show a snapshot of input the sim had not drained yet:
        // `drain_sdl_ns` is the applying tick's drain (a stall's end for a
        // stalled row, which is at or before it), and the snapshot the frame
        // drew was published after that. Equal times pass.
        if f.present_ns < r.drain_sdl_ns {
            fail(
                &mut v.b,
                format!(
                    "{tag}: trace says frame {fi} (snapshot tick {}) showed the press, but it \
                     was presented at {} ns, before the sim drained the press (drained at {} \
                     ns)",
                    f.snap_tick, f.present_ns, r.drain_sdl_ns
                ),
            );
            continue;
        }
        // The gate is the raw count from the press (#149): no allowance.
        let n_raw = raw_frames(&trace.frames, r.sdl_ts_ns, f.frame);
        if r.frames_to_photon != Some(n_raw) {
            fail(
                &mut v.b,
                format!(
                    "{tag}: trace says frames_to_photon {:?}, the frame table says {n_raw}",
                    r.frames_to_photon
                ),
            );
        }
        if n_raw > p.max_frames {
            fail(
                &mut v.b,
                format!(
                    "{tag}: bat raised in tick {m}, first shown by frame {} = {n_raw} presented \
                     frames after the press (at most {})",
                    f.frame, p.max_frames
                ),
            );
        }
        raw.push(n_raw);
        photon.push(f.present_ns.saturating_sub(r.sdl_ts_ns));
    }
    if raw.is_empty() && s.presses > s.excluded_presses {
        fail(&mut v.b, "no press could be checked".into());
    } else if raw.is_empty() && s.presses > 0 {
        fail(
            &mut v.b,
            "every press fell in the final window (no frames?)".into(),
        );
    }
    if s.min_slack_ns == i64::MAX {
        s.min_slack_ns = 0;
    }
    raw.sort_unstable();
    photon.sort_unstable();
    engine.sort_unstable();
    forwarding.sort_unstable();
    s.max_engine_late_ns = engine.last().copied().unwrap_or(0);
    s.p99_engine_late_ns = percentile_permille(&engine, 990);
    s.p999_engine_late_ns = percentile_permille(&engine, 999);
    s.max_forwarding_ns = forwarding.last().copied().unwrap_or(0);
    s.p99_forwarding_ns = percentile_permille(&forwarding, 990);
    s.p999_forwarding_ns = percentile_permille(&forwarding, 999);
    s.max_frames_raw = raw.last().copied().unwrap_or(0);
    s.p99_frames_raw = percentile(&raw, 99);
    s.p50_photon_ms = percentile(&photon, 50) as f64 / 1e6;
    s.p99_photon_ms = percentile(&photon, 99) as f64 / 1e6;
    v.a.info = format!(
        "{} presses, {} stalled, {} arrived after their tick ran; max lateness {} ns, min slack {} \
         ns, max coil delay {} ticks (apply to coil max {} of {}, coil to move max {} of {})\n    \
         {} buffer-deferred presses (applied 1 to {} ticks after their first eligible tick \
         because the per-tick input buffer was full)\n    \
         lateness after receipt (engine, bound {} ns + stall) max {} p99 {} p99.9 {} ns; \
         forwarding delay (receipt - timestamp, cap {} ns) max {} p99 {} p99.9 {} ns",
        s.presses,
        s.stalled_presses,
        s.late_arrivals,
        s.max_lateness_ns,
        s.min_slack_ns,
        s.max_coil_ticks,
        s.max_apply_to_coil_ticks,
        p.coil_energise_ticks,
        s.max_coil_to_move_ticks,
        p.coil_to_move_ticks,
        s.buffer_deferred_presses,
        MAX_BUFFER_DEFER_TICKS,
        TICK_NS.saturating_add(p.tolerance_ns),
        s.max_engine_late_ns,
        s.p99_engine_late_ns,
        s.p999_engine_late_ns,
        p.forwarding_bound_ns,
        s.max_forwarding_ns,
        s.p99_forwarding_ns,
        s.p999_forwarding_ns
    );
    v.b.info = format!(
        "{} checked, {} excluded (final {} ms before run end); frames raw max {} p99 {}; key to \
         photon p50 {:.1} ms p99 {:.1} ms (information)",
        raw.len(),
        s.excluded_presses,
        p.end_exclusion_ns / 1_000_000,
        s.max_frames_raw,
        s.p99_frames_raw,
        s.p50_photon_ms,
        s.p99_photon_ms
    );
    // c. Real time.
    s.sim_ticks = shutdown.ticks;
    s.dropped_ticks = shutdown.dropped;
    // u128: counters parsed from untrusted output never overflow or wrap.
    let total = u128::from(shutdown.ticks) + u128::from(shutdown.dropped);
    s.dropped_ratio = if total == 0 {
        0.0
    } else {
        shutdown.dropped as f64 / total as f64
    };
    s.sim_to_wall = if total == 0 {
        0.0
    } else {
        shutdown.ticks as f64 / total as f64
    };
    if u128::from(shutdown.dropped) * 1000 > total {
        fail(
            &mut v.c,
            format!(
                "{} of {} ticks dropped ({:.4} %), more than 0.1 %",
                shutdown.dropped,
                total,
                s.dropped_ratio * 100.0
            ),
        );
    }
    if u128::from(shutdown.ticks.abs_diff(p.expected_ticks)) * 100 > u128::from(p.expected_ticks) {
        fail(
            &mut v.c,
            format!(
                "{} sim ticks, not within 1 % of {}",
                shutdown.ticks, p.expected_ticks
            ),
        );
    }
    v.c.info = format!(
        "{} sim ticks, {} dropped ({:.4} %), simulated/wall {:.5}",
        shutdown.ticks,
        shutdown.dropped,
        s.dropped_ratio * 100.0,
        s.sim_to_wall
    );
    // d. Completeness.
    if trace.overflows > 0 {
        fail(
            &mut v.d,
            format!("{} trace rows lost to overflows", trace.overflows),
        );
    } else if let Some(msg) = event_seq_gap(&trace.rows) {
        // Without overflows every event row is present: a gap is a lost row.
        fail(&mut v.d, msg);
    }
    if trace.overflows == 0 && u64::try_from(trace.frames.len()).ok() != Some(shutdown.frames) {
        // Valid for the windowed run only: it drives one playfield surface,
        // so the shutdown line's `F frames` (render-loop iterations that
        // presented any surface) counts exactly the playfield presents the
        // frame table records. A multi-surface run would count more. With
        // overflows the lost rows are already reported above.
        fail(
            &mut v.d,
            format!(
                "{} frame rows in the trace, but the shutdown line reports {} frames: frame rows \
                 missing or extra",
                trace.frames.len(),
                shutdown.frames
            ),
        );
    }
    if s.presses < p.min_presses {
        fail(
            &mut v.d,
            format!(
                "{} presses traced, at least {} needed",
                s.presses, p.min_presses
            ),
        );
    }
    if shutdown.input_dropped > 0 {
        fail(
            &mut v.d,
            format!(
                "{} input events dropped by the main thread (each a missing trace row)",
                shutdown.input_dropped
            ),
        );
    }
    if let Some(n) = p.injected_presses
        && n != s.presses
    {
        fail(
            &mut v.d,
            format!("{n} presses injected but {} traced", s.presses),
        );
    }
    v.d.info = format!(
        "{} presses traced (injected {:?}), {} frames, {} overflows, {} input events dropped",
        s.presses, p.injected_presses, s.frames, trace.overflows, shutdown.input_dropped
    );
    v
}

/// The overall summary text: `report` unchanged when the app exited
/// successfully (`exit_failure` is `None`); otherwise the report's own
/// verdict lines are kept as `measurements verdict: …` and the overall line
/// is `verdict: FAIL (app exit status <status>)`, so the artifact and the
/// job agree.
pub fn overall_report(report: &str, exit_failure: Option<&str>) -> String {
    let Some(status) = exit_failure else {
        return report.to_owned();
    };
    let mut out = String::with_capacity(report.len() + 64);
    for line in report.lines() {
        if line.starts_with("verdict: ") {
            out.push_str("measurements ");
        }
        out.push_str(line);
        out.push('\n');
    }
    let _ = writeln!(out, "verdict: FAIL (app exit status {status})");
    out
}

/// Parses both inputs and evaluates them.
///
/// # Errors
/// A trace or shutdown line that does not parse.
pub fn evaluate_text(trace: &str, stderr: &str, p: &Params) -> Result<Verdict, String> {
    Ok(evaluate(&parse_trace(trace)?, &parse_shutdown(stderr)?, p))
}

impl Verdict {
    /// Every check passed.
    pub fn passed(&self) -> bool {
        self.a.passed() && self.b.passed() && self.c.passed() && self.d.passed()
    }

    /// Names of the failed checks.
    pub fn failed_checks(&self) -> Vec<&'static str> {
        [
            ("a", &self.a),
            ("b", &self.b),
            ("c", &self.c),
            ("d", &self.d),
        ]
        .into_iter()
        .filter(|(_, c)| !c.passed())
        .map(|(n, _)| n)
        .collect()
    }

    /// The per-check verdicts and the summary table.
    pub fn report(&self) -> String {
        let mut out = String::new();
        for (name, title, c) in [
            ("a", "key to coil (REQ-LAT-004)", &self.a),
            ("b", "key to photon in frames (REQ-LAT-001)", &self.b),
            ("c", "real time (REQ-LAT-002)", &self.c),
            ("d", "trace complete", &self.d),
        ] {
            let _ = writeln!(
                out,
                "check {name} {title}: {} — {}",
                if c.passed() { "PASS" } else { "FAIL" },
                c.info
            );
            for f in &c.failures {
                let _ = writeln!(out, "    {f}");
            }
        }
        let s = &self.summary;
        let rows: [(&str, String); 17] = [
            ("presses", s.presses.to_string()),
            ("stalled presses", s.stalled_presses.to_string()),
            (
                "buffer_deferred_presses (check a, full per-tick input buffer)",
                s.buffer_deferred_presses.to_string(),
            ),
            (
                "excluded presses (final 500 ms before run end)",
                s.excluded_presses.to_string(),
            ),
            (
                "frames_to_photon max / p99 (raw, gated)",
                format!("{} / {}", s.max_frames_raw, s.p99_frames_raw),
            ),
            (
                "max apply lateness (ns, total)",
                s.max_lateness_ns.to_string(),
            ),
            (
                "min apply slack (ns, after receipt)",
                s.min_slack_ns.to_string(),
            ),
            (
                "check a lateness after receipt max / p99 / p99.9 (ns, engine)",
                format!(
                    "{} / {} / {}",
                    s.max_engine_late_ns, s.p99_engine_late_ns, s.p999_engine_late_ns
                ),
            ),
            (
                "check a forwarding delay max / p99 / p99.9 (ns, receipt - timestamp)",
                format!(
                    "{} / {} / {}",
                    s.max_forwarding_ns, s.p99_forwarding_ns, s.p999_forwarding_ns
                ),
            ),
            ("max coil delay (ticks)", s.max_coil_ticks.to_string()),
            (
                "max apply to coil (ticks, coil_tick - apply_tick)",
                s.max_apply_to_coil_ticks.to_string(),
            ),
            (
                "max coil to move (ticks, move_tick - coil_tick)",
                s.max_coil_to_move_ticks.to_string(),
            ),
            (
                "drain gap max / p99 (ns, not stalled)",
                format!("{} / {}", s.max_drain_gap_ns, s.p99_drain_gap_ns),
            ),
            (
                "key to photon p50 / p99 (ms, info)",
                format!("{:.1} / {:.1}", s.p50_photon_ms, s.p99_photon_ms),
            ),
            (
                "sim ticks / dropped",
                format!("{} / {}", s.sim_ticks, s.dropped_ticks),
            ),
            ("dropped ratio", format!("{:.5} %", s.dropped_ratio * 100.0)),
            ("simulated / wall", format!("{:.5}", s.sim_to_wall)),
        ];
        let _ = writeln!(out, "| metric | value |\n|---|---|");
        for (k, val) in rows {
            let _ = writeln!(out, "| {k} | {val} |");
        }
        let _ = writeln!(out, "| frames presented | {} |", s.frames);
        let _ = writeln!(
            out,
            "verdict: {}",
            if self.passed() {
                "PASS".to_owned()
            } else {
                format!("FAIL (checks {})", self.failed_checks().join(", "))
            }
        );
        out
    }
}

#[cfg(test)]
mod tests {
    //! Check b gates the raw count only (#149, REQ-LAT-001).
    use super::*;
    use proptest::prelude::*;

    const MS: u64 = 1_000_000;

    /// Frames presented every 125 ms from 125 ms (lavapipe's pace), frame
    /// `i` drawing snapshot tick `snaps[i]`.
    fn frames(snaps: &[u64]) -> Vec<Frame> {
        snaps
            .iter()
            .enumerate()
            .map(|(i, &snap_tick)| Frame {
                frame: i as u64,
                snap_tick,
                present_ns: (i as u64 + 1) * 125 * MS,
            })
            .collect()
    }

    /// One left-flipper press at `ts`, applied in the tick ending 0.5 ms
    /// later (tick index = that end in ms), its coil energised in that tick
    /// (#148), raised 5 ticks after it, shown by `frame` (with the trace's
    /// `frames_to_photon` `ftp`).
    fn press(ts: u64, frame: &Frame, ftp: u64) -> Row {
        let apply_end = ts + MS / 2;
        let apply_tick = apply_end / MS;
        Row {
            // Event 0: a one-row trace is numbered from 0 (check d's
            // `event_seq` continuity, gate review round 14).
            seq: 0,
            input: "left_flipper".into(),
            down: true,
            sdl_ts_ns: ts,
            apply_tick,
            apply_tick_end_sdl_ns: apply_end,
            prev_tick_end_sdl_ns: apply_end - MS,
            drain_sdl_ns: apply_end - MS / 4,
            prev_drain_sdl_ns: apply_end - MS - MS / 4,
            dropped_ticks_at_apply: 0,
            stall: false,
            received_sdl_ns: ts,
            first_eligible_tick: apply_tick,
            buffer_deferred: false,
            move_tick: Some(apply_tick + 5),
            frame: Some(frame.frame),
            frame_snap_tick: Some(frame.snap_tick),
            present_ns: Some(frame.present_ns),
            frames_to_photon: Some(ftp),
            coil_tick: Some(apply_tick),
        }
    }

    fn verdict(frames: Vec<Frame>, row: Row) -> Verdict {
        let trace = Trace {
            rows: vec![row],
            frames,
            overflows: 0,
            run_end_ns: 60_000 * MS,
        };
        // `F frames` equals the frame table's rows: check d compares them
        // (gate 163 round 13; third merge of main).
        let shutdown = Shutdown {
            ticks: 60_000,
            dropped: 0,
            frames: trace.frames.len() as u64,
            input_dropped: 0,
        };
        let p = Params {
            min_presses: 1,
            ..Params::default()
        };
        evaluate(&trace, &shutdown, &p)
    }

    /// REQ-LAT-001: a press 0.5 ms before frame 1 presents (frame 1 is in
    /// flight, `F0` = frame 0); with the late latch frame 2 drew tick 260,
    /// after the bat moved (tick 255): `n_raw` = 2 passes.
    #[test]
    fn req_lat_001_check_b_raw_count_two_passes() {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let v = verdict(fr.clone(), press(ts, &fr[2], 2));
        assert!(v.a.passed(), "{:?}", v.a);
        assert!(v.b.passed(), "{:?}", v.b);
        assert_eq!(v.summary.max_frames_raw, 2);
        assert_eq!(v.summary.p99_frames_raw, 2);
    }

    /// REQ-LAT-001 (#149 removes the in-flight allowance): the same press,
    /// but frame 2 drew tick 250 (read when frame 1's present returned,
    /// before the move), so frame 3 is the first to show it: `n_raw` = 3
    /// fails, although the frame in flight at the press (frame 1) presented
    /// 0.5 ms after it, inside the old coil-deadline window
    /// (`sdl_ts_ns + bound_a + coil_ticks`) that used to allow one frame.
    #[test]
    fn req_lat_001_check_b_raw_count_three_fails_even_with_in_flight_frame_in_window() {
        let fr = frames(&[100, 225, 250, 380]);
        let ts = 250 * MS - MS / 2;
        let row = press(ts, &fr[3], 3);
        let in_flight = fr.iter().find(|f| f.present_ns > ts).unwrap();
        let p = Params::default();
        assert!(
            in_flight.present_ns
                <= ts
                    + coil_bound_ns(&row, &p)
                    + (p.coil_energise_ticks + p.coil_to_move_ticks) * TICK_NS
        );
        let v = verdict(fr, row);
        assert!(v.a.passed(), "{:?}", v.a);
        assert!(!v.b.passed());
        assert_eq!(v.b.failures.len(), 1, "{:?}", v.b);
        assert!(
            v.b.failures[0].contains("3 presented frames after the press (at most 2)"),
            "{:?}",
            v.b
        );
        assert_eq!(v.summary.max_frames_raw, 3);
        assert_eq!(v.failed_checks(), vec!["b"]);
    }

    /// REQ-LAT-001: a press before the first presented frame counts from
    /// frame index 0 (`n_raw = frame + 1`): frame 1 gives 2 (pass), frame
    /// 2 gives 3 (fail).
    #[test]
    fn req_lat_001_check_b_press_before_first_frame_counts_frame_plus_one() {
        let ts = 10 * MS;
        let fr = frames(&[5, 130, 255]);
        assert_eq!(raw_frames(&fr, ts, 1), 2);
        let v = verdict(fr.clone(), press(ts, &fr[1], 2));
        assert!(v.b.passed(), "{:?}", v.b);
        assert_eq!(v.summary.max_frames_raw, 2);
        // Frame 1 drew a tick before the move: frame 2 is the first.
        let fr = frames(&[5, 12, 255]);
        let v = verdict(fr.clone(), press(ts, &fr[2], 3));
        assert!(!v.b.passed());
        assert_eq!(v.summary.max_frames_raw, 3);
    }

    /// REQ-LAT-001: the trace's `frames_to_photon` is still recomputed from
    /// the frame table and a mismatch fails.
    #[test]
    fn req_lat_001_check_b_frames_to_photon_mismatch_fails() {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let v = verdict(fr.clone(), press(ts, &fr[2], 1));
        assert!(!v.b.passed());
        assert!(
            v.b.failures[0].contains("frames_to_photon Some(1)"),
            "{:?}",
            v.b
        );
    }

    /// REQ-LAT-001: the summary and check b's info line name the raw max
    /// and p99 only; no in-flight shifted or adjusted counts remain.
    #[test]
    fn req_lat_001_summary_reports_the_raw_count_only() {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let v = verdict(fr.clone(), press(ts, &fr[2], 2));
        let report = v.report();
        assert!(report.contains("frames raw max 2 p99 2"), "{report}");
        assert!(
            report.contains("| frames_to_photon max / p99 (raw, gated) | 2 / 2 |"),
            "{report}"
        );
        for word in ["in-flight", "in flight", "shifted", "adjusted", "allowance"] {
            assert!(!report.contains(word), "{word} in {report}");
        }
    }

    /// The trace text of `t` (format version 1, as the app writes it).
    fn csv(t: &Trace) -> String {
        let o = |v: Option<u64>| v.map_or_else(String::new, |v| v.to_string());
        let mut s = format!("{EVENT_HEADER}\n");
        for r in &t.rows {
            let _ = writeln!(
                s,
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                r.seq,
                r.input,
                u8::from(r.down),
                r.sdl_ts_ns,
                r.apply_tick,
                r.apply_tick_end_sdl_ns,
                r.prev_tick_end_sdl_ns,
                r.drain_sdl_ns,
                r.prev_drain_sdl_ns,
                r.dropped_ticks_at_apply,
                u8::from(r.stall),
                o(r.move_tick),
                o(r.frame),
                o(r.frame_snap_tick),
                o(r.present_ns),
                o(r.frames_to_photon),
                r.received_sdl_ns,
                r.first_eligible_tick,
                u8::from(r.buffer_deferred),
                o(r.coil_tick),
            );
        }
        let _ = writeln!(s, "\n{FRAME_HEADER}");
        for f in &t.frames {
            let _ = writeln!(s, "{},{},{}", f.frame, f.snap_tick, f.present_ns);
        }
        let _ = writeln!(
            s,
            "{OVERFLOW_PREFIX} input={} move=0 frame=0 pending=0\n{RUN_END_PREFIX}{}",
            t.overflows, t.run_end_ns
        );
        s
    }

    /// Check a's verdict of `row` through the parsed text path as well:
    /// both must agree.
    fn check_a_both_ways(fr: &[Frame], row: Row) -> Check {
        let v = verdict(fr.to_vec(), row.clone());
        let trace = Trace {
            rows: vec![row],
            frames: fr.to_vec(),
            overflows: 0,
            run_end_ns: 60_000 * MS,
        };
        let stderr = format!(
            "pin_app: 60000 sim ticks (0 dropped), {} frames, input dropped 0\n",
            fr.len()
        );
        let p = Params {
            min_presses: 1,
            ..Params::default()
        };
        let text = evaluate_text(&csv(&trace), &stderr, &p).unwrap();
        assert_eq!(text, v, "the text path agrees");
        v.a
    }

    /// `row` moved one tick later (applied, drained and moved in the next
    /// executed tick).
    fn one_tick_later(mut r: Row) -> Row {
        r.apply_tick += 1;
        r.apply_tick_end_sdl_ns += MS;
        r.prev_tick_end_sdl_ns += MS;
        r.drain_sdl_ns += MS;
        r.prev_drain_sdl_ns += MS;
        r.move_tick = r.move_tick.map(|m| m + 1);
        r.coil_tick = r.coil_tick.map(|c| c + 1);
        r
    }

    /// REQ-LAT-004 (#147): a press already in the ring (received before the
    /// drain of its first eligible tick, whose end is after its timestamp)
    /// but applied one tick later fails check a, naming the press, the
    /// first eligible tick and the applying tick; also on the CSV text.
    #[test]
    fn req_lat_004_check_a_skipped_in_ring_press_fails() {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let base = press(ts, &fr[2], 2);
        let first = base.apply_tick;
        let mut row = one_tick_later(base.clone());
        row.first_eligible_tick = first;
        row.received_sdl_ns = base.drain_sdl_ns - MS / 10;
        assert!(row.received_sdl_ns <= base.drain_sdl_ns && base.apply_tick_end_sdl_ns >= ts);
        // On time for the lateness bound: only the new rule fails it.
        assert!(row.apply_tick_end_sdl_ns - ts <= coil_bound_ns(&row, &Params::default()));
        let a = check_a_both_ways(&fr, row.clone());
        assert!(!a.passed());
        assert_eq!(a.failures.len(), 1, "{a:?}");
        let f = &a.failures[0];
        assert!(
            f.contains("first eligible tick")
                && f.contains("press #0")
                && f.contains(&format!("first eligible tick {first}"))
                && f.contains(&format!("applied in tick {}", first + 1)),
            "{f}"
        );
        // The same press applied in its first eligible tick passes.
        let mut ok = row;
        ok.first_eligible_tick = ok.apply_tick;
        assert!(check_a_both_ways(&fr, ok).passed());
    }

    /// REQ-LAT-004 (#147): a genuine late arrival (received after the drain
    /// of the tick that would have taken it, so its first eligible tick is
    /// the next one, which applied it) passes, also on the CSV text, and is
    /// counted as a late arrival.
    #[test]
    fn req_lat_004_check_a_late_arrival_passes() {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let base = press(ts, &fr[2], 2);
        let mut row = one_tick_later(base.clone());
        row.received_sdl_ns = base.drain_sdl_ns + MS / 10;
        row.first_eligible_tick = row.apply_tick;
        let a = check_a_both_ways(&fr, row.clone());
        assert!(a.passed(), "{a:?}");
        let v = verdict(fr, row);
        assert_eq!(v.summary.late_arrivals, 1);
        assert_eq!(v.summary.buffer_deferred_presses, 0);
    }

    /// REQ-LAT-004 (#147): a buffer-deferred press 1 to 3 ticks after its
    /// first eligible tick passes the first-eligible sub-check and is counted
    /// (reported on a `buffer-deferred` line and in the summary table); 0 or
    /// more than 3 ticks, or a first eligible tick after the applying tick,
    /// fails check a naming the press.
    #[test]
    fn req_lat_004_check_a_buffer_deferred_bound() {
        let fr = frames(&[100, 225, 260, 380]);
        // Stamped near its first eligible tick's end, so a 2-tick deferral
        // stays inside the lateness bound.
        let ts = 250 * MS - MS / 10;
        let base = press(ts, &fr[2], 2);
        let first = base.apply_tick;
        let deferred = |wait: u64| {
            let mut r = base.clone();
            for _ in 0..wait {
                r = one_tick_later(r);
            }
            r.first_eligible_tick = first;
            r.received_sdl_ns = base.drain_sdl_ns - 1;
            r.buffer_deferred = true;
            r
        };
        let eligible_failures = |a: &Check| {
            a.failures
                .iter()
                .filter(|f| f.contains("first eligible tick"))
                .count()
        };
        for wait in 1..=MAX_BUFFER_DEFER_TICKS {
            let v = verdict(fr.clone(), deferred(wait));
            assert_eq!(eligible_failures(&v.a), 0, "wait {wait}: {:?}", v.a);
            assert_eq!(v.summary.buffer_deferred_presses, 1, "wait {wait}");
            if wait <= 2 {
                assert!(v.a.passed(), "wait {wait}: {:?}", v.a);
                let report = v.report();
                assert!(report.contains("1 buffer-deferred presses"), "{report}");
                assert!(
                    report.contains(
                        "| buffer_deferred_presses (check a, full per-tick input buffer) | 1 |"
                    ),
                    "{report}"
                );
                assert!(
                    v.a.info
                        .lines()
                        .nth(1)
                        .is_some_and(|l| l.contains("buffer-deferred")),
                    "{}",
                    v.a.info
                );
            }
        }
        for wait in [0, MAX_BUFFER_DEFER_TICKS + 1, 10] {
            let v = verdict(fr.clone(), deferred(wait));
            assert_eq!(eligible_failures(&v.a), 1, "wait {wait}: {:?}", v.a);
            assert!(
                v.a.failures
                    .iter()
                    .any(|f| f.contains("press #0") && f.contains("buffer-deferred")),
                "{:?}",
                v.a
            );
            assert_eq!(v.summary.buffer_deferred_presses, 0);
        }
        // A first eligible tick after the applying tick is inconsistent,
        // flagged or not.
        for flagged in [false, true] {
            let mut r = base.clone();
            r.first_eligible_tick = r.apply_tick + 1;
            r.buffer_deferred = flagged;
            let a = check_a_both_ways(&fr, r);
            assert!(
                a.failures
                    .iter()
                    .any(|f| f.contains("press #0") && f.contains("after the applying tick")),
                "{a:?}"
            );
        }
    }

    /// REQ-LAT-004 (#147): a stalled press keeps the existing stall
    /// allowance and is held to the first-eligible rule: applied in its first
    /// eligible tick it passes; applied a tick after it (not buffer-full) it
    /// fails with the first-eligible message only.
    #[test]
    fn req_lat_004_check_a_stalled_press_keeps_allowance_and_rule() {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let mut r = press(ts, &fr[2], 2);
        // A 20 ms stall around the press: 15 ms late, over the ordinary
        // bound, inside the stall allowance.
        r.stall = true;
        r.prev_drain_sdl_ns = ts - MS;
        r.drain_sdl_ns = ts + 19 * MS;
        r.apply_tick_end_sdl_ns = ts + 15 * MS;
        r.apply_tick = r.apply_tick_end_sdl_ns / MS;
        r.move_tick = Some(r.apply_tick);
        r.coil_tick = Some(r.apply_tick);
        r.first_eligible_tick = r.apply_tick;
        let a = check_a_both_ways(&fr, r.clone());
        assert!(a.passed(), "{a:?}");
        let mut skipped = r;
        skipped.first_eligible_tick -= 1;
        let a = check_a_both_ways(&fr, skipped);
        assert_eq!(a.failures.len(), 1, "{a:?}");
        assert!(a.failures[0].contains("first eligible tick"), "{a:?}");
    }

    /// R11 (#147, #148): `parse_trace` wants 20 fields per event row and an
    /// in-range integer `received_sdl_ns`, a `first_eligible_tick` integer
    /// and a 0/1 `buffer_deferred`; anything else is an error, never a
    /// panic.
    #[test]
    fn req_lat_003_parse_trace_checks_the_receipt_columns() {
        let fr = frames(&[100]);
        let trace = Trace {
            rows: vec![press(250 * MS, &fr[0], 1)],
            frames: fr,
            overflows: 0,
            run_end_ns: 60_000 * MS,
        };
        let text = csv(&trace);
        assert_eq!(parse_trace(&text).unwrap(), trace);
        let row = text.lines().nth(1).unwrap().to_owned();
        // The receipt columns, then `coil_tick` (#148) last.
        let (rest, coil) = row.rsplit_once(',').unwrap();
        let stem = rest.rsplitn(4, ',').last().unwrap().to_owned();
        for bad in [
            stem.clone(),
            format!("{stem},1,2,{coil}"),
            format!("{stem},1,2,0,0,{coil}"),
            format!("{stem},x,2,0,{coil}"),
            format!("{stem},{},2,0,{coil}", MAX_TIMING_NS + 1),
            format!("{stem},18446744073709551616,2,0,{coil}"),
            format!("{stem},1,-2,0,{coil}"),
            format!("{stem},1,2,2,{coil}"),
        ] {
            let e = parse_trace(&text.replacen(&row, &bad, 1));
            assert!(e.is_err(), "{bad}");
        }
        let e = parse_trace(&text.replacen(
            &row,
            &format!("{stem},{},2,0,{coil}", MAX_TIMING_NS + 1),
            1,
        ))
        .unwrap_err();
        assert!(e.contains("received_sdl_ns"), "{e}");
    }

    // ------------------------------------------------------- #148 coil legs

    /// A head-shaped press (#148): applied in tick 250, its coil energised in
    /// `apply + to_coil`, the bat raised 1 degree in `apply + to_move`,
    /// shown by frame 2 (tick 260; two frames after the press).
    fn coil_press(to_coil: Option<u64>, to_move: Option<u64>) -> (Vec<Frame>, Row) {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let mut r = press(ts, &fr[2], 2);
        r.coil_tick = to_coil.map(|k| r.apply_tick + k);
        r.move_tick = to_move.map(|k| r.apply_tick + k);
        (fr, r)
    }

    /// Check a's rule before #148: the bat raised at most 8 ticks after the
    /// applying tick (`move_tick - apply_tick <= 8`).
    fn old_rule_passes(r: &Row) -> bool {
        r.move_tick
            .is_some_and(|m| m >= r.apply_tick && m - r.apply_tick <= 8)
    }

    /// REQ-LAT-005: the default legs are 0 (apply to coil) and 8 (coil to
    /// move), summing to today's 8-tick press-to-raise bound that justifies
    /// the render thread's late-latch lag (#149).
    #[test]
    fn req_lat_005_default_coil_bounds() {
        let p = Params::default();
        assert_eq!(p.coil_energise_ticks, 0);
        assert_eq!(p.coil_to_move_ticks, 8);
        assert!(p.coil_energise_ticks + p.coil_to_move_ticks <= 8);
        assert_eq!(tail_ns(&p), 10 * TICK_NS);
    }

    /// REQ-LAT-005, REQ-LAT-004: the head-shaped row (coil in the applying
    /// tick, the bat raised 6 ticks later) passes check a and b, through the
    /// text path too, and the summary records both legs.
    #[test]
    fn req_lat_005_head_shaped_press_passes() {
        let (fr, r) = coil_press(Some(0), Some(6));
        let a = check_a_both_ways(&fr, r.clone());
        assert!(a.passed(), "{a:?}");
        let v = verdict(fr, r);
        assert!(v.passed(), "{}", v.report());
        assert_eq!(v.summary.max_apply_to_coil_ticks, 0);
        assert_eq!(v.summary.max_coil_to_move_ticks, 6);
        assert_eq!(v.summary.max_coil_ticks, 6);
        let report = v.report();
        assert!(
            report.contains("| max apply to coil (ticks, coil_tick - apply_tick) | 0 |"),
            "{report}"
        );
        assert!(
            report.contains("| max coil to move (ticks, move_tick - coil_tick) | 6 |"),
            "{report}"
        );
        assert!(
            report.contains("| max coil delay (ticks) | 6 |"),
            "{report}"
        );
        assert!(
            v.a.info
                .contains("apply to coil max 0 of 0, coil to move max 6 of 8"),
            "{}",
            v.a.info
        );
    }

    /// REQ-LAT-005 (the issue's acceptance criterion): a coil energised 3
    /// ticks after the applying tick, with the bat still raised within
    /// today's total bound (8 ticks after the applying tick), fails check a
    /// on the apply-to-coil leg, naming the press, `coil_tick` and the
    /// applying tick; the same row passes the old rule. Check b still passes.
    #[test]
    fn req_lat_005_late_coil_within_old_total_bound_fails_check_a() {
        let (fr, r) = coil_press(Some(3), Some(8));
        assert!(old_rule_passes(&r), "the old rule would pass it");
        let a = check_a_both_ways(&fr, r.clone());
        assert_eq!(a.failures.len(), 1, "{a:?}");
        let f = &a.failures[0];
        let (apply, coil) = (r.apply_tick, r.apply_tick + 3);
        assert!(
            f.contains("press #0")
                && f.contains("apply to coil")
                && f.contains(&format!("coil_tick {coil}"))
                && f.contains(&format!("applied in tick {apply}"))
                && f.contains("3 ticks later; at most 0 allowed"),
            "{f}"
        );
        let v = verdict(fr, r);
        assert_eq!(v.failed_checks(), vec!["a"]);
        assert!(v.b.passed(), "{:?}", v.b);
        assert_eq!(v.summary.max_apply_to_coil_ticks, 3);
        assert_eq!(v.summary.max_coil_to_move_ticks, 5);
        assert_eq!(v.summary.max_coil_ticks, 8);
    }

    /// REQ-LAT-005: coil to move above `coil_to_move_ticks` fails on the
    /// coil-to-move leg (the coil in time); at the bound it passes.
    #[test]
    fn req_lat_005_coil_to_move_above_bound_fails() {
        let (fr, r) = coil_press(Some(0), Some(9));
        let a = check_a_both_ways(&fr, r.clone());
        assert_eq!(a.failures.len(), 1, "{a:?}");
        let f = &a.failures[0];
        assert!(
            f.contains("press #0")
                && f.contains("coil to move")
                && f.contains(&format!("coil_tick {}", r.apply_tick))
                && f.contains(&format!("applying tick {}", r.apply_tick))
                && f.contains("9 ticks later; at most 8 allowed"),
            "{f}"
        );
        let (fr, r) = coil_press(Some(0), Some(8));
        assert!(check_a_both_ways(&fr, r).passed());
        // Wider legs are honoured as configured: coil 2 late, move 6 after.
        let (fr, r) = coil_press(Some(2), Some(8));
        let p = Params {
            min_presses: 1,
            coil_energise_ticks: 2,
            coil_to_move_ticks: 6,
            ..Params::default()
        };
        let trace = Trace {
            rows: vec![r],
            frames: fr.clone(),
            overflows: 0,
            run_end_ns: 60_000 * MS,
        };
        let sd = Shutdown {
            ticks: 60_000,
            dropped: 0,
            frames: fr.len() as u64,
            input_dropped: 0,
        };
        assert!(evaluate(&trace, &sd, &p).a.passed());
    }

    /// REQ-LAT-005: a press with no `coil_tick` fails ("the coil was never
    /// energised"), unless its applying tick ended within
    /// `coil_energise_ticks + coil_to_move_ticks + 2` ticks of the run's end
    /// and it is stamped at or before it; a coil without a move keeps the
    /// never-moved rule with the same tail.
    #[test]
    fn req_lat_005_missing_coil_tick_fails_outside_the_end_tail() {
        let (fr, r) = coil_press(None, Some(6));
        let a = check_a_both_ways(&fr, r.clone());
        assert_eq!(a.failures.len(), 1, "{a:?}");
        assert!(
            a.failures[0].contains("press #0")
                && a.failures[0].contains("the coil was never energised")
                && a.failures[0].contains(&format!("applying tick {}", r.apply_tick)),
            "{a:?}"
        );
        let in_tail = |row: &Row, end: u64| {
            let trace = Trace {
                rows: vec![row.clone()],
                frames: fr.clone(),
                overflows: 0,
                run_end_ns: end,
            };
            let sd = Shutdown {
                ticks: 60_000,
                dropped: 0,
                frames: fr.len() as u64,
                input_dropped: 0,
            };
            let p = Params {
                min_presses: 1,
                ..Params::default()
            };
            evaluate(&trace, &sd, &p).a
        };
        let tail = tail_ns(&Params::default());
        for (coil, mv) in [(None, None), (None, Some(6)), (Some(0), None)] {
            let (_, row) = coil_press(coil, mv);
            let end = row.apply_tick_end_sdl_ns;
            assert!(in_tail(&row, end + tail).passed(), "{coil:?} {mv:?}");
            let a = in_tail(&row, end + tail + 1);
            assert_eq!(a.failures.len(), 1, "{coil:?} {mv:?}: {a:?}");
            let want = if coil.is_none() {
                "the coil was never energised"
            } else {
                "the bat never moved after the press was applied (its coil was energised"
            };
            assert!(a.failures[0].contains(want), "{a:?}");
            // A press stamped after the run's end gets no tail.
            let a = in_tail(&row, row.sdl_ts_ns - 1);
            assert!(a.failures.iter().any(|f| f.contains(want)), "{a:?}");
        }
    }

    /// REQ-LAT-005: `coil_tick < apply_tick` and `move_tick < coil_tick`
    /// fail as inconsistent; check b still passes for such rows (it keeps
    /// `move_tick`) when their frame data are fine.
    #[test]
    fn req_lat_005_inconsistent_coil_ticks_fail_check_a_only() {
        let (fr, mut r) = coil_press(Some(0), Some(6));
        r.coil_tick = Some(r.apply_tick - 1);
        let a = check_a_both_ways(&fr, r.clone());
        assert_eq!(a.failures.len(), 1, "{a:?}");
        assert!(
            a.failures[0].contains(&format!(
                "coil_tick {} is before the applying tick {}",
                r.apply_tick - 1,
                r.apply_tick
            )),
            "{a:?}"
        );
        let v = verdict(fr.clone(), r);
        assert_eq!(v.failed_checks(), vec!["a"]);
        assert!(v.b.passed(), "{:?}", v.b);

        let (fr, r) = coil_press(Some(4), Some(2));
        let a = check_a_both_ways(&fr, r.clone());
        assert!(
            a.failures.iter().any(|f| f.contains("press #0")
                && f.contains(&format!(
                    "before its coil was energised in coil_tick {}",
                    r.apply_tick + 4
                ))),
            "{a:?}"
        );
        let v = verdict(fr, r);
        assert_eq!(v.failed_checks(), vec!["a"]);
        assert!(v.b.passed(), "{:?}", v.b);
    }

    /// REQ-LAT-005, REQ-LAT-004: a stalled press keeps its lateness
    /// allowance but gets none on the coil legs (tick counts of the sim).
    #[test]
    fn req_lat_005_stalled_press_gets_no_coil_allowance() {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let mut r = press(ts, &fr[2], 2);
        r.stall = true;
        r.prev_drain_sdl_ns = ts - MS;
        r.drain_sdl_ns = ts + 19 * MS;
        r.apply_tick_end_sdl_ns = ts + 15 * MS;
        r.apply_tick = r.apply_tick_end_sdl_ns / MS;
        r.first_eligible_tick = r.apply_tick;
        r.coil_tick = Some(r.apply_tick);
        r.move_tick = Some(r.apply_tick + 6);
        assert!(check_a_both_ways(&fr, r.clone()).passed());
        let mut late_coil = r.clone();
        late_coil.coil_tick = Some(r.apply_tick + 1);
        let a = check_a_both_ways(&fr, late_coil);
        assert_eq!(a.failures.len(), 1, "{a:?}");
        assert!(a.failures[0].contains("apply to coil"), "{a:?}");
        let mut late_move = r.clone();
        late_move.move_tick = Some(r.apply_tick + 9);
        let a = check_a_both_ways(&fr, late_move);
        assert_eq!(a.failures.len(), 1, "{a:?}");
        assert!(a.failures[0].contains("coil to move"), "{a:?}");
    }

    /// REQ-LAT-005, R11: the 19-column header (the #147 format) and a
    /// 19-field row are parse errors; `coil_tick` must be empty or an
    /// unsigned integer.
    #[test]
    fn req_lat_005_parse_wants_the_coil_tick_column() {
        let (fr, r) = coil_press(Some(0), Some(6));
        let trace = Trace {
            rows: vec![r],
            frames: fr,
            overflows: 0,
            run_end_ns: 60_000 * MS,
        };
        let text = csv(&trace);
        assert_eq!(parse_trace(&text).unwrap(), trace);
        assert!(EVENT_HEADER.ends_with(",buffer_deferred,coil_tick"));
        assert_eq!(EVENT_HEADER.split(',').count(), EVENT_FIELDS);
        assert_eq!(EVENT_FIELDS, 20);
        let old_header = EVENT_HEADER.strip_suffix(",coil_tick").unwrap();
        assert!(parse_trace(&text.replacen(EVENT_HEADER, old_header, 1)).is_err());
        let row = text.lines().nth(1).unwrap().to_owned();
        let (stem, _) = row.rsplit_once(',').unwrap();
        let mut empty = trace.clone();
        empty.rows[0].coil_tick = None;
        assert_eq!(
            parse_trace(&text.replacen(&row, &format!("{stem},"), 1)).unwrap(),
            empty
        );
        for bad in [
            stem.to_owned(),
            format!("{row},"),
            format!("{stem},x"),
            format!("{stem},-1"),
            format!("{stem},1.5"),
            format!("{stem}, 3"),
            format!("{stem},18446744073709551616"),
        ] {
            assert!(parse_trace(&text.replacen(&row, &bad, 1)).is_err(), "{bad}");
        }
    }

    // ------------------------------------- #243 forwarding vs engine split

    /// A head-shaped press stamped at 240 ms, received `fwd` ns later
    /// (`received_sdl_ns`), applied in the tick ending `eng` ns after the
    /// receipt (its first eligible tick: a late arrival), coil energised in
    /// it and the bat raised 5 ticks later.
    fn split_press(fwd: u64, eng: u64) -> (Vec<Frame>, Row) {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 240 * MS;
        let mut r = press(ts, &fr[2], 2);
        let received = ts + fwd;
        let end = received + eng;
        r.received_sdl_ns = received;
        r.apply_tick_end_sdl_ns = end;
        r.apply_tick = end / MS;
        r.prev_tick_end_sdl_ns = end - MS;
        r.drain_sdl_ns = (end - MS / 4).max(received).min(end);
        r.prev_drain_sdl_ns = r.drain_sdl_ns - MS;
        r.first_eligible_tick = r.apply_tick;
        r.coil_tick = Some(r.apply_tick);
        r.move_tick = Some(r.apply_tick + 5);
        (fr, r)
    }

    fn mentions(a: &Check, words: &str) -> usize {
        a.failures.iter().filter(|f| f.contains(words)).count()
    }

    /// REQ-LAT-004 (#243): the forwarding cap defaults to 10 ms and the
    /// engine bound stays one tick + 2 ms (3 ms).
    #[test]
    fn req_lat_004_forwarding_cap_default_and_engine_bound_unchanged() {
        let p = Params::default();
        assert_eq!(p.forwarding_bound_ns, 10 * MS);
        assert_eq!(p.tolerance_ns, 2 * MS);
        let (_, r) = split_press(8 * MS, 0);
        assert_eq!(coil_bound_ns(&r, &p), 3 * MS);
    }

    /// REQ-LAT-004 (#243): with an 8 ms forwarding delay (11 ms of total
    /// lateness, which the old rule failed), an engine part of exactly
    /// 3 ms passes and 3 ms + 1 ns fails, naming the press with `after
    /// receipt` and never `forwarding delay`; also on the CSV text.
    #[test]
    fn req_lat_004_engine_part_boundary_with_large_forwarding_delay() {
        let bound = TICK_NS + Params::default().tolerance_ns;
        let (fr, r) = split_press(8 * MS, bound);
        assert!(
            r.apply_tick_end_sdl_ns - r.sdl_ts_ns > bound,
            "old rule fails it"
        );
        assert_eq!(engine_late_ns(&r), bound);
        assert_eq!(forwarding_ns(&r), 8 * MS);
        let a = check_a_both_ways(&fr, r);
        assert!(a.passed(), "{a:?}");
        let (fr, r) = split_press(8 * MS, bound + 1);
        let a = check_a_both_ways(&fr, r);
        assert_eq!(a.failures.len(), 1, "{a:?}");
        let f = &a.failures[0];
        assert!(
            f.contains("press #0")
                && f.contains(&format!("applied {} ns after receipt", bound + 1))
                && f.contains(&format!("bound {bound} ns"))
                && !f.contains("forwarding delay"),
            "{f}"
        );
        let v = verdict(fr, split_press(8 * MS, bound + 1).1);
        assert_eq!(v.summary.min_slack_ns, -1);
        assert_eq!(v.summary.max_lateness_ns, 8 * MS + bound + 1);
    }

    /// REQ-LAT-004 (#243): a forwarding delay of exactly the cap passes and
    /// one nanosecond more fails check a with `forwarding delay` (and no
    /// `after receipt`: the engine was on time); a configured cap is used.
    #[test]
    fn req_lat_004_forwarding_cap_boundary() {
        let cap = Params::default().forwarding_bound_ns;
        let (fr, r) = split_press(cap, MS / 2);
        assert!(check_a_both_ways(&fr, r).passed());
        let (fr, r) = split_press(cap + 1, MS / 2);
        let a = check_a_both_ways(&fr, r);
        assert_eq!(a.failures.len(), 1, "{a:?}");
        let f = &a.failures[0];
        assert!(
            f.contains("press #0")
                && f.contains(&format!("forwarding delay {} ns", cap + 1))
                && f.contains(&format!("cap {cap} ns"))
                && !f.contains("after receipt"),
            "{f}"
        );
        // A tighter configured cap is honoured.
        let (fr, r) = split_press(2 * MS, MS / 2);
        let trace = Trace {
            rows: vec![r],
            frames: fr.clone(),
            overflows: 0,
            run_end_ns: 60_000 * MS,
        };
        let sd = Shutdown {
            ticks: 60_000,
            dropped: 0,
            frames: fr.len() as u64,
            input_dropped: 0,
        };
        let p = |c| Params {
            min_presses: 1,
            forwarding_bound_ns: c,
            ..Params::default()
        };
        assert!(evaluate(&trace, &sd, &p(2 * MS)).a.passed());
        let a = evaluate(&trace, &sd, &p(2 * MS - 1)).a;
        assert_eq!(mentions(&a, "forwarding delay"), 1, "{a:?}");
    }

    /// REQ-LAT-004 (#243): a row without a receipt stamp
    /// (`received_sdl_ns == sdl_ts_ns`) has no forwarding part and its
    /// engine part is the old total lateness: 3 ms passes, 3 ms + 1 ns
    /// fails, as before; a receipt stamped before the timestamp (never
    /// written by the app) is treated the same.
    #[test]
    fn req_lat_004_unstamped_row_behaves_as_before() {
        let bound = TICK_NS + Params::default().tolerance_ns;
        for (late, pass) in [(0, true), (bound, true), (bound + 1, false)] {
            let (fr, r) = split_press(0, late);
            assert_eq!(r.received_sdl_ns, r.sdl_ts_ns);
            assert_eq!(forwarding_ns(&r), 0);
            assert_eq!(engine_late_ns(&r), r.apply_tick_end_sdl_ns - r.sdl_ts_ns);
            let a = check_a_both_ways(&fr, r.clone());
            assert_eq!(a.passed(), pass, "{late}: {a:?}");
            if !pass {
                assert_eq!(mentions(&a, "after receipt"), 1, "{a:?}");
                assert_eq!(mentions(&a, "forwarding delay"), 0, "{a:?}");
            }
            let mut early = r;
            early.received_sdl_ns = early.sdl_ts_ns - MS;
            assert_eq!(forwarding_ns(&early), 0);
            assert_eq!(
                check_a_both_ways(&fr, early).passed(),
                pass,
                "{late}: receipt before the timestamp"
            );
        }
    }

    /// REQ-LAT-004 (#243): a press stamped inside a 20 ms stall, received
    /// 2 ms late (the main thread) and applied 13 ms after its receipt,
    /// keeps the stall allowance on the engine part and passes; past the
    /// stall-widened bound it fails `after receipt`; its forwarding part
    /// gets no stall allowance.
    #[test]
    fn req_lat_004_stalled_press_engine_part_keeps_stall_allowance() {
        let fr = frames(&[100, 225, 260, 380]);
        let ts = 250 * MS - MS / 2;
        let mut r = press(ts, &fr[2], 2);
        r.stall = true;
        r.prev_drain_sdl_ns = ts - MS;
        r.drain_sdl_ns = ts + 19 * MS;
        r.received_sdl_ns = ts + 2 * MS;
        r.apply_tick_end_sdl_ns = ts + 15 * MS;
        r.apply_tick = r.apply_tick_end_sdl_ns / MS;
        r.first_eligible_tick = r.apply_tick;
        r.coil_tick = Some(r.apply_tick);
        r.move_tick = Some(r.apply_tick + 5);
        let bound = coil_bound_ns(&r, &Params::default());
        assert_eq!(bound, 3 * MS + 20 * MS);
        assert_eq!(engine_late_ns(&r), 13 * MS);
        assert!(check_a_both_ways(&fr, r.clone()).passed());
        let mut over = r.clone();
        over.apply_tick_end_sdl_ns = over.received_sdl_ns + bound + 1;
        let a = check_a_both_ways(&fr, over);
        assert_eq!(a.failures.len(), 1, "{a:?}");
        assert_eq!(mentions(&a, "after receipt"), 1, "{a:?}");
        assert_eq!(mentions(&a, "(stall 1;"), 1, "{a:?}");
        let mut slow = r;
        slow.received_sdl_ns = ts + Params::default().forwarding_bound_ns + 1;
        slow.apply_tick_end_sdl_ns = slow.received_sdl_ns + MS;
        let a = check_a_both_ways(&fr, slow);
        assert_eq!(a.failures.len(), 1, "{a:?}");
        assert_eq!(mentions(&a, "forwarding delay"), 1, "{a:?}");
    }

    /// REQ-LAT-004 (#243): a sim-side overrun (the press was in the ring
    /// 0.1 ms after its timestamp, the applying tick ended more than 3 ms
    /// after that) still fails check a, on the engine part.
    #[test]
    fn req_lat_004_sim_side_overrun_still_fails() {
        let bound = TICK_NS + Params::default().tolerance_ns;
        let (fr, r) = split_press(MS / 10, bound + MS / 5);
        let a = check_a_both_ways(&fr, r);
        assert_eq!(a.failures.len(), 1, "{a:?}");
        assert_eq!(mentions(&a, "after receipt"), 1, "{a:?}");
        assert_eq!(mentions(&a, "forwarding delay"), 0, "{a:?}");
    }

    /// REQ-LAT-004 (#243): the failure #81 fixed (a press applied, and its
    /// bat moved, hundreds of ms after its timestamp) still fails check a
    /// whichever side the delay is on: unstamped, received early (engine
    /// part), or received late (forwarding part).
    #[test]
    fn req_lat_004_hundreds_of_ms_late_press_still_fails() {
        for (fwd, eng, words) in [
            (0, 700 * MS, "after receipt"),
            (MS / 5, 700 * MS, "after receipt"),
            (700 * MS, MS / 2, "forwarding delay"),
        ] {
            let (fr, r) = split_press(fwd, eng);
            let a = check_a_both_ways(&fr, r);
            assert!(!a.passed(), "{fwd} {eng}");
            assert_eq!(mentions(&a, words), 1, "{fwd} {eng}: {a:?}");
        }
    }

    /// REQ-LAT-004, REQ-LAT-001 (#243): the summary and check a's third
    /// info line report the engine and forwarding parts' max, p99 and
    /// p99.9 over all presses (nearest rank); the old total lateness and
    /// the gates are unchanged.
    #[test]
    fn req_lat_004_summary_reports_the_lateness_distribution() {
        let fr = frames(&[100, 225, 260, 380]);
        // 1,000 presses: engine part i us, forwarding part 2 i us.
        let rows: Vec<Row> = (1..=1000u64)
            .map(|i| {
                let (_, mut r) = split_press(2 * i * 1_000, i * 1_000);
                r.seq = i;
                r
            })
            .collect();
        let trace = Trace {
            rows,
            frames: fr.clone(),
            overflows: 0,
            run_end_ns: 60_000 * MS,
        };
        let sd = Shutdown {
            ticks: 60_000,
            dropped: 0,
            frames: fr.len() as u64,
            input_dropped: 0,
        };
        let v = evaluate(
            &trace,
            &sd,
            &Params {
                min_presses: 1,
                ..Params::default()
            },
        );
        assert!(v.a.passed(), "{:?}", v.a);
        let s = &v.summary;
        assert_eq!(
            (
                s.max_engine_late_ns,
                s.p99_engine_late_ns,
                s.p999_engine_late_ns
            ),
            (1_000_000, 990_000, 999_000)
        );
        assert_eq!(
            (
                s.max_forwarding_ns,
                s.p99_forwarding_ns,
                s.p999_forwarding_ns
            ),
            (2_000_000, 1_980_000, 1_998_000)
        );
        assert_eq!(s.max_lateness_ns, 3_000_000);
        assert_eq!(s.min_slack_ns, 2_000_000);
        let line = v.a.info.lines().nth(2).unwrap_or_default();
        assert!(
            line.contains(
                "lateness after receipt (engine, bound 3000000 ns + stall) max 1000000 p99 \
                 990000 p99.9 999000 ns"
            ) && line.contains(
                "forwarding delay (receipt - timestamp, cap 10000000 ns) max 2000000 p99 \
                 1980000 p99.9 1998000 ns"
            ),
            "{}",
            v.a.info
        );
        let report = v.report();
        assert!(
            report.contains(
                "| check a lateness after receipt max / p99 / p99.9 (ns, engine) | 1000000 / \
                 990000 / 999000 |"
            ),
            "{report}"
        );
        assert!(
            report.contains(
                "| check a forwarding delay max / p99 / p99.9 (ns, receipt - timestamp) | \
                 2000000 / 1980000 / 1998000 |"
            ),
            "{report}"
        );
        assert!(report.contains("| max apply lateness (ns, total) | 3000000 |"));
        // No presses: every distribution value is 0.
        let empty = evaluate(&Trace::default(), &sd, &Params::default()).summary;
        assert_eq!(
            (
                empty.max_engine_late_ns,
                empty.p999_engine_late_ns,
                empty.p999_forwarding_ns
            ),
            (0, 0, 0)
        );
    }

    /// `percentile_permille` is the nearest rank in thousandths and agrees
    /// with `percentile` at whole percents.
    #[test]
    fn req_lat_004_percentile_permille_nearest_rank() {
        let v: Vec<u64> = (1..=1000).collect();
        assert_eq!(percentile_permille(&v, 999), 999);
        assert_eq!(percentile_permille(&v, 990), 990);
        assert_eq!(percentile_permille(&v, 1000), 1000);
        assert_eq!(percentile_permille(&v, 0), 1);
        assert_eq!(percentile_permille(&v, u64::MAX), 1000);
        assert_eq!(percentile_permille(&[], 999), 0);
        assert_eq!(percentile_permille(&[7, 9], 999), 9);
        for p in 0..=100 {
            assert_eq!(
                percentile_permille(&v[..37], p * 10),
                percentile(&v[..37], p)
            );
        }
    }

    proptest! {
        /// REQ-LAT-004 (#243): with every other check-a sub-check neutral
        /// (first eligible tick = applying tick, coil in it, bat raised 5
        /// ticks later, no stall), check a passes exactly when
        /// `apply_end >= sdl_ts && engine_late <= bound && fwd <= cap`,
        /// whatever the receipt's and the applying tick's offsets.
        #[test]
        fn req_lat_004_check_a_lateness_is_engine_and_forwarding(
            ts_us in 1_000u64..50_000_000,
            recv_off in -3_000_000i64..15_000_000,
            end_off in -3_000_000i64..25_000_000,
            tolerance in 0u64..4_000_000,
            cap in 0u64..20_000_000,
        ) {
            let fr = frames(&[100, 225, 260, 380]);
            let ts = ts_us * 1_000;
            let mut r = press(ts, &fr[2], 2);
            r.received_sdl_ns = ts.saturating_add_signed(recv_off);
            r.apply_tick_end_sdl_ns = ts.saturating_add_signed(end_off);
            r.apply_tick = r.apply_tick_end_sdl_ns / MS;
            r.first_eligible_tick = r.apply_tick;
            r.coil_tick = Some(r.apply_tick);
            r.move_tick = Some(r.apply_tick + 5);
            let p = Params {
                min_presses: 1,
                tolerance_ns: tolerance,
                forwarding_bound_ns: cap,
                ..Params::default()
            };
            let trace = Trace {
                rows: vec![r.clone()],
                frames: fr.clone(),
                overflows: 0,
                run_end_ns: 60_000 * MS,
            };
            let sd = Shutdown { ticks: 60_000, dropped: 0, frames: fr.len() as u64, input_dropped: 0 };
            let a = evaluate(&trace, &sd, &p).a;
            let apply_end = r.apply_tick_end_sdl_ns;
            let engine = apply_end.saturating_sub(ts.max(r.received_sdl_ns));
            let fwd = r.received_sdl_ns.saturating_sub(ts);
            let want = apply_end >= ts && engine <= TICK_NS + tolerance && fwd <= cap;
            prop_assert_eq!(a.passed(), want, "{:?}", a);
            prop_assert_eq!(engine_late_ns(&r), engine);
            prop_assert_eq!(forwarding_ns(&r), fwd);
            prop_assert_eq!(a.failures.iter().any(|f| f.contains("forwarding delay")), fwd > cap);
            prop_assert_eq!(
                a.failures.iter().any(|f| f.contains("after receipt")),
                apply_end >= ts && engine > TICK_NS + tolerance
            );
        }
    }

    proptest! {
        /// REQ-LAT-001: `raw_frames` is `frame + 1` minus the number of
        /// frames presented at or before the press (so `frame - F0`, or
        /// `frame + 1` before the first frame).
        #[test]
        fn req_lat_001_raw_frames_counts_from_the_last_frame_before_the_press(
            gaps in proptest::collection::vec(1u64..200 * MS, 1..40),
            ts in 0u64..4_000 * MS,
            pick in 0usize..40,
        ) {
            let mut t = 0;
            let fr: Vec<Frame> = gaps
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    t += g;
                    Frame { frame: i as u64, snap_tick: t / MS, present_ns: t }
                })
                .collect();
            let frame = (pick % fr.len()) as u64;
            let before = fr.iter().filter(|f| f.present_ns <= ts).count() as u64;
            prop_assume!(before <= frame + 1);
            prop_assert_eq!(raw_frames(&fr, ts, frame), frame + 1 - before);
        }

        /// R11, REQ-LAT-005: the 20-column parser never panics on random
        /// rows, random field replacements or truncations of a valid trace.
        #[test]
        fn req_lat_005_parse_trace_survives_random_rows(
            junk in "[0-9a-z,\\-]{0,200}",
            idx in 0usize..20,
            field in "[0-9a-z\\-]{0,24}",
            cut in 0usize..2000,
        ) {
            let (fr, r) = coil_press(Some(0), Some(6));
            let text = csv(&Trace { rows: vec![r], frames: fr, overflows: 0, run_end_ns: 60_000 * MS });
            let _ = parse_trace(&format!("{EVENT_HEADER}\n{junk}"));
            let row = text.lines().nth(1).unwrap().to_owned();
            let mut f: Vec<String> = row.split(',').map(str::to_owned).collect();
            f[idx] = field;
            let _ = parse_trace(&text.replacen(&row, &f.join(","), 1));
            let _ = parse_trace(&text[..cut.min(text.len())]);
        }
    }
}
