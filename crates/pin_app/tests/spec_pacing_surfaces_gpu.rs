//! #535 KP-238 (Frame pacing): Independent Tester GPU tests (feature
//! `gpu-tests`, Xvfb + lavapipe) for the one-frame queue and the playfield-
//! only scope (brief requirements 6 and 7), written from the brief alone.
//!
//! * The public surface state (`AppSurfaces::slots`) on real windows: the
//!   playfield is drawn directly with today's default mode (VSync On:
//!   `Fifo`), and a backglass keeps its present behaviour (a non-blocking
//!   mode drawn directly, else its own presenter thread).
//! * The configured `desired_maximum_frame_latency`: the public API offers
//!   no read of a configured surface's latency (the brief's fallback), so it
//!   is checked through the role policy (`frame_latency_for`) and the app's
//!   own `frame_latency=` field of the pacing line under every VSync mode
//!   and limit, from this build's `pin_app` (needs a display; a missing one
//!   is a failure, never a skip).
#![cfg(feature = "gpu-tests")]

mod spec_pacing_support;
mod support;

use arrayvec::ArrayVec;
use pin_app::orchestrator::{
    AppSurfaces, SlotPath, TableRenderOptions, TableVisuals, is_blocking_mode, load_checked,
    validate_table,
};
use pin_app::platform::WindowKeeper;
use pin_render::gpu::{
    GpuContext, GpuOptions, SurfaceOptions, SurfaceSource, create_instance, create_surface,
    frame_latency_for, wgpu,
};
use pin_render::topology::{Rect, SurfaceRole};
use pin_sim::SimConfig;
use spec_pacing_support::{RunSpec, parse_pacing, run_app};
use support::{greybox_bundle, on_big_stack};

/// Requirement 7: the role policy: 1 on the playfield, 2 on the backglass
/// and score surfaces.
fn latency_policy() {
    assert_eq!(frame_latency_for(SurfaceRole::Playfield), 1);
    assert_eq!(frame_latency_for(SurfaceRole::Backglass), 2);
    assert_eq!(frame_latency_for(SurfaceRole::Score), 2);
}

/// Requirement 6: real playfield and backglass windows: the playfield is
/// direct with Fifo (the default VSync On), the backglass is non-blocking
/// direct or on its own presenter thread (unchanged behaviour).
fn playfield_and_backglass_slots() {
    let sdl = sdl3::init().expect("SDL_Init (a missing display is a failure here)");
    let video = sdl.video().expect("SDL video");
    let mut keeper = WindowKeeper::new();
    let mut guards = Vec::new();
    for (title, x) in [("pacing playfield", 0), ("pacing backglass", 400)] {
        let mut win = video
            .window(title, 200, 300)
            .position(x, 0)
            .build()
            .expect("window");
        win.raise();
        guards.push(keeper.adopt(win));
    }
    let _pump = sdl.event_pump().expect("pump");
    let opts = GpuOptions::from_env();
    let instance = create_instance(opts.backends);
    let mut sources = Vec::new();
    for ((i, window), (role, guard)) in keeper.windows().enumerate().zip(
        [SurfaceRole::Playfield, SurfaceRole::Backglass]
            .into_iter()
            .zip(guards),
    ) {
        let (lw, lh) = window.size();
        let (pw, ph) = window.size_in_pixels();
        let mut viewports = ArrayVec::new();
        viewports.push((role, Rect::new(0, 0, lw, lh)));
        sources.push(SurfaceSource {
            original_plan: None,
            window: i,
            viewports,
            // SAFETY: the keeper destroys the windows only after the guards
            // (held by the surfaces) are dropped.
            surface: unsafe { create_surface(&instance, window) }.expect("create_surface"),
            logical_size: (lw, lh),
            pixel_size: (pw, ph),
            keep_alive: Some(guard),
        });
    }
    let ctx = GpuContext::with_instance(instance, &opts, Some(&sources[0].surface))
        .expect("GPU adapter (a missing adapter is a failure here)");
    let dir = greybox_bundle().to_path_buf();
    let visuals = on_big_stack(move || {
        let checked = validate_table(&dir).expect("greybox validates");
        let _sim = load_checked(&checked, SimConfig::default()).expect("greybox loads");
        TableVisuals::of(&checked)
    });
    let surfaces = AppSurfaces::new(
        &ctx,
        sources,
        SurfaceOptions {
            vrr: false,
            force_presenter_thread: false,
        },
        &visuals,
        TableRenderOptions::default(),
    )
    .expect("AppSurfaces");
    let slots: Vec<_> = surfaces.slots().collect();
    println!("spec_pacing_surfaces_gpu: slots {slots:?}");
    let pf = slots
        .iter()
        .find(|s| s.role == SurfaceRole::Playfield)
        .expect("a playfield slot");
    assert_eq!(pf.path, SlotPath::Direct, "{pf:?}");
    assert_eq!(pf.mode, wgpu::PresentMode::Fifo, "default VSync On: {pf:?}");
    let bg = slots
        .iter()
        .find(|s| s.role == SurfaceRole::Backglass)
        .expect("a backglass slot");
    match bg.path {
        SlotPath::Direct => assert!(!is_blocking_mode(bg.mode), "{bg:?}"),
        SlotPath::PresenterThread(_) => {}
    }
    drop(surfaces);
    drop(ctx);
    keeper.drain();
}

/// Requirement 7 (acceptance 2): this build's app reports `frame_latency=1`
/// for the playfield under every VSync mode and limit.
fn app_reports_one_frame_latency() {
    for vsync in ["on", "off", "adaptive"] {
        for limit in [0u32, 120] {
            let name = format!("surfaces_{vsync}_{limit}");
            let cfg = format!(
                "[game]\npause_on_focus_loss = false\n\n[display_pacing]\nvsync = \"{vsync}\"\n\
                 frame_limit_hz = {limit}\n"
            );
            let mut s = RunSpec::new(&name, &cfg);
            s.app = Some(env!("CARGO_BIN_EXE_pin_app").into());
            s.run_ms = 3_000;
            s.screen = (480, 360);
            let out = run_app(&s, &mut |_| Ok(())).unwrap_or_else(|e| panic!("{e}"));
            assert!(
                out.success,
                "{name}\n{}",
                spec_pacing_support::tail(&out.stderr, 30)
            );
            let p = parse_pacing(&out.stderr).unwrap_or_else(|e| {
                panic!(
                    "{name}: {e}\n{}",
                    spec_pacing_support::tail(&out.stderr, 30)
                )
            });
            println!("spec_pacing_surfaces_gpu: {name}: {p:?}");
            assert_eq!(p.frame_latency, 1, "{name}: {p:?}");
            assert_eq!(p.limit_hz, (limit != 0).then_some(limit), "{name}");
        }
    }
}

/// Requirements 6 and 7, in one test: SDL may be initialised by one thread
/// of the process only.
#[test]
fn one_frame_queued_and_playfield_only() {
    latency_policy();
    playfield_and_backglass_slots();
    app_reports_one_frame_latency();
}
