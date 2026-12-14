//! The per-step script stream check (S1 §4; REQ-WEB-002, REQ-WEB-005).
//!
//! [`StreamScript`] wraps the table's rules backend (made for the Lua
//! backend; it wraps any [`RulesBackend`]) and, for every script step
//! (`on_init`, and each tick's switch edges plus `on_tick`), appends one
//! record to a stream: tick `u64`, RNG draws `u32` (`next_u32` steps of the
//! sim's `Pcg32` during the step), a digest `u64` of the switch edges
//! delivered and the `HostView` at the end of the step, the queue length
//! `u32` and the [`encode_queue`] bytes of a non-empty command queue (all
//! little-endian). [`stream_check`] records the stream of one replay and
//! checks that a second, independent replay reproduces it record by
//! record; [`check_stream`] checks a replay against any given stream (a
//! perturbed one is reported as a mismatch).
//!
//! Report text ([`StreamReport`]'s `Display`): `steps=<N> mismatches=<M>
//! first_mismatch=<tick|none> exhausted=<E>`; a pass has `M = 0`, `E = 0`
//! and `N > 0`.
#![forbid(unsafe_code)]

use core::fmt;
use pin_core::{
    HostCtx, HostView, Pcg32, Rng, ScriptError, SwitchEdge, SwitchId, TableScriptBackend,
};
use pin_sim::ExternalScript;
use pin_sim::hash::Fnv64;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use super::{HeadlessError, Player, RecordingKind, encode_queue};
use crate::engine::{Engine, RulesBackend};
use crate::loader::open_zip;

/// Most `next_u32` draws one step is searched for; more is recorded as
/// `u32::MAX` (never reached by a table: the per-tick budget ends long
/// before).
pub const MAX_DRAWS: u32 = 1 << 22;

/// Bytes of a record before its queue bytes.
pub const RECORD_HEADER_BYTES: usize = 24;

/// Result of a stream check.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamReport {
    /// Steps compared.
    pub steps: u64,
    /// Steps whose record differs from the expected one.
    pub mismatches: u64,
    /// Tick of the first differing step.
    pub first_mismatch: Option<u64>,
    /// Steps run after the expected stream ended (or at a malformed record).
    pub exhausted: u64,
}

impl StreamReport {
    /// Whether the run reproduced the stream.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.steps > 0 && self.mismatches == 0 && self.exhausted == 0
    }
}

impl fmt::Display for StreamReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "steps={} mismatches={} first_mismatch=",
            self.steps, self.mismatches
        )?;
        match self.first_mismatch {
            Some(t) => write!(f, "{t}")?,
            None => f.write_str("none")?,
        }
        write!(f, " exhausted={}", self.exhausted)
    }
}

/// Counters shared with the caller (atomics: no lock in a callback).
#[derive(Debug)]
struct Status {
    steps: AtomicU64,
    mismatches: AtomicU64,
    first_mismatch: AtomicU64,
    exhausted: AtomicU64,
}

impl Status {
    fn new() -> Arc<Status> {
        Arc::new(Status {
            steps: AtomicU64::new(0),
            mismatches: AtomicU64::new(0),
            first_mismatch: AtomicU64::new(u64::MAX),
            exhausted: AtomicU64::new(0),
        })
    }

    fn report(&self) -> StreamReport {
        let t = self.first_mismatch.load(Ordering::Relaxed);
        StreamReport {
            steps: self.steps.load(Ordering::Relaxed),
            mismatches: self.mismatches.load(Ordering::Relaxed),
            first_mismatch: (t != u64::MAX).then_some(t),
            exhausted: self.exhausted.load(Ordering::Relaxed),
        }
    }
}

enum Mode {
    /// Appends records; the bytes are sent when the script is dropped.
    Record { out: Vec<u8>, done: Sender<Vec<u8>> },
    /// Compares each record with `expected` at `pos`.
    Check { expected: Vec<u8>, pos: usize },
}

/// The recording / checking wrapper (see the module documentation).
pub struct StreamScript {
    inner: RulesBackend,
    mode: Mode,
    status: Arc<Status>,
    pre: Option<Pcg32>,
    digest: Fnv64,
    fresh: bool,
    record: Vec<u8>,
}

/// Feeds a `HostView` into a step digest.
fn digest_view(h: &mut Fnv64, v: &HostView) {
    h.write_u64(v.tick);
    for w in v.switches {
        h.write_u64(w);
    }
    h.write_u8(v.balls_in_play);
    for p in v.persist {
        h.write_i64(p);
    }
}

/// `next_u32` steps from `pre` to `post`, or `u32::MAX` beyond
/// [`MAX_DRAWS`].
fn count_draws(pre: &Pcg32, post: &Pcg32) -> u32 {
    let mut r = pre.clone();
    for n in 0..MAX_DRAWS {
        if r == *post {
            return n;
        }
        let _ = r.next_u32();
    }
    u32::MAX
}

impl StreamScript {
    fn new(inner: RulesBackend, mode: Mode, status: Arc<Status>) -> StreamScript {
        StreamScript {
            inner,
            mode,
            status,
            pre: None,
            digest: Fnv64::new(),
            fresh: true,
            record: Vec::with_capacity(4096),
        }
    }

    fn begin(&mut self, ctx: &HostCtx) {
        if self.fresh {
            self.pre = Some(ctx.rng.clone());
            self.digest = Fnv64::new();
            self.fresh = false;
        }
    }

    fn end(&mut self, ctx: &HostCtx) {
        digest_view(&mut self.digest, ctx.view);
        let draws = self.pre.take().map_or(0, |pre| count_draws(&pre, ctx.rng));
        self.fresh = true;
        let tick = ctx.view.tick;
        self.record.clear();
        self.record.extend_from_slice(&tick.to_le_bytes());
        self.record.extend_from_slice(&draws.to_le_bytes());
        self.record
            .extend_from_slice(&self.digest.finish().to_le_bytes());
        let at = self.record.len();
        self.record.extend_from_slice(&0u32.to_le_bytes());
        if !ctx.cmd.is_empty() {
            encode_queue(ctx.cmd, &mut self.record);
        }
        let qlen = (self.record.len() - at - 4) as u32;
        self.record[at..at + 4].copy_from_slice(&qlen.to_le_bytes());
        self.status.steps.fetch_add(1, Ordering::Relaxed);
        match &mut self.mode {
            Mode::Record { out, .. } => out.extend_from_slice(&self.record),
            Mode::Check { expected, pos } => {
                let len = expected
                    .get(*pos + 20..*pos + 24)
                    .and_then(|b| b.try_into().ok())
                    .map(|b: [u8; 4]| RECORD_HEADER_BYTES + u32::from_le_bytes(b) as usize);
                let want = len.and_then(|n| expected.get(*pos..*pos + n));
                match want {
                    None => {
                        self.status.exhausted.fetch_add(1, Ordering::Relaxed);
                        *pos = expected.len();
                    }
                    Some(w) => {
                        *pos += w.len();
                        if w != self.record.as_slice() {
                            self.status.mismatches.fetch_add(1, Ordering::Relaxed);
                            let _ = self.status.first_mismatch.compare_exchange(
                                u64::MAX,
                                tick,
                                Ordering::Relaxed,
                                Ordering::Relaxed,
                            );
                        }
                    }
                }
            }
        }
    }
}

impl Drop for StreamScript {
    fn drop(&mut self) {
        match &mut self.mode {
            Mode::Record { out, done } => {
                let _ = done.send(std::mem::take(out));
            }
            // Expected records the run never reached: one more mismatch.
            Mode::Check { expected, pos } => {
                if *pos < expected.len() {
                    self.status.mismatches.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

impl TableScriptBackend for StreamScript {
    fn on_init(&mut self, ctx: &mut HostCtx) {
        self.begin(ctx);
        self.inner.on_init(ctx);
        self.end(ctx);
    }

    fn on_tick(&mut self, ctx: &mut HostCtx) {
        self.begin(ctx);
        self.inner.on_tick(ctx);
        self.end(ctx);
    }

    fn on_switch_edge(&mut self, switch: SwitchId, edge: SwitchEdge, ctx: &mut HostCtx) {
        self.begin(ctx);
        self.digest.write_u32(u32::from(switch.0));
        self.digest.write_u8(u8::from(edge == SwitchEdge::Closed));
        self.inner.on_switch_edge(switch, edge, ctx);
    }

    fn apply_reload(&mut self, source: &[u8]) -> Result<(), ScriptError> {
        self.inner.apply_reload(source)
    }
}

impl ExternalScript for StreamScript {
    fn overflow_count(&self) -> u32 {
        self.inner.overflow_count()
    }
    fn is_faulted(&self) -> bool {
        self.inner.is_faulted()
    }
    fn fault_count(&self) -> u32 {
        self.inner.fault_count()
    }
    fn last_error(&self) -> Option<&ScriptError> {
        self.inner.last_error()
    }
    fn alloc_exempt(&self) -> bool {
        self.inner.alloc_exempt()
    }
}

/// Replays `recording` on `bundle_zip` with the rules wrapped in a
/// [`StreamScript`] in `mode`; returns the shared counters.
fn run_wrapped(
    bundle_zip: &[u8],
    recording: &[u8],
    kind: RecordingKind,
    mode: impl FnOnce() -> Mode,
) -> Result<Arc<Status>, HeadlessError> {
    let rec = super::ParsedRecording::parse(recording, kind)?;
    let vfs = open_zip(bundle_zip.to_vec())?;
    let status = Status::new();
    let mut mode = Some(mode());
    let st = Arc::clone(&status);
    let mut engine = Engine::from_vfs_wrapped(&vfs, rec.config(), &mut |b| {
        let m = mode.take().unwrap_or(Mode::Check {
            expected: Vec::new(),
            pos: 0,
        });
        Box::new(StreamScript::new(b, m, Arc::clone(&st)))
    })
    .map_err(|e| HeadlessError::Load(e.into()))?;
    let sim = engine.sim_mut();
    let mut player = Player::new(&rec);
    while !player.done(sim) {
        player.advance(sim)?;
    }
    Ok(status)
}

/// Records the script stream of one replay of `recording` (bytes and the
/// step count).
///
/// # Errors
/// As [`super::replay`].
pub fn record_stream(
    bundle_zip: &[u8],
    recording: &[u8],
    kind: RecordingKind,
) -> Result<(Vec<u8>, u64), HeadlessError> {
    let (tx, rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = channel();
    let status = run_wrapped(bundle_zip, recording, kind, move || Mode::Record {
        out: Vec::with_capacity(1 << 16),
        done: tx,
    })?;
    // The engine (and the script with it) was dropped when `run_wrapped`
    // returned; the script sent its bytes on drop.
    let bytes = rx
        .try_recv()
        .map_err(|_| HeadlessError::Check("the stream recorder sent nothing".into()))?;
    Ok((bytes, status.report().steps))
}

/// Replays `recording` and checks every script step against `expected`
/// (a stream from [`record_stream`]). Expected records the run never
/// reaches count as one more mismatch.
///
/// # Errors
/// As [`super::replay`].
pub fn check_stream(
    bundle_zip: &[u8],
    recording: &[u8],
    kind: RecordingKind,
    expected: &[u8],
) -> Result<StreamReport, HeadlessError> {
    let expected = expected.to_vec();
    let status = run_wrapped(bundle_zip, recording, kind, move || Mode::Check {
        expected,
        pos: 0,
    })?;
    Ok(status.report())
}

/// The Lua per-step stream check: records the stream of one replay
/// ([`record_stream`]) and verifies that a second replay reproduces it
/// ([`check_stream`]); returns the second run's [`StreamReport`]
/// (`steps=N mismatches=0 first_mismatch=none exhausted=0` on a pass).
///
/// # Errors
/// As [`super::replay`]; [`HeadlessError::Check`] when the recorded stream
/// is longer than the second run (steps missing).
pub fn stream_check(
    bundle_zip: &[u8],
    recording: &[u8],
    kind: RecordingKind,
) -> Result<StreamReport, HeadlessError> {
    let (stream, steps) = record_stream(bundle_zip, recording, kind)?;
    let r = check_stream(bundle_zip, recording, kind, &stream)?;
    if r.steps != steps {
        return Err(HeadlessError::Check(format!(
            "the second run made {} script steps, the first {steps}",
            r.steps
        )));
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_core::SeedableRng;

    #[test]
    fn count_draws_counts_u32_steps() {
        let a = Pcg32::seed_from_u64(3);
        let mut b = a.clone();
        assert_eq!(count_draws(&a, &b), 0);
        let _ = b.next_u64();
        assert_eq!(count_draws(&a, &b), 2);
        let c = Pcg32::seed_from_u64(4);
        assert_eq!(count_draws(&a, &c), u32::MAX);
    }

    #[test]
    fn report_text_and_pass() {
        let r = StreamReport {
            steps: 5,
            mismatches: 0,
            first_mismatch: None,
            exhausted: 0,
        };
        assert_eq!(
            r.to_string(),
            "steps=5 mismatches=0 first_mismatch=none exhausted=0"
        );
        assert!(r.passed());
        let bad = StreamReport {
            mismatches: 1,
            first_mismatch: Some(7),
            ..r
        };
        assert_eq!(
            bad.to_string(),
            "steps=5 mismatches=1 first_mismatch=7 exhausted=0"
        );
        assert!(!bad.passed());
        assert!(!StreamReport::default().passed());
    }
}
