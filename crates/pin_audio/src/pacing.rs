//! Pacing an output stream to the device's pulls, and timing a sound
//! command to the device.
//!
//! An audio device takes its data from the output stream in pulls: every
//! device period (10 ms on a common shared-mode backend) it takes one
//! period of frames at once. Audio written right after a pull waits for the
//! next one, so the latency of a block is set by the pull that takes it,
//! not by how much is queued when it is written. The engine therefore
//! renders just before the pull ([`decide`]): it tops the stream up to
//! one pull plus a cushion when the predicted pull is less than the lead
//! time away, and otherwise waits.
//!
//! * [`PullLog`]: written by the backend's pull callback (the device
//!   thread), read by the audio thread. Lock- and allocation-free atomics: the
//!   time and size of every pull, the bytes the stream supplied, and the
//!   underruns (pulls that found the stream short).
//! * [`decide`]: the pure pacing rule.
//! * [`OutputClock`]: the audio thread's record of which stream byte each
//!   sound command's block starts at; resolved against the pulls, it gives
//!   the measured time from the command to the pull that hands its first
//!   frame to the device.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};

/// Pulls kept in the [`PullLog`] ring (more than the audio thread can miss
/// between two wakes).
pub const PULL_RING: usize = 32;

/// Sound-command blocks [`OutputClock`] tracks until their pull (later
/// ones are counted as untracked).
pub const PENDING_BLOCKS: usize = 32;

/// The pulls a device made from one output stream. One writer (the device
/// thread's pull callback), one reader (the audio thread).
#[derive(Debug)]
pub struct PullLog {
    /// Pulls recorded (also the next ring slot to write).
    pulls: AtomicU64,
    /// Pulls whose recording started (`pulls`, or one more while a pull is
    /// being written): a reader rejects a slot the writer may be reusing.
    started: AtomicU64,
    /// Per ring slot: pull time (ns), stream bytes supplied before this
    /// pull, bytes this pull supplied.
    ring: [[AtomicU64; 3]; PULL_RING],
    /// Bytes the stream supplied over all pulls.
    supplied: AtomicU64,
    /// Bytes the last pull asked for.
    last_request: AtomicU64,
    /// Time of the last pull, ns.
    last_ns: AtomicU64,
    /// `true` once the engine wrote its first block: pulls before it are
    /// not underruns.
    armed: AtomicBool,
    /// `true` once the engine stopped writing: later pulls are not
    /// underruns.
    disarmed: AtomicBool,
    underruns: AtomicU64,
    underrun_bytes: AtomicU64,
    /// Time of the first and the last underrun, ns (0: none).
    first_underrun_ns: AtomicU64,
    last_underrun_ns: AtomicU64,
    /// Longest and shortest time between two pulls, ns.
    max_interval_ns: AtomicU64,
    min_interval_ns: AtomicU64,
}

impl Default for PullLog {
    fn default() -> Self {
        Self::new()
    }
}

impl PullLog {
    /// No pulls.
    pub fn new() -> Self {
        Self {
            pulls: AtomicU64::new(0),
            started: AtomicU64::new(0),
            ring: core::array::from_fn(|_| Default::default()),
            supplied: AtomicU64::new(0),
            last_request: AtomicU64::new(0),
            last_ns: AtomicU64::new(0),
            armed: AtomicBool::new(false),
            disarmed: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            underrun_bytes: AtomicU64::new(0),
            first_underrun_ns: AtomicU64::new(0),
            last_underrun_ns: AtomicU64::new(0),
            max_interval_ns: AtomicU64::new(0),
            min_interval_ns: AtomicU64::new(u64::MAX),
        }
    }

    /// Records one pull at `now_ns` that asked for `total` bytes while the
    /// stream lacked `missing` of them (the backend's pull callback).
    pub fn pull(&self, now_ns: u64, missing: u64, total: u64) {
        let missing = missing.min(total);
        let got = total - missing;
        let before = self.supplied.load(Ordering::Relaxed);
        let n = self.pulls.load(Ordering::Relaxed);
        self.started.store(n + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        let slot = &self.ring[(n % PULL_RING as u64) as usize];
        slot[0].store(now_ns, Ordering::Relaxed);
        slot[1].store(before, Ordering::Relaxed);
        slot[2].store(got, Ordering::Relaxed);
        self.supplied.store(before + got, Ordering::Relaxed);
        if n > 0 {
            let gap = now_ns.saturating_sub(self.last_ns.load(Ordering::Relaxed));
            self.max_interval_ns.fetch_max(gap, Ordering::Relaxed);
            self.min_interval_ns.fetch_min(gap, Ordering::Relaxed);
        }
        self.last_request.store(total, Ordering::Relaxed);
        self.last_ns.store(now_ns, Ordering::Relaxed);
        if missing > 0
            && self.armed.load(Ordering::Relaxed)
            && !self.disarmed.load(Ordering::Relaxed)
        {
            if self.underruns.fetch_add(1, Ordering::Relaxed) == 0 {
                self.first_underrun_ns.store(now_ns, Ordering::Relaxed);
            }
            self.last_underrun_ns.store(now_ns, Ordering::Relaxed);
            self.underrun_bytes.fetch_add(missing, Ordering::Relaxed);
        }
        // Publishes the slot and the totals above.
        self.pulls.store(n + 1, Ordering::Release);
    }

    /// The engine wrote its first block: count underruns from now on.
    pub fn arm(&self) {
        self.armed.store(true, Ordering::Relaxed);
    }

    /// The engine stopped writing: later short pulls are not underruns.
    pub fn disarm(&self) {
        self.disarmed.store(true, Ordering::Relaxed);
    }

    /// Pulls recorded so far.
    pub fn pulls(&self) -> u64 {
        self.pulls.load(Ordering::Acquire)
    }

    /// The latest pull: its time and the bytes it asked for (`None` before
    /// any pull).
    pub fn last(&self) -> Option<(u64, u64)> {
        (self.pulls() > 0).then(|| {
            (
                self.last_ns.load(Ordering::Relaxed),
                self.last_request.load(Ordering::Relaxed),
            )
        })
    }

    /// Pull `i` (0-based) as `(time ns, bytes supplied before it, bytes it
    /// supplied)`, `None` if it is not recorded yet or was overwritten.
    pub fn get(&self, i: u64) -> Option<(u64, u64, u64)> {
        let n = self.pulls();
        if i >= n || n - i >= PULL_RING as u64 {
            return None;
        }
        let slot = &self.ring[(i % PULL_RING as u64) as usize];
        let v = (
            slot[0].load(Ordering::Relaxed),
            slot[1].load(Ordering::Relaxed),
            slot[2].load(Ordering::Relaxed),
        );
        // The writer may have started reusing the slot while it was read.
        fence(Ordering::Acquire);
        (self.started.load(Ordering::Relaxed) - i < PULL_RING as u64).then_some(v)
    }

    /// Underruns counted while armed: pulls that found the stream short.
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    /// Bytes those underruns lacked.
    pub fn underrun_bytes(&self) -> u64 {
        self.underrun_bytes.load(Ordering::Relaxed)
    }

    /// The longest time between two consecutive pulls, ns (0 before two
    /// pulls).
    pub fn max_interval_ns(&self) -> u64 {
        self.max_interval_ns.load(Ordering::Relaxed)
    }

    /// The shortest time between two consecutive pulls, ns (0 before two
    /// pulls).
    pub fn min_interval_ns(&self) -> u64 {
        match self.min_interval_ns.load(Ordering::Relaxed) {
            u64::MAX => 0,
            v => v,
        }
    }

    /// When the first and the last underrun happened (`None`: none).
    pub fn underrun_span(&self) -> Option<(u64, u64)> {
        (self.underruns() > 0).then(|| {
            (
                self.first_underrun_ns.load(Ordering::Relaxed),
                self.last_underrun_ns.load(Ordering::Relaxed),
            )
        })
    }
}

/// The pacing parameters of a device stream.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Pacing {
    /// How long before a predicted pull the stream is topped up, ns.
    pub lead_ns: u64,
    /// Bytes kept beyond one pull when topping up.
    pub cushion_bytes: u64,
    /// Bytes kept queued while no pull was seen yet (or the pull clock is
    /// unusable).
    pub fallback_bytes: u64,
    /// Longest sleep between two checks, ns.
    pub poll_ns: u64,
    /// Bytes per second of the stream (to turn a pull size into the
    /// device period).
    pub bytes_per_second: u64,
}

/// Device periods [`decide`] trusts: 0.5 ms to 100 ms. Outside it the
/// fallback target applies.
pub const PERIOD_RANGE_NS: (u64, u64) = (500_000, 100_000_000);

/// Device pulls after the first write during which [`decide_warming`]
/// keeps the stream at the fallback level (about 0.5 s of 10 ms pulls):
/// the audio thread's first wakes after start-up run late (first use of
/// the mixer's buffers, the scheduling change), and an empty stream then
/// is an audible gap.
pub const WARMUP_PULLS: u64 = 50;

/// Whether the stream is still warming up: `armed_at` is the pull count at
/// the first write (`None`: nothing written yet), `pulls` the count now.
pub fn warming(armed_at: Option<u64>, pulls: u64) -> bool {
    armed_at.is_none_or(|at| pulls.saturating_sub(at) < WARMUP_PULLS)
}

/// [`decide`], but while `warming` the stream is also kept at no less than
/// the fallback level (rendering at once below it).
pub fn decide_warming(
    p: &Pacing,
    last: Option<(u64, u64)>,
    now_ns: u64,
    queued: u64,
    warming: bool,
) -> Decision {
    if warming && queued < p.fallback_bytes {
        return Decision {
            render: true,
            wait_ns: 0,
        };
    }
    decide(p, last, now_ns, queued)
}

/// What the audio thread does now.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Render (and write) one more block now.
    pub render: bool,
    /// Sleep this long before checking again (0: check again at once).
    pub wait_ns: u64,
}

/// The pacing rule. `last` is the latest pull (time, bytes asked for),
/// `now_ns` the clock the pulls are stamped on, `queued` the bytes in the
/// stream.
///
/// With a pull seen and a plausible period (the pull size at the stream
/// rate, within [`PERIOD_RANGE_NS`]), the next pull is predicted one period
/// after the last (or now, if that is past). Inside the lead window before
/// it the stream is topped up to one pull plus the cushion; outside it
/// nothing is rendered and the wait runs to the window (at most the poll
/// interval). Without a usable pull clock the stream is kept at the
/// fallback level, checked every poll interval.
pub fn decide(p: &Pacing, last: Option<(u64, u64)>, now_ns: u64, queued: u64) -> Decision {
    let period = last.and_then(|(_, bytes)| {
        let ns = u128::from(bytes) * 1_000_000_000 / u128::from(p.bytes_per_second.max(1));
        u64::try_from(ns)
            .ok()
            .filter(|ns| (PERIOD_RANGE_NS.0..=PERIOD_RANGE_NS.1).contains(ns))
    });
    let (Some((last_ns, bytes)), Some(period)) = (last, period) else {
        return Decision {
            render: queued < p.fallback_bytes,
            wait_ns: if queued < p.fallback_bytes {
                0
            } else {
                p.poll_ns
            },
        };
    };
    let next = last_ns.saturating_add(period).max(now_ns);
    let window = next.saturating_sub(p.lead_ns);
    if now_ns >= window {
        if queued < bytes + p.cushion_bytes {
            return Decision {
                render: true,
                wait_ns: 0,
            };
        }
        // Topped up: the next window opens a period after this pull.
        let following = next.saturating_add(period).saturating_sub(p.lead_ns);
        return Decision {
            render: false,
            wait_ns: following.saturating_sub(now_ns).clamp(1, p.poll_ns.max(1)),
        };
    }
    Decision {
        render: false,
        wait_ns: (window - now_ns).min(p.poll_ns),
    }
}

/// One sound-command block waiting for its pull.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct Pending {
    /// Stream byte the block starts at.
    start: u64,
    /// The earliest time its commands can have been issued, ns.
    since_ns: u64,
    /// Commands it carries.
    commands: u64,
}

/// Matches sound-command blocks to the pulls that take them (audio thread
/// only; fixed storage, no allocation).
#[derive(Debug)]
pub struct OutputClock {
    pending: [Pending; PENDING_BLOCKS],
    len: usize,
    /// Next pull of the [`PullLog`] to read.
    cursor: u64,
    /// Bytes written to the stream so far.
    written: u64,
    /// Commands whose block could not be tracked (table full or pulls
    /// missed).
    untracked: u64,
}

impl Default for OutputClock {
    fn default() -> Self {
        Self::new()
    }
}

/// One command block resolved to its pull: the commands it carried and the
/// time from their earliest possible issue to the start of their first
/// frame's playback in that pull (ns, excluding the device's own latency).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// Commands in the block.
    pub commands: u64,
    /// Command to device hand-off, ns.
    pub to_device_ns: u64,
}

impl OutputClock {
    /// Nothing written.
    pub const fn new() -> Self {
        Self {
            pending: [Pending {
                start: 0,
                since_ns: 0,
                commands: 0,
            }; PENDING_BLOCKS],
            len: 0,
            cursor: 0,
            written: 0,
            untracked: 0,
        }
    }

    /// Bytes written so far.
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Commands not timed (see [`OutputClock`]).
    pub fn untracked(&self) -> u64 {
        self.untracked
    }

    /// A block of `bytes` was written; it carries `commands` commands
    /// issued no earlier than `since_ns`.
    pub fn wrote(&mut self, bytes: u64, commands: u64, since_ns: u64) {
        if commands > 0 {
            if self.len < PENDING_BLOCKS {
                self.pending[self.len] = Pending {
                    start: self.written,
                    since_ns,
                    commands,
                };
                self.len += 1;
            } else {
                self.untracked += commands;
            }
        }
        self.written += bytes;
    }

    /// Reads the pulls recorded since the last call and hands every block
    /// they reached to `out`. `bytes_per_second` places a block inside its
    /// pull.
    pub fn resolve(&mut self, log: &PullLog, bytes_per_second: u64, mut out: impl FnMut(Resolved)) {
        let n = log.pulls();
        while self.cursor < n {
            let Some((t, before, got)) = log.get(self.cursor) else {
                // Overwritten before it was read: the blocks it took are lost.
                self.cursor = (n + 1)
                    .saturating_sub(PULL_RING as u64)
                    .max(self.cursor + 1);
                let end = log.get(self.cursor).map_or(u64::MAX, |(_, b, _)| b);
                self.drop_before(end);
                continue;
            };
            self.cursor += 1;
            let end = before + got;
            let mut kept = 0;
            for i in 0..self.len {
                let p = self.pending[i];
                if p.start < end {
                    let offset = p.start.saturating_sub(before);
                    let offset_ns = u64::try_from(
                        u128::from(offset) * 1_000_000_000 / u128::from(bytes_per_second.max(1)),
                    )
                    .unwrap_or(u64::MAX);
                    out(Resolved {
                        commands: p.commands,
                        to_device_ns: t.saturating_sub(p.since_ns).saturating_add(offset_ns),
                    });
                } else {
                    self.pending[kept] = p;
                    kept += 1;
                }
            }
            self.len = kept;
        }
    }

    fn drop_before(&mut self, end: u64) {
        let mut kept = 0;
        for i in 0..self.len {
            let p = self.pending[i];
            if p.start < end {
                self.untracked += p.commands;
            } else {
                self.pending[kept] = p;
                kept += 1;
            }
        }
        self.len = kept;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// 48 kHz 7.1 f32: 1.536 MB/s; a 480-frame pull is 15 360 bytes (10 ms).
    const BPS: u64 = 48_000 * 32;
    const PULL: u64 = 480 * 32;
    const BLOCK: u64 = 256 * 32;
    const MS: u64 = 1_000_000;

    fn pacing() -> Pacing {
        Pacing {
            lead_ns: 2 * MS,
            cushion_bytes: 0,
            fallback_bytes: 4 * BLOCK,
            poll_ns: MS,
            bytes_per_second: BPS,
        }
    }

    #[test]
    fn without_a_pull_the_fallback_level_is_kept() {
        let p = pacing();
        assert_eq!(
            decide(&p, None, 0, 0),
            Decision {
                render: true,
                wait_ns: 0
            }
        );
        assert_eq!(
            decide(&p, None, 0, 4 * BLOCK),
            Decision {
                render: false,
                wait_ns: MS
            }
        );
        // A pull size giving an implausible period (0 bytes; 1 s) also falls back.
        assert!(!decide(&p, Some((0, 0)), 5, 4 * BLOCK).render);
        assert!(decide(&p, Some((0, BPS)), 5, 0).render);
        assert!(!decide(&p, Some((0, BPS)), 5, 4 * BLOCK).render);
    }

    #[test]
    fn warming_up_keeps_the_fallback_level_then_follows_the_pulls() {
        assert!(warming(None, 7));
        assert!(warming(Some(3), 3 + WARMUP_PULLS - 1));
        assert!(!warming(Some(3), 3 + WARMUP_PULLS));
        let p = pacing();
        let last = Some((100 * MS, PULL));
        // Outside the lead window with one pull queued: renders while
        // warming (below the fallback level), waits once warm.
        let warm = decide_warming(&p, last, 101 * MS, PULL, true);
        assert_eq!(
            warm,
            Decision {
                render: true,
                wait_ns: 0
            }
        );
        assert_eq!(
            decide_warming(&p, last, 101 * MS, PULL, false),
            decide(&p, last, 101 * MS, PULL)
        );
        assert!(!decide_warming(&p, last, 101 * MS, PULL, false).render);
        // At the fallback level warming adds nothing.
        assert_eq!(
            decide_warming(&p, last, 101 * MS, 4 * BLOCK, true),
            decide(&p, last, 101 * MS, 4 * BLOCK)
        );
    }

    #[test]
    fn renders_only_inside_the_lead_window_before_the_next_pull() {
        let p = pacing();
        let last = Some((100 * MS, PULL));
        // Next pull at 110 ms, window from 108 ms.
        let d = decide(&p, last, 101 * MS, 0);
        assert_eq!(
            d,
            Decision {
                render: false,
                wait_ns: MS
            }
        );
        let d = decide(&p, last, 107 * MS + MS / 2, 0);
        assert_eq!(
            d,
            Decision {
                render: false,
                wait_ns: MS / 2
            }
        );
        let d = decide(&p, last, 108 * MS, PULL - 1);
        assert!(d.render);
        assert_eq!(d.wait_ns, 0);
        // Topped up to one pull: wait (at most a poll) for the following window.
        let d = decide(&p, last, 108 * MS, PULL);
        assert_eq!(
            d,
            Decision {
                render: false,
                wait_ns: MS
            }
        );
        // The cushion raises the top-up level.
        let c = Pacing {
            cushion_bytes: BLOCK,
            ..p
        };
        assert!(decide(&c, last, 109 * MS, PULL).render);
        assert!(!decide(&c, last, 109 * MS, PULL + BLOCK).render);
    }

    #[test]
    fn an_overdue_pull_is_treated_as_imminent() {
        let p = pacing();
        let last = Some((100 * MS, PULL));
        assert!(decide(&p, last, 150 * MS, 0).render);
        let d = decide(&p, last, 150 * MS, PULL);
        assert!(!d.render);
        assert!(d.wait_ns >= 1 && d.wait_ns <= MS);
    }

    #[test]
    fn pull_log_counts_underruns_only_while_armed() {
        let log = PullLog::new();
        assert_eq!(log.last(), None);
        log.pull(10, PULL, PULL);
        assert_eq!(log.underruns(), 0);
        log.arm();
        log.pull(20, 0, PULL);
        log.pull(30, 100, PULL);
        assert_eq!((log.underruns(), log.underrun_bytes()), (1, 100));
        assert_eq!(log.underrun_span(), Some((30, 30)));
        assert_eq!((log.min_interval_ns(), log.max_interval_ns()), (10, 10));
        assert_eq!(PullLog::new().min_interval_ns(), 0);
        log.disarm();
        log.pull(40, PULL, PULL);
        assert_eq!(log.underruns(), 1);
        assert_eq!(log.pulls(), 4);
        assert_eq!(log.last(), Some((40, PULL)));
        assert_eq!(log.get(1), Some((20, 0, PULL)));
        assert_eq!(log.get(2), Some((30, PULL, PULL - 100)));
        assert_eq!(log.get(4), None);
    }

    #[test]
    fn output_clock_times_a_command_to_the_pull_that_takes_it() {
        let log = PullLog::new();
        let mut clock = OutputClock::new();
        // Two blocks written; the second carries 2 commands issued after 3 ms.
        clock.wrote(BLOCK, 0, 0);
        clock.wrote(BLOCK, 2, 3 * MS);
        let mut got = Vec::new();
        // The first pull (at 10 ms) takes bytes [0, PULL): the second block
        // starts at BLOCK, inside it, 256 frames = 5.333 ms in.
        log.pull(10 * MS, 0, PULL);
        clock.resolve(&log, BPS, |r| got.push(r));
        assert_eq!(
            got,
            vec![Resolved {
                commands: 2,
                to_device_ns: 7 * MS + 5_333_333
            }]
        );
        // A block starting after the pull waits for the next one.
        clock.wrote(BLOCK, 1, 11 * MS);
        got.clear();
        clock.resolve(&log, BPS, |r| got.push(r));
        assert!(got.is_empty());
        log.pull(20 * MS, 0, PULL);
        clock.resolve(&log, BPS, |r| got.push(r));
        // Starts at 2 * BLOCK = 512 frames; the pull starts at 480: 32 frames in.
        assert_eq!(
            got,
            vec![Resolved {
                commands: 1,
                to_device_ns: 9 * MS + 666_666
            }]
        );
        assert_eq!(clock.untracked(), 0);
        assert_eq!(clock.written(), 3 * BLOCK);
    }

    /// A pull that finds the stream short supplies only what was queued, so
    /// a command block written after it is taken by the next pull.
    #[test]
    fn a_block_written_after_a_short_pull_waits_for_the_next() {
        let log = PullLog::new();
        let mut clock = OutputClock::new();
        clock.wrote(BLOCK, 0, 0);
        // The pull asks for 512 frames, the stream holds 256.
        log.pull(MS, 2 * BLOCK - BLOCK, 2 * BLOCK);
        clock.wrote(BLOCK, 1, 2 * MS);
        let mut got = Vec::new();
        clock.resolve(&log, BPS, |r| got.push(r));
        assert!(got.is_empty());
        log.pull(11 * MS, 0, 2 * BLOCK);
        clock.resolve(&log, BPS, |r| got.push(r));
        assert_eq!(
            got,
            vec![Resolved {
                commands: 1,
                to_device_ns: 9 * MS
            }]
        );
    }

    #[test]
    fn output_clock_counts_what_it_cannot_track() {
        let log = PullLog::new();
        let mut clock = OutputClock::new();
        for _ in 0..PENDING_BLOCKS + 3 {
            clock.wrote(BLOCK, 1, 0);
        }
        assert_eq!(clock.untracked(), 3);
        // More pulls than the ring holds before a resolve: the lost ones'
        // blocks become untracked, the rest resolve.
        for i in 0..(PULL_RING as u64 + 8) {
            log.pull(i * 10 * MS, 0, PULL);
        }
        let mut resolved = 0;
        clock.resolve(&log, BPS, |r| resolved += r.commands);
        assert_eq!(resolved + clock.untracked(), PENDING_BLOCKS as u64 + 3);
        assert!(clock.untracked() > 3);
    }

    proptest! {
        /// Whatever the clock and queue, a decision never renders above the
        /// top-up level, never waits longer than the poll interval, and
        /// always renders when the stream is empty inside the window.
        #[test]
        fn decisions_are_bounded(
            last_ns in 0u64..1_000_000_000,
            pull_frames in 0u64..20_000,
            since in 0u64..200_000_000,
            queued in 0u64..200_000,
            lead in 0u64..5_000_000,
            cushion in 0u64..20_000,
        ) {
            let p = Pacing { lead_ns: lead, cushion_bytes: cushion, ..pacing() };
            let bytes = pull_frames * 32;
            let now = last_ns + since;
            let d = decide(&p, Some((last_ns, bytes)), now, queued);
            prop_assert!(d.wait_ns <= p.poll_ns);
            if d.render {
                prop_assert_eq!(d.wait_ns, 0);
                prop_assert!(queued < (bytes + cushion).max(p.fallback_bytes));
            }
            let period = bytes * 1_000_000_000 / BPS;
            let plausible = (PERIOD_RANGE_NS.0..=PERIOD_RANGE_NS.1).contains(&period);
            if plausible && now + lead >= last_ns + period && queued < bytes + cushion {
                prop_assert!(d.render);
            }
            if !d.render {
                prop_assert!(d.wait_ns >= 1 || !plausible || now + lead < last_ns + period);
            }
        }

        /// Every command written is either resolved exactly once or counted
        /// as untracked once the pulls passed it. The pulls model the stream:
        /// a pull supplies what is queued, up to its size, and reports the
        /// rest as missing.
        #[test]
        fn every_command_is_accounted_for(
            blocks in prop::collection::vec((0u64..3, 1u64..40), 1..60),
            pull_frames in 100u64..1000,
        ) {
            let log = PullLog::new();
            let mut clock = OutputClock::new();
            let mut issued = 0;
            let mut resolved = 0;
            let mut supplied = 0u64;
            let mut t = 0;
            let size = pull_frames * 32;
            let pull = |log: &PullLog, written: u64, supplied: &mut u64, t: u64| {
                let got = (written - *supplied).min(size);
                log.pull(t, size - got, size);
                *supplied += got;
            };
            for (commands, gap) in &blocks {
                t += gap * 100_000;
                clock.wrote(BLOCK, *commands, t);
                issued += commands;
                while supplied + size <= clock.written() / 2 + size / 2 && supplied < clock.written() {
                    pull(&log, clock.written(), &mut supplied, t);
                }
                clock.resolve(&log, BPS, |r| resolved += r.commands);
            }
            while supplied < clock.written() {
                pull(&log, clock.written(), &mut supplied, t);
                clock.resolve(&log, BPS, |r| resolved += r.commands);
            }
            prop_assert_eq!(resolved + clock.untracked(), issued);
        }
    }
}
