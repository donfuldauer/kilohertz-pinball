//! REQ-CAM-003: drive and read back a real playfield slot on two presets.
//! SDL needs the main thread. Follow the app_menu_surfaces lifecycle.
use pin_app::orchestrator::{CameraPreset, CameraRig, CustomCameraParams, MachineFrame};
mod support;

use pin_app::orchestrator::{
    AppSurfaces, TableRenderOptions, TableVisuals, load_checked, validate_table,
};
use pin_app::platform::WindowKeeper;

use pin_core::snapshot::FrameStateSnapshot;
use pin_render::gpu::{
    GpuContext, GpuOptions, SurfaceOptions, SurfaceSource, SurfaceStatus, create_instance,
    create_surface,
};
use pin_render::topology::{Rect, SurfaceRole};
use pin_sim::SimConfig;
use support::{greybox_bundle, on_big_stack};

/// Render calls one phase may make before a surface that never presents
/// is reported: a count, not a time (R6; a hang is the CI job's timeout).
/// Generous, so a window that needs a long warm-up (raised and drained on
/// macOS before its Metal surface stops reporting `Occluded`) still gets
/// there.
const MAX_ATTEMPTS: u64 = 1_000_000;

/// One frame: drains SDL events (as the app's main thread does), renders,
/// yields when the frame was not paced; returns the playfield status.
fn render_frame(
    surfaces: &mut AppSurfaces,
    pump: &mut sdl3::EventPump,
    frame: &mut FrameStateSnapshot,
) -> SurfaceStatus {
    while pump.poll_event().is_some() {}
    frame.tick += 1;
    let st = surfaces.render(frame);
    if !surfaces.frame_paced(&st) {
        std::thread::yield_now();
    }
    st[0]
}

/// Renders until `n` playfield frames returned `Presented` and returns `n`.
/// No wall-clock condition: the loop ends on presented frames only and
/// panics with the phase, the counts so far and the status-change history
/// after [`MAX_ATTEMPTS`] render calls without `n` presented frames.
fn render_presented(
    n: u64,
    surfaces: &mut AppSurfaces,
    pump: &mut sdl3::EventPump,
    frame: &mut FrameStateSnapshot,
    phase: &str,
) -> u64 {
    let mut presented = 0;
    let mut attempts: u64 = 0;
    let mut history: Vec<SurfaceStatus> = Vec::new();
    while presented < n {
        assert!(
            attempts < MAX_ATTEMPTS,
            "[{phase}] only {presented} of {n} playfield frames presented in {attempts} render \
             calls; status changes {history:?}"
        );
        attempts += 1;
        let st = render_frame(surfaces, pump, frame);
        if history.last() != Some(&st) {
            history.push(st);
        }
        if st == SurfaceStatus::Presented {
            presented += 1;
        }
    }
    n
}

fn run() -> pin_testmain::Outcome {
    let sdl = sdl3::init().expect("SDL_Init (a missing display is a failure here)");
    let video = sdl.video().expect("SDL video");
    let mut win = video
        .window("pin_app camera test", 160, 240)
        .position(64, 64)
        .build()
        .expect("window");
    win.raise();
    let (lw, lh) = win.size();
    let (pw, ph) = win.size_in_pixels();
    let mut keeper = WindowKeeper::new();
    let guard = keeper.adopt(win);
    let mut pump = sdl.event_pump().expect("pump");
    let opts = GpuOptions::from_env();
    let instance = create_instance(opts.backends);
    let viewports = [(SurfaceRole::Playfield, Rect::new(0, 0, lw, lh))]
        .into_iter()
        .collect();
    let window_ref = keeper.windows().next().expect("window");
    let source = SurfaceSource {
        original_plan: None,
        window: 0,
        viewports,
        // SAFETY: the keeper destroys the window only after the guard
        // (held by the surface) is dropped.
        surface: unsafe { create_surface(&instance, window_ref) }.expect("create_surface"),
        logical_size: (lw, lh),
        pixel_size: (pw, ph),
        keep_alive: Some(guard),
    };
    let ctx = GpuContext::with_instance(instance, &opts, Some(&source.surface))
        .expect("GPU adapter (a missing adapter is a failure here)");
    let dir = greybox_bundle().to_path_buf();
    let (visuals, mut snap) = on_big_stack(move || {
        let checked = validate_table(&dir).expect("greybox validates");
        let sim = load_checked(&checked, SimConfig::default()).expect("greybox loads");
        (TableVisuals::of(&checked), *sim.snapshot())
    });
    let mut surfaces = AppSurfaces::new(
        &ctx,
        vec![source],
        SurfaceOptions {
            vrr: false,
            force_presenter_thread: false,
        },
        &visuals,
        TableRenderOptions::default(),
    )
    .expect("AppSurfaces");

    let geometry = visuals
        .cabinet_geometry
        .clone()
        .unwrap_or_else(|| pin_core::schema::cabinet::CabinetGeometry::default_preset().unwrap());
    let frame = MachineFrame::from_table(visuals.plan_bounds(), visuals.pitch_deg, &geometry);
    let mut rig = CameraRig::new(frame, CameraPreset::Custom, pw as f32 / ph as f32);
    rig.set_custom(CustomCameraParams {
        height_m: 1.96,
        pitch_deg: 35.0,
        ..Default::default()
    });
    surfaces.set_camera_rig(rig);
    render_presented(1, &mut surfaces, &mut pump, &mut snap, "custom");
    let first = surfaces
        .playfield_renderer()
        .unwrap()
        .render_to_image(&ctx, &[], &snap)
        .unwrap();
    assert!(surfaces.select_camera(CameraPreset::TopDown));
    snap.tick += 500;
    render_presented(1, &mut surfaces, &mut pump, &mut snap, "top down");
    let second = surfaces
        .playfield_renderer()
        .unwrap()
        .render_to_image(&ctx, &[], &snap)
        .unwrap();
    let changed = first
        .pixels
        .chunks_exact(4)
        .zip(second.pixels.chunks_exact(4))
        .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 10))
        .count();
    assert!(
        changed > first.pixels.len() / 40,
        "only {changed} pixels differ"
    );
    pin_testmain::Outcome::Passed
}

fn main() {
    pin_testmain::libtest_main("kp175_camera_gpu", run)
}
