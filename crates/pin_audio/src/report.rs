//! Audio output reporting: what the output device is and how long a sound
//! command takes to reach the mix and the device. Reporting only: nothing
//! here changes what is mixed, and nothing runs on the sim thread.
//!
//! * [`OutputReport`]: the device the stream plays on (name, rates,
//!   channels), the backend's buffer (the device sample frames SDL3 reports
//!   for it, its output latency) and the engine's block and queue sizes, as
//!   one log line ([`OutputReport::line`]).
//! * [`MixTiming`]: recorded on the audio thread once per rendered block
//!   ([`MixTiming::record`]), lock- and allocation-free (fixed histograms of
//!   atomics), read by the main thread for the shutdown line
//!   ([`MixTiming::summary`], [`MixTimingSummary::line`]).
//!
//! **Command to mix.** A sound command (a direct trigger or a mechanical
//! cue) is pushed by the sim thread at some moment and consumed by the
//! first mixer render after it (the mixer drains every pending command at
//! the start of a render). The sim thread is not touched, so the push time
//! is not stamped: a command consumed by the render at `t` was pushed after
//! the previous render at `t_prev`, and `t - t_prev` (the render gap) is an
//! exact upper bound of its command-to-mix time. Over all renders the mean
//! wait of a command pushed at a uniformly random moment is
//! `sum(gap^2) / (2 sum(gap))`, also reported.
//!
//! When the caller knows the last moment it saw no command pending (the
//! audio thread checks at every wake), that moment bounds the command
//! tighter than the render gap and is used instead.
//!
//! **Mix to output.** The block that carries the command's first frame plays
//! after the audio already queued in the output stream when it was written
//! (`queued ahead`) and after the device's own buffer (`device buffer`,
//! the backend's reported latency). Command to output is bounded by the sum
//! of the three (the queue model). The model assumes the device drains the
//! stream continuously; a device that takes a whole period at once holds a
//! block written just after a pull until the next pull, so the model can
//! read up to one device period low.
//!
//! **Measured at the pull.** With the device's pulls logged
//! ([`crate::pacing`]), each command block is matched to the pull that hands
//! its first frame to the device: command to hand-off is measured from the
//! command's bound to that pull (plus the frame's place in it), and command
//! to output adds the device buffer ([`MixTiming::record_output`]).

use core::sync::atomic::{AtomicU64, Ordering};

/// Width of a histogram bucket, in microseconds.
pub const BUCKET_US: u64 = 250;
/// Buckets per histogram (0 to 128 ms; larger values land in the last).
pub const BUCKETS: usize = 512;

/// Microseconds of `frames` frames at `rate` Hz (0 for a zero rate).
pub fn frames_to_us(frames: u64, rate: u32) -> u64 {
    if rate == 0 {
        0
    } else {
        frames.saturating_mul(1_000_000) / u64::from(rate)
    }
}

/// `us` microseconds as milliseconds with two decimals.
fn ms(us: u64) -> String {
    format!("{}.{:02}", us / 1000, (us % 1000) / 10)
}

/// The audio output as opened: device and backend facts plus the engine's
/// block and queue sizes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputReport {
    /// The playback device's name (as the backend names it).
    pub device: String,
    /// The audio driver SDL uses (e.g. `wasapi`, `pulseaudio`).
    pub driver: String,
    /// The stream's sample rate (what the engine renders), Hz.
    pub stream_rate: u32,
    /// The stream's channels (what the engine renders).
    pub stream_channels: u32,
    /// The device's own sample rate, Hz (0 when unknown).
    pub device_rate: u32,
    /// The device's own channels (0 when unknown).
    pub device_channels: u32,
    /// The device buffer in sample frames, as the backend reports it (0
    /// when unknown): the output latency the backend adds after the stream.
    pub device_buffer_frames: u32,
    /// Frames per engine block.
    pub block_frames: u32,
    /// Frames the engine keeps queued in the stream ahead of the device
    /// until the device's first pull (afterwards a paced stream follows the
    /// pulls, [`crate::pacing`]).
    pub queue_target_frames: u32,
}

impl OutputReport {
    /// The backend's reported output latency (the device buffer), in
    /// microseconds at the device rate (the stream rate when the device
    /// rate is unknown).
    pub fn device_latency_us(&self) -> u64 {
        let rate = if self.device_rate > 0 {
            self.device_rate
        } else {
            self.stream_rate
        };
        frames_to_us(u64::from(self.device_buffer_frames), rate)
    }

    /// The one-line log form (without a program prefix).
    pub fn line(&self) -> String {
        format!(
            "audio output: device {:?} (driver {}), stream {} Hz {} ch, device {} Hz {} ch, \
             device buffer {} frames ({} ms, backend-reported output latency), engine block {} \
             frames ({} ms), startup queue {} frames ({} ms)",
            self.device,
            self.driver,
            self.stream_rate,
            self.stream_channels,
            self.device_rate,
            self.device_channels,
            self.device_buffer_frames,
            ms(self.device_latency_us()),
            self.block_frames,
            ms(frames_to_us(u64::from(self.block_frames), self.stream_rate)),
            self.queue_target_frames,
            ms(frames_to_us(
                u64::from(self.queue_target_frames),
                self.stream_rate
            )),
        )
    }
}

/// A fixed histogram of microsecond values ([`BUCKETS`] of [`BUCKET_US`]).
struct Histogram {
    buckets: [AtomicU64; BUCKETS],
    count: AtomicU64,
    max: AtomicU64,
}

impl Histogram {
    fn new() -> Self {
        Self {
            buckets: core::array::from_fn(|_| AtomicU64::new(0)),
            count: AtomicU64::new(0),
            max: AtomicU64::new(0),
        }
    }

    fn add(&self, us: u64) {
        // Bucket i holds ((i) * BUCKET_US, (i + 1) * BUCKET_US] (0 in bucket 0),
        // so a bucket's upper edge is never below a value in it.
        let i = usize::try_from(us.saturating_sub(1) / BUCKET_US)
            .map_or(BUCKETS - 1, |i| i.min(BUCKETS - 1));
        self.buckets[i].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.max.fetch_max(us, Ordering::Relaxed);
    }

    /// The upper edge (us) of the bucket holding the `p`-th percentile, the
    /// exact maximum for `p = 100`, 0 when empty.
    fn percentile(&self, p: u64) -> u64 {
        let n = self.count.load(Ordering::Relaxed);
        if n == 0 {
            return 0;
        }
        let max = self.max.load(Ordering::Relaxed);
        if p >= 100 {
            return max;
        }
        // The rank (1-based) of the percentile: ceil(n * p / 100).
        let rank = (n * p).div_ceil(100).max(1);
        let mut seen = 0;
        for (i, b) in self.buckets.iter().enumerate() {
            seen += b.load(Ordering::Relaxed);
            if seen >= rank {
                return ((i as u64 + 1) * BUCKET_US).min(max);
            }
        }
        max
    }
}

/// Command-to-mix and mix-to-output timing, recorded on the audio thread
/// (see the module docs). Every method is lock-free and allocation-free.
pub struct MixTiming {
    last_ns: AtomicU64,
    renders: AtomicU64,
    gap_sum_us: AtomicU64,
    gap_sq_sum_us: AtomicU64,
    gaps: Histogram,
    commands: AtomicU64,
    command_bound: Histogram,
    queued_ahead: Histogram,
    outputs: AtomicU64,
    to_device: Histogram,
}

impl Default for MixTiming {
    fn default() -> Self {
        Self::new()
    }
}

impl MixTiming {
    /// No renders recorded.
    pub fn new() -> Self {
        Self {
            last_ns: AtomicU64::new(u64::MAX),
            renders: AtomicU64::new(0),
            gap_sum_us: AtomicU64::new(0),
            gap_sq_sum_us: AtomicU64::new(0),
            gaps: Histogram::new(),
            commands: AtomicU64::new(0),
            command_bound: Histogram::new(),
            queued_ahead: Histogram::new(),
            outputs: AtomicU64::new(0),
            to_device: Histogram::new(),
        }
    }

    /// Records one render at `now_ns` (a monotonic clock) that consumed
    /// `commands` pending sound commands, written into an output stream
    /// that already held `queued_ahead_us` of audio (`None` for a sink
    /// without a queue). `since_ns` is the last moment no command was
    /// pending, when known: the commands' bound is then `now_ns - since_ns`
    /// instead of the render gap. The first render only starts the clock.
    /// Call from one thread (the audio thread).
    pub fn record(
        &self,
        now_ns: u64,
        commands: usize,
        queued_ahead_us: Option<u64>,
        since_ns: Option<u64>,
    ) {
        let last = self.last_ns.swap(now_ns, Ordering::Relaxed);
        self.renders.fetch_add(1, Ordering::Relaxed);
        if last == u64::MAX || now_ns < last {
            return;
        }
        let gap_us = (now_ns - last) / 1000;
        self.gap_sum_us.fetch_add(gap_us, Ordering::Relaxed);
        self.gap_sq_sum_us
            .fetch_add(gap_us.saturating_mul(gap_us), Ordering::Relaxed);
        self.gaps.add(gap_us);
        if commands > 0 {
            let bound_us = since_ns
                .filter(|&s| s <= now_ns)
                .map_or(gap_us, |s| (now_ns - s) / 1000);
            self.commands.fetch_add(commands as u64, Ordering::Relaxed);
            for _ in 0..commands.min(64) {
                self.command_bound.add(bound_us);
                if let Some(q) = queued_ahead_us {
                    self.queued_ahead.add(q);
                }
            }
        }
    }

    /// Records `commands` commands whose block was handed to the device
    /// `to_device_us` after their bound (measured at the pull).
    pub fn record_output(&self, commands: u64, to_device_us: u64) {
        self.outputs.fetch_add(commands, Ordering::Relaxed);
        for _ in 0..commands.min(64) {
            self.to_device.add(to_device_us);
        }
    }

    /// The figures so far.
    pub fn summary(&self) -> MixTimingSummary {
        let gap_sum = self.gap_sum_us.load(Ordering::Relaxed);
        let gap_sq = self.gap_sq_sum_us.load(Ordering::Relaxed);
        MixTimingSummary {
            renders: self.renders.load(Ordering::Relaxed),
            gap_p50_us: self.gaps.percentile(50),
            gap_max_us: self.gaps.percentile(100),
            uniform_wait_us: if gap_sum == 0 {
                0
            } else {
                gap_sq / (2 * gap_sum)
            },
            commands: self.commands.load(Ordering::Relaxed),
            command_p50_us: self.command_bound.percentile(50),
            command_p99_us: self.command_bound.percentile(99),
            command_max_us: self.command_bound.percentile(100),
            ahead_p50_us: self.queued_ahead.percentile(50),
            ahead_max_us: self.queued_ahead.percentile(100),
            outputs: self.outputs.load(Ordering::Relaxed),
            to_device_p50_us: self.to_device.percentile(50),
            to_device_p99_us: self.to_device.percentile(99),
            to_device_max_us: self.to_device.percentile(100),
        }
    }
}

/// What [`MixTiming`] measured (microseconds).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MixTimingSummary {
    /// Renders recorded.
    pub renders: u64,
    /// Median render gap (bucket upper edge).
    pub gap_p50_us: u64,
    /// Largest render gap.
    pub gap_max_us: u64,
    /// Mean command-to-mix wait of a command pushed at a uniformly random
    /// moment: `sum(gap^2) / (2 sum(gap))`.
    pub uniform_wait_us: u64,
    /// Sound commands consumed.
    pub commands: u64,
    /// Median command-to-mix upper bound over the commands consumed.
    pub command_p50_us: u64,
    /// 99th percentile of the command-to-mix upper bound.
    pub command_p99_us: u64,
    /// Largest command-to-mix upper bound.
    pub command_max_us: u64,
    /// Median audio queued ahead of a command's block.
    pub ahead_p50_us: u64,
    /// Largest audio queued ahead of a command's block.
    pub ahead_max_us: u64,
    /// Commands timed at the device pull.
    pub outputs: u64,
    /// Median command to device hand-off (measured at the pull).
    pub to_device_p50_us: u64,
    /// 99th percentile of command to device hand-off.
    pub to_device_p99_us: u64,
    /// Largest command to device hand-off.
    pub to_device_max_us: u64,
}

impl MixTimingSummary {
    /// The one-line log form (without a program prefix), with the device
    /// latency `device_us` (the backend's reported buffer) added to bound
    /// command to output.
    pub fn line(&self, device_us: u64) -> String {
        format!(
            "audio timing: {} renders, render gap p50 {} ms max {} ms; {} sound commands: \
             command to mix <= p50 {} ms p99 {} ms max {} ms (mean wait of a uniformly timed \
             command {} ms); queued ahead p50 {} ms max {} ms; device buffer {} ms; queue model: \
             command to output <= p50 {} ms max {} ms; measured at the pull ({} commands): \
             command to hand-off <= p50 {} ms p99 {} ms max {} ms, command to output <= p50 {} \
             ms p99 {} ms max {} ms",
            self.renders,
            ms(self.gap_p50_us),
            ms(self.gap_max_us),
            self.commands,
            ms(self.command_p50_us),
            ms(self.command_p99_us),
            ms(self.command_max_us),
            ms(self.uniform_wait_us),
            ms(self.ahead_p50_us),
            ms(self.ahead_max_us),
            ms(device_us),
            ms(self.command_p50_us + self.ahead_p50_us + device_us),
            ms(self.command_max_us + self.ahead_max_us + device_us),
            self.outputs,
            ms(self.to_device_p50_us),
            ms(self.to_device_p99_us),
            ms(self.to_device_max_us),
            ms(self.to_device_p50_us + device_us),
            ms(self.to_device_p99_us + device_us),
            ms(self.to_device_max_us + device_us),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn frames_to_us_and_ms_format() {
        assert_eq!(frames_to_us(256, 48_000), 5_333);
        assert_eq!(frames_to_us(480, 48_000), 10_000);
        assert_eq!(frames_to_us(1, 0), 0);
        assert_eq!(frames_to_us(u64::MAX, 1), u64::MAX);
        assert_eq!(ms(5_333), "5.33");
        assert_eq!(ms(10_000), "10.00");
        assert_eq!(ms(7), "0.00");
    }

    #[test]
    fn output_report_line_names_device_buffer_and_latency() {
        let r = OutputReport {
            device: "Speakers".into(),
            driver: "wasapi".into(),
            stream_rate: 48_000,
            stream_channels: 8,
            device_rate: 48_000,
            device_channels: 2,
            device_buffer_frames: 480,
            block_frames: 256,
            queue_target_frames: 1024,
        };
        assert_eq!(r.device_latency_us(), 10_000);
        let l = r.line();
        for want in [
            "device \"Speakers\" (driver wasapi)",
            "stream 48000 Hz 8 ch",
            "device 48000 Hz 2 ch",
            "device buffer 480 frames (10.00 ms, backend-reported output latency)",
            "engine block 256 frames (5.33 ms)",
            "startup queue 1024 frames (21.33 ms)",
        ] {
            assert!(l.contains(want), "{want:?} in {l}");
        }
        // Unknown device rate: the stream rate converts the buffer.
        let r = OutputReport {
            device_rate: 0,
            ..r
        };
        assert_eq!(r.device_latency_us(), 10_000);
    }

    #[test]
    fn mix_timing_bounds_commands_by_the_render_gap() {
        let t = MixTiming::new();
        // Renders every 5 ms; commands arrive in the third (2) and fifth (1)
        // render, with 16 and 21 ms queued ahead.
        t.record(1_000_000, 0, Some(0), None);
        t.record(6_000_000, 0, Some(16_000), None);
        t.record(11_000_000, 2, Some(16_000), None);
        t.record(16_000_000, 0, Some(16_000), None);
        t.record(23_000_000, 1, Some(21_000), None);
        let s = t.summary();
        assert_eq!(s.renders, 5);
        assert_eq!(s.commands, 3);
        assert_eq!(s.command_max_us, 7_000);
        assert_eq!(s.command_p50_us, 5_000);
        assert_eq!(s.gap_max_us, 7_000);
        assert_eq!(s.gap_p50_us, 5_000);
        // (3 * 25 + 49) / (2 * 22) ms = 2.818 ms.
        assert_eq!(s.uniform_wait_us, (3 * 25_000_000 + 49_000_000) / 44_000);
        assert_eq!(s.ahead_max_us, 21_000);
        assert_eq!(s.ahead_p50_us, 16_000);
        let l = s.line(10_000);
        assert!(l.contains("3 sound commands"), "{l}");
        assert!(
            l.contains("command to mix <= p50 5.00 ms p99 7.00 ms max 7.00 ms"),
            "{l}"
        );
        assert!(
            l.contains("queue model: command to output <= p50 31.00 ms max 38.00 ms"),
            "{l}"
        );
        assert!(l.contains("measured at the pull (0 commands)"), "{l}");
    }

    #[test]
    fn a_known_quiet_moment_bounds_commands_tighter_than_the_gap() {
        let t = MixTiming::new();
        t.record(0, 0, Some(0), None);
        // A 10 ms render gap, but no command was pending 1.5 ms ago.
        t.record(10_000_000, 1, Some(2_000), Some(8_500_000));
        // A quiet moment after the render (a clock mix-up) falls back to the gap.
        t.record(20_000_000, 1, Some(2_000), Some(25_000_000));
        let s = t.summary();
        assert_eq!(s.commands, 2);
        assert_eq!(s.command_p50_us, 1_500);
        assert_eq!(s.command_max_us, 10_000);
    }

    #[test]
    fn measured_output_adds_the_device_buffer() {
        let t = MixTiming::new();
        t.record_output(2, 6_000);
        t.record_output(1, 14_000);
        let s = t.summary();
        assert_eq!(s.outputs, 3);
        assert_eq!((s.to_device_p50_us, s.to_device_max_us), (6_000, 14_000));
        let l = s.line(10_000);
        assert!(
            l.contains(
                "measured at the pull (3 commands): command to hand-off <= p50 6.00 ms p99 \
                 14.00 ms max 14.00 ms, command to output <= p50 16.00 ms p99 24.00 ms max 24.00 \
                 ms"
            ),
            "{l}"
        );
    }

    #[test]
    fn mix_timing_empty_and_clock_steps_back() {
        let t = MixTiming::default();
        assert_eq!(t.summary(), MixTimingSummary::default());
        t.record(5, 3, None, None);
        // The first render only starts the clock; a step back is skipped.
        t.record(1, 3, None, None);
        let s = t.summary();
        assert_eq!((s.renders, s.commands, s.gap_max_us), (2, 0, 0));
    }

    proptest! {
        /// The percentiles are ordered, bounded by the true maximum, and
        /// the p50 bucket edge is within one bucket of the true median.
        #[test]
        fn percentiles_are_ordered_and_bounded(gaps in prop::collection::vec(1u64..200_000, 1..300)) {
            let t = MixTiming::new();
            let mut now = 0u64;
            t.record(now, 0, None, None);
            for g in &gaps {
                now += g * 1000;
                t.record(now, 1, Some(*g), None);
            }
            let s = t.summary();
            let max = *gaps.iter().max().unwrap();
            prop_assert_eq!(s.gap_max_us, max);
            prop_assert_eq!(s.command_max_us, max);
            prop_assert!(s.command_p50_us <= s.command_p99_us);
            prop_assert!(s.command_p99_us <= s.command_max_us);
            let mut sorted = gaps.clone();
            sorted.sort_unstable();
            let median = sorted[(sorted.len() - 1) / 2];
            if median < BUCKETS as u64 * BUCKET_US {
                prop_assert!(s.command_p50_us >= median.min(max));
                prop_assert!(s.command_p50_us <= median + BUCKET_US);
            }
            prop_assert!(s.uniform_wait_us <= max);
        }
    }
}
