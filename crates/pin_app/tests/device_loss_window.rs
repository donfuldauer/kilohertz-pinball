//! #133 (KP-052): GPU device loss and rebuild in the real windowed app
//! (SPEC §4 Subphase 6.0 deliverable 1, SPEC §4 Subphase 1.4 deliverable 1,
//! SPEC §4 Subphase 5.4 item 4, D19; the R12 windowed evidence).
//!
//! An SDL playfield window gets a wgpu surface; the orchestrator's render
//! thread draws the grey-box table into it. The test forces a device loss
//! through `RenderConfig::force_device_loss` (the render thread destroys its
//! own device) and checks, with counters only, that the loss is counted,
//! the render thread rebuilds its context, renderers and surfaces, and
//! presents again within a bounded number of render-loop iterations; then
//! does it a second time (the rebuild budget resets after a success); then
//! shuts down cleanly and releases the window guards.
//!
//! Frames are counted, never timed (R6): no clocks and no sleeps; every wait
//! is a bounded poll loop with `yield_now`.
//!
//! GPU job only (`--features gpu-tests`): without a native SDL video driver
//! or a GPU adapter it FAILS, it never skips. SDL needs the main thread, so
//! this is a plain `main` (harness = false) through `pin_testmain`.
//!
//! #232 (KP-110) adds two scenarios to the same run (one SDL video subsystem,
//! scenarios in sequence, each with its own windows, threads and guards):
//!
//! * **Presenter-thread windows** (D19, SPEC §4 Subphase 6.0 deliverable 1):
//!   a playfield, a backglass and a score window with
//!   `SurfaceOptions::force_presenter_thread` (the `presenter_thread_window`
//!   configuration), so both secondary windows are drawn through presenter
//!   threads. After each of two forced losses the run counts the loss and the
//!   rebuild and checks, within the same iteration bound as the playfield-only
//!   scenario, that frames are presented again, that the render thread hands
//!   frames to the secondary surfaces again (`render_presented` counts a
//!   presenter-thread hand-off as a present) and, per window (#313), that the
//!   per-role presented count of each of the playfield, the backglass and the
//!   score window has risen by at least `FRAMES_AFTER_LOSS` beyond its value
//!   when the loss was counted, so one window that stays dark fails the run.
//!   Pure self-checks of that predicate run first, before any window exists.
//! * **Debug presenter with GPU frame timing** (SPEC §4 Subphase 1.4
//!   deliverable 1, SPEC §4 Subphase 7.1 deliverable 1): the render thread
//!   with no table (the debug view), a present profiler and the profiler HUD.
//!   After each of two forced losses the debug view presents again within the
//!   bound and the profiler's GPU-timed frame count rises again by more than
//!   the frames that can have been in flight at the loss (`GPU_TIMER_RING`).
//!   An adapter without `TIMESTAMP_QUERY` is checked for the no-feature
//!   behaviour instead (no GPU-timed samples, no GPU error, losses and
//!   rebuilds counted, frames back) and reports "not available on this
//!   adapter"; adapters with it carry the timed evidence (lavapipe on every
//!   PR, WARP and Metal where available on main). With
//!   `PIN_EXPECT_TIMESTAMP_QUERY=1` (#319; set on CI's Linux lavapipe
//!   `gpu-tests` leg only) an adapter without `TIMESTAMP_QUERY` is a failure
//!   instead, naming the adapter and the variable, so that leg cannot
//!   silently fall back to the no-feature branch; unset (or any other
//!   value), the no-feature branch runs as described.
//!
//! Per-window evidence (#313): `StatsSnapshot::window_presented` and
//! `StatsSnapshot::presented_for` count the frames each window role actually
//! presented (a presenter thread's own presents, not hand-offs), monotonic
//! across rebuilds. The aggregate hand-off check and the guard-count checks
//! of #232 are kept beside them.

mod support;

use arrayvec::ArrayVec;
use pin_app::orchestrator::{
    GPU_TIMER_RING, GpuFrameTimer, MAX_DEVICE_REBUILD_ATTEMPTS, RenderConfig, RenderGpu,
    StatsSnapshot, TableVisuals, Threads, ThreadsConfig, load_checked, spawn_threads,
    validate_table,
};
use pin_app::platform::{WindowGuard, WindowKeeper};
use pin_app::profiler::{Profiler, ProfilerReader};
use pin_render::gpu::{
    GpuContext, GpuOptions, SurfaceOptions, SurfaceSource, create_instance, create_surface,
};
use pin_render::topology::{Rect, SurfaceRole};
use pin_sim::SimConfig;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use support::{greybox_bundle, on_big_stack};

/// Hang guard and start-up budget: counter polls (a `yield_now` and an SDL
/// pump each) for any one wait. It is a count (D8), not a requirement and
/// NOT a wall-clock bound. Sized so the slowest observed WARP render
/// start-up (about 1.8 s, 70-100 % of the former 5_000_000 guard) fits with
/// ample margin; see DECISIONS.md `#384 KP-162`.
const MAX_POLLS: u64 = 50_000_000;

/// Frames presented before the first forced loss.
const WARM_UP_FRAMES: u64 = 10;

/// Render-loop iterations within which the first present after a counted
/// loss must follow (the brief's bound).
const REBUILD_ITERATIONS: u64 = 60;

/// Further frames required after the loss, and the slack in iterations they
/// may take beyond [`REBUILD_ITERATIONS`].
const FRAMES_AFTER_LOSS: u64 = 5;

const NATIVE: [&str; 4] = ["windows", "cocoa", "x11", "wayland"];

/// Secondary-surface hand-offs (presents beyond one per frame) required
/// after each loss in the presenter-thread scenario, within the bound.
const SECONDARY_HANDOFFS: u64 = FRAMES_AFTER_LOSS;

/// Render-loop iterations after a counted loss within which the GPU-timed
/// frame count must have risen past the in-flight frames: the rebuild bound
/// plus the frames after it, plus the timestamp ring's read-back lag twice
/// over (a frame is untimed while its ring entry is in flight).
const GPU_TIMING_ITERATIONS: u64 =
    REBUILD_ITERATIONS + FRAMES_AFTER_LOSS + 2 * GPU_TIMER_RING as u64;

fn source(
    instance: &pin_render::gpu::wgpu::Instance,
    w: &sdl3::video::Window,
    keep_alive: WindowGuard,
) -> SurfaceSource {
    source_as(instance, w, 0, SurfaceRole::Playfield, keep_alive)
}

/// A surface for window `index` in `role`, holding `keep_alive`.
fn source_as(
    instance: &pin_render::gpu::wgpu::Instance,
    w: &sdl3::video::Window,
    index: usize,
    role: SurfaceRole,
    keep_alive: WindowGuard,
) -> SurfaceSource {
    let (lw, lh) = w.size();
    let (pw, ph) = w.size_in_pixels();
    let mut viewports = ArrayVec::new();
    viewports.push((role, Rect::new(0, 0, lw, lh)));
    SurfaceSource {
        original_plan: None,
        window: index,
        viewports,
        // SAFETY: the keeper destroys the window only after the last guard
        // (one goes with the surface) is dropped.
        surface: unsafe { create_surface(instance, w) }.expect("create_surface"),
        logical_size: (lw, lh),
        pixel_size: (pw, ph),
        keep_alive: Some(keep_alive),
    }
}

/// The grey-box table's visuals.
fn visuals() -> TableVisuals {
    let dir = greybox_bundle().to_path_buf();
    on_big_stack(move || {
        let checked = validate_table(&dir).expect("greybox validates");
        let _sim = load_checked(&checked, SimConfig::default()).expect("greybox loads");
        TableVisuals::of(&checked)
    })
}

/// Polls `threads.stats()` (bounded, pumping SDL events and yielding) until
/// `done` holds; panics with the last stats and `what` otherwise.
fn wait_for(
    threads: &Threads,
    pump: &mut sdl3::EventPump,
    what: &str,
    done: impl Fn(&StatsSnapshot) -> bool,
) -> StatsSnapshot {
    wait_for_polls(threads, pump, what, done).0
}

/// [`wait_for`] that also returns the polls used (printed so drift in
/// start-up cost is visible).
fn wait_for_polls(
    threads: &Threads,
    pump: &mut sdl3::EventPump,
    what: &str,
    done: impl Fn(&StatsSnapshot) -> bool,
) -> (StatsSnapshot, u64) {
    wait_for_diag(threads, pump, what, done, |_| String::new())
}

/// [`wait_for_polls`] whose timeout panic also carries `why(last stats)` (for
/// example the window that stayed dark).
fn wait_for_diag(
    threads: &Threads,
    pump: &mut sdl3::EventPump,
    what: &str,
    done: impl Fn(&StatsSnapshot) -> bool,
    why: impl Fn(&StatsSnapshot) -> String,
) -> (StatsSnapshot, u64) {
    let mut s = threads.stats();
    for polls in 0..MAX_POLLS {
        if done(&s) {
            return (s, polls);
        }
        while pump.poll_event().is_some() {}
        std::thread::yield_now();
        s = threads.stats();
    }
    if done(&s) {
        return (s, MAX_POLLS);
    }
    panic!(
        "[device_loss_window] {what}: not reached within {MAX_POLLS} polls; {} stats {s:?}",
        why(&s)
    );
}

/// Forces loss number `n` and checks the counted recovery. Returns the
/// stats once the frames rose again.
fn force_loss_and_recover(
    threads: &Threads,
    pump: &mut sdl3::EventPump,
    flag: &AtomicBool,
    n: u64,
) -> StatsSnapshot {
    // #313: the playfield's own presented count also rises again.
    force_loss_and_recover_with(
        threads,
        pump,
        flag,
        n,
        "frames and playfield presents",
        |_| {},
        |now, lost| roles_advanced(now, lost, FRAMES_AFTER_LOSS, &[SurfaceRole::Playfield]),
    )
    .1
}

/// SPEC §4 Subphase 6.0 deliverable 1, D19 (#313): every role in `roles` has
/// presented at least `need` more frames in `now` than in `lost` (the stats
/// when the loss was counted), and no role's count went down. `Err` names the
/// first dark (or regressed) role with its counts at the loss and after.
fn roles_advanced(
    now: &StatsSnapshot,
    lost: &StatsSnapshot,
    need: u64,
    roles: &[SurfaceRole],
) -> Result<(), String> {
    for &role in roles {
        let (at_loss, after) = (lost.presented_for(role), now.presented_for(role));
        if after < at_loss {
            return Err(format!(
                "window {role:?} presented count went down: {at_loss} at the loss, {after} after"
            ));
        }
        if after - at_loss < need {
            return Err(format!(
                "window {role:?} stayed dark: {at_loss} presented at the loss, {after} after \
                 (need at least {need} more)"
            ));
        }
    }
    Ok(())
}

/// [`roles_advanced`] for all three window roles (D19: playfield, backglass
/// and score window each present again after a loss).
fn every_window_advanced(
    now: &StatsSnapshot,
    lost: &StatsSnapshot,
    need: u64,
) -> Result<(), String> {
    roles_advanced(now, lost, need, &ALL_ROLES)
}

/// Every window role, in `window_presented` index order.
const ALL_ROLES: [SurfaceRole; 3] = [
    SurfaceRole::Playfield,
    SurfaceRole::Backglass,
    SurfaceRole::Score,
];

/// SPEC §4 Subphase 6.0 deliverable 1 (#313): no role's presented count is
/// lower in `now` than in `prev` (a rebuild never resets it).
fn assert_monotonic(prev: &StatsSnapshot, now: &StatsSnapshot, what: &str) {
    for role in ALL_ROLES {
        assert!(
            now.presented_for(role) >= prev.presented_for(role),
            "{what}: window {role:?} presented count went down ({} -> {}): {now:?}",
            prev.presented_for(role),
            now.presented_for(role)
        );
    }
}

/// A snapshot with the given per-role presented counts and nothing else.
fn counts(window_presented: [u64; 3]) -> StatsSnapshot {
    StatsSnapshot {
        window_presented,
        ..StatsSnapshot::default()
    }
}

/// The variable that makes a missing `TIMESTAMP_QUERY` a failure (#319).
const EXPECT_TIMESTAMP_QUERY_ENV: &str = "PIN_EXPECT_TIMESTAMP_QUERY";

/// #319 CI guard: `Err` (naming `adapter` and [`EXPECT_TIMESTAMP_QUERY_ENV`])
/// when the variable's value `expect` is `"1"` and the adapter cannot time
/// frames (`timed == false`); `Ok` otherwise, so the no-feature branch runs
/// only where the feature is not expected.
fn timestamp_query_expectation(
    expect: Option<&str>,
    timed: bool,
    adapter: &str,
) -> Result<(), String> {
    if expect == Some("1") && !timed {
        Err(format!(
            "adapter {adapter:?} has no TIMESTAMP_QUERY but {EXPECT_TIMESTAMP_QUERY_ENV}=1 \
             expects it (this leg must not fall back to the no-feature branch)"
        ))
    } else {
        Ok(())
    }
}

/// #319: the guard fires exactly when the feature is expected and missing.
fn timestamp_query_expectation_self_checks() {
    let err = timestamp_query_expectation(Some("1"), false, "probe adapter")
        .expect_err("expected and missing must fail");
    assert!(
        err.contains("probe adapter") && err.contains(EXPECT_TIMESTAMP_QUERY_ENV),
        "{err}"
    );
    assert_eq!(timestamp_query_expectation(Some("1"), true, "a"), Ok(()));
    for unset in [None, Some("0"), Some("")] {
        assert_eq!(timestamp_query_expectation(unset, false, "a"), Ok(()));
        assert_eq!(timestamp_query_expectation(unset, true, "a"), Ok(()));
    }
    println!("[device_loss_window] TIMESTAMP_QUERY guard self-checks ok");
}

/// SPEC §4 Subphase 6.0 deliverable 1, D19 (#313): the pure predicate rejects
/// a window that stays dark (shows the test's power, before any window is
/// created), accepts exactly `need` more on every window, and rejects a
/// count that went down.
fn predicate_self_checks() {
    let need = FRAMES_AFTER_LOSS;
    let lost = counts([10, 20, 30]);
    assert_eq!(
        every_window_advanced(&counts([15, 25, 35]), &lost, need),
        Ok(())
    );
    assert_eq!(
        every_window_advanced(&counts([99, 99, 99]), &lost, need),
        Ok(())
    );
    for (flat, name) in [(0usize, "Playfield"), (1, "Backglass"), (2, "Score")] {
        let mut now = [15, 25, 35];
        now[flat] = lost.window_presented[flat];
        let err = every_window_advanced(&counts(now), &lost, need)
            .expect_err("a window that stays flat must be rejected");
        assert!(err.contains(name) && err.contains("dark"), "{err}");
        // One short of `need` is still dark.
        now[flat] = lost.window_presented[flat] + need - 1;
        assert!(every_window_advanced(&counts(now), &lost, need).is_err());
    }
    let err = every_window_advanced(&counts([15, 19, 35]), &lost, need)
        .expect_err("a count that went down must be rejected");
    assert!(
        err.contains("Backglass") && err.contains("went down"),
        "{err}"
    );
    // Only the other windows may not mask a dark one in the aggregate.
    assert!(every_window_advanced(&counts([100, 20, 100]), &lost, need).is_err());
    println!("[device_loss_window] predicate self-checks ok");
}

/// [`force_loss_and_recover`] with a further recovery condition `also(now,
/// lost)` (`lost`: the stats when the loss was counted) that must hold, with
/// the frames, within the same render-iteration bound; `on_lost` runs at the
/// first poll that sees the loss counted. Returns the stats when the loss was
/// counted and once the recovery held.
fn force_loss_and_recover_with(
    threads: &Threads,
    pump: &mut sdl3::EventPump,
    flag: &AtomicBool,
    n: u64,
    also_what: &str,
    on_lost: impl FnOnce(&StatsSnapshot),
    also: impl Fn(&StatsSnapshot, &StatsSnapshot) -> Result<(), String>,
) -> (StatsSnapshot, StatsSnapshot) {
    let before = threads.stats();
    assert_eq!(before.device_losses, n - 1, "{before:?}");
    assert_eq!(before.device_rebuilds, n - 1, "{before:?}");
    flag.store(true, Ordering::Release);
    let lost = wait_for(threads, pump, &format!("loss {n} counted"), |s| {
        s.device_losses >= n
    });
    on_lost(&lost);
    let (i0, f0) = (lost.render_iterations, lost.render_frames);
    println!(
        "[device_loss_window] loss {n} counted at render iteration {i0}, frame {f0}: {lost:?}"
    );
    let (back, back_polls) = wait_for_diag(
        threads,
        pump,
        &format!("{also_what} after loss {n}"),
        |s| (s.render_frames >= f0 + FRAMES_AFTER_LOSS && also(s, &lost).is_ok()) || s.gpu_error,
        |s| also(s, &lost).err().unwrap_or_default(),
    );
    println!("[device_loss_window] after loss {n} ({back_polls} polls): {back:?}");
    assert!(
        !back.gpu_error,
        "loss {n}: the render thread gave up: {back:?}"
    );
    assert!(back.render_frames >= f0 + FRAMES_AFTER_LOSS, "{back:?}");
    let iters = back.render_iterations - i0;
    assert!(
        iters <= REBUILD_ITERATIONS + FRAMES_AFTER_LOSS,
        "loss {n}: {FRAMES_AFTER_LOSS} frames took {iters} render iterations (bound {}): {back:?}",
        REBUILD_ITERATIONS + FRAMES_AFTER_LOSS
    );
    assert_eq!(back.device_losses, n, "loss {n}: {back:?}");
    assert_eq!(back.device_rebuilds, n, "loss {n}: {back:?}");
    assert!(back.gpu_ready, "loss {n}: {back:?}");
    assert!(
        !flag.load(Ordering::Acquire),
        "the render thread did not clear the force flag"
    );
    if let Err(e) = also(&back, &lost) {
        panic!("loss {n}: {also_what}: {e}: {back:?}");
    }
    (lost, back)
}

/// Optional visual evidence (R12, never the only evidence): when
/// `PIN_DEVICE_LOSS_SCREENSHOT=<path.xwd>` is set, a few more frames are
/// presented after the last rebuild and the X root window is dumped with
/// `xwd`. A failing dump is reported, not fatal: the counters are the test.
fn screenshot(threads: &Threads, pump: &mut sdl3::EventPump, frames: u64) {
    let Some(path) = std::env::var_os("PIN_DEVICE_LOSS_SCREENSHOT") else {
        return;
    };
    wait_for(threads, pump, "frames before the screenshot", |s| {
        s.render_frames >= frames + 10
    });
    let out = std::process::Command::new("xwd")
        .args(["-root", "-silent", "-out"])
        .arg(&path)
        .output();
    match out {
        Ok(o) if o.status.success() => {
            println!("[device_loss_window] screenshot written to {path:?}");
        }
        Ok(o) => println!(
            "[device_loss_window] xwd failed: {}",
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(e) => println!("[device_loss_window] xwd not run: {e}"),
    }
}

fn main() {
    pin_testmain::libtest_main("device_loss_window", run)
}

/// SPEC §4 Subphase 6.0 deliverable 1, SPEC §4 Subphase 1.4 deliverable 1,
/// SPEC §4 Subphase 5.4 item 4: after a forced device loss the windowed app
/// rebuilds and presents again within a bounded number of render
/// iterations, twice, and shuts down cleanly.
fn run() -> pin_testmain::Outcome {
    predicate_self_checks();
    timestamp_query_expectation_self_checks();
    assert_eq!(MAX_DEVICE_REBUILD_ATTEMPTS, 3, "rebuild budget per loss");
    let sdl = sdl3::init().expect("SDL_Init (a missing display is a failure here)");
    let video = sdl.video().expect("SDL video");
    let driver = video.current_video_driver();
    assert!(
        NATIVE.contains(&driver),
        "SDL video driver {driver:?} has no native windows (run under xvfb-run on Linux)"
    );
    let mut keeper = WindowKeeper::new();
    let guard = {
        let mut win = video
            .window("pin_app device loss test playfield", 240, 360)
            .position(32, 32)
            .build()
            .expect("window");
        win.raise();
        keeper.adopt(win)
    };
    assert_eq!(guard.strong_count(), 1);
    let mut pump = sdl.event_pump().expect("pump");
    let visuals = visuals();

    let options = GpuOptions::from_env();
    let instance = create_instance(options.backends);
    let playfield = keeper.windows().next().expect("playfield window");
    let surfaces = vec![source(&instance, playfield, guard.clone())];
    let flag = Arc::new(AtomicBool::new(false));
    let (_tx, rx) = pin_core::spsc::channel(16);
    let mut cfg = ThreadsConfig::idle(rx);
    cfg.render = RenderConfig {
        gpu: Some(RenderGpu {
            instance,
            options,
            surfaces,
            surface_options: SurfaceOptions::default(),
        }),
        table: Some(Arc::new(visuals)),
        force_device_loss: Some(flag.clone()),
        ..RenderConfig::default()
    };
    assert!(
        RenderConfig::default().force_device_loss.is_none(),
        "forcing a loss is opt-in"
    );
    let threads = spawn_threads(cfg).expect("spawn");

    // a. Warm-up (a missing adapter shows as gpu_error: a failure here).
    let (warm, warm_polls) = wait_for_polls(&threads, &mut pump, "warm-up", |s| {
        s.render_frames >= WARM_UP_FRAMES || s.gpu_error
    });
    println!("[device_loss_window] warm ({warm_polls} polls): {warm:?}");
    assert!(warm.gpu_ready && !warm.gpu_error, "no GPU: {warm:?}");
    assert!(warm.render_frames >= WARM_UP_FRAMES, "{warm:?}");
    assert_eq!(warm.device_losses, 0, "{warm:?}");
    assert_eq!(warm.device_rebuilds, 0, "{warm:?}");

    // b. First forced loss.
    let first = force_loss_and_recover(&threads, &mut pump, &flag, 1);
    assert_monotonic(&warm, &first, "playfield-only loss 1");
    // c. Second forced loss on the same run.
    let last = force_loss_and_recover(&threads, &mut pump, &flag, 2);
    assert_monotonic(&first, &last, "playfield-only loss 2");
    println!("[device_loss_window] final stats {last:?}");
    screenshot(&threads, &mut pump, last.render_frames);

    // d. Clean shutdown: the join returns, the surface's guard is released,
    // the window is destroyed after the last guard.
    threads.shutdown().expect("shutdown");
    assert_eq!(
        guard.strong_count(),
        1,
        "the render thread or a rebuilt surface still holds the window guard"
    );
    drop(guard);
    keeper.drain();
    assert!(keeper.is_empty(), "window not destroyed after the guards");
    println!("[device_loss_window] playfield-only scenario ok");

    // e. #232: presenter-thread windows (D19).
    presenter_thread_windows(&video, &mut pump, false);
    // #405: repeat the full recovery checks without waiting at destroy.
    presenter_thread_windows(&video, &mut pump, true);
    // f. #232: the debug presenter and GPU frame timing.
    debug_presenter_gpu_timing(&video, &mut pump);
    println!("[device_loss_window] ok");
    pin_testmain::Outcome::Passed
}

/// Presents beyond one per frame since `base`: hand-offs to (and presents on)
/// surfaces other than the first presented one of each frame.
fn extra_presents(s: &StatsSnapshot, base: &StatsSnapshot) -> u64 {
    let presented = s.render_presented - base.render_presented;
    let frames = s.render_frames - base.render_frames;
    presented.saturating_sub(frames)
}

/// Each window's guard is still held by the test and at least one surface
/// (the render thread's playfield surface, or a presenter thread's).
fn assert_guards_held(guards: &[WindowGuard], what: &str) {
    for (i, g) in guards.iter().enumerate() {
        assert!(
            g.strong_count() >= 2,
            "{what}: window {i} is no longer held by any surface (guard count {})",
            g.strong_count()
        );
    }
}

/// #232, D19 and SPEC §4 Subphase 6.0 deliverable 1 (with SPEC §4 Subphase
/// 1.4 deliverable 1): a table presenter with a playfield window and two
/// secondary windows forced onto presenter threads (the
/// `presenter_thread_window` configuration) recovers from two forced device
/// losses on the same run: each loss is counted once and rebuilt once with no
/// `gpu_error`; within `REBUILD_ITERATIONS + FRAMES_AFTER_LOSS` render-loop
/// iterations frames are presented again (`FRAMES_AFTER_LOSS` of them) and
/// the render thread hands `SECONDARY_HANDOFFS` frames to the
/// presenter-thread surfaces again; every window is still held by a surface;
/// shutdown releases every guard and destroys every window.
fn presenter_thread_windows(
    video: &sdl3::VideoSubsystem,
    pump: &mut sdl3::EventPump,
    unpolled: bool,
) {
    let held = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let tag = "[device_loss_window/presenter_thread]";
    let mk = |title: &str, x: i32, w: u32, h: u32| {
        let mut win = video
            .window(title, w, h)
            .position(x, 432)
            .build()
            .expect("window");
        win.raise();
        win
    };
    let mut keeper = WindowKeeper::new();
    let guards = [
        keeper.adopt(mk("pin_app device loss presenter playfield", 32, 160, 240)),
        keeper.adopt(mk("pin_app device loss presenter backglass", 224, 160, 120)),
        keeper.adopt(mk("pin_app device loss presenter score", 416, 192, 48)),
    ];
    let baseline: Vec<usize> = guards.iter().map(WindowGuard::strong_count).collect();
    assert_eq!(baseline, [1, 1, 1]);
    let visuals = visuals();
    let options = GpuOptions::from_env();
    let instance = create_instance(options.backends);
    let roles = [
        SurfaceRole::Playfield,
        SurfaceRole::Backglass,
        SurfaceRole::Score,
    ];
    let surfaces: Vec<SurfaceSource> = keeper
        .windows()
        .zip(roles)
        .enumerate()
        .map(|(i, (w, role))| source_as(&instance, w, i, role, guards[i].clone()))
        .collect();
    assert_eq!(surfaces.len(), 3);
    let flag = Arc::new(AtomicBool::new(false));
    let (_tx, rx) = pin_core::spsc::channel(16);
    let mut cfg = ThreadsConfig::idle(rx);
    cfg.render = RenderConfig {
        gpu: Some(RenderGpu {
            instance,
            options,
            surfaces,
            surface_options: SurfaceOptions {
                vrr: false,
                force_presenter_thread: true,
            },
        }),
        table: Some(Arc::new(visuals)),
        force_device_loss: Some(flag.clone()),
        force_loss_unpolled: unpolled.then(|| held.clone()),
        ..RenderConfig::default()
    };
    let threads = spawn_threads(cfg).expect("spawn");

    // Warm-up: frames presented and the secondary surfaces handed frames.
    let start = threads.stats();
    let (warm, warm_polls) = wait_for_polls(&threads, pump, "presenter warm-up", |s| {
        (s.render_frames >= WARM_UP_FRAMES
            && extra_presents(s, &start) >= SECONDARY_HANDOFFS
            && ALL_ROLES
                .iter()
                .all(|&r| s.presented_for(r) >= SECONDARY_HANDOFFS))
            || s.gpu_error
    });
    println!("{tag} warm ({warm_polls} polls): {warm:?}");
    assert!(warm.gpu_ready && !warm.gpu_error, "no GPU: {warm:?}");
    assert!(warm.render_frames >= WARM_UP_FRAMES, "{warm:?}");
    assert!(
        extra_presents(&warm, &start) >= SECONDARY_HANDOFFS,
        "the presenter-thread surfaces were never handed a frame: {warm:?}"
    );
    // #313: every window presented before the first loss, so a loss cannot
    // pass on a stale count.
    assert!(warm.presented_for(SurfaceRole::Playfield) > 0, "{warm:?}");
    for role in ALL_ROLES {
        assert!(
            warm.presented_for(role) >= SECONDARY_HANDOFFS,
            "window {role:?} presented only {} frames before the first loss: {warm:?}",
            warm.presented_for(role)
        );
    }
    assert_eq!(warm.device_losses, 0, "{warm:?}");
    assert_eq!(warm.device_rebuilds, 0, "{warm:?}");
    assert_guards_held(&guards, "warm-up");
    let mut prev = warm;

    // Two forced losses on the same run (the budget resets after a success).
    for n in 1..=2u64 {
        let (lost, back) = force_loss_and_recover_with(
            &threads,
            pump,
            &flag,
            n,
            "frames, presenter-thread hand-offs and per-window presents",
            |_| {},
            |s, lost| {
                // SPEC §4 Subphase 6.0 deliverable 1, D19 (#313): each window
                // (playfield, backglass, score) presents `FRAMES_AFTER_LOSS`
                // more frames after the loss was counted. A presenter thread
                // has at most `HANDOFF_SLOTS` (3) frames queued from before the
                // loss, so a window that stays dark gains at most 3 < 5.
                if extra_presents(s, lost) < SECONDARY_HANDOFFS {
                    return Err(format!(
                        "presenter-thread hand-offs {} < {SECONDARY_HANDOFFS}",
                        extra_presents(s, lost)
                    ));
                }
                every_window_advanced(s, lost, FRAMES_AFTER_LOSS)
            },
        );
        assert_monotonic(&prev, &lost, &format!("loss {n} counted"));
        assert_monotonic(&lost, &back, &format!("after loss {n}"));
        prev = back;
        for role in ALL_ROLES {
            println!(
                "{tag} loss {n}: window {role:?} presented {} at the loss -> {} after",
                lost.presented_for(role),
                back.presented_for(role)
            );
        }
        println!(
            "{tag} after loss {n}: {} hand-offs to presenter-thread surfaces in {} iterations: {back:?}",
            extra_presents(&back, &lost),
            back.render_iterations - lost.render_iterations
        );
        assert_guards_held(&guards, &format!("after loss {n}"));
    }
    let last = threads.stats();
    println!("{tag} final stats {last:?}");

    // Shutdown: the join returns, every guard is released (the render
    // thread's surface and the presenter threads' surfaces), every window is
    // destroyed after the last guard.
    threads.shutdown().expect("shutdown");
    if unpolled {
        assert_eq!(
            held.load(Ordering::Acquire),
            2,
            "each forced loss must block before detection"
        );
        println!("{tag} pending callbacks held at both losses");
    }
    let after: Vec<usize> = guards.iter().map(WindowGuard::strong_count).collect();
    assert_eq!(
        after, baseline,
        "a rebuilt surface or presenter thread still holds a window guard"
    );
    drop(guards);
    keeper.drain();
    assert!(keeper.is_empty(), "windows not destroyed after the guards");
    println!("{tag} ok");
}

/// GPU-timed frames recorded into the profiler so far.
fn gpu_samples(reader: &ProfilerReader) -> u64 {
    reader.snapshot().gpu_frame.count
}

/// #232, SPEC §4 Subphase 1.4 deliverable 1 and SPEC §4 Subphase 7.1
/// deliverable 1 (#318 corrected the citation):
/// the render thread's debug presenter (no table) with a present profiler and
/// the profiler HUD (the `profiler_debug_view_window` part 2 configuration)
/// recovers from two forced device losses on the same run: each loss is
/// counted once and rebuilt once with no `gpu_error`; the debug view presents
/// `FRAMES_AFTER_LOSS` frames again within `REBUILD_ITERATIONS +
/// FRAMES_AFTER_LOSS` render-loop iterations; and GPU frame timing resumes:
/// the profiler's GPU-timed frame count rises past the count at the loss by
/// more than `GPU_TIMER_RING` (the frames that can have been in flight at the
/// loss) within `GPU_TIMING_ITERATIONS` iterations. Without `TIMESTAMP_QUERY`
/// the timer is never built: the scenario asserts no GPU-timed samples, no
/// GPU error and the counted losses and rebuilds instead, and reports that GPU
/// timing is not available on the adapter. Shutdown releases the guard.
fn debug_presenter_gpu_timing(video: &sdl3::VideoSubsystem, pump: &mut sdl3::EventPump) {
    let tag = "[device_loss_window/debug_presenter]";
    let mut keeper = WindowKeeper::new();
    let guard = {
        let mut win = video
            .window("pin_app device loss debug view", 320, 200)
            .position(640, 32)
            .build()
            .expect("window");
        win.raise();
        keeper.adopt(win)
    };
    assert_eq!(guard.strong_count(), 1);
    let window = keeper.windows().next().expect("debug view window");
    let options = GpuOptions::from_env();

    // Whether this adapter can time frames at all: a context on a throwaway
    // instance and surface for the same window (dropped before the run).
    let timed = {
        let instance = create_instance(options.backends);
        let probe = source(&instance, window, guard.clone());
        let ctx = GpuContext::with_instance(instance, &options, Some(&probe.surface))
            .expect("GPU adapter (a missing adapter is a failure here)");
        let timed = GpuFrameTimer::supported(&ctx);
        println!(
            "{tag} adapter {:?}; TIMESTAMP_QUERY {timed}",
            ctx.adapter_info().name
        );
        let expect = std::env::var(EXPECT_TIMESTAMP_QUERY_ENV).ok();
        if let Err(e) =
            timestamp_query_expectation(expect.as_deref(), timed, &ctx.adapter_info().name)
        {
            panic!("{tag} {e}");
        }
        drop(probe);
        drop(ctx);
        timed
    };
    assert_eq!(guard.strong_count(), 1, "the probe surface kept the guard");

    let instance = create_instance(options.backends);
    let surfaces = vec![source(&instance, window, guard.clone())];
    let profiler = Profiler::new();
    let reader = profiler.reader.clone();
    let flag = Arc::new(AtomicBool::new(false));
    let (_tx, rx) = pin_core::spsc::channel(16);
    let mut cfg = ThreadsConfig::idle(rx);
    cfg.render = RenderConfig {
        gpu: Some(RenderGpu {
            instance,
            options,
            surfaces,
            surface_options: SurfaceOptions::default(),
        }),
        present_profiler: Some(profiler.present),
        hud: Some(profiler.reader.clone()),
        force_device_loss: Some(flag.clone()),
        ..RenderConfig::default()
    };
    assert!(cfg.render.table.is_none(), "no table: the debug view");
    let threads = spawn_threads(cfg).expect("spawn");

    // Warm-up: frames, and GPU-timed frames when the adapter can time them.
    let (warm, warm_polls) = wait_for_polls(&threads, pump, "debug view warm-up", |s| {
        (s.render_frames >= WARM_UP_FRAMES && (!timed || gpu_samples(&reader) > 0)) || s.gpu_error
    });
    let warm_samples = gpu_samples(&reader);
    println!("{tag} warm ({warm_polls} polls): {warm:?}; GPU-timed frames {warm_samples}");
    assert!(warm.gpu_ready && !warm.gpu_error, "no GPU: {warm:?}");
    assert!(warm.render_frames >= WARM_UP_FRAMES, "{warm:?}");
    assert_eq!(warm.device_losses, 0, "{warm:?}");
    assert_eq!(warm.device_rebuilds, 0, "{warm:?}");
    if timed {
        assert!(warm_samples > 0, "no GPU frame time before the loss");
    } else {
        assert_eq!(warm_samples, 0, "samples without TIMESTAMP_QUERY");
    }

    for n in 1..=2u64 {
        // The debug presenter presents again (frames, within the bound).
        let at_loss = std::cell::Cell::new(0u64);
        let (lost, back) = force_loss_and_recover_with(
            &threads,
            pump,
            &flag,
            n,
            "debug view frames",
            |_| at_loss.set(gpu_samples(&reader)),
            |_, _| Ok(()),
        );
        assert_eq!(
            guard.strong_count(),
            2,
            "loss {n}: the surface lost its guard"
        );
        if !timed {
            // SPEC §4 Subphase 7.1 deliverable 1: without TIMESTAMP_QUERY the
            // timer is never built, nothing is recorded and the HUD keeps `--`.
            println!("{tag} branch: no TIMESTAMP_QUERY; expecting no samples");
            let settled = wait_for(
                &threads,
                pump,
                &format!("loss {n} and rebuild counted (no TIMESTAMP_QUERY)"),
                |s| s.gpu_error || (s.device_losses >= n && s.device_rebuilds >= n),
            );
            let samples = gpu_samples(&reader);
            println!(
                "{tag} after loss {n}: GPU-timed frames {samples}; {settled:?} (frames back at {back:?}, lost at {lost:?})"
            );
            assert_eq!(
                samples, 0,
                "loss {n}: GPU-timed samples without TIMESTAMP_QUERY"
            );
            assert!(!settled.gpu_error, "loss {n}: {settled:?}");
            assert_eq!(settled.device_losses, n, "loss {n}: {settled:?}");
            assert_eq!(settled.device_rebuilds, n, "loss {n}: {settled:?}");
            continue;
        }
        // GPU frame timing resumes: more samples than can have been in
        // flight at the loss, counted from the first poll that saw the loss
        // counted (an upper bound on the samples recorded before it).
        let at_loss = at_loss.get();
        let need = at_loss + GPU_TIMER_RING as u64 + 1;
        let resumed = wait_for(
            &threads,
            pump,
            &format!("GPU-timed frames after loss {n}"),
            |s| s.gpu_error || s.device_losses > n || gpu_samples(&reader) >= need,
        );
        let samples = gpu_samples(&reader);
        let iters = resumed.render_iterations - lost.render_iterations;
        println!(
            "{tag} after loss {n}: GPU-timed frames {at_loss} -> {samples} in {iters} iterations \
             since the loss; {resumed:?} (frames back at {back:?})"
        );
        assert!(!resumed.gpu_error, "loss {n}: {resumed:?}");
        assert_eq!(resumed.device_losses, n, "loss {n}: {resumed:?}");
        assert_eq!(resumed.device_rebuilds, n, "loss {n}: {resumed:?}");
        assert!(
            samples >= need,
            "loss {n}: GPU frame timing did not resume ({at_loss} -> {samples}, need {need})"
        );
        assert!(
            iters <= GPU_TIMING_ITERATIONS,
            "loss {n}: GPU timing resumed only after {iters} render iterations (bound \
             {GPU_TIMING_ITERATIONS}): {resumed:?}"
        );
    }

    threads.shutdown().expect("shutdown");
    assert_eq!(
        guard.strong_count(),
        1,
        "the render thread or a rebuilt debug-view surface still holds the window guard"
    );
    drop(guard);
    keeper.drain();
    assert!(keeper.is_empty(), "window not destroyed after the guard");
    println!(
        "{tag} ok (GPU timing: {})",
        if timed {
            "verified"
        } else {
            "not available on this adapter, recorded behaviour"
        }
    );
}
