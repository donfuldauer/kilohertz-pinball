//! KP-238 (#535) frame pacing, GPU-free implementer tests: the playfield
//! present-mode policy, the frame-rate limiter and its hold on a simulated
//! clock, the pacing line, the FPS counter, the `[display_pacing]` config
//! section, the Frame pacing menu tab and the FPS counter key.
//!
//! No SDL, no GPU, no sleeping and no wall-clock assertions (R6): every
//! time is injected. Config files live under `CARGO_TARGET_TMPDIR`.

use pin_app::orchestrator::{
    FpsCounter, FpsHud, FrameLimiter, FrameWait, MAX_SPIN_NS, PACING_MIN_WINDOW_NS,
    PACING_WARMUP_NS, PacingMeter, PacingShare, PacingSummary, PresentSelection, RenderPacing,
    fps_text, hold_frame, pacing_line, select_playfield_present_mode,
};
use pin_app::platform::keymap::{
    FPS_COUNTER_SCANCODE, HostAction, PAUSE_KEY_SCANCODE, PAUSE_SCANCODE, camera_key_action,
    key_host_action,
};
use pin_app::ui::panels::{DisplayPacingPanel, Panel as PanelTrait, panel_for, visible_panels};
use pin_app::ui::{
    AppConfig, AppSetting, ApplyTiming, ConfigWarning, DisplayPacingConfig, FRAME_LIMIT_PRESETS_HZ,
    MAX_FRAME_LIMIT_HZ, MIN_FRAME_LIMIT_HZ, MenuInput, MenuState, Panel, SettingChange, SettingRow,
    UiCommand, VsyncMode, changed_settings, clamp_frame_limit, frame_limit_text, step_frame_limit,
};
use pin_render::gpu::wgpu::PresentMode as M;
use proptest::prelude::*;
use std::cell::Cell;
use std::path::Path;
use std::time::Duration;

const ALL_MODES: [M; 4] = [M::Fifo, M::FifoRelaxed, M::Mailbox, M::Immediate];

// ---- Requirement 1: present-mode selection --------------------------------

/// The offered sets of TESTS REQUIRED 1.
fn offered_sets() -> Vec<(&'static str, Vec<M>)> {
    vec![
        ("fifo only", vec![M::Fifo]),
        ("fifo+mailbox", vec![M::Fifo, M::Mailbox]),
        ("fifo+immediate", vec![M::Fifo, M::Immediate]),
        (
            "all five",
            vec![
                M::Fifo,
                M::FifoRelaxed,
                M::Mailbox,
                M::Immediate,
                M::AutoVsync,
            ],
        ),
        ("relaxed, no mailbox", vec![M::Fifo, M::FifoRelaxed]),
        ("empty", vec![]),
        (
            "with auto aliases",
            vec![M::AutoVsync, M::AutoNoVsync, M::Fifo, M::Immediate],
        ),
        ("auto aliases only", vec![M::AutoVsync, M::AutoNoVsync]),
        // No Fifo (never seen on a real surface): the mode stays offered.
        ("mailbox only", vec![M::Mailbox]),
        ("immediate only", vec![M::Immediate]),
        ("relaxed only", vec![M::FifoRelaxed]),
    ]
}

/// Req 1: `mode` is one of the real modes offered, or Fifo when none is
/// (an empty list or only the `Auto*` aliases).
fn offered_or_fifo(offered: &[M], mode: M) -> bool {
    let real = offered
        .iter()
        .any(|m| !matches!(m, M::AutoVsync | M::AutoNoVsync));
    if real {
        offered.contains(&mode) && !matches!(mode, M::AutoVsync | M::AutoNoVsync)
    } else {
        mode == M::Fifo
    }
}

/// The expected mode and whether a fallback reason is given (the policy of
/// the brief's INTERFACE, written out independently).
fn expected(vsync: VsyncMode, vrr: bool, offered: &[M]) -> (M, bool) {
    let real: Vec<M> = offered
        .iter()
        .copied()
        .filter(|m| !matches!(m, M::AutoVsync | M::AutoNoVsync))
        .collect();
    let has = |m: M| {
        if real.is_empty() {
            m == M::Fifo
        } else {
            real.contains(&m)
        }
    };
    let first = |prefs: &[M]| prefs.iter().copied().find(|m| has(*m)).unwrap_or(M::Fifo);
    match vsync {
        VsyncMode::On => {
            if vrr && has(M::FifoRelaxed) {
                (M::FifoRelaxed, false)
            } else if has(M::Fifo) && !vrr {
                (M::Fifo, false)
            } else {
                (
                    first(&[M::Fifo, M::FifoRelaxed, M::Mailbox, M::Immediate]),
                    true,
                )
            }
        }
        VsyncMode::Off => {
            if has(M::Mailbox) {
                (M::Mailbox, vrr)
            } else if has(M::Immediate) {
                (M::Immediate, vrr)
            } else {
                (first(&[M::Fifo, M::FifoRelaxed]), true)
            }
        }
        VsyncMode::Adaptive => {
            if has(M::FifoRelaxed) {
                (M::FifoRelaxed, false)
            } else {
                (first(&[M::Fifo, M::Mailbox, M::Immediate]), true)
            }
        }
    }
}

/// Req 1: the table over every VSync mode x VRR x offered set: the mode is
/// always offered (or Fifo for an empty list) and a fallback reason is given
/// exactly where the policy says, non-empty and naming the requested mode.
#[test]
fn req1_selection_table() {
    for (name, offered) in offered_sets() {
        for vsync in VsyncMode::ALL {
            for vrr in [false, true] {
                let sel = select_playfield_present_mode(vsync, vrr, &offered);
                let (mode, fallback) = expected(vsync, vrr, &offered);
                assert_eq!(sel.mode, mode, "{name} {vsync:?} vrr={vrr}");
                assert_eq!(
                    sel.fallback.is_some(),
                    fallback,
                    "{name} {vsync:?} vrr={vrr}: {sel:?}"
                );
                assert!(offered_or_fifo(&offered, sel.mode), "{name}: {sel:?}");
                if let Some(r) = &sel.fallback {
                    assert!(!r.is_empty());
                    assert!(r.contains(vsync.label()), "{r} names {}", vsync.label());
                    if vsync == VsyncMode::Off {
                        assert_off_reason(name, vrr, mode, r);
                    }
                }
            }
        }
    }
}

/// Off reports ignored VRR and unavailable modes together when both apply.
fn assert_off_reason(name: &str, vrr: bool, mode: M, reason: &str) {
    if vrr {
        assert!(
            reason.starts_with("VSync Off ignores variable refresh rate"),
            "{name}: {reason}"
        );
    } else {
        let lower = reason.to_ascii_lowercase();
        assert!(
            !lower.contains("variable refresh rate") && !lower.contains("vrr"),
            "{name}: {reason}"
        );
    }

    // An unavailable mode can also be named, and Fifo is a prefix of FifoRelaxed.
    let words: Vec<_> = reason
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let selected = format!("{mode:?}");
    assert!(
        words.windows(2).any(|w| w == ["using", selected.as_str()]),
        "{name}: {reason}"
    );
    let unavailable = words.contains(&"neither") || words.contains(&"unavailable");
    if matches!(mode, M::Fifo | M::FifoRelaxed) {
        assert!(
            unavailable && words.contains(&"Mailbox") && words.contains(&"Immediate"),
            "{name}: {reason}"
        );
    } else {
        assert!(!unavailable, "{name}: {reason}");
    }
}

/// Req 1 / R3 "defaults reproduce today's behaviour": VSync On picks exactly
/// what the old playfield policy (`choose_present_mode`) picked.
#[test]
fn req1_vsync_on_is_todays_playfield_policy() {
    use pin_render::gpu::choose_present_mode;
    use pin_render::topology::SurfaceRole;
    // Every real surface offers Fifo (the only guaranteed mode); the
    // Fifo-less sets of the table above are not today's cases.
    for (_, offered) in offered_sets().into_iter().filter(|(_, o)| {
        o.contains(&M::Fifo)
            || !o
                .iter()
                .any(|m| matches!(m, M::Fifo | M::FifoRelaxed | M::Mailbox | M::Immediate))
    }) {
        for vrr in [false, true] {
            let old = choose_present_mode(SurfaceRole::Playfield, &offered, vrr).mode();
            assert_eq!(
                select_playfield_present_mode(VsyncMode::On, vrr, &offered).mode,
                old
            );
        }
    }
    let sel = select_playfield_present_mode(VsyncMode::On, false, &[M::Fifo]);
    assert_eq!(
        sel,
        PresentSelection {
            mode: M::Fifo,
            fallback: None
        }
    );
}

fn any_mode() -> impl Strategy<Value = M> {
    prop_oneof![
        Just(M::Fifo),
        Just(M::FifoRelaxed),
        Just(M::Mailbox),
        Just(M::Immediate),
        Just(M::AutoVsync),
        Just(M::AutoNoVsync),
    ]
}

proptest! {
    /// Req 1 (property): the mode is always offered or Fifo, and the policy
    /// holds for any offered list.
    #[test]
    fn req1_mode_is_offered_or_fifo(
        offered in proptest::collection::vec(any_mode(), 0..8),
        v in 0usize..3,
        vrr in any::<bool>(),
    ) {
        let vsync = VsyncMode::ALL[v];
        let sel = select_playfield_present_mode(vsync, vrr, &offered);
        prop_assert!(offered_or_fifo(&offered, sel.mode));
        prop_assert!(!matches!(sel.mode, M::AutoVsync | M::AutoNoVsync));
        let (mode, fallback) = expected(vsync, vrr, &offered);
        prop_assert_eq!(sel.mode, mode);
        prop_assert_eq!(sel.fallback.is_some(), fallback);
    }
}

// ---- Requirement 2: the frame-rate limiter -------------------------------

const LIMITS: [u32; 8] = [30, 60, 90, 120, 144, 165, 240, 500];

/// Req 2: off and the first call after `new` / `set_limit_hz` wait nothing;
/// the first deadline is one period after the anchoring call.
#[test]
fn req2_off_and_first_call_are_zero() {
    let mut off = FrameLimiter::new(0);
    assert_eq!(off.limit_hz(), 0);
    assert_eq!(off.period_ns(), 0);
    for t in [0, 5, 1_000_000_000, u64::MAX] {
        assert_eq!(off.next_wait(t), FrameWait::default());
    }
    for hz in LIMITS {
        let mut l = FrameLimiter::new(hz);
        let p = l.period_ns();
        assert_eq!(p, (1_000_000_000 + u64::from(hz) / 2) / u64::from(hz));
        assert_eq!(l.next_wait(1_000), FrameWait::default());
        let w = l.next_wait(1_000);
        assert_eq!(w.sleep_ns + w.spin_ns, p, "{hz} Hz: first deadline");
        assert_eq!(w.spin_ns, MAX_SPIN_NS);
        assert_eq!(w.total_ns(), p);
        l.set_limit_hz(hz);
        assert_eq!(l.next_wait(5_000), FrameWait::default(), "re-anchored");
        l.set_limit_hz(0);
        assert_eq!(l.next_wait(9_000), FrameWait::default());
    }
}

/// Req 2: out-of-range limits clamp (1..=29 to 30, above 500 to 500).
#[test]
fn req2_clamping() {
    for (asked, got) in [
        (0, 0),
        (1, 30),
        (29, 30),
        (30, 30),
        (77, 77),
        (500, 500),
        (501, 500),
        (u32::MAX, 500),
    ] {
        assert_eq!(FrameLimiter::new(asked).limit_hz(), got, "{asked}");
        let mut l = FrameLimiter::new(60);
        l.set_limit_hz(asked);
        assert_eq!(l.limit_hz(), got);
        assert_eq!(clamp_frame_limit(asked), got);
    }
}

/// A deterministic xorshift for frame costs.
fn costs(seed: u64) -> impl FnMut() -> u64 {
    let mut x = seed | 1;
    move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    }
}

/// Simulates `frames` frames of `cost(k)` ns each, honouring every wait;
/// returns the frame start times.
fn simulate(l: &mut FrameLimiter, frames: usize, mut cost: impl FnMut(usize) -> u64) -> Vec<u64> {
    let mut t = 1_000_000u64;
    let mut starts = Vec::with_capacity(frames);
    for k in 0..frames {
        starts.push(t);
        t += cost(k);
        let w = l.next_wait(t);
        assert!(w.spin_ns <= MAX_SPIN_NS);
        t += w.sleep_ns + w.spin_ns;
    }
    starts
}

/// Req 2: at every limit, frame costs from 0 to 0.9 period give a frame rate
/// within 0.1 % of the limit over 10 000 frames, with no drift (every frame
/// after the first starts exactly on its integer deadline).
#[test]
fn req2_simulated_rate_is_exact_without_drift() {
    for hz in LIMITS {
        let mut l = FrameLimiter::new(hz);
        let p = l.period_ns();
        let mut rng = costs(u64::from(hz));
        let starts = simulate(&mut l, 10_000, |_| rng() % (p * 9 / 10 + 1));
        let first = starts[1];
        let last = *starts.last().unwrap();
        let n = (starts.len() - 2) as f64;
        let rate = n * 1e9 / (last - first) as f64;
        assert!(
            (rate - f64::from(hz)).abs() <= f64::from(hz) * 0.001,
            "{hz} Hz: measured {rate}"
        );
        // No drift: frame k >= 2 starts exactly on its deadline,
        // first + shift + floor((k - 1) e9 / hz), the anchor shifted so the
        // first deadline is one rounded period after the anchoring call.
        let hz64 = u64::from(hz);
        let shift = p - 1_000_000_000 / hz64;
        for (k, s) in starts.iter().enumerate().skip(2) {
            let want = first + shift + ((k as u64 - 1) * 1_000_000_000) / hz64;
            assert_eq!(*s, want, "{hz} Hz frame {k}");
        }
    }
}

/// Req 2: late frames (1.5 and 3 periods) cause no catch-up burst: in any
/// span of `k` periods at most `k + 1` frames start, and a cheap frame after
/// a late one never starts sooner than half a period later.
#[test]
fn req2_late_frames_cause_no_burst() {
    for hz in [30, 60, 144, 500] {
        for late in [3, 6] {
            let mut l = FrameLimiter::new(hz);
            let p = l.period_ns();
            // Every fourth frame costs late/2 periods, the others nothing.
            let starts = simulate(&mut l, 2_000, |k| if k % 4 == 0 { p * late / 2 } else { 0 });
            for w in starts.windows(2) {
                let gap = w[1] - w[0];
                assert!(
                    gap + 2 >= p / 2,
                    "{hz} Hz late {late}/2: gap {gap} < half a period"
                );
            }
            for k in [2u64, 5, 10] {
                let mut j = 0;
                for i in 0..starts.len() {
                    while starts[i] - starts[j] >= k * p {
                        j += 1;
                    }
                    assert!(
                        (i - j + 1) as u64 <= k + 1,
                        "{hz} Hz: {} frames within {k} periods",
                        i - j + 1
                    );
                }
            }
        }
    }
}

proptest! {
    /// Req 2 (property): for any limit and any times (going backwards and
    /// extreme values included) the limiter never panics, never spins
    /// longer than 1 ms, and its wait reaches the deadline the model
    /// computes (anchor + floor(n e9 / hz), re-anchored after a period of
    /// lateness, kept when time goes backwards).
    #[test]
    fn req2_wait_matches_the_schedule(
        hz in prop_oneof![Just(0u32), 1u32..40, 25u32..600, Just(u32::MAX)],
        steps in proptest::collection::vec(
            prop_oneof![
                0u64..50_000_000,
                Just(0u64),
                (0u64..1_000_000).prop_map(|d| d.wrapping_neg()),
                Just(u64::MAX / 2),
            ],
            1..200,
        ),
        start in prop_oneof![0u64..1_000_000_000_000, Just(u64::MAX - 1_000), Just(u64::MAX)],
    ) {
        let mut l = FrameLimiter::new(hz);
        let hz = l.limit_hz();
        let p = l.period_ns();
        let floor = |n: u64| -> u64 {
            if hz == 0 { 0 } else {
                u64::try_from(u128::from(n) * 1_000_000_000 / u128::from(hz)).unwrap_or(u64::MAX)
            }
        };
        let mut model: Option<(u64, u64)> = None; // (anchor, next)
        let mut last = 0u64;
        let mut t = start;
        for (i, d) in steps.iter().enumerate() {
            if i > 0 {
                t = t.wrapping_add(*d);
            }
            let w = l.next_wait(t);
            prop_assert!(w.spin_ns <= MAX_SPIN_NS);
            if hz == 0 {
                prop_assert_eq!(w, FrameWait::default());
                continue;
            }
            let shift = p - floor(1);
            match model {
                None => {
                    prop_assert_eq!(w, FrameWait::default());
                    model = Some((t.saturating_add(shift), 1));
                    last = t;
                }
                Some(_) if t < last => prop_assert_eq!(w, FrameWait::default()),
                Some((anchor, n)) => {
                    last = t;
                    let deadline = anchor.saturating_add(floor(n));
                    if t < deadline {
                        prop_assert_eq!(w.sleep_ns + w.spin_ns, deadline - t);
                        prop_assert_eq!(w.spin_ns, (deadline - t).min(MAX_SPIN_NS));
                        model = Some((anchor, n + 1));
                    } else {
                        prop_assert_eq!(w, FrameWait::default());
                        model = if t - deadline >= p {
                            Some((t.saturating_add(shift), 1))
                        } else {
                            Some((anchor, n + 1))
                        };
                    }
                }
            }
        }
    }
}

/// Req 2: the hold sleeps for all but the last part and spins at most 1 ms
/// (simulated clock), returns at once for a zero wait, and stops early on
/// shutdown.
#[test]
fn req2_hold_sleeps_then_spins_at_most_one_ms() {
    let clock = Cell::new(0u64);
    let slept = Cell::new(0u64);
    let mut now = || {
        // Every read advances the simulated clock by 10 us (a spin step).
        let t = clock.get();
        clock.set(t + 10_000);
        t
    };
    let mut sleep = |d: Duration| {
        slept.set(slept.get() + d.as_nanos() as u64);
        clock.set(clock.get() + d.as_nanos() as u64);
    };
    let wait = FrameWait {
        sleep_ns: 15_000_000,
        spin_ns: MAX_SPIN_NS,
    };
    hold_frame(wait, &|| false, &mut now, &mut sleep);
    assert_eq!(slept.get(), 15_000_000);
    let spun = clock.get() - 15_000_000;
    assert!(spun <= MAX_SPIN_NS + 30_000, "spun {spun} ns");
    assert!(clock.get() >= 16_000_000, "reached the deadline");
    // A zero wait reads no clock and sleeps nothing.
    let before = clock.get();
    hold_frame(FrameWait::default(), &|| false, &mut now, &mut sleep);
    assert_eq!(clock.get(), before);
    // An oversleeping OS: no spin after the deadline.
    let mut late_sleep = |d: Duration| clock.set(clock.get() + d.as_nanos() as u64 + 5_000_000);
    let t0 = clock.get();
    hold_frame(wait, &|| false, &mut now, &mut late_sleep);
    assert!(clock.get() - t0 <= 15_000_000 + 5_000_000 + 30_000);
    // Shutdown stops the hold before the sleep and during the spin.
    let t1 = clock.get();
    hold_frame(wait, &|| true, &mut now, &mut sleep);
    assert_eq!(clock.get(), t1);
}

// ---- Requirement 8: the pacing line --------------------------------------

const MS: u64 = 1_000_000;

/// Req 8: the formatter, limit on and off, the zero case and rounding.
#[test]
fn req8_pacing_line_format() {
    let s = PacingSummary {
        present_mode: M::Fifo,
        frame_latency: 1,
        limit_hz: 60,
        presented: 300,
        window_ms: 5_003,
    };
    assert_eq!(
        pacing_line(&s),
        "pin_app: pacing: present_mode=Fifo frame_latency=1 limit_hz=60 presented=300 \
         window_ms=5003 fps=59.96"
    );
    let off = PacingSummary {
        present_mode: M::Mailbox,
        limit_hz: 0,
        presented: 0,
        window_ms: 0,
        ..s
    };
    assert_eq!(
        pacing_line(&off),
        "pin_app: pacing: present_mode=Mailbox frame_latency=1 limit_hz=off presented=0 \
         window_ms=0 fps=0.00"
    );
    let round = PacingSummary {
        presented: 2,
        window_ms: 3,
        ..s
    };
    assert!(pacing_line(&round).ends_with("fps=666.67"));
}

/// Req 8: the meter skips the 1 s warm-up, counts the presents after the
/// first one at or after it, and reports zeros for a run shorter than the
/// warm-up plus 500 ms.
#[test]
fn req8_meter_warmup_and_short_runs() {
    let mut m = PacingMeter::new(0);
    for k in 0..=150u64 {
        m.presented(k * 10 * MS);
    }
    // Last present at 1500 ms: exactly warm-up + 500 ms.
    assert_eq!(PACING_WARMUP_NS + PACING_MIN_WINDOW_NS, 1_500 * MS);
    assert_eq!(m.summary(), (50, 500));
    let mut short = PacingMeter::new(0);
    for k in 0..=149u64 {
        short.presented(k * 10 * MS);
    }
    assert_eq!(short.summary(), (0, 0));
    // A present at the same time again is not counted.
    m.presented(1_500 * MS);
    assert_eq!(m.summary(), (50, 500));
    // Without a start, the first present starts the clock.
    let mut d = PacingMeter::default();
    d.presented(7 * MS);
    d.presented(1_007 * MS);
    d.presented(2_007 * MS);
    assert_eq!(d.summary(), (1, 1_000));
}

/// Req 8: the share carries the surface, the limit and the counts.
#[test]
fn req8_share_round_trips() {
    let share = PacingShare::new();
    let s = share.summary();
    assert_eq!(
        (s.present_mode, s.frame_latency, s.limit_hz),
        (M::Fifo, 1, 0)
    );
    for mode in ALL_MODES {
        share.set_surface(mode, 1);
        assert_eq!(share.summary().present_mode, mode);
    }
    share.set_limit_hz(144);
    let mut m = PacingMeter::new(0);
    for k in 0..=200u64 {
        m.presented(k * 10 * MS);
    }
    share.set_counts(&m);
    let s = share.summary();
    assert_eq!((s.limit_hz, s.presented, s.window_ms), (144, 100, 1_000));
}

/// `RenderPacing::new` seeds the session flag from `show_fps`.
#[test]
fn render_pacing_seeds_the_fps_flag() {
    use std::sync::atomic::Ordering;
    let on = DisplayPacingConfig {
        show_fps: true,
        ..DisplayPacingConfig::default()
    };
    let p = RenderPacing::new(on, true);
    assert!(p.show_fps.load(Ordering::Acquire));
    assert!(p.cli_vrr);
    let p = RenderPacing::new(DisplayPacingConfig::default(), false);
    assert!(!p.show_fps.load(Ordering::Acquire));
}

// ---- Requirement 3: the counter ------------------------------------------

/// Req 3: exact statistics of a known sequence through the public API, the
/// text, and no allocation after `new` (the ring is fixed: recording 5000
/// frames keeps the newest 1024).
#[test]
fn req3_counter_public_api() {
    let mut c = FpsCounter::new(2_000 * MS);
    for k in 0..61u64 {
        c.record_frame(k * 16_666_667);
    }
    let s = c.stats().unwrap();
    assert_eq!(s.frames, 61);
    assert!((s.fps - 59.999_998_8).abs() < 1e-3, "{s:?}");
    assert_eq!(fps_text(&s), "60 FPS  16.7 ms (max 16.7)");
    let mut h = FpsHud::new(1_000 * MS, 250 * MS);
    for k in 0..5000u64 {
        h.record_frame(k * 4 * MS);
    }
    assert_eq!(h.counter().stats().unwrap().frames, 251);
    assert!(h.refresh(5000 * 4 * MS).is_some());
}

// ---- Requirement 4: config -------------------------------------------------

fn tmp(name: &str) -> std::path::PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("impl_pacing_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Req 4: defaults reproduce today's behaviour and the default section is
/// not written.
#[test]
fn req4_defaults_and_no_default_section() {
    let d = DisplayPacingConfig::default();
    assert_eq!(d.vsync, VsyncMode::On);
    assert!(!d.vrr);
    assert_eq!(d.frame_limit_hz, 0);
    assert!(!d.show_fps);
    assert!(d.is_empty());
    assert_eq!(VsyncMode::default(), VsyncMode::On);
    assert_eq!(
        VsyncMode::ALL.map(VsyncMode::label),
        ["On", "Off", "Adaptive"]
    );
    assert_eq!((MIN_FRAME_LIMIT_HZ, MAX_FRAME_LIMIT_HZ), (30, 500));
    assert_eq!(FRAME_LIMIT_PRESETS_HZ, [30, 60, 90, 120, 144, 165, 240]);
    let text = AppConfig::default().to_toml_string().unwrap();
    assert!(!text.contains("display_pacing"), "{text}");
    let l = AppConfig::from_toml_str("[display_pacing]\n");
    assert_eq!(l.warnings, []);
    assert_eq!(l.config.display_pacing, d);
}

/// Req 4: every key round-trips through the saved file.
#[test]
fn req4_every_key_round_trips() {
    for vsync in VsyncMode::ALL {
        for (vrr, show_fps) in [(false, true), (true, false), (true, true)] {
            for hz in [0, 30, 77, 500] {
                let c = AppConfig {
                    display_pacing: DisplayPacingConfig {
                        vsync,
                        vrr,
                        frame_limit_hz: hz,
                        show_fps,
                        ..DisplayPacingConfig::default()
                    },
                    ..AppConfig::default()
                };
                let dir = tmp("round_trip");
                let path = dir.join("config.toml");
                c.save(&path).unwrap();
                let l = AppConfig::load(&path);
                assert_eq!(l.warnings, [], "{vsync:?} {hz}");
                assert_eq!(l.config.display_pacing, c.display_pacing);
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(text.contains("[display_pacing]"), "{text}");
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
    let l = AppConfig::from_toml_str(
        "[display_pacing]\nvsync = \"adaptive\"\nvrr = true\nframe_limit_hz = 144\nshow_fps = true\n",
    );
    assert_eq!(l.warnings, []);
    assert_eq!(l.config.display_pacing.vsync, VsyncMode::Adaptive);
    assert_eq!(l.config.display_pacing.frame_limit_hz, 144);
}

fn invalid_keys(w: &[ConfigWarning]) -> Vec<String> {
    w.iter()
        .filter_map(|w| match w {
            ConfigWarning::InvalidValue { key, .. } => Some(key.clone()),
            _ => None,
        })
        .collect()
}

/// Req 4: `frame_limit_hz` 0, 30 and 500 load; 29, 501 and 10000 reset to 0
/// with one warning each (the rest kept); a bad `vsync` resets alone.
#[test]
fn req4_limit_range_and_bad_vsync() {
    for hz in [0, 30, 500] {
        let l = AppConfig::from_toml_str(&format!("[display_pacing]\nframe_limit_hz = {hz}\n"));
        assert_eq!(l.warnings, []);
        assert_eq!(l.config.display_pacing.frame_limit_hz, hz);
    }
    for hz in ["29", "501", "10000", "-1", "1e3", "\"60\""] {
        let l = AppConfig::from_toml_str(&format!(
            "[display_pacing]\nframe_limit_hz = {hz}\nshow_fps = true\n"
        ));
        assert_eq!(
            invalid_keys(&l.warnings),
            ["display_pacing.frame_limit_hz"],
            "{hz}: {:?}",
            l.warnings
        );
        assert_eq!(l.config.display_pacing.frame_limit_hz, 0, "{hz}");
        assert!(l.config.display_pacing.show_fps, "{hz}: the rest is kept");
    }
    for v in ["\"sometimes\"", "1", "true", "\"On\""] {
        let l = AppConfig::from_toml_str(&format!(
            "[display_pacing]\nvsync = {v}\nframe_limit_hz = 60\n"
        ));
        assert_eq!(invalid_keys(&l.warnings), ["display_pacing.vsync"], "{v}");
        assert_eq!(l.config.display_pacing.vsync, VsyncMode::On);
        assert_eq!(l.config.display_pacing.frame_limit_hz, 60);
    }
    let l = AppConfig::from_toml_str("[display_pacing]\nvsync = \"off\"\n");
    assert_eq!(l.config.display_pacing.vsync, VsyncMode::Off);
}

/// Req 4: an unknown key in `[display_pacing]` is warned and preserved on
/// save.
#[test]
fn req4_unknown_key_preserved() {
    let l = AppConfig::from_toml_str("[display_pacing]\nfuture = 3\nvrr = true\n");
    assert_eq!(
        l.warnings,
        [ConfigWarning::UnknownKey("display_pacing.future".into())]
    );
    assert!(l.config.display_pacing.vrr);
    let text = l.config.to_toml_string().unwrap();
    let again = AppConfig::from_toml_str(&text);
    assert_eq!(
        again.warnings,
        [ConfigWarning::UnknownKey("display_pacing.future".into())]
    );
    assert!(text.contains("future = 3"), "{text}");
    // An unknown key alone keeps the section in the file.
    let l = AppConfig::from_toml_str("[display_pacing]\nfuture = 3\n");
    assert!(!l.config.display_pacing.is_empty());
    assert!(
        l.config
            .to_toml_string()
            .unwrap()
            .contains("[display_pacing]")
    );
}

/// Req 4: the existing config fixtures re-save byte-identically.
#[test]
fn req4_existing_files_resave_byte_identically() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for name in ["default", "populated", "messy", "dualstage"] {
        let p = dir.join(format!("kp211_golden_{name}.toml"));
        let text = std::fs::read_to_string(&p).unwrap();
        let l = AppConfig::from_toml_str(&text);
        assert_eq!(l.config.to_toml_string().unwrap(), text, "{name}");
        assert!(l.config.display_pacing.is_empty());
    }
}

proptest! {
    /// Req 4 / R11: the config loader survives bounded random bytes after a
    /// `[display_pacing]` header and keeps the limit valid.
    #[test]
    fn req4_random_bytes_never_panic(
        body in proptest::collection::vec(any::<u8>(), 0..256),
        text in "[a-z_ =0-9\"\\.\\n-]{0,120}",
    ) {
        let mut bytes = b"[display_pacing]\n".to_vec();
        bytes.extend_from_slice(&body);
        for b in [bytes, format!("[display_pacing]\n{text}").into_bytes()] {
            let l = AppConfig::from_toml_bytes(&b);
            let hz = l.config.display_pacing.frame_limit_hz;
            prop_assert!(DisplayPacingConfig::valid_limit(hz));
            let _ = l.config.to_toml_string();
        }
    }
}

// ---- Requirement 4: menu ---------------------------------------------------

/// Req 4: the Frame pacing tab is shown right after Game (then Graphics,
/// then Cabinet), with its four rows reached by the gamepad in order.
#[test]
fn req4_menu_tab_and_gamepad_order() {
    assert_eq!(Panel::ALL[4], Panel::Pacing);
    assert_eq!(Panel::Pacing.label(), "Frame pacing");
    let shown: Vec<_> = visible_panels().map(|p| p.title()).collect();
    assert_eq!(
        shown,
        [
            "Tables",
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Graphics",
            "Cabinet"
        ]
    );
    assert_eq!(panel_for(Panel::Pacing).title(), "Frame pacing");
    let mut m = MenuState::new(AppConfig::default());
    assert_eq!(DisplayPacingPanel.nav_rows(&m), SettingRow::PACING);
    assert_eq!(DisplayPacingPanel.row_count(&m), 4);
    assert!(DisplayPacingPanel.visible());
    assert_eq!(
        SettingRow::PACING.map(SettingRow::label),
        [
            "VSync",
            "Variable refresh rate",
            "Frame limit",
            "FPS counter"
        ]
    );
    m.apply(MenuInput::Toggle);
    for _ in 0..4 {
        m.apply(MenuInput::Right);
    }
    assert_eq!(m.panel(), Panel::Pacing);
    assert_eq!(m.row_count(), 5);
    let mut rows = Vec::new();
    for _ in 0..6 {
        m.apply(MenuInput::Down);
        if let Some(r) = m.focused_setting()
            && rows.last() != Some(&r)
        {
            rows.push(r);
        }
    }
    assert_eq!(rows, SettingRow::PACING);
}

fn focused_on(row: SettingRow) -> MenuState {
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    m.apply(MenuInput::ShowPanel(Panel::Pacing));
    let i = SettingRow::PACING.iter().position(|r| *r == row).unwrap();
    m.apply(MenuInput::FocusRow(i + 1));
    m
}

fn last_config(m: &mut MenuState) -> Option<AppConfig> {
    m.drain_commands()
        .into_iter()
        .filter_map(|c| match c {
            UiCommand::ConfigChanged(c) => Some(*c),
            _ => None,
        })
        .next_back()
}

/// Req 4: VSync steps On -> Off -> Adaptive (and wraps), each a live
/// config change; VRR and the FPS counter toggle with Select.
#[test]
fn req4_rows_step_and_toggle() {
    let mut m = focused_on(SettingRow::Vsync);
    let mut seen = Vec::new();
    for _ in 0..3 {
        m.apply(MenuInput::Right);
        seen.push(m.config().display_pacing.vsync);
        assert!(last_config(&mut m).is_some());
    }
    assert_eq!(seen, [VsyncMode::Off, VsyncMode::Adaptive, VsyncMode::On]);
    m.apply(MenuInput::Left);
    assert_eq!(m.config().display_pacing.vsync, VsyncMode::Adaptive);
    assert_eq!(m.setting_text(SettingRow::Vsync), "Adaptive");
    m.set_pacing_note(Some("FifoRelaxed not offered".into()));
    assert_eq!(m.pacing_note(), Some("FifoRelaxed not offered"));
    assert_eq!(
        m.setting_text(SettingRow::Vsync),
        "Adaptive (FifoRelaxed not offered)"
    );
    assert_eq!(m.setting_text(SettingRow::Vrr), "Off");
    let mut m = focused_on(SettingRow::Vrr);
    m.apply(MenuInput::Select);
    assert!(m.config().display_pacing.vrr);
    assert_eq!(m.setting_text(SettingRow::Vrr), "On");
    let mut m = focused_on(SettingRow::ShowFps);
    m.apply(MenuInput::Select);
    assert!(m.config().display_pacing.show_fps);
    assert_eq!(m.setting_text(SettingRow::ShowFps), "On");
    m.apply(MenuInput::Set(SettingChange::ShowFps(false)));
    assert!(!m.config().display_pacing.show_fps);
    m.apply(MenuInput::Set(SettingChange::Vsync(VsyncMode::Off)));
    m.apply(MenuInput::Set(SettingChange::Vrr(true)));
    m.apply(MenuInput::Set(SettingChange::FrameLimit(10_000)));
    let c = m.config().display_pacing.clone();
    assert_eq!(
        (c.vsync, c.vrr, c.frame_limit_hz),
        (VsyncMode::Off, true, 500)
    );
    m.apply(MenuInput::Set(SettingChange::FrameLimit(7)));
    assert_eq!(m.config().display_pacing.frame_limit_hz, 30);
}

/// Req 4: the frame limit steps Off, the presets, then Custom in steps of
/// 5 up to 500 (clamped), and back down through the presets to Off.
#[test]
fn req4_frame_limit_steps_presets_then_custom() {
    let mut m = focused_on(SettingRow::FrameLimit);
    assert_eq!(m.setting_text(SettingRow::FrameLimit), "Off");
    let mut up = Vec::new();
    for _ in 0..60 {
        m.apply(MenuInput::Right);
        up.push(m.config().display_pacing.frame_limit_hz);
    }
    assert_eq!(&up[..8], &[30, 60, 90, 120, 144, 165, 240, 245]);
    assert_eq!(up[8], 250);
    assert_eq!(*up.last().unwrap(), 500, "clamped at 500");
    assert_eq!(up.iter().filter(|v| **v == 500).count(), 2);
    assert_eq!(m.setting_text(SettingRow::FrameLimit), "Custom (500 Hz)");
    let mut down = Vec::new();
    for _ in 0..70 {
        m.apply(MenuInput::Left);
        down.push(m.config().display_pacing.frame_limit_hz);
    }
    assert_eq!(down[0], 495);
    let tail: Vec<u32> = down.iter().copied().skip_while(|v| *v > 240).collect();
    assert_eq!(&tail[..8], &[240, 165, 144, 120, 90, 60, 30, 0]);
    assert_eq!(*down.last().unwrap(), 0, "Off stays Off");
    assert_eq!(frame_limit_text(60), "60 Hz");
    assert_eq!(frame_limit_text(0), "Off");
    assert_eq!(frame_limit_text(77), "Custom (77 Hz)");
    // A custom value off the grid snaps to multiples of 5.
    assert_eq!(step_frame_limit(77, 1), 80);
    assert_eq!(step_frame_limit(77, -1), 75);
    assert_eq!(step_frame_limit(33, -1), 30);
    assert_eq!(step_frame_limit(500, 1), 500);
    assert_eq!(step_frame_limit(10_000, 0), 500);
}

proptest! {
    /// Req 4 (property): any number of steps keeps the limit valid (0 or
    /// 30..=500), and a non-preset value is on the grid of 5 after a step.
    #[test]
    fn req4_frame_limit_steps_stay_valid(start in 0u32..2000, dirs in proptest::collection::vec(prop_oneof![Just(-1i32), Just(1i32)], 0..200)) {
        let mut hz = clamp_frame_limit(start);
        for d in dirs {
            hz = step_frame_limit(hz, d);
            prop_assert!(DisplayPacingConfig::valid_limit(hz));
            prop_assert!(hz == 0 || FRAME_LIMIT_PRESETS_HZ.contains(&hz) || hz.is_multiple_of(5));
        }
    }
}

/// Req 4: `AppSetting::Pacing` is Live and differs only when a pacing field
/// differs.
#[test]
fn req4_app_setting_pacing() {
    assert!(AppSetting::ALL.contains(&AppSetting::Pacing));
    assert_eq!(AppSetting::Pacing.timing(), ApplyTiming::Live);
    assert_eq!(AppSetting::Pacing.label(), "frame pacing");
    let a = AppConfig::default();
    assert!(!AppSetting::Pacing.differs(&a, &a));
    let changes: [fn(&mut DisplayPacingConfig); 4] = [
        |d| d.vsync = VsyncMode::Off,
        |d| d.vrr = true,
        |d| d.frame_limit_hz = 60,
        |d| d.show_fps = true,
    ];
    for f in changes {
        let mut b = a.clone();
        f(&mut b.display_pacing);
        assert!(AppSetting::Pacing.differs(&a, &b));
        assert_eq!(changed_settings(&a, &b), [AppSetting::Pacing]);
    }
    let mut b = a.clone();
    b.wireframe = true;
    assert!(!AppSetting::Pacing.differs(&a, &b));
}

// ---- Requirement 5: the FPS counter key ------------------------------------

/// Req 5: `F` is the FPS counter host key (never the pause, never a camera
/// key); P and Pause stay the pause; no shipped input profile binds `F`.
#[test]
fn req5_fps_key_is_a_named_default_host_key() {
    assert_eq!(FPS_COUNTER_SCANCODE, 9);
    assert_eq!(
        key_host_action(FPS_COUNTER_SCANCODE),
        Some(HostAction::ToggleFpsCounter)
    );
    assert_ne!(
        key_host_action(FPS_COUNTER_SCANCODE),
        Some(HostAction::Pause)
    );
    assert_eq!(key_host_action(PAUSE_SCANCODE), Some(HostAction::Pause));
    assert_eq!(key_host_action(PAUSE_KEY_SCANCODE), Some(HostAction::Pause));
    assert_eq!(camera_key_action(FPS_COUNTER_SCANCODE), None);
    assert_eq!(
        pin_app::platform::keymap::key_input(sdl3::keyboard::Scancode::F),
        None
    );
    let profiles = Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_input/profiles");
    for e in std::fs::read_dir(&profiles).unwrap() {
        let p = e.unwrap().path();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("\"key:9\""), "{} binds key:9", p.display());
    }
    assert_ne!(pin_app::ui::MENU_TOGGLE_SCANCODE, FPS_COUNTER_SCANCODE);
    assert_ne!(pin_app::ui::MENU_RESCAN_SCANCODE, FPS_COUNTER_SCANCODE);
}
