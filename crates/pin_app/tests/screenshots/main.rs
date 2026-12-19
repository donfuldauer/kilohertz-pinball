//! REQ-GATE-001, Appendix F.4. The screenshot is copied from the SDL swapchain
//! texture that is presented, before presentation hands it to the compositor.
//!
//! Linux captures run on X11 (Xvfb) with lavapipe; Windows captures run on
//! the desktop with DX12 (`WGPU_BACKEND=dx12`).
#![cfg(all(feature = "gpu-tests", any(target_os = "linux", windows)))]
mod metrics;
mod readability;
#[allow(unused_imports)]
#[path = "../spec_kp115_support/mod.rs"]
mod regions;

use pin_app::orchestrator::{
    CameraPreset, CameraRig, DisplayCommand, MachineFrame, TableRenderOptions, TableRenderer,
    TableVisuals, load_checked, validate_table,
};
use pin_core::{CabinetInput, FrameStateSnapshot, InputEvent, SimStep, TICK_NS};
use pin_render::displays::{
    DisplayContent, RgbaImage, ScoreDisplayConfig, render_dmd_to_image, render_lcd_to_image,
};
use pin_render::gpu::{self, GpuContext, GpuOptions, wgpu};
use pin_render::post::RenderQuality;
use pin_sim::SimConfig;
use std::path::Path;

fn present(
    ctx: &GpuContext,
    surface: &wgpu::Surface<'_>,
    renderer: &mut TableRenderer,
    snapshot: &FrameStateSnapshot,
) -> RgbaImage {
    use wgpu::CurrentSurfaceTexture as Frame;
    let frame = match surface.get_current_texture() {
        Frame::Success(f) | Frame::Suboptimal(f) => f,
        _ => panic!("could not acquire the screenshot surface"),
    };
    let (width, height) = renderer.size();
    let pitch = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let device = ctx.device();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("A3 presented frame"),
        size: u64::from(pitch) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let view = frame.texture.create_view(&Default::default());
    renderer.encode(ctx.queue(), &mut encoder, &view, true, 0, &[], snapshot);
    encoder.copy_texture_to_buffer(
        frame.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: Some(height),
            },
        },
        frame.texture.size(),
    );
    ctx.queue().submit([encoder.finish()]);
    ctx.queue().present(frame);
    let (send, recv) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |r| send.send(r).unwrap());
    gpu::wait_for_device(device, gpu::READBACK_WAIT_TIMEOUT).unwrap();
    recv.recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for row in buffer
        .get_mapped_range(..)
        .unwrap()
        .chunks_exact(pitch as usize)
    {
        for pixel in row[..(width * 4) as usize].chunks_exact(4) {
            rgba.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    buffer.unmap();
    RgbaImage::from_rgba(width, height, rgba).unwrap()
}

const GENERATIONS: [&str; 5] = [
    "penny_fair",
    "bell_garden",
    "solar_relay",
    "night_post",
    "deep_current",
];

/// The same deterministic one-ball replay for all views. Preserve the
/// original four injected fixtures. The generation machines have a common
/// feed and plunger: use real cabinet events, including on the pin board
/// which predates flippers. Sample the return before the scoring bank.
fn replay(path: &Path, renderer: &mut TableRenderer) -> (FrameStateSnapshot, usize) {
    let checked = validate_table(path).unwrap();
    let launch = GENERATIONS.iter().any(|id| path.ends_with(id));
    let dive = path.ends_with("deep_current");
    let mut sim = load_checked(
        &checked,
        SimConfig {
            seed: if launch { 1 } else { 79 },
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(sim.balls_in_play(), 0);
    let (end_tick, injected) = if dive {
        // Sample the crown of the orbit over opaque wood. On the return
        // the ball rolls across a transparent window, with no contact
        // shadow receiver on the main floor for the 1.65R measurement.
        (1217, None)
    } else if launch {
        (1650, None)
    } else {
        // Sky Deck has a V-shaped transfer, so approach beside the guide.
        let lane = if path.ends_with("sky_deck") {
            0.334
        } else {
            0.257
        };
        let ball = sim
            .spawn_ball("standard_steel", [lane, 0.715, 0.0135], [0., 0.45, 0.])
            .unwrap();
        (16, Some(ball))
    };
    let mut snap = *sim.snapshot();
    for tick in 1..=end_tick {
        let edge = [
            (1, CabinetInput::Start),
            (500, CabinetInput::Launch),
            (650, CabinetInput::Action),
        ]
        .into_iter()
        .find_map(|(at, key)| {
            (launch && (key != CabinetInput::Action || dive) && (tick == at || tick == at + 65))
                .then(|| InputEvent::button((tick - 1) * TICK_NS, key, tick == at))
        });
        sim.step_1ms(tick, edge.as_slice(), &mut snap);
        assert!(sim.script_error().is_none());
        for &(player, score) in sim.score_reports() {
            renderer.apply_display_command(DisplayCommand::Score { player, score }, tick);
        }
        for &(key, value) in &sim.last_commands().persist_writes {
            renderer.apply_display_command(DisplayCommand::Persist { key, value }, tick);
        }
        for &id in sim.display_scenes() {
            renderer.apply_display_command(DisplayCommand::Scene(id), tick);
        }
    }
    assert_eq!(sim.balls_in_play(), 1);
    let ball = injected.unwrap_or_else(|| sim.ball_handles()[0]);
    let position = sim.ball(ball).unwrap().position_m;
    if launch {
        assert!(
            position[1] > 0.65 && position[0] < 0.47,
            "ball never left shooter lane"
        );
        assert_eq!(snap.flippers().is_empty(), path.ends_with("penny_fair"));
    }
    let live = snap
        .balls()
        .iter()
        .position(|b| b.position_m == position)
        .expect("live ball published");
    (snap, live)
}

fn score_texture(ctx: &GpuContext, renderer: &TableRenderer, tick: u64) -> RgbaImage {
    let mut model = renderer.score_model().expect("score display").clone();
    let (w, h) = model.config().aspect();
    match (model.config(), model.compose(tick)) {
        (ScoreDisplayConfig::Dmd(s), DisplayContent::Dmd(f)) => {
            render_dmd_to_image(ctx, s, &f, w * 8, h * 8).unwrap()
        }
        (ScoreDisplayConfig::Lcd(s), DisplayContent::Lcd(l)) => {
            render_lcd_to_image(ctx, s, &l, model.images_mut(), w, h).unwrap()
        }
        _ => panic!("mismatched score content"),
    }
}

fn capture(
    path: &Path,
    out: &Path,
    size: (u32, u32),
    presets: &[CameraPreset],
    quality: RenderQuality,
) {
    capture_with(path, out, size, presets, quality, None);
}

fn capture_with(
    path: &Path,
    out: &Path,
    size: (u32, u32),
    presets: &[CameraPreset],
    quality: RenderQuality,
    compare: Option<&Path>,
) {
    let (width, height) = size;
    let sdl = sdl3::init().unwrap();
    let video = sdl.video().unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(video.current_video_driver(), "x11");
    #[cfg(windows)]
    assert_eq!(video.current_video_driver(), "windows");
    let window = video
        .window("Kilohertz Pinball · Gate A3", width, height)
        .position(0, 0)
        .build()
        .unwrap();
    let mut pump = sdl.event_pump().unwrap();
    pump.pump_events();
    let opts = GpuOptions::from_env();
    let instance = gpu::create_instance(opts.backends);
    // SAFETY: the surface is dropped before the local SDL window and video subsystem.
    let surface = unsafe { gpu::create_surface(&instance, &window) }.unwrap();
    let ctx = GpuContext::with_instance(instance, &opts, Some(&surface)).unwrap();
    let mut config = surface
        .get_default_config(ctx.adapter(), width, height)
        .unwrap();
    config.format = wgpu::TextureFormat::Bgra8Unorm;
    config.usage |= wgpu::TextureUsages::COPY_SRC;
    surface.configure(ctx.device(), &config);

    let checked = validate_table(path).unwrap();
    let report = pin_tablegen::parts::validate_visuals(&checked.table, &checked.scene);
    assert!(report.is_ok(), "{:?}", report.errors);
    let visuals = TableVisuals::of(&checked);
    if width > height {
        readability::prints(
            &visuals,
            &out.parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("cards")
                .join(path.file_name().unwrap()),
        );
    }
    let frame = MachineFrame::from_table(
        visuals.plan_bounds(),
        visuals.pitch_deg,
        visuals.cabinet_geometry.as_ref().unwrap(),
    );
    let cabinet = regions::room_cabinet(&visuals).expect("cabinet geometry");
    let mut renderer = TableRenderer::new(
        &ctx,
        config.format,
        size,
        &visuals,
        TableRenderOptions {
            shadows: quality.settings().shadows,
            quality: Some(quality),
            ..Default::default()
        },
    )
    .unwrap();
    let (snap, live) = replay(path, &mut renderer);
    let texture = score_texture(&ctx, &renderer, snap.tick);
    let mut empty = snap;
    let count = empty.balls().len();
    empty.balls.copy_within(live + 1..count, live);
    empty.ball_count -= 1;
    // Measure the clear colour through exactly this renderer's tone curve.
    renderer.set_camera(pin_render::pbr::PbrCamera::look_at(
        [0., -3., 3.],
        [0., -3., 10.],
        [0., 1., 0.],
        0.3,
        width as f32 / height as f32,
        0.05,
        30.,
    ));
    let clear = renderer
        .render_to_image(&ctx, &[], &empty)
        .unwrap()
        .pixel(width / 2, height / 2);
    for &preset in presets {
        pump.pump_events();
        let mut rig = CameraRig::new(frame, preset, width as f32 / height as f32);
        let ball = snap.balls()[live];
        for t in 0..=60 {
            rig.update(t * 16, &[ball]);
        }
        let cam = rig.camera();
        renderer.set_camera(cam);
        let before = renderer.render_to_image(&ctx, &[], &empty).unwrap();
        if quality == RenderQuality::High {
            renderer.prepare_reflections(&ctx, &snap).unwrap();
        }
        let image = present(&ctx, &surface, &mut renderer, &snap);
        let i = CameraPreset::DESKTOP
            .iter()
            .position(|&p| p == preset)
            .unwrap();
        let label = format!("{:02}-{width}x{height}", i + 1);
        eprintln!(
            "{} {label} {} {quality:?} tick {} ball {:?}",
            path.display(),
            preset.name(),
            snap.tick,
            ball.position_m
        );
        readability::machine_details(
            &visuals,
            &frame,
            &image,
            &cam,
            preset,
            path.ends_with("sky_deck"),
        );
        metrics::check(
            &image, &before, &texture, &frame, &cabinet, &cam, preset, &ball, clear,
        );
        image::RgbaImage::from_raw(width, height, image.pixels)
            .unwrap()
            .save(out.join(format!("{label}.png")))
            .unwrap();
    }
    if let Some(dir) = compare {
        // A fixed pose: the ball at rest beside a lit insert, every lamp on,
        // seen from a close camera. No physics runs for it.
        let q = format!("{quality:?}").to_lowercase();
        for (i, &preset) in CameraPreset::DESKTOP.iter().enumerate() {
            let src = out.join(format!("{:02}-{width}x{height}.png", i + 1));
            if presets.contains(&preset) {
                std::fs::copy(&src, dir.join(format!("{q}_F{}.png", i + 1))).unwrap();
            }
        }
        let mut lit = snap;
        lit.lamps = [1.0; pin_core::snapshot::MAX_LAMPS];
        let r = pin_app::orchestrator::default_ball_radius(lit.balls[live].profile);
        lit.balls[live].position_m = [0.257 + 0.026, 0.285, r];
        lit.balls[live].velocity_m_s = [0.0; 3];
        // A close camera in front of and above the ball, looking at the
        // gap between ball and insert.
        let room = |p: [f64; 3]| regions::apply_point(&frame.room_from_table, p).map(|v| v as f32);
        let target = [0.257 + 0.012, 0.285, 0.004];
        let eye = room([target[0] - 0.02, target[1] - 0.10, target[2] + 0.085]);
        let origin = room(target);
        let lift = room([target[0], target[1], target[2] + 1.0]);
        let up = std::array::from_fn(|k| lift[k] - origin[k]);
        renderer.set_camera(pin_render::pbr::PbrCamera::look_at(
            eye,
            origin,
            up,
            32f32.to_radians(),
            width as f32 / height as f32,
            0.01,
            30.,
        ));
        if quality == RenderQuality::High {
            renderer.prepare_reflections(&ctx, &lit).unwrap();
        }
        let image = present(&ctx, &surface, &mut renderer, &lit);
        image::RgbaImage::from_raw(width, height, image.pixels)
            .unwrap()
            .save(dir.join(format!("{q}_insert_ball.png")))
            .unwrap();
    }
}

/// Local fidelity comparison: Sky Deck at Medium and High, the F1, F6 and
/// F10 views and a lit-insert close-up, saved as `<quality>_<view>.png` in
/// `PIN_FID_OUT`. Bundles come from `PIN_A3/bundles`.
#[test]
#[ignore = "needs a 1920x1080 Xvfb, lavapipe and a built Sky Deck bundle"]
fn fidelity_compare() {
    let root = std::env::var_os("PIN_A3").expect("set PIN_A3 to a directory with bundles/sky_deck");
    let dir = std::env::var_os("PIN_FID_OUT").expect("set PIN_FID_OUT");
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    let root = Path::new(&root);
    let path = root.join("bundles/sky_deck");
    use CameraPreset::*;
    let views = [Standard, ClosePlayfield, LeftThreeQuarter];
    for quality in [RenderQuality::Medium, RenderQuality::High] {
        let out = root.join(format!("fid/{quality:?}/sky_deck"));
        std::fs::create_dir_all(&out).unwrap();
        capture_with(&path, &out, (1920, 1080), &views, quality, Some(dir));
    }
}

#[test]
#[ignore = "Gate A3 needs a 1920x1920 Xvfb, lavapipe and built bundles"]
fn appendix_f4() {
    let root = std::env::var_os("PIN_A3").expect("run scripts/gate_a3.sh");
    let root = Path::new(&root);
    for table in ["greybox", "apex_circuit", "sky_deck", "feature_lab"]
        .into_iter()
        .chain(GENERATIONS)
    {
        let out = root.join("screenshots").join(table);
        std::fs::create_dir_all(&out).unwrap();
        let path = root.join("bundles").join(table);
        capture(
            &path,
            &out,
            (1920, 1080),
            &CameraPreset::DESKTOP,
            RenderQuality::Medium,
        );
        capture(
            &path,
            &out,
            (1080, 1920),
            &[CameraPreset::Standard],
            RenderQuality::Medium,
        );
    }
}

/// F.4a. Retain the same single-ball state at both native resolutions.
/// Keep these files separate from the F.4 medium-quality reference set.
#[test]
#[ignore = "F.4a comparison needs a 3840x2160 Xvfb and Sky Deck bundle"]
fn appendix_f4a() {
    let root = std::env::var_os("PIN_A3").expect("set PIN_A3 to a directory with bundles/sky_deck");
    let root = Path::new(&root);
    let path = root.join("bundles/sky_deck");
    let out = root.join("high/sky_deck");
    std::fs::create_dir_all(&out).unwrap();
    use CameraPreset::*;
    let views = [
        Standard,
        ClosePlayfield,
        LeftThreeQuarter,
        RightThreeQuarter,
        FullMachine,
        FlipperZone,
        FollowClose,
    ];
    capture(&path, &out, (3840, 2160), &views[..2], RenderQuality::High);
    capture(&path, &out, (1920, 1080), &views, RenderQuality::High);
}
