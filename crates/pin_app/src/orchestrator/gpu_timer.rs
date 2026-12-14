//! GPU frame time from timestamp queries (7.1 hook 3).
//!
//! The render thread brackets each submission of one frame's GPU work
//! (every surface it draws in a
//! [`AppSurfaces::render`](super::AppSurfaces::render) call) with its own
//! pair of GPU timestamps and records the sum of the pairs' intervals, one
//! sample per frame, into the profiler's [`PresentProfiler`]. Host time (`now_ns()` around acquire / present)
//! is never used: it measures presentation pacing, not GPU execution
//! (decision "7.1 — hooks requested outside owned paths").
//!
//! Mechanism (decision "w8f-q6 — profiler wiring"):
//!
//! * Each timestamp is written by an **empty compute pass** with
//!   `ComputePassTimestampWrites` (needs only
//!   [`wgpu::Features::TIMESTAMP_QUERY`], unlike
//!   `CommandEncoder::write_timestamp`, which also needs
//!   `TIMESTAMP_QUERY_INSIDE_ENCODERS`), in a command buffer of its own
//!   that travels **in the same `Queue::submit`** as the frame's work
//!   ([`GpuFrameTimer::bracket`]): every timed submission is a start pass,
//!   the frame's command buffer, and an end pass, writing a query pair of
//!   its own. The frame's GPU time is the **sum** of its submissions'
//!   intervals ([`sum_pairs_ns`]), so it never includes the GPU's idle time
//!   while the CPU acquires and encodes the next surface between two
//!   submissions, nor the CPU's wait in `get_current_texture` (vsync
//!   pacing) before the first. Up to [`MAX_TIMED_SUBMITS`] submissions of
//!   a frame are timed; later ones in the same frame go untimed (their
//!   GPU work is not counted). The frame's own encoders are untouched: the
//!   rendered bytes are the same with or without timing.
//! * [`GpuFrameTimer::end_frame`] resolves only the frame's used query
//!   pairs into a resolve buffer and copies them into the frame's readback
//!   buffer, then requests a map (`map_async`). [`GpuFrameTimer::collect`]
//!   polls the device without waiting (`PollType::Poll`) and records every
//!   mapped result: one or more frames later, never blocking the render
//!   thread.
//! * A ring of [`GPU_TIMER_RING`] frames (query pairs and readback
//!   buffers) is allocated once in [`GpuFrameTimer::new`]; a frame whose
//!   ring entry is still in flight is simply not timed.
//! * A map callback can be dropped uncalled (#319): wgpu-core 30's
//!   `Device::configure_surface` (a presenter-thread configure on a resize,
//!   say) collects the finished mapping callbacks of every thread on the
//!   device and drops them when the configure fails, although the buffers
//!   are already mapped. So an entry still pending
//!   [`PENDING_TIMEOUT_FRAMES`] [`collect`](GpuFrameTimer::collect) calls
//!   after its map was requested is resolved from its buffer's real map
//!   state: a mapped buffer is read and recorded as usual
//!   ([`GpuFrameTimer::recovered`]); a buffer still not mapped is unmapped
//!   (aborting the map), counted ([`GpuFrameTimer::timed_out`], and
//!   [`GpuFrameTimer::discarded`]) and its entry reused. Each map request
//!   carries the entry's generation, and its callback only completes the
//!   request of that generation, so a late callback can never overwrite the
//!   state of a reused entry. This depends on wgpu-core 30's ordering (the
//!   mapping is applied to the buffer before its callback is queued) and
//!   must be re-checked on every wgpu update (DECISIONS "#319 KP-145").
//! * A pair with a zero timestamp (some drivers), an end not after the
//!   start, or a non-positive tick period counts nothing
//!   ([`gpu_sample_ns`]); a frame none of whose pairs is valid is
//!   discarded.
//!
//! Without `TIMESTAMP_QUERY` (or without compute support) on the device,
//! [`GpuFrameTimer::new`] returns `None` and nothing is recorded, so the
//! HUD's GPU line keeps its "no data" state (`--`, `n 0`).
//!
//! After a GPU device loss (#232) the render thread takes the profiler back
//! from the dead device's timer ([`GpuFrameTimer::into_profiler`]) and
//! starts a new timer on the rebuilt device
//! ([`GpuFrameTimer::try_new`], which hands the profiler back when the new
//! device cannot time frames, so a later rebuild can try again). Samples
//! already recorded stay in the profiler; frames in flight on the lost
//! device are never recorded.

use crate::profiler::PresentProfiler;
use arrayvec::ArrayVec;
use pin_render::gpu::{GpuContext, wgpu};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Frames whose timestamps can be in flight at once.
pub const GPU_TIMER_RING: usize = 4;

/// Submissions of one frame that get a timestamp pair each
/// ([`GpuFrameTimer::bracket`]); later submissions of the same frame are
/// not timed.
/// Two six-face probe captures and up to four presentation passes.
pub const MAX_TIMED_SUBMITS: usize = 16;

/// [`GpuFrameTimer::collect`] calls after which a ring entry whose map is
/// still pending is resolved from its buffer's map state (#319: its
/// callback may have been dropped). Far larger than [`GPU_TIMER_RING`], so
/// a slow but live map (one frame per entry in flight) is never timed out
/// under normal load; about two seconds at 60 frames per second.
pub const PENDING_TIMEOUT_FRAMES: u64 = 120;

/// Bytes of one resolved query pair (two `u64` timestamps).
const PAIR_BYTES: u64 = 16;

// One frame's resolved pairs fit in its 256-byte-aligned resolve slot.
const _: () =
    assert!(PAIR_BYTES * MAX_TIMED_SUBMITS as u64 <= wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT);

/// The GPU time in ns between two raw timestamps `start` and `end` (ticks)
/// on a queue whose tick period is `period_ns`
/// ([`wgpu::Queue::get_timestamp_period`]), or `None` for a sample to
/// discard: a zero timestamp (unwritten or unsupported on some drivers),
/// `end <= start`, a period that is not a positive finite number, or a
/// product below 1 ns. Saturates at `u64::MAX`.
#[must_use]
pub fn gpu_sample_ns(start: u64, end: u64, period_ns: f32) -> Option<u64> {
    if start == 0 || end == 0 || end <= start || !(period_ns.is_finite() && period_ns > 0.0) {
        return None;
    }
    let ns = (end - start) as f64 * f64::from(period_ns);
    // `as` saturates; NaN cannot occur (finite positive factors).
    (ns >= 1.0).then_some(ns as u64)
}

/// The GPU time in ns of one frame from its submissions' raw timestamp
/// pairs `words = [start0, end0, start1, end1, ...]` (a trailing odd word
/// is ignored): the saturating sum of [`gpu_sample_ns`] over the pairs,
/// skipping the pairs it discards (they count nothing), or `None` when no
/// pair is valid. The gaps between pairs are never counted.
#[must_use]
pub fn sum_pairs_ns(words: &[u64], period_ns: f32) -> Option<u64> {
    words
        .chunks_exact(2)
        .filter_map(|p| gpu_sample_ns(p[0], p[1], period_ns))
        .reduce(u64::saturating_add)
}

/// Ring entry states (the map callback runs on the polling thread).
const FREE: u8 = 0;
const PENDING: u8 = 1;
const MAPPED: u8 = 2;
const FAILED: u8 = 3;

/// The atomic word of a ring entry: its map request's generation (low 56
/// bits of it) above its state (low 8 bits).
fn pack(generation: u64, state: u8) -> u64 {
    (generation << 8) | u64::from(state)
}

/// The state of a packed entry word ([`pack`]).
fn state_of(word: u64) -> u8 {
    (word & 0xff) as u8
}

/// The map callback of the request of `generation`: moves the entry from
/// `PENDING` of that generation to `MAPPED` (`ok`) or `FAILED`, and does
/// nothing when the entry has moved on (a late callback of an entry that
/// was timed out and reused). Returns whether it stored.
fn complete(word: &AtomicU64, generation: u64, ok: bool) -> bool {
    let to = if ok { MAPPED } else { FAILED };
    word.compare_exchange(
        pack(generation, PENDING),
        pack(generation, to),
        Ordering::AcqRel,
        Ordering::Acquire,
    )
    .is_ok()
}

/// What [`GpuFrameTimer::collect`] does with one ring entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Settle {
    /// Leave it (free, or pending within the timeout).
    Keep,
    /// Read the mapped buffer and record its sample.
    Read,
    /// Read a buffer whose pending map was found mapped after the timeout
    /// (its callback was dropped).
    Recover,
    /// The map failed: count a discard, release the buffer.
    Discard,
    /// Pending past the timeout and not mapped: abort the map, count it,
    /// release the entry.
    Abandon,
}

/// The decision for an entry in `state` that has been pending for
/// `pending_frames` collects: `mapped()` (the buffer's real map state) is
/// asked only for a `PENDING` entry at or past [`PENDING_TIMEOUT_FRAMES`].
fn settle(state: u8, pending_frames: u64, mapped: impl FnOnce() -> bool) -> Settle {
    match state {
        MAPPED => Settle::Read,
        FAILED => Settle::Discard,
        PENDING if pending_frames >= PENDING_TIMEOUT_FRAMES => {
            if mapped() {
                Settle::Recover
            } else {
                Settle::Abandon
            }
        }
        _ => Settle::Keep,
    }
}

/// Unmaps `buffer` inside a validation error scope: it also resets wgpu's
/// own map bookkeeping after a failed or aborted map (without it the next
/// `map_async` on the buffer fails at once), and the "not mapped" error of
/// a buffer whose map never completed is captured instead of reaching the
/// uncaptured-error handler.
fn release(device: &wgpu::Device, buffer: &wgpu::Buffer) {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    buffer.unmap();
    drop(scope.pop());
}

struct Entry {
    readback: wgpu::Buffer,
    /// [`pack`]ed generation and state, shared with the map callback.
    state: Arc<AtomicU64>,
    /// Generation of the entry's latest map request (render thread only).
    generation: u64,
    /// [`GpuFrameTimer::collect`] count when the entry became `PENDING`.
    pending_since: u64,
    probe_mask: u16,
    quality: Option<pin_render::post::RenderQuality>,
    /// Query pairs the entry's frame resolved (written by `end_frame`
    /// before the map is requested, read by `collect`; render thread only).
    pairs: usize,
}

impl Entry {
    fn state(&self) -> u8 {
        state_of(self.state.load(Ordering::Acquire))
    }

    /// Back to `FREE` in the current generation (a late callback of it no
    /// longer matches `PENDING` and is ignored).
    fn free(&self) {
        self.state
            .store(pack(self.generation, FREE), Ordering::Release);
    }
}

/// Times frames on the GPU with timestamp queries and records them into a
/// [`PresentProfiler`] (see the module docs). Render thread only.
pub struct GpuFrameTimer {
    device: wgpu::Device,
    query_set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    entries: Vec<Entry>,
    /// The entry the next frame uses.
    next: usize,
    /// The entry of the frame between `begin_frame` and `end_frame`.
    open: Option<usize>,
    /// Timed submissions of the open frame so far ([`Self::bracket`]).
    submits: usize,
    period_ns: f32,
    profiler: PresentProfiler,
    recorded: u64,
    samples_by_quality: [u64; 3],
    discarded: u64,
    /// [`Self::collect`] calls so far (the pending timeout's clock).
    frames: u64,
    recovered: u64,
    timed_out: u64,
}

impl std::fmt::Debug for GpuFrameTimer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuFrameTimer")
            .field("period_ns", &self.period_ns)
            .field("recorded", &self.recorded)
            .field("discarded", &self.discarded)
            .field("recovered", &self.recovered)
            .field("timed_out", &self.timed_out)
            .finish_non_exhaustive()
    }
}

impl GpuFrameTimer {
    /// `MAX_TIMED_SUBMITS`, as an associated constant.
    pub const MAX_TIMED_SUBMITS: usize = MAX_TIMED_SUBMITS;

    /// Whether `ctx`'s device can time frames: it enabled
    /// [`wgpu::Features::TIMESTAMP_QUERY`] (requested by
    /// [`GpuContext::with_instance`] whenever the adapter offers it) and
    /// the adapter runs compute passes.
    #[must_use]
    pub fn supported(ctx: &GpuContext) -> bool {
        ctx.device()
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            && ctx
                .adapter()
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
    }

    /// A timer on `ctx` recording into `profiler`, with its ring allocated
    /// here (the only allocation besides wgpu's per-frame command
    /// buffers), or `None` when the device cannot time frames
    /// ([`supported`](Self::supported)): then nothing is ever recorded.
    #[must_use]
    pub fn new(ctx: &GpuContext, profiler: PresentProfiler) -> Option<GpuFrameTimer> {
        Self::try_new(ctx, profiler).ok()
    }

    /// [`new`](Self::new) that hands `profiler` back when `ctx`'s device
    /// cannot time frames ([`supported`](Self::supported)), so it can be
    /// kept for a later device (a device-loss rebuild, #232).
    ///
    /// # Errors
    /// `profiler`, unchanged, when the device cannot time frames.
    pub fn try_new(
        ctx: &GpuContext,
        profiler: PresentProfiler,
    ) -> Result<GpuFrameTimer, PresentProfiler> {
        if !Self::supported(ctx) {
            return Err(profiler);
        }
        let device = ctx.device().clone();
        let ring = GPU_TIMER_RING as u32;
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("gpu frame timer"),
            ty: wgpu::QueryType::Timestamp,
            count: 2 * ring * MAX_TIMED_SUBMITS as u32,
        });
        let stride = wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT;
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu frame timer resolve"),
            size: stride * u64::from(ring),
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let entries = (0..GPU_TIMER_RING)
            .map(|_| Entry {
                readback: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("gpu frame timer readback"),
                    size: PAIR_BYTES * MAX_TIMED_SUBMITS as u64,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU64::new(pack(0, FREE))),
                generation: 0,
                pending_since: 0,
                probe_mask: 0,
                quality: None,
                pairs: 0,
            })
            .collect();
        Ok(GpuFrameTimer {
            device,
            query_set,
            resolve,
            entries,
            next: 0,
            open: None,
            submits: 0,
            period_ns: ctx.queue().get_timestamp_period(),
            profiler,
            recorded: 0,
            samples_by_quality: [0; 3],
            discarded: 0,
            frames: 0,
            recovered: 0,
            timed_out: 0,
        })
    }

    /// Ends timing and returns the profiler writer the timer recorded into
    /// (#232): every sample recorded so far stays in the profiler; frames
    /// whose timestamps are still in flight are dropped unrecorded. The
    /// device-loss rebuild gives it to a timer on the new device
    /// ([`try_new`](Self::try_new)) so GPU frame timing resumes.
    #[must_use]
    pub fn into_profiler(self) -> PresentProfiler {
        self.profiler
    }

    /// ns per timestamp tick of the queue.
    #[must_use]
    pub fn period_ns(&self) -> f32 {
        self.period_ns
    }

    /// Samples recorded into the profiler so far.
    #[must_use]
    pub fn recorded(&self) -> u64 {
        self.recorded
    }

    /// Read-back samples discarded so far ([`gpu_sample_ns`] returned
    /// `None`, the map failed, or it timed out: [`timed_out`](Self::timed_out)).
    #[must_use]
    pub fn discarded(&self) -> u64 {
        self.discarded
    }

    /// Frames whose map was still pending `PENDING_TIMEOUT_FRAMES`
    /// [`collect`](Self::collect) calls after it was requested and whose
    /// buffer was found mapped (their callback was dropped, #319): they
    /// were read and their samples handled like any other.
    #[must_use]
    pub fn recovered(&self) -> u64 {
        self.recovered
    }

    /// Frames whose map was still pending `PENDING_TIMEOUT_FRAMES`
    /// [`collect`](Self::collect) calls after it was requested and whose
    /// buffer was not mapped: the map was aborted, the frame counted in
    /// [`discarded`](Self::discarded) too, and the ring entry reused
    /// (#319).
    #[must_use]
    pub fn timed_out(&self) -> u64 {
        self.timed_out
    }

    /// Whether a frame is being timed: between
    /// [`begin_frame`](Self::begin_frame) and [`end_frame`](Self::end_frame)
    /// when `begin_frame` found a free ring entry.
    #[must_use]
    pub fn is_timing(&self) -> bool {
        self.open.is_some()
    }

    /// Frames whose timestamps are resolved and not yet collected.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.entries.iter().filter(|e| e.state() != FREE).count()
    }

    fn pass(&self, encoder: &mut wgpu::CommandEncoder, begin: Option<u32>, end: Option<u32>) {
        let _pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("gpu frame timestamp"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.query_set,
                beginning_of_pass_write_index: begin,
                end_of_pass_write_index: end,
            }),
        });
    }

    /// Starts timing a frame (no GPU work yet: the timestamps travel with
    /// the frame's submits, [`bracket`](Self::bracket)). The frame is not
    /// timed when the ring's next entry is still in flight.
    pub fn begin_frame(&mut self) {
        let i = self.next;
        self.submits = 0;
        self.open = (self.entries[i].state() == FREE).then_some(i);
        if self.open.is_some() {
            self.entries[i].quality = None;
            self.entries[i].probe_mask = 0;
        }
    }

    /// Tag the pending query rather than the readback frame: changing
    /// settings does not relabel the samples still in flight.
    pub(super) fn tag_quality(&mut self, quality: pin_render::post::RenderQuality) {
        if let Some(i) = self.open {
            self.entries[i].quality = Some(quality);
        }
    }

    /// The next bracket encloses a probe face, included in frame time
    /// and also reported separately for the preset budget.
    pub(super) fn mark_probe_submit(&mut self) {
        if let Some(i) = self.open.filter(|_| self.submits < MAX_TIMED_SUBMITS) {
            self.entries[i].probe_mask |= 1 << self.submits;
        }
    }

    fn timestamp_buffer(&self, begin: Option<u32>, end: Option<u32>) -> wgpu::CommandBuffer {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gpu frame timestamp"),
            });
        self.pass(&mut encoder, begin, end);
        encoder.finish()
    }

    /// The command buffers to submit (in one `Queue::submit`, in order)
    /// for one of the open frame's command buffers `frame`: a
    /// start-timestamp buffer, `frame`, and an end-timestamp buffer, the
    /// pair of queries being this submission's own (one pair per
    /// submission, so GPU idle time between submissions is not counted).
    /// Just `frame` when no frame is being timed, or for submissions of the
    /// frame after its first `MAX_TIMED_SUBMITS` (not timed).
    pub fn bracket(&mut self, frame: wgpu::CommandBuffer) -> ArrayVec<wgpu::CommandBuffer, 3> {
        let mut out = ArrayVec::new();
        let Some(i) = self.open.filter(|_| self.submits < MAX_TIMED_SUBMITS) else {
            out.push(frame);
            return out;
        };
        let q = 2 * (i * MAX_TIMED_SUBMITS + self.submits) as u32;
        self.submits += 1;
        out.push(self.timestamp_buffer(Some(q), None));
        out.push(frame);
        out.push(self.timestamp_buffer(None, Some(q + 1)));
        out
    }

    /// Ends the frame begun by [`begin_frame`](Self::begin_frame). When
    /// some of its work was submitted through [`bracket`](Self::bracket),
    /// hands `submit` a command buffer that resolves the frame's used
    /// timestamp pairs (one per timed submission) and copies them to the
    /// entry's readback buffer, then requests its map
    /// (read later by [`collect`](Self::collect)). Otherwise the frame is
    /// not timed and its entry is reused.
    pub fn end_frame(&mut self, submit: &mut dyn FnMut(wgpu::CommandBuffer)) {
        let Some(i) = self.open.take() else {
            return;
        };
        let k = std::mem::take(&mut self.submits);
        if k == 0 {
            return;
        }
        let q = 2 * (i * MAX_TIMED_SUBMITS) as u32;
        let pairs = 2 * k as u32;
        let offset = i as u64 * wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gpu frame timer resolve"),
            });
        encoder.resolve_query_set(&self.query_set, q..q + pairs, &self.resolve, offset);
        let entry = &mut self.entries[i];
        entry.pairs = k;
        let bytes = PAIR_BYTES * k as u64;
        encoder.copy_buffer_to_buffer(&self.resolve, offset, &entry.readback, 0, bytes);
        submit(encoder.finish());
        entry.generation = entry.generation.wrapping_add(1) & (u64::MAX >> 8);
        let generation = entry.generation;
        entry.pending_since = self.frames;
        entry
            .state
            .store(pack(generation, PENDING), Ordering::Release);
        let state = Arc::clone(&entry.state);
        entry.readback.map_async(wgpu::MapMode::Read, .., move |r| {
            complete(&state, generation, r.is_ok());
        });
        self.next = (i + 1) % self.entries.len();
    }

    /// Polls the device without waiting and records every frame whose
    /// timestamps have been read back (in ring order): one sample per
    /// frame, the sum of its valid pairs (`sum_pairs_ns`); a frame with
    /// no valid pair is discarded. An entry still pending
    /// `PENDING_TIMEOUT_FRAMES` calls after its map was requested is
    /// resolved from its buffer's map state (module docs, #319). Returns
    /// the samples recorded by this call.
    pub fn collect(&mut self) -> usize {
        self.frames += 1;
        let _ = self.device.poll(wgpu::PollType::Poll);
        let mut n = 0;
        for i in 0..self.entries.len() {
            let e = &self.entries[i];
            let age = self.frames.saturating_sub(e.pending_since);
            let action = settle(e.state(), age, || {
                pin_render::gpu::buffer_is_mapped(&e.readback)
            });
            match action {
                Settle::Keep => continue,
                Settle::Read | Settle::Recover => {
                    if action == Settle::Recover {
                        self.recovered += 1;
                    }
                    match self.read_sample(i) {
                        Some((ns, probe_ns)) => {
                            self.profiler.record_frame_ns(ns);
                            if let Some(q) = e.quality {
                                let count = &mut self.samples_by_quality[q as usize];
                                *count += 1;
                                if *count == 5 || (*count).is_multiple_of(300) {
                                    eprintln!(
                                        "pin_app: {q:?} GPU frame {:.3} ms (probes {:.3} ms, sample {count})",
                                        ns as f64 / 1e6,
                                        probe_ns as f64 / 1e6
                                    );
                                }
                            }
                            self.recorded += 1;
                            n += 1;
                        }
                        None => self.discarded += 1,
                    }
                }
                Settle::Discard => self.discarded += 1,
                Settle::Abandon => {
                    self.timed_out += 1;
                    self.discarded += 1;
                }
            }
            let e = &self.entries[i];
            release(&self.device, &e.readback);
            e.free();
        }
        n
    }

    /// The sample of entry `i`'s mapped readback buffer (`None` when it
    /// cannot be read or no pair is valid); the buffer stays mapped.
    fn read_sample(&self, i: usize) -> Option<(u64, u64)> {
        let e = &self.entries[i];
        let n_words = 2 * e.pairs.min(MAX_TIMED_SUBMITS);
        let mut words = [0u64; 2 * MAX_TIMED_SUBMITS];
        let m = e.readback.get_mapped_range(..).ok()?;
        for (w, b) in words.iter_mut().zip(m.chunks_exact(8)).take(n_words) {
            let mut le = [0u8; 8];
            le.copy_from_slice(b);
            *w = u64::from_le_bytes(le);
        }
        drop(m);
        let total = sum_pairs_ns(&words[..n_words], self.period_ns)?;
        let probes = words[..n_words]
            .chunks_exact(2)
            .enumerate()
            .filter(|(k, _)| e.probe_mask & (1 << k) != 0)
            .filter_map(|(_, p)| gpu_sample_ns(p[0], p[1], self.period_ns))
            .fold(0u64, u64::saturating_add);
        Some((total, probes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn zero_reversed_and_bad_period_samples_are_discarded() {
        assert_eq!(gpu_sample_ns(0, 10, 1.0), None);
        assert_eq!(gpu_sample_ns(10, 0, 1.0), None);
        assert_eq!(gpu_sample_ns(10, 10, 1.0), None);
        assert_eq!(gpu_sample_ns(11, 10, 1.0), None);
        for p in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(gpu_sample_ns(10, 20, p), None, "period {p}");
        }
        // Below 1 ns after scaling.
        assert_eq!(gpu_sample_ns(10, 11, 0.5), None);
        assert_eq!(gpu_sample_ns(10, 12, 0.5), Some(1));
        assert_eq!(gpu_sample_ns(1_000, 2_000, 1.0), Some(1_000));
        assert_eq!(gpu_sample_ns(1_000, 2_000, 41.666_668), Some(41_666));
        assert_eq!(gpu_sample_ns(1, u64::MAX, f32::MAX), Some(u64::MAX));
    }

    #[test]
    fn one_pair_sums_to_its_own_sample() {
        for (s, e, p) in [
            (1_000, 2_000, 1.0),
            (1_000, 2_000, 41.666_668),
            (10, 12, 0.5),
        ] {
            assert_eq!(sum_pairs_ns(&[s, e], p), gpu_sample_ns(s, e, p));
        }
        assert_eq!(sum_pairs_ns(&[1_000, 2_000], 1.0), Some(1_000));
    }

    #[test]
    fn pairs_add_and_the_gap_between_them_is_excluded() {
        // Submission 1 runs 100..400, the GPU idles 400..10_000 while the
        // CPU encodes surface 2, submission 2 runs 10_000..10_250.
        let words = [100, 400, 10_000, 10_250];
        assert_eq!(sum_pairs_ns(&words, 1.0), Some(300 + 250));
        assert_eq!(sum_pairs_ns(&words, 2.0), Some(2 * (300 + 250)));
        // Not the first start to the last end.
        assert_ne!(sum_pairs_ns(&words, 1.0), gpu_sample_ns(100, 10_250, 1.0));
    }

    #[test]
    fn invalid_pairs_are_skipped() {
        // Zero start, reversed, equal: each counts nothing.
        let words = [0, 50, 100, 400, 900, 800, 1_000, 1_000, 2_000, 2_010];
        assert_eq!(sum_pairs_ns(&words, 1.0), Some(300 + 10));
        // A trailing odd word is ignored.
        assert_eq!(sum_pairs_ns(&[100, 400, 7], 1.0), Some(300));
    }

    #[test]
    fn no_valid_pair_is_none() {
        assert_eq!(sum_pairs_ns(&[], 1.0), None);
        assert_eq!(sum_pairs_ns(&[0, 10, 20, 0, 30, 30], 1.0), None);
        assert_eq!(sum_pairs_ns(&[10, 20, 30, 40], 0.0), None);
        assert_eq!(sum_pairs_ns(&[10, 20, 30, 40], f32::NAN), None);
    }

    #[test]
    fn sum_saturates() {
        let words = [1, u64::MAX, 1, u64::MAX, 5, 10];
        assert_eq!(sum_pairs_ns(&words, f32::MAX), Some(u64::MAX));
        assert_eq!(
            sum_pairs_ns(&[1, u64::MAX, 1, u64::MAX], 1.0),
            Some(u64::MAX)
        );
    }

    /// SPEC §4 Subphase 7.1 deliverable 1 / #319: the pending-timeout
    /// decision. A pending entry just below the limit is left alone (its
    /// map state is not even asked); at the limit a mapped buffer is read
    /// (recovered) and an unmapped one abandoned; mapped and failed entries
    /// are read and discarded at any age; a free entry is never touched.
    #[test]
    fn pending_entries_time_out_at_the_limit_only() {
        let never = || -> bool { panic!("map state asked") };
        let t = PENDING_TIMEOUT_FRAMES;
        assert!(t > GPU_TIMER_RING as u64);
        assert_eq!(settle(PENDING, 0, never), Settle::Keep);
        assert_eq!(settle(PENDING, t - 1, never), Settle::Keep);
        assert_eq!(settle(PENDING, t, || true), Settle::Recover);
        assert_eq!(settle(PENDING, t, || false), Settle::Abandon);
        assert_eq!(settle(PENDING, u64::MAX, || true), Settle::Recover);
        for age in [0, t - 1, t, u64::MAX] {
            assert_eq!(settle(MAPPED, age, never), Settle::Read, "age {age}");
            assert_eq!(settle(FAILED, age, never), Settle::Discard, "age {age}");
            assert_eq!(settle(FREE, age, never), Settle::Keep, "age {age}");
        }
    }

    /// SPEC §4 Subphase 7.1 deliverable 1 / #319: a map callback completes
    /// only the request of its own generation; a stale (late) callback of
    /// an entry that was timed out and reused changes nothing, and a
    /// completed or freed entry is never overwritten.
    #[test]
    fn stale_generation_callbacks_are_ignored() {
        let word = AtomicU64::new(pack(7, PENDING));
        assert!(!complete(&word, 6, true), "stale generation");
        assert_eq!(word.load(Ordering::Acquire), pack(7, PENDING));
        assert!(complete(&word, 7, true));
        assert_eq!(word.load(Ordering::Acquire), pack(7, MAPPED));
        assert!(!complete(&word, 7, false), "already completed");
        assert_eq!(word.load(Ordering::Acquire), pack(7, MAPPED));
        word.store(pack(7, FREE), Ordering::Release);
        assert!(!complete(&word, 7, true), "freed (timed out) entry");
        assert_eq!(state_of(word.load(Ordering::Acquire)), FREE);
        word.store(pack(8, PENDING), Ordering::Release);
        assert!(!complete(&word, 7, true), "reused entry, late callback");
        assert!(complete(&word, 8, false));
        assert_eq!(word.load(Ordering::Acquire), pack(8, FAILED));
    }

    /// SPEC §4 Subphase 7.1 deliverable 1 / #319: an entry whose callback
    /// was dropped (it stays `PENDING`) is resolved after exactly
    /// `PENDING_TIMEOUT_FRAMES` collects and becomes free again, so the
    /// ring's frames are timed afterwards: a GPU-free model of `collect`'s
    /// clock over one entry.
    #[test]
    fn a_dropped_callback_frees_its_entry_after_the_timeout() {
        for mapped in [true, false] {
            let word = AtomicU64::new(pack(1, PENDING));
            let pending_since = 5u64;
            let mut frames = pending_since;
            let resolved = loop {
                frames += 1;
                let age = frames.saturating_sub(pending_since);
                match settle(state_of(word.load(Ordering::Acquire)), age, || mapped) {
                    Settle::Keep => assert!(age < PENDING_TIMEOUT_FRAMES),
                    other => {
                        word.store(pack(1, FREE), Ordering::Release);
                        break (other, age);
                    }
                }
                assert!(age <= PENDING_TIMEOUT_FRAMES, "bounded");
            };
            let expect = if mapped {
                Settle::Recover
            } else {
                Settle::Abandon
            };
            assert_eq!(resolved, (expect, PENDING_TIMEOUT_FRAMES));
            assert_eq!(state_of(word.load(Ordering::Acquire)), FREE);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// The decision depends on the age only for a pending entry, and
        /// there exactly on `age >= PENDING_TIMEOUT_FRAMES`.
        #[test]
        fn settle_times_out_exactly_at_the_limit(
            state in 0u8..=4,
            age in prop_oneof![0u64..2 * PENDING_TIMEOUT_FRAMES, any::<u64>()],
            mapped in any::<bool>(),
        ) {
            let mut asked = false;
            let got = settle(state, age, || { asked = true; mapped });
            let expect = match state {
                MAPPED => Settle::Read,
                FAILED => Settle::Discard,
                PENDING if age >= PENDING_TIMEOUT_FRAMES && mapped => Settle::Recover,
                PENDING if age >= PENDING_TIMEOUT_FRAMES => Settle::Abandon,
                _ => Settle::Keep,
            };
            prop_assert_eq!(got, expect);
            prop_assert_eq!(asked, state == PENDING && age >= PENDING_TIMEOUT_FRAMES);
        }

        /// Packing keeps the state and orders generations above it.
        #[test]
        fn pack_round_trips_the_state(generation in 0u64..1 << 56, state in 0u8..=3) {
            prop_assert_eq!(state_of(pack(generation, state)), state);
            prop_assert_eq!(pack(generation, state) >> 8, generation);
        }

        /// A kept sample is positive and within rounding of
        /// `(end - start) · period`; it is kept exactly when both
        /// timestamps are nonzero, `end > start`, the period is positive
        /// and the product reaches 1 ns.
        #[test]
        fn samples_scale_by_the_period(
            start in 0u64..1u64 << 50,
            delta in 0u64..1u64 << 40,
            reversed in any::<bool>(),
            period in 0.01f32..100.0,
        ) {
            let (s, e) = if reversed { (start + delta, start) } else { (start, start + delta) };
            let exact = delta as f64 * f64::from(period);
            match gpu_sample_ns(s, e, period) {
                Some(ns) => {
                    prop_assert!(s != 0 && e > s);
                    prop_assert!(ns >= 1);
                    prop_assert!((ns as f64 - exact).abs() <= 1.0 + exact * 1e-12, "{ns} vs {exact}");
                }
                None => prop_assert!(s == 0 || e <= s || exact < 1.0),
            }
        }

        /// The frame sum equals the saturating sum of the per-pair samples
        /// over the valid pairs, and is `None` exactly when none is valid.
        #[test]
        fn frame_sum_is_the_sum_of_valid_pairs(
            pairs in proptest::collection::vec((0u64..1u64 << 40, 0u64..1u64 << 30, any::<bool>()), 0..=MAX_TIMED_SUBMITS),
            period in 0.01f32..100.0,
        ) {
            let words: Vec<u64> = pairs
                .iter()
                .flat_map(|&(s, d, rev)| if rev { [s + d, s] } else { [s, s + d] })
                .collect();
            let valid: Vec<u64> = words
                .chunks_exact(2)
                .filter_map(|p| gpu_sample_ns(p[0], p[1], period))
                .collect();
            let expect = (!valid.is_empty())
                .then(|| valid.iter().fold(0u64, |a, &b| a.saturating_add(b)));
            prop_assert_eq!(sum_pairs_ns(&words, period), expect);
        }
    }

    /// Device-loss GPU-timer tests (gpu-tests, #232): one headless context
    /// for this module (lavapipe must not have two devices alive at once).
    #[cfg(feature = "gpu-tests")]
    mod gpu {
        use super::*;
        use crate::profiler::Profiler;
        use std::sync::OnceLock;

        fn ctx() -> Option<&'static GpuContext> {
            static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
            CTX.get_or_init(|| pin_render::gpu::context_for_tests("gpu_timer"))
                .as_ref()
        }

        /// SPEC §4 Subphase 5.4 item 4 / #232 deliverable 3: `into_profiler`
        /// returns the same profiler writer the timer was built with:
        /// samples recorded before and through the timer stay in the
        /// profiler, and samples recorded through the returned writer reach
        /// the same reader. `try_new` gives the profiler back on a device
        /// without timestamps and otherwise agrees with `new`.
        #[test]
        fn into_profiler_returns_the_same_profiler_with_its_samples() {
            let Some(ctx) = ctx() else { return };
            let Profiler {
                mut present,
                reader,
                ..
            } = Profiler::new();
            present.record_frame_ns(1_000);
            let timer = match GpuFrameTimer::try_new(ctx, present) {
                Ok(t) => t,
                Err(mut back) => {
                    // No timestamps on this device: the same writer comes
                    // back unchanged (`new` would return `None`).
                    assert!(!GpuFrameTimer::supported(ctx));
                    back.record_frame_ns(2_000);
                    assert_eq!(reader.snapshot().gpu_frame.count, 2);
                    println!("[gpu_timer] SKIP the timed half: no TIMESTAMP_QUERY");
                    return;
                }
            };
            assert!(GpuFrameTimer::supported(ctx));
            let mut timer = timer;
            // Time a few empty frames and collect until every one settled
            // (recorded, or discarded on a driver with zero timestamps);
            // bounded by iterations, never by a clock (R6).
            let frames = 3u64;
            for n in 1..=frames {
                timer.begin_frame();
                let frame = ctx
                    .device()
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None })
                    .finish();
                ctx.queue().submit(timer.bracket(frame));
                timer.end_frame(&mut |cb| {
                    ctx.queue().submit([cb]);
                });
                for _ in 0..100_000 {
                    if timer.recorded() + timer.discarded() == n {
                        break;
                    }
                    let _ = ctx.device().poll(wgpu::PollType::Poll);
                    timer.collect();
                    std::thread::yield_now();
                }
            }
            let timed = timer.recorded();
            assert_eq!(
                timed + timer.discarded(),
                frames,
                "every timed frame settled"
            );
            let mut back = timer.into_profiler();
            assert_eq!(
                reader.snapshot().gpu_frame.count,
                1 + timed,
                "the samples recorded before and through the timer are kept"
            );
            back.record_frame_ns(3_000);
            let snap = reader.snapshot().gpu_frame;
            assert_eq!(
                snap.count,
                2 + timed,
                "the returned writer feeds the same reader"
            );
            // A new timer on the (same) device takes the writer again.
            let again = GpuFrameTimer::try_new(ctx, back).expect("timestamps are supported");
            assert_eq!(again.recorded(), 0);
            drop(again.into_profiler());
            assert_eq!(reader.snapshot().gpu_frame.count, 2 + timed);
        }

        /// Times one empty frame on `timer`, waits for the device and
        /// collects once (bounded by the device wait, never a clock).
        fn timed_frame(ctx: &GpuContext, timer: &mut GpuFrameTimer) {
            timer.begin_frame();
            let frame = ctx
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None })
                .finish();
            ctx.queue().submit(timer.bracket(frame));
            timer.end_frame(&mut |cb| {
                ctx.queue().submit([cb]);
            });
            pin_render::gpu::wait_for_device(ctx.device(), pin_render::gpu::READBACK_WAIT_TIMEOUT)
                .expect("device wait");
            timer.collect();
        }

        /// SPEC §4 Subphase 7.1 deliverable 1 / #319 deliverable 2: GPU
        /// frame timing resumes after a dropped map callback. Entry 0's map
        /// is requested for real and its callback made stale (as if wgpu
        /// dropped it: the buffer gets mapped but the entry stays
        /// `PENDING`); entry 1 is forced `PENDING` with no map at all. The
        /// ring stalls (no frame is timed) until `PENDING_TIMEOUT_FRAMES`
        /// collects, then entry 0 is read (recovered) and entry 1 abandoned
        /// (timed out), and every later frame is timed again, over more
        /// than `GPU_TIMER_RING` frames, with nothing left in flight.
        #[test]
        fn gpu_timing_resumes_after_a_dropped_map_callback() {
            let Some(ctx) = ctx() else { return };
            let Profiler { present, .. } = Profiler::new();
            let Ok(mut timer) = GpuFrameTimer::try_new(ctx, present) else {
                println!("[gpu_timer] SKIP dropped-callback resume: no TIMESTAMP_QUERY");
                return;
            };
            // A baseline frame: does this driver write usable timestamps?
            timed_frame(ctx, &mut timer);
            assert_eq!(timer.recorded() + timer.discarded(), 1, "baseline settled");
            let valid = timer.recorded() == 1;
            let (rec0, dis0) = (timer.recorded(), timer.discarded());
            assert_eq!(timer.in_flight(), 0);

            // Entry `a` (next): a real map whose callback no longer counts.
            let a = timer.next;
            timer.begin_frame();
            assert!(timer.is_timing());
            let frame = ctx
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None })
                .finish();
            ctx.queue().submit(timer.bracket(frame));
            timer.end_frame(&mut |cb| {
                ctx.queue().submit([cb]);
            });
            {
                let e = &mut timer.entries[a];
                e.generation += 1;
                e.state
                    .store(pack(e.generation, PENDING), Ordering::Release);
            }
            // Entry `b` (the next one): pending with no map requested.
            let b = timer.next;
            assert_ne!(a, b);
            {
                let since = timer.frames;
                let e = &mut timer.entries[b];
                e.generation += 1;
                e.pending_since = since;
                e.state
                    .store(pack(e.generation, PENDING), Ordering::Release);
            }
            pin_render::gpu::wait_for_device(ctx.device(), pin_render::gpu::READBACK_WAIT_TIMEOUT)
                .expect("device wait");
            assert!(
                pin_render::gpu::buffer_is_mapped(&timer.entries[a].readback),
                "the stale callback's buffer is mapped"
            );
            assert_eq!(
                timer.entries[a].state(),
                PENDING,
                "the callback was ignored"
            );

            // The ring stalls until the timeout.
            for k in 1..PENDING_TIMEOUT_FRAMES {
                timed_frame(ctx, &mut timer);
                assert_eq!(timer.in_flight(), 2, "collect {k}");
                assert_eq!((timer.recorded(), timer.discarded()), (rec0, dis0));
                assert_eq!((timer.recovered(), timer.timed_out()), (0, 0));
            }
            timed_frame(ctx, &mut timer);
            assert_eq!(timer.recovered(), 1, "the mapped entry is read");
            assert_eq!(timer.timed_out(), 1, "the unmapped entry is abandoned");
            assert_eq!(timer.in_flight(), 0);
            assert_eq!(timer.recorded() + timer.discarded(), rec0 + dis0 + 2);
            if valid {
                assert_eq!(timer.recorded(), rec0 + 1, "the recovered frame's sample");
            }

            // Timing resumes over more than the ring.
            let (rec1, dis1) = (timer.recorded(), timer.discarded());
            let more = 3 * GPU_TIMER_RING as u64;
            for k in 1..=more {
                timed_frame(ctx, &mut timer);
                assert!(timer.in_flight() <= GPU_TIMER_RING);
                assert_eq!(timer.in_flight(), 0, "frame {k} settled");
                assert_eq!(
                    timer.recorded() + timer.discarded(),
                    rec1 + dis1 + k,
                    "frame {k} timed"
                );
                if valid {
                    assert_eq!(timer.recorded(), rec1 + k, "frame {k} recorded");
                }
            }
            assert_eq!((timer.recovered(), timer.timed_out()), (1, 1));
            println!(
                "[gpu_timer] dropped-callback resume: recorded {} discarded {} recovered {} timed out {}",
                timer.recorded(),
                timer.discarded(),
                timer.recovered(),
                timer.timed_out()
            );
        }

        /// The grey-box table's visuals (the bundle is built as
        /// `tests/support` does), on an 8 MiB stack.
        fn greybox_visuals() -> crate::orchestrator::TableVisuals {
            use pin_assetgen::{TableMeta, generate_kit};
            use pin_core::schema::table::TableManifest;
            use pin_tablegen::layout::parse_layout;
            use pin_tablegen::{generate, write_bundle};
            std::thread::Builder::new()
                .stack_size(8 << 20)
                .spawn(|| {
                    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../tables/greybox");
                    let out = std::env::temp_dir()
                        .join(format!("pin_app_gpu_timer_unit_{}", std::process::id()));
                    let _ = std::fs::remove_dir_all(&out);
                    std::fs::create_dir_all(&out).unwrap();
                    let layout_text = std::fs::read_to_string(src.join("layout.toml")).unwrap();
                    let table_text = std::fs::read_to_string(src.join("table.toml")).unwrap();
                    let layout = parse_layout(&layout_text).unwrap();
                    let base = TableManifest::from_toml_str(&table_text).unwrap();
                    write_bundle(&generate(&layout, &base).unwrap(), &out).unwrap();
                    for f in [
                        "rules.lua",
                        "backglass.toml",
                        "layout.toml",
                        "glass.toml",
                        "display/scene_attract.toml",
                        "display/scene_score.toml",
                        "display/scene_game_over.toml",
                        "display/scene_powerball_mania.toml",
                    ] {
                        let to = out.join(f);
                        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                        std::fs::copy(src.join(f), &to).unwrap();
                    }
                    let hex = |c: &str| {
                        let h = c.trim_start_matches('#');
                        let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap();
                        [b(0), b(2), b(4)]
                    };
                    let meta = TableMeta {
                        title: base.meta.name.clone(),
                        palette: base.meta.palette.iter().map(|c| hex(c)).collect(),
                        seed: 0,
                    };
                    generate_kit(&meta, &out).unwrap();
                    let checked = crate::orchestrator::validate_table(&out).unwrap();
                    crate::orchestrator::TableVisuals::of(&checked)
                })
                .expect("spawn")
                .join()
                .unwrap_or_else(|e| std::panic::resume_unwind(e))
        }

        /// SPEC §4 Subphase 5.4 item 4 / #232 deliverable 3:
        /// `AppSurfaces::take_gpu_timer` is `None` before a timer is set,
        /// removes the timer `set_gpu_timer` installed (so
        /// `gpu_timer()` is `None` afterwards), and the taken timer still
        /// gives its profiler writer back through `into_profiler`.
        #[test]
        fn app_surfaces_take_gpu_timer_removes_the_timer_and_keeps_its_profiler() {
            use crate::orchestrator::AppSurfaces;
            use crate::orchestrator::TableRenderOptions;
            use pin_render::gpu::SurfaceOptions;
            let Some(ctx) = ctx() else { return };
            let visuals = greybox_visuals();
            let mut surfaces = AppSurfaces::new(
                ctx,
                Vec::new(),
                SurfaceOptions {
                    vrr: false,
                    force_presenter_thread: false,
                },
                &visuals,
                TableRenderOptions::default(),
            )
            .expect("an empty AppSurfaces");
            assert!(surfaces.take_gpu_timer().is_none(), "no timer set yet");
            let Profiler {
                mut present,
                reader,
                ..
            } = Profiler::new();
            present.record_frame_ns(1_000);
            let Ok(timer) = GpuFrameTimer::try_new(ctx, present) else {
                println!("[gpu_timer] SKIP take_gpu_timer: no TIMESTAMP_QUERY");
                return;
            };
            surfaces.set_gpu_timer(timer);
            assert!(surfaces.gpu_timer().is_some());
            let taken = surfaces.take_gpu_timer().expect("the timer set");
            assert!(surfaces.gpu_timer().is_none(), "taken out of the surfaces");
            assert!(surfaces.take_gpu_timer().is_none(), "taken once");
            let mut back = taken.into_profiler();
            back.record_frame_ns(2_000);
            assert_eq!(reader.snapshot().gpu_frame.count, 2);
        }
    }
}
