//! #242 (KP-113): a panic caused by device removal while the render thread
//! presents is contained and treated as a device loss (SPEC §4 Subphase 6.0
//! deliverable 1, D19; the R12 windowed evidence).
//!
//! The render thread's test seam `RenderConfig::inject_present_panic` models
//! the upstream behaviour (wgpu-core 30.0.1 unwraps `Err(Lost)` while presenting
//! a removed DX12 device): storing `INJECT_PANIC_DEVICE_REMOVED` makes the next
//! frame panic inside the render thread. The app must count one device loss,
//! rebuild and present again; an unrelated panic (`INJECT_PANIC_OTHER`) must
//! stay fatal and be reported by `shutdown`.
//!
//! Counts only, never time (R6): every wait is a bounded poll loop. GPU job
//! only (`--features gpu-tests`); without a native SDL video driver or an
//! adapter it FAILS, never skips. Plain `main` (harness = false) through
//! `pin_testmain` because SDL needs the main thread.

mod support;

use arrayvec::ArrayVec;
use pin_app::orchestrator::{
    RenderConfig, RenderGpu, StatsSnapshot, TableVisuals, Threads, ThreadsConfig, load_checked,
    spawn_threads, validate_table,
};
use pin_app::platform::{WindowGuard, WindowKeeper};
use pin_render::gpu::{GpuOptions, SurfaceOptions, SurfaceSource, create_instance, create_surface};
use pin_render::topology::{Rect, SurfaceRole};
use pin_sim::SimConfig;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use support::{greybox_bundle, on_big_stack};

const TAG: &str = "[device_removal_present]";

/// Hang guard and start-up budget: counter polls (a `yield_now` and an SDL
/// pump each) for any one wait. It is a count (D8), not a requirement and
/// NOT a wall-clock bound. Sized so the slowest observed WARP render
/// start-up (about 1.8 s, 70-100 % of the former 5_000_000 guard) fits with
/// ample margin; see DECISIONS.md `#384 KP-162`.
const MAX_POLLS: u64 = 50_000_000;
/// Frames presented before an injection.
const WARM_UP_FRAMES: u64 = 10;
/// Render-loop iterations within which the first present after a loss follows.
const REBUILD_ITERATIONS: u64 = 60;
/// Further frames required after a loss.
const FRAMES_AFTER_LOSS: u64 = 5;

const NATIVE: [&str; 4] = ["windows", "cocoa", "x11", "wayland"];

fn main() {
    pin_testmain::libtest_main("device_removal_present", run)
}

fn visuals() -> TableVisuals {
    let dir = greybox_bundle().to_path_buf();
    on_big_stack(move || {
        let checked = validate_table(&dir).expect("greybox validates");
        let _sim = load_checked(&checked, SimConfig::default()).expect("greybox loads");
        TableVisuals::of(&checked)
    })
}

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
    panic!("{TAG} {what}: not reached within {MAX_POLLS} polls; stats {s:?}");
}

fn assert_guard_held(guard: &WindowGuard, what: &str) {
    assert!(
        guard.strong_count() >= 2,
        "{what}: the window is no longer held by a surface (guard count {})",
        guard.strong_count()
    );
}

/// One window, one render thread, with the injection cell (and optionally the
/// force flag).
struct Rig {
    keeper: WindowKeeper<sdl3::video::Window>,
    guard: WindowGuard,
    threads: Threads,
    cell: Arc<AtomicU8>,
    force: Arc<AtomicBool>,
}

fn rig(
    video: &sdl3::VideoSubsystem,
    title: &str,
    table: bool,
    with_force: bool,
    with_cell: bool,
) -> Rig {
    let mut keeper = WindowKeeper::new();
    let guard = {
        let mut win = video
            .window(title, 240, 360)
            .position(32, 32)
            .build()
            .expect("window");
        win.raise();
        keeper.adopt(win)
    };
    assert_eq!(guard.strong_count(), 1);
    let table = table.then(|| Arc::new(visuals()));
    let options = GpuOptions::from_env();
    let instance = create_instance(options.backends);
    let w = keeper.windows().next().expect("window");
    let (lw, lh) = w.size();
    let (pw, ph) = w.size_in_pixels();
    let mut viewports = ArrayVec::new();
    viewports.push((SurfaceRole::Playfield, Rect::new(0, 0, lw, lh)));
    let source = SurfaceSource {
        original_plan: None,
        window: 0,
        viewports,
        // SAFETY: the keeper destroys the window only after the last guard.
        surface: unsafe { create_surface(&instance, w) }.expect("create_surface"),
        logical_size: (lw, lh),
        pixel_size: (pw, ph),
        keep_alive: Some(guard.clone()),
    };
    let cell = Arc::new(AtomicU8::new(RenderConfig::INJECT_PANIC_NONE));
    let force = Arc::new(AtomicBool::new(false));
    let (_tx, rx) = pin_core::spsc::channel(16);
    let mut cfg = ThreadsConfig::idle(rx);
    cfg.render = RenderConfig {
        gpu: Some(RenderGpu {
            instance,
            options,
            surfaces: vec![source],
            surface_options: SurfaceOptions::default(),
        }),
        table,
        force_device_loss: with_force.then(|| force.clone()),
        inject_present_panic: with_cell.then(|| cell.clone()),
        ..RenderConfig::default()
    };
    let threads = spawn_threads(cfg).expect("spawn");
    Rig {
        keeper,
        guard,
        threads,
        cell,
        force,
    }
}

impl Rig {
    fn warm_up(&self, pump: &mut sdl3::EventPump, tag: &str) {
        let (warm, warm_polls) = wait_for_polls(&self.threads, pump, "warm-up", |s| {
            s.render_frames >= WARM_UP_FRAMES || s.gpu_error
        });
        println!("{TAG} {tag} warm ({warm_polls} polls): {warm:?}");
        assert!(warm.gpu_ready && !warm.gpu_error, "no GPU: {warm:?}");
        assert!(warm.render_frames >= WARM_UP_FRAMES, "{warm:?}");
        assert_eq!(warm.device_losses, 0, "{warm:?}");
        assert_eq!(warm.device_rebuilds, 0, "{warm:?}");
    }

    /// Injects a device-removal panic and checks loss number `n` is counted
    /// once, rebuilt and presented again within the bound.
    fn inject_and_recover(&self, pump: &mut sdl3::EventPump, n: u64, tag: &str) {
        let before = self.threads.stats();
        assert_eq!(before.device_losses, n - 1, "{before:?}");
        assert_eq!(before.device_rebuilds, n - 1, "{before:?}");
        self.cell
            .store(RenderConfig::INJECT_PANIC_DEVICE_REMOVED, Ordering::Release);
        let lost = wait_for(&self.threads, pump, &format!("loss {n} counted"), |s| {
            s.device_losses >= n || s.gpu_error
        });
        println!("{TAG} {tag} loss {n} counted: {lost:?}");
        let (i0, f0) = (lost.render_iterations, lost.render_frames);
        let (back, back_polls) = wait_for_polls(
            &self.threads,
            pump,
            &format!("frames after loss {n}"),
            |s| s.render_frames >= f0 + FRAMES_AFTER_LOSS || s.gpu_error,
        );
        println!("{TAG} {tag} after loss {n} ({back_polls} polls): {back:?}");
        assert!(!back.gpu_error, "loss {n}: gpu_error: {back:?}");
        assert!(back.render_frames >= f0 + FRAMES_AFTER_LOSS, "{back:?}");
        let iters = back.render_iterations - i0;
        assert!(
            iters <= REBUILD_ITERATIONS + FRAMES_AFTER_LOSS,
            "loss {n}: {FRAMES_AFTER_LOSS} frames took {iters} iterations: {back:?}"
        );
        assert_eq!(back.device_losses, n, "{back:?}");
        assert_eq!(back.device_rebuilds, n, "{back:?}");
        assert!(back.gpu_ready, "{back:?}");
        assert_eq!(
            self.cell.load(Ordering::Acquire),
            RenderConfig::INJECT_PANIC_NONE,
            "the render thread did not consume the injection cell"
        );
        assert!(
            !self.threads.finished().iter().any(|n| n.contains("render")),
            "the render thread exited: {:?}",
            self.threads.finished()
        );
        assert_guard_held(&self.guard, &format!("after loss {n}"));
    }

    /// Clean shutdown and guard release.
    fn finish(self) {
        let Rig {
            mut keeper,
            guard,
            threads,
            ..
        } = self;
        threads.shutdown().expect("clean shutdown");
        assert_eq!(
            guard.strong_count(),
            1,
            "the render thread or a rebuilt surface still holds the window guard"
        );
        drop(guard);
        keeper.drain();
        assert!(keeper.is_empty(), "window not destroyed after the guard");
    }
}

fn run() -> pin_testmain::Outcome {
    let sdl = sdl3::init().expect("SDL_Init (a missing display is a failure here)");
    let video = sdl.video().expect("SDL video");
    let driver = video.current_video_driver();
    assert!(
        NATIVE.contains(&driver),
        "SDL video driver {driver:?} has no native windows (run under xvfb-run on Linux)"
    );
    let mut pump = sdl.event_pump().expect("pump");

    inert_default(&video, &mut pump);
    scenario_a_table_presenter(&video, &mut pump);
    scenario_b_debug_presenter(&video, &mut pump);
    scenario_c_forced_loss_with_cell(&video, &mut pump);
    scenario_d_unrelated_panic(&video, &mut pump);
    println!("{TAG} ok");
    pin_testmain::Outcome::Passed
}

/// SPEC §4 Subphase 6.0 deliverable 1 (D19), requirement 7: the seam is
/// opt-in, and a run without it shows no device loss.
fn inert_default(video: &sdl3::VideoSubsystem, pump: &mut sdl3::EventPump) {
    assert!(RenderConfig::default().inject_present_panic.is_none());
    let r = rig(video, "device removal inert", true, false, false);
    r.warm_up(pump, "inert");
    let s = wait_for(&r.threads, pump, "more frames", |s| {
        s.render_frames >= 2 * WARM_UP_FRAMES || s.gpu_error
    });
    assert_eq!(s.device_losses, 0, "{s:?}");
    assert_eq!(s.device_rebuilds, 0, "{s:?}");
    assert!(!s.gpu_error, "{s:?}");
    r.finish();
    println!("{TAG} inert default ok");
}

/// SPEC §4 Subphase 6.0 deliverable 1 (D19), scenario A (requirements 1, 2, 6):
/// table presenter, two injected device-removal panics on the same run, each
/// counted once, rebuilt, frames resume within the bound, clean shutdown.
fn scenario_a_table_presenter(video: &sdl3::VideoSubsystem, pump: &mut sdl3::EventPump) {
    let r = rig(video, "device removal table", true, false, true);
    r.warm_up(pump, "A");
    r.inject_and_recover(pump, 1, "A");
    r.inject_and_recover(pump, 2, "A");
    r.finish();
    println!("{TAG} scenario A ok");
}

/// SPEC §4 Subphase 6.0 deliverable 1 (D19), scenario B (requirement 3): the
/// debug presenter (no table) recovers from one injected device-removal panic.
fn scenario_b_debug_presenter(video: &sdl3::VideoSubsystem, pump: &mut sdl3::EventPump) {
    let r = rig(video, "device removal debug", false, false, true);
    r.warm_up(pump, "B");
    r.inject_and_recover(pump, 1, "B");
    r.finish();
    println!("{TAG} scenario B ok");
}

/// SPEC §4 Subphase 6.0 deliverable 1 (D19), scenario C (requirement 4): with
/// both `force_device_loss` and `inject_present_panic` set, a forced loss is
/// counted and rebuilt once and the idle cell adds no extra loss.
fn scenario_c_forced_loss_with_cell(video: &sdl3::VideoSubsystem, pump: &mut sdl3::EventPump) {
    let r = rig(video, "device removal forced", true, true, true);
    r.warm_up(pump, "C");
    r.force.store(true, Ordering::Release);
    let lost = wait_for(&r.threads, pump, "forced loss counted", |s| {
        s.device_losses >= 1 || s.gpu_error
    });
    let f0 = lost.render_frames;
    let back = wait_for(&r.threads, pump, "frames after forced loss", |s| {
        s.render_frames >= f0 + 2 * FRAMES_AFTER_LOSS || s.gpu_error
    });
    println!("{TAG} C after forced loss: {back:?}");
    assert!(!back.gpu_error, "{back:?}");
    assert_eq!(back.device_losses, 1, "{back:?}");
    assert_eq!(back.device_rebuilds, 1, "{back:?}");
    assert!(!r.force.load(Ordering::Acquire), "force flag not cleared");
    assert_eq!(
        r.cell.load(Ordering::Acquire),
        RenderConfig::INJECT_PANIC_NONE
    );
    r.finish();
    println!("{TAG} scenario C ok");
}

/// SPEC §4 Subphase 6.0 deliverable 1 (D19), scenario D (requirement 5): a
/// panic that is not a device removal is not swallowed: the render thread
/// exits, no loss or rebuild is counted, and shutdown reports the panic.
fn scenario_d_unrelated_panic(video: &sdl3::VideoSubsystem, pump: &mut sdl3::EventPump) {
    let r = rig(video, "device removal unrelated", true, false, true);
    r.warm_up(pump, "D");
    r.cell
        .store(RenderConfig::INJECT_PANIC_OTHER, Ordering::Release);
    let mut died = false;
    for _ in 0..MAX_POLLS {
        if r.threads.finished().iter().any(|n| n.contains("render")) {
            died = true;
            break;
        }
        while pump.poll_event().is_some() {}
        std::thread::yield_now();
    }
    let s = r.threads.stats();
    println!(
        "{TAG} D after unrelated panic: {s:?}; finished {:?}",
        r.threads.finished()
    );
    assert!(died, "the render thread survived an unrelated panic: {s:?}");
    assert_eq!(s.device_losses, 0, "{s:?}");
    assert_eq!(s.device_rebuilds, 0, "{s:?}");
    let err = r
        .threads
        .shutdown()
        .expect_err("shutdown must report the panic");
    println!("{TAG} D shutdown error: {err}");
    assert!(err.contains("render"), "{err}");
    println!("{TAG} scenario D ok");
}
