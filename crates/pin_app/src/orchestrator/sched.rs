//! Real-time thread scheduling: the priority of the input pump, sim and
//! audio threads ([`prepare_thread`]) and how the sim thread's waits went
//! ([`SimWakeStats`], a report line printed at exit).
//!
//! The sim thread records each batch it runs: how late it woke after its
//! deadline and how long the batch took. Stalls long enough to approach the
//! catch-up cap are kept (the first [`STALL_SLOTS`]) with their time, so a
//! dropped tick can be matched to what the machine was doing then. All of
//! it is relaxed atomics: no allocation, lock or I/O on the sim thread.

use std::sync::atomic::{AtomicU64, Ordering};

/// Stall records kept (the first ones; later stalls are only counted).
pub const STALL_SLOTS: usize = 16;

/// A wake this late (or a batch this long), in nanoseconds, is a stall: it
/// is counted and recorded in a slot. 2 ms: a quarter of the catch-up cap.
pub const STALL_NS: u64 = 2_000_000;

/// Late wakes counted separately from stalls: over 1 ms.
pub const LATE_NS: u64 = 1_000_000;

/// The sim thread's wake and batch timing (relaxed atomics, written by the
/// sim thread only).
#[derive(Debug)]
pub struct SimWakeStats {
    batches: AtomicU64,
    late_over_1ms: AtomicU64,
    stalls: AtomicU64,
    max_late_ns: AtomicU64,
    max_batch_ns: AtomicU64,
    late_sum_ns: AtomicU64,
    /// Per slot: time since the loop started, lateness, batch length (ns).
    slots: [[AtomicU64; 3]; STALL_SLOTS],
}

impl Default for SimWakeStats {
    fn default() -> Self {
        Self {
            batches: AtomicU64::new(0),
            late_over_1ms: AtomicU64::new(0),
            stalls: AtomicU64::new(0),
            max_late_ns: AtomicU64::new(0),
            max_batch_ns: AtomicU64::new(0),
            late_sum_ns: AtomicU64::new(0),
            slots: Default::default(),
        }
    }
}

/// One recorded stall.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Stall {
    /// When the batch after the late wake started, ns since the loop start.
    pub at_ns: u64,
    /// How late the wake was, ns after its deadline.
    pub late_ns: u64,
    /// How long the batch ran, ns.
    pub batch_ns: u64,
}

/// A copy of [`SimWakeStats`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SimWakeSnapshot {
    /// Batches recorded (wakes that ran ticks).
    pub batches: u64,
    /// Wakes more than [`LATE_NS`] late.
    pub late_over_1ms: u64,
    /// Wakes at least [`STALL_NS`] late or batches at least that long.
    pub stalls: u64,
    /// Latest wake, ns after its deadline.
    pub max_late_ns: u64,
    /// Longest batch, ns.
    pub max_batch_ns: u64,
    /// Sum of all lateness, ns (mean = sum / batches).
    pub late_sum_ns: u64,
    /// The first stalls (`min(stalls, STALL_SLOTS)` valid entries).
    pub first_stalls: [Stall; STALL_SLOTS],
}

impl SimWakeStats {
    /// Records one batch: it started `at_ns` after the loop start, the wake
    /// before it was `late_ns` after its deadline and it ran `batch_ns`.
    /// Relaxed atomics only (sim thread).
    pub fn record(&self, at_ns: u64, late_ns: u64, batch_ns: u64) {
        self.batches.fetch_add(1, Ordering::Relaxed);
        self.late_sum_ns.fetch_add(late_ns, Ordering::Relaxed);
        self.max_late_ns.fetch_max(late_ns, Ordering::Relaxed);
        self.max_batch_ns.fetch_max(batch_ns, Ordering::Relaxed);
        if late_ns > LATE_NS {
            self.late_over_1ms.fetch_add(1, Ordering::Relaxed);
        }
        if late_ns >= STALL_NS || batch_ns >= STALL_NS {
            let i = self.stalls.fetch_add(1, Ordering::Relaxed);
            if let Some(slot) = usize::try_from(i).ok().and_then(|i| self.slots.get(i)) {
                slot[0].store(at_ns, Ordering::Relaxed);
                slot[1].store(late_ns, Ordering::Relaxed);
                slot[2].store(batch_ns, Ordering::Relaxed);
            }
        }
    }

    /// Current values.
    pub fn snapshot(&self) -> SimWakeSnapshot {
        let mut first_stalls = [Stall::default(); STALL_SLOTS];
        for (out, slot) in first_stalls.iter_mut().zip(&self.slots) {
            *out = Stall {
                at_ns: slot[0].load(Ordering::Relaxed),
                late_ns: slot[1].load(Ordering::Relaxed),
                batch_ns: slot[2].load(Ordering::Relaxed),
            };
        }
        SimWakeSnapshot {
            batches: self.batches.load(Ordering::Relaxed),
            late_over_1ms: self.late_over_1ms.load(Ordering::Relaxed),
            stalls: self.stalls.load(Ordering::Relaxed),
            max_late_ns: self.max_late_ns.load(Ordering::Relaxed),
            max_batch_ns: self.max_batch_ns.load(Ordering::Relaxed),
            late_sum_ns: self.late_sum_ns.load(Ordering::Relaxed),
            first_stalls,
        }
    }
}

/// A thread whose scheduling the app sets.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RealtimeThread {
    /// The SDL pump that timestamps and forwards input (the main thread).
    Input,
    /// The 1 kHz simulation thread.
    Sim,
    /// The audio thread that feeds the output device.
    Audio,
}

impl RealtimeThread {
    const ALL: [RealtimeThread; 3] = [
        RealtimeThread::Input,
        RealtimeThread::Sim,
        RealtimeThread::Audio,
    ];

    fn index(self) -> usize {
        match self {
            RealtimeThread::Input => 0,
            RealtimeThread::Sim => 1,
            RealtimeThread::Audio => 2,
        }
    }

    fn name(self) -> &'static str {
        match self {
            RealtimeThread::Input => "input",
            RealtimeThread::Sim => "sim",
            RealtimeThread::Audio => "audio",
        }
    }
}

/// How a thread is scheduled.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Priority {
    /// The OS default (not changed, or the change failed).
    Default,
    /// The top of the normal range (Windows `THREAD_PRIORITY_TIME_CRITICAL`,
    /// 15 in a normal-priority process).
    TimeCritical,
    /// The Windows multimedia class scheduler's `Pro Audio` task (`High`
    /// category): real-time range priorities for a user process, no
    /// privilege needed, for a thread that runs briefly each period.
    MmcssProAudio,
}

impl Priority {
    fn name(self) -> &'static str {
        match self {
            Priority::Default => "default",
            Priority::TimeCritical => "time critical",
            Priority::MmcssProAudio => "mmcss pro audio",
        }
    }

    fn code(self) -> u64 {
        match self {
            Priority::Default => 0,
            Priority::TimeCritical => 1,
            Priority::MmcssProAudio => 2,
        }
    }

    fn from_code(c: u64) -> Self {
        match c {
            1 => Priority::TimeCritical,
            2 => Priority::MmcssProAudio,
            _ => Priority::Default,
        }
    }

    /// What to try when this one cannot be had (the multimedia class
    /// scheduler is off): the top of the normal range.
    pub fn fallback(self) -> Priority {
        match self {
            Priority::MmcssProAudio => Priority::TimeCritical,
            _ => Priority::Default,
        }
    }
}

/// Set to `0` to keep every thread at the OS default priority (A/B
/// measurements, troubleshooting).
pub const REALTIME_ENV: &str = "KP_REALTIME_THREADS";

/// The scheduling each real-time thread asks for. On a loaded machine a
/// thread at the default priority waits behind the runnable threads of
/// other processes (a build, a browser) for a scheduler quantum or more
/// after its timer fires: tens of milliseconds, beyond the sim's catch-up
/// cap, so ticks are dropped. `THREAD_PRIORITY_HIGHEST` is not enough under
/// heavy load (the scheduler lifts starved threads to the top of the normal
/// range for a quantum, and they preempt it).
///
/// * The input pump and the sim run at the top of the normal range. The
///   multimedia class scheduler is not used for them: when the machine is
///   saturated it demotes its threads below normal for part of every
///   period, and for longer when they use much CPU (as the sim's final
///   spin does), which delayed both by tens of milliseconds.
/// * The audio thread, which tops the device up just before each pull and
///   runs well under a millisecond per period, runs as `Pro Audio`, in the
///   real-time range the device's own thread runs in, so the starvation
///   boosts of other processes' threads cannot make it miss a pull.
pub fn wanted_priority(thread: RealtimeThread) -> Priority {
    match thread {
        RealtimeThread::Input | RealtimeThread::Sim => Priority::TimeCritical,
        RealtimeThread::Audio => Priority::MmcssProAudio,
    }
}

/// The priority each thread got (codes of [`Priority`]), for the report.
static APPLIED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Keeps a thread's scheduling; dropping it releases a multimedia class
/// scheduler registration (a plain priority stays with the thread). Keep it
/// for the thread's life.
#[derive(Debug)]
#[must_use = "dropping the guard releases the multimedia class scheduler registration"]
pub struct ThreadScheduling {
    priority: Priority,
    /// The multimedia class scheduler handle (0: none).
    #[cfg_attr(not(windows), allow(dead_code))]
    mmcss: usize,
    /// A registration belongs to the thread that made it: not `Send`.
    _thread: core::marker::PhantomData<*const ()>,
}

fn guard(priority: Priority, mmcss: usize) -> ThreadScheduling {
    ThreadScheduling {
        priority,
        mmcss,
        _thread: core::marker::PhantomData,
    }
}

impl ThreadScheduling {
    /// What the thread runs at.
    pub fn priority(&self) -> Priority {
        self.priority
    }
}

impl Drop for ThreadScheduling {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.mmcss != 0 {
            // SAFETY: the handle came from AvSetMmThreadCharacteristicsW on
            // this thread (the guard is not Send) and is released once.
            unsafe {
                windows_sys::Win32::System::Threading::AvRevertMmThreadCharacteristics(
                    self.mmcss as windows_sys::Win32::Foundation::HANDLE,
                );
            }
        }
    }
}

/// Raises the calling thread to [`wanted_priority`] for `thread`, or its
/// [fallback](Priority::fallback) (Windows; elsewhere the OS default stays:
/// raising it there needs privileges a player's session does not have).
/// [`REALTIME_ENV`]`=0` keeps the default. Call once at the thread's start,
/// before its loop, and keep the guard until the thread ends.
pub fn prepare_thread(thread: RealtimeThread) -> ThreadScheduling {
    let off = std::env::var(REALTIME_ENV).is_ok_and(|v| v.trim() == "0");
    let got = if off {
        guard(Priority::Default, 0)
    } else {
        let want = wanted_priority(thread);
        let got = apply(want);
        if got.priority == Priority::Default {
            apply(want.fallback())
        } else {
            got
        }
    };
    APPLIED[thread.index()].store(got.priority.code(), Ordering::Relaxed);
    got
}

#[cfg(windows)]
fn apply(p: Priority) -> ThreadScheduling {
    use windows_sys::Win32::System::Threading as T;
    let level = match p {
        Priority::Default => return guard(Priority::Default, 0),
        Priority::TimeCritical => T::THREAD_PRIORITY_TIME_CRITICAL,
        Priority::MmcssProAudio => {
            // "Pro Audio", NUL-terminated UTF-16.
            let task: [u16; 10] = [0x50, 0x72, 0x6F, 0x20, 0x41, 0x75, 0x64, 0x69, 0x6F, 0];
            let mut index = 0u32;
            // SAFETY: `task` is a NUL-terminated UTF-16 string and `index` a
            // valid out pointer; a failure returns a null handle.
            let h = unsafe { T::AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index) };
            return if h.is_null() {
                guard(Priority::Default, 0)
            } else {
                guard(p, h as usize)
            };
        }
    };
    // SAFETY: GetCurrentThread returns a pseudo-handle for the calling
    // thread; SetThreadPriority only changes its scheduling.
    let ok = unsafe { T::SetThreadPriority(T::GetCurrentThread(), level) } != 0;
    guard(if ok { p } else { Priority::Default }, 0)
}

#[cfg(not(windows))]
fn apply(_: Priority) -> ThreadScheduling {
    guard(Priority::Default, 0)
}

/// The report's description of the threads' scheduling, e.g. `input time
/// critical, sim time critical, audio mmcss pro audio`.
pub fn scheduling_line() -> String {
    RealtimeThread::ALL
        .iter()
        .map(|t| {
            format!(
                "{} {}",
                t.name(),
                Priority::from_code(APPLIED[t.index()].load(Ordering::Relaxed)).name()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn ms(ns: u64) -> String {
    format!("{:.2}", ns as f64 / 1e6)
}

impl SimWakeSnapshot {
    /// The recorded stalls, oldest first.
    pub fn recorded(&self) -> &[Stall] {
        let n = usize::try_from(self.stalls)
            .unwrap_or(STALL_SLOTS)
            .min(STALL_SLOTS);
        &self.first_stalls[..n]
    }

    /// The report line (after the `pin_app: ` prefix): batch count, mean and
    /// largest lateness, late and stalled wakes, the longest batch and the
    /// recorded stalls as `at s (late ms / batch ms)`.
    pub fn line(&self, setup: &str) -> String {
        let mean = self.late_sum_ns.checked_div(self.batches).unwrap_or(0);
        let mut s = format!(
            "sim wake: {setup}; {} batches, late mean {} ms max {} ms, {} over 1 ms, {} stalls \
             (>= {} ms), longest batch {} ms",
            self.batches,
            ms(mean),
            ms(self.max_late_ns),
            self.late_over_1ms,
            self.stalls,
            ms(STALL_NS),
            ms(self.max_batch_ns),
        );
        for (i, st) in self.recorded().iter().enumerate() {
            s.push_str(if i == 0 { ": " } else { ", " });
            s.push_str(&format!(
                "{:.3} s ({} / {})",
                st.at_ns as f64 / 1e9,
                ms(st.late_ns),
                ms(st.batch_ns)
            ));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_stats_count_late_wakes_and_keep_the_first_stalls() {
        let w = SimWakeStats::default();
        w.record(1_000_000, 100_000, 50_000);
        w.record(2_000_000, 1_500_000, 60_000);
        w.record(3_000_000, 2_500_000, 70_000);
        w.record(4_000_000, 0, 3_000_000);
        let s = w.snapshot();
        assert_eq!(s.batches, 4);
        assert_eq!(s.late_over_1ms, 2);
        assert_eq!(s.stalls, 2);
        assert_eq!(s.max_late_ns, 2_500_000);
        assert_eq!(s.max_batch_ns, 3_000_000);
        assert_eq!(
            s.recorded(),
            &[
                Stall {
                    at_ns: 3_000_000,
                    late_ns: 2_500_000,
                    batch_ns: 70_000
                },
                Stall {
                    at_ns: 4_000_000,
                    late_ns: 0,
                    batch_ns: 3_000_000
                }
            ]
        );
        let line = s.line("test");
        assert!(line.contains("4 batches"), "{line}");
        assert!(line.contains("max 2.50 ms"), "{line}");
        assert!(line.contains("0.003 s (2.50 / 0.07)"), "{line}");
    }

    #[test]
    fn realtime_threads_ask_for_raised_scheduling() {
        assert_eq!(
            wanted_priority(RealtimeThread::Input),
            Priority::TimeCritical
        );
        assert_eq!(wanted_priority(RealtimeThread::Sim), Priority::TimeCritical);
        assert_eq!(
            wanted_priority(RealtimeThread::Audio),
            Priority::MmcssProAudio
        );
        assert_eq!(Priority::MmcssProAudio.fallback(), Priority::TimeCritical);
        assert_eq!(Priority::TimeCritical.fallback(), Priority::Default);
        for p in [
            Priority::Default,
            Priority::TimeCritical,
            Priority::MmcssProAudio,
        ] {
            assert_eq!(Priority::from_code(p.code()), p);
        }
    }

    /// On spawned threads (the scheduling stays with each): Windows raises
    /// them (the audio thread through the multimedia class scheduler, or
    /// its fallback when that is off), elsewhere the default stays; the
    /// report names what applied.
    #[test]
    fn prepare_thread_applies_and_reports_the_scheduling() {
        let run = |t| {
            std::thread::spawn(move || prepare_thread(t).priority())
                .join()
                .expect("thread")
        };
        let sim = run(RealtimeThread::Sim);
        let audio = run(RealtimeThread::Audio);
        let off = std::env::var(REALTIME_ENV).is_ok_and(|v| v.trim() == "0");
        if cfg!(windows) && !off {
            assert_eq!(sim, Priority::TimeCritical);
            assert!(
                audio == Priority::MmcssProAudio || audio == Priority::TimeCritical,
                "{audio:?}"
            );
        } else {
            assert_eq!((sim, audio), (Priority::Default, Priority::Default));
        }
        let line = scheduling_line();
        assert!(line.contains(&format!("sim {}", sim.name())), "{line}");
        assert!(line.contains(&format!("audio {}", audio.name())), "{line}");
    }

    #[test]
    fn wake_stats_keep_only_the_first_slots() {
        let w = SimWakeStats::default();
        for i in 0..(STALL_SLOTS as u64 + 5) {
            w.record(i, STALL_NS, 0);
        }
        let s = w.snapshot();
        assert_eq!(s.stalls, STALL_SLOTS as u64 + 5);
        assert_eq!(s.recorded().len(), STALL_SLOTS);
        assert_eq!(s.recorded()[STALL_SLOTS - 1].at_ns, STALL_SLOTS as u64 - 1);
        assert_eq!(SimWakeSnapshot::default().line("x").matches(':').count(), 1);
    }
}
