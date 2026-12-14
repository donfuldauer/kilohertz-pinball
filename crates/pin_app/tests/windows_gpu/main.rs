//! Opt-in Standard-camera swapchain benchmark. See scripts/windows_gpu.
//! Replays identical snapshots at every preset. No sim or disk IO in the timed loop.

#[path = "../sky_deck_support/mod.rs"]
mod sky_deck_support;
mod timing;

use pin_app::orchestrator::{
    CameraPreset, CameraRig, DisplayCommand, MachineFrame, TableRenderOptions, TableRenderer,
    TableVisuals, load_checked, validate_table,
};
use pin_core::{CabinetInput, FrameStateSnapshot, InputEvent, SimStep, TICK_NS};
use pin_render::gpu::{self, GpuContext, GpuOptions, wgpu};
use pin_render::post::RenderQuality;
use pin_sim::SimConfig;
use sdl3::video::WindowFlags;
use std::{env, fs, io::Write, path::PathBuf, time::Instant};

struct Frame {
    snap: FrameStateSnapshot,
    commands: Vec<(DisplayCommand, u64)>,
}

struct Clip {
    frames: Vec<Frame>,
    hash: u64,
    warm: usize,
    capture: usize,
}

// Same deterministic Sky Deck input train as spec_7_1_soak.
fn inputs(t: u64, out: &mut Vec<InputEvent>) {
    out.clear();
    let mut push = |button, down| out.push(InputEvent::button(t * TICK_NS, button, down));
    if t == 10 || t == 40 {
        push(CabinetInput::Start, t == 10);
    }
    if matches!(t % 2500, 1600 | 1630) {
        push(CabinetInput::Launch, t % 2500 == 1600);
    }
    for (i, button) in [
        CabinetInput::LeftFlipper,
        CabinetInput::RightFlipper,
        CabinetInput::LeftUpper,
        CabinetInput::RightUpper,
        CabinetInput::Action,
    ]
    .into_iter()
    .enumerate()
    {
        let on = (i as u64 + 1) * (319 / 8);
        if t % 319 == on || t % 319 == on + 38 {
            push(button, t % 319 == on);
        }
    }
}

fn clip(hz: usize, smoke: bool) -> Clip {
    let checked = validate_table(sky_deck_support::sky_deck_bundle()).unwrap();
    let mut sim = load_checked(&checked, SimConfig::default()).unwrap();
    let (warm, count, start) = if smoke {
        (2, 4, 16900)
    } else {
        (2 * hz, 20 * hz, 14000)
    };
    let mut frames = Vec::new();
    let mut inputs_at_tick = Vec::new();
    let mut snap = *sim.snapshot();
    let mut commands = Vec::new();
    let mut capture = None;
    for index in 0..warm + count {
        let end = (start + index * 1000 / hz) as u64;
        for tick in snap.tick + 1..=end {
            inputs(tick, &mut inputs_at_tick);
            sim.step_1ms(tick, &inputs_at_tick, &mut snap);
            for &(player, score) in sim.score_reports() {
                commands.push((DisplayCommand::Score { player, score }, tick));
            }
            for &(key, value) in &sim.last_commands().persist_writes {
                commands.push((DisplayCommand::Persist { key, value }, tick));
            }
            for &id in sim.display_scenes() {
                commands.push((DisplayCommand::SceneAt { id, tick }, tick));
            }
        }
        if index >= warm && sim.balls_in_play() >= 2 && end >= 16900 {
            capture.get_or_insert(index);
        }
        frames.push(Frame {
            snap,
            commands: std::mem::take(&mut commands),
        });
    }
    assert!(!sim.script_faulted() && sim.script_queue_overflows() == 0);
    Clip {
        frames,
        hash: sim.state_hash(),
        warm,
        capture: capture.expect("missing multiball"),
    }
}

struct Bench {
    ctx: GpuContext,
    size: (u32, u32),
    dir: PathBuf,
    clip: Clip,
    visuals: TableVisuals,
    smoke: bool,
    period: Option<f32>,
}

impl Bench {
    fn run(
        &self,
        window: &sdl3::video::Window,
        surface: &wgpu::Surface<'_>,
        pump: &mut sdl3::EventPump,
        preset: RenderQuality,
        repeat: usize,
    ) {
        let ctx = &self.ctx;
        let capture = repeat == 0;
        let settings = preset.settings();
        let mut renderer = TableRenderer::new(
            ctx,
            wgpu::TextureFormat::Bgra8Unorm,
            self.size,
            &self.visuals,
            TableRenderOptions {
                shadows: settings.shadows,
                quality: Some(preset),
                ..Default::default()
            },
        )
        .unwrap();
        let machine = MachineFrame::from_table(
            self.visuals.plan_bounds(),
            self.visuals.pitch_deg,
            self.visuals.cabinet_geometry.as_ref().unwrap(),
        );
        renderer.set_camera(CameraRig::static_camera(
            &machine,
            CameraPreset::Standard,
            self.size.0 as f32 / self.size.1 as f32,
        ));
        assert_eq!(
            renderer.reflection_source() == "octahedral-probes",
            settings.probe_captures
        );
        let clip = &self.clip;
        let samples = clip.frames.len() - clip.warm;
        let mut rows = Vec::with_capacity(samples);
        let mut timer = self
            .period
            .filter(|_| !capture)
            .map(|_| timing::Timings::new(ctx, samples));
        let origin = Instant::now();
        let ns = || origin.elapsed().as_nanos() as u64;
        let mut last = 0;
        for (index, frame) in clip.frames.iter().enumerate() {
            let timed = !capture && index >= clip.warm;
            assert!(
                !pump
                    .poll_iter()
                    .any(|e| matches!(e, sdl3::event::Event::Quit { .. }))
            );
            assert_eq!(window.size_in_pixels(), self.size);
            assert!(
                self.smoke
                    || (window.has_input_focus()
                        && !WindowFlags::from(window.window_flags()).intersects(
                            WindowFlags::HIDDEN | WindowFlags::OCCLUDED | WindowFlags::MINIMIZED
                        )),
                "lost focus: repeat the run"
            );
            let start = ns();
            let wgpu::CurrentSurfaceTexture::Success(swap) = surface.get_current_texture() else {
                panic!("swapchain acquisition failed");
            };
            let acquired = ns();
            for &(command, tick) in &frame.commands {
                renderer.apply_display_command(command, tick);
            }
            let mut submit = |cmd| {
                if timed && let Some(timer) = &mut timer {
                    timer.submit(ctx, cmd);
                } else {
                    ctx.queue().submit([cmd]);
                }
            };
            renderer
                .benchmark_reflections(ctx, &frame.snap, &mut submit)
                .unwrap();
            let mut encoder = ctx.device().create_command_encoder(&Default::default());
            let view = swap.texture.create_view(&Default::default());
            renderer.encode(ctx.queue(), &mut encoder, &view, true, 0, &[], &frame.snap);
            submit(encoder.finish());
            if capture && index == clip.capture {
                timing::capture(ctx, swap, &self.dir.join(format!("{preset:?}.png")));
                return;
            }
            if timed && let Some(timer) = &mut timer {
                timer.resolve(ctx);
            }
            let submitted = ns();
            ctx.queue().present(swap);
            let presented = ns();
            if timed {
                rows.push((frame.snap.tick, last, start, acquired, submitted, presented));
            }
            last = presented;
        }
        assert_eq!(rows.len(), samples);
        let gpu = timer.map(|timer| {
            let stamps = timer.finish(ctx);
            assert_eq!(stamps.len(), samples);
            stamps
        });
        let file = self.dir.join(format!("{preset:?}-{repeat}.csv"));
        let mut out = std::io::BufWriter::new(fs::File::create(file).unwrap());
        writeln!(
            out,
            "tick,previous_ns,start_ns,acquired_ns,submitted_ns,presented_ns,gpu_ns,probe_ns"
        )
        .unwrap();
        for (i, (t, p, s, a, b, e)) in rows.into_iter().enumerate() {
            write!(out, "{t},{p},{s},{a},{b},{e},").unwrap();
            if let Some(stamps) = &gpu {
                let (total, probe) = stamps[i];
                writeln!(out, "{total},{probe}").unwrap();
            } else {
                writeln!(out, ",").unwrap();
            }
        }
        out.flush().unwrap();
    }
}

// Preserve the original --ignored --exact standard_camera invocation. Never
// open SDL during discovery, normal tests, or a broad ignored-test run.
fn main() {
    let mut opts = pin_testmain::parse_args(env::args().skip(1));
    let selected = opts.ignored && opts.exact && opts.filters == ["standard_camera"];
    // pin_testmain ordinarily handles only non-ignored tests.
    opts.ignored = false;
    if opts.list {
        print!("{}", pin_testmain::render_list(&opts, "standard_camera"));
        return;
    }
    if opts.help
        || pin_testmain::plan(&opts, "standard_camera") != pin_testmain::Plan::Run
        || !selected
    {
        return;
    }
    #[cfg(target_os = "windows")]
    sky_deck_support::on_big_stack(benchmark);
    #[cfg(not(target_os = "windows"))]
    benchmark();
}

fn benchmark() {
    let env = |key| env::var(key).expect("use scripts/windows_gpu/run.py");
    let dir = PathBuf::from(env("PIN_BENCH_DIR"));
    let smoke = env("PIN_BENCH_SMOKE") == "1";
    let w = env("PIN_BENCH_WIDTH").parse::<u32>().unwrap();
    let h = env("PIN_BENCH_HEIGHT").parse::<u32>().unwrap();
    let repeats = env("PIN_BENCH_REPEATS").parse::<usize>().unwrap();
    assert!(if smoke {
        repeats == 1
    } else {
        (2..=10).contains(&repeats)
    });
    let sdl = sdl3::init().unwrap();
    let video = sdl.video().unwrap();
    let bounds = video.get_primary_display().unwrap().get_bounds().unwrap();
    let mut window = video
        .window(
            "Kilohertz Pinball GPU benchmark",
            w.min(bounds.width()),
            h.min(bounds.height()),
        )
        .high_pixel_density()
        .position(0, 0)
        .borderless()
        .build()
        .unwrap();
    let mut pump = sdl.event_pump().unwrap();
    pump.pump_events();
    // SDL window coordinates can be points on Retina and scaled Wayland.
    // The benchmark resolution and surface dimensions are always pixels.
    let density = window.pixel_density();
    assert!(density.is_finite() && density > 0.0);
    let units = |px| (px as f32 / density).round() as u32;
    if window.size_in_pixels() != (w, h) {
        window.set_size(units(w), units(h)).unwrap();
        assert!(window.sync());
        pump.pump_events();
    }
    assert_eq!(
        window.size_in_pixels(),
        (w, h),
        "requested drawable size unavailable"
    );
    let display = window.get_display().unwrap();
    let mode = display.get_mode().unwrap();
    let refresh = mode.refresh_rate;
    let hz = if smoke { 60 } else { refresh.round() as usize };
    assert!(
        (60..=1000).contains(&hz),
        "missing or unsupported refresh: {refresh}"
    );
    let bounds = display.get_bounds().unwrap();
    let (uw, uh) = window.size();
    assert!(uw <= bounds.width() && uh <= bounds.height());
    let pixels = |units| (units as f32 * density).round() as u32;
    let (dw, dh) = (pixels(bounds.width()), pixels(bounds.height()));
    let options = GpuOptions::for_app();
    let instance = gpu::create_instance(options.backends);
    // SAFETY: surface drops before window and SDL; all stay on this thread.
    let surface = unsafe { gpu::create_surface(&instance, &window) }.unwrap();
    let ctx = GpuContext::with_instance(instance, &options, Some(&surface)).unwrap();
    let info = ctx.adapter_info();
    eprintln!("adapter: {info:?}, SDL mode: {mode:?}");
    assert_eq!(
        format!("{:?}", info.backend).to_lowercase(),
        env("WGPU_BACKEND")
    );
    if !smoke {
        let name = info.name.to_lowercase();
        let expected = env("PIN_BENCH_ADAPTER").trim().to_lowercase();
        assert!(
            !name.trim().is_empty() && name.contains(&expected),
            "unexpected adapter"
        );
        assert!(
            !["llvmpipe", "lavapipe", "swiftshader", "software"]
                .iter()
                .any(|s| name.contains(s))
        );
        use wgpu::DeviceType::{DiscreteGpu, IntegratedGpu};
        match env::consts::OS {
            "windows" => {
                assert!(matches!(
                    info.backend,
                    wgpu::Backend::Dx12 | wgpu::Backend::Vulkan
                ));
                assert!(!expected.is_empty() && info.device_type == DiscreteGpu);
            }
            "linux" | "macos" => {
                assert_eq!(
                    info.backend,
                    if cfg!(target_os = "macos") {
                        wgpu::Backend::Metal
                    } else {
                        wgpu::Backend::Vulkan
                    }
                );
                assert!(matches!(info.device_type, DiscreteGpu | IntegratedGpu));
            }
            _ => panic!("unsupported benchmark platform"),
        }
    }
    let period = ctx
        .device()
        .features()
        .contains(wgpu::Features::TIMESTAMP_QUERY)
        .then(|| ctx.queue().get_timestamp_period())
        .filter(|p| p.is_finite() && *p > 0.0);
    assert!(
        period.is_some() || !cfg!(target_os = "windows"),
        "GPU timestamps required on Windows"
    );
    #[cfg(target_os = "macos")]
    let period = period.filter(|_| {
        if info.backend == wgpu::Backend::Metal && !timing::Timings::markers_work(&ctx) {
            eprintln!("Metal timestamp marker preflight failed, GPU timings unavailable");
            return false;
        }
        true
    });
    let caps = surface.get_capabilities(ctx.adapter());
    let mut config = surface.get_default_config(ctx.adapter(), w, h).unwrap();
    config.present_mode = match env("PIN_BENCH_SYNC").as_str() {
        "fifo" => wgpu::PresentMode::Fifo,
        "immediate" => wgpu::PresentMode::Immediate,
        _ => panic!("unsupported PIN_BENCH_SYNC"),
    };
    assert!(
        caps.present_modes.contains(&config.present_mode),
        "unsupported sync mode"
    );
    config.desired_maximum_frame_latency = gpu::PLAYFIELD_FRAME_LATENCY;
    config.format = wgpu::TextureFormat::Bgra8Unorm;
    assert!(
        caps.formats.contains(&config.format)
            && caps.usages.contains(wgpu::TextureUsages::COPY_SRC)
    );
    config.usage |= wgpu::TextureUsages::COPY_SRC;
    surface.configure(ctx.device(), &config);
    let clip = clip(hz, smoke);
    let checked = validate_table(sky_deck_support::sky_deck_bundle()).unwrap();
    let visuals = TableVisuals::of(&checked);
    let bench = Bench {
        ctx,
        dir,
        size: (w, h),
        clip,
        visuals,
        smoke,
        period,
    };
    let mut metadata = fs::File::create(bench.dir.join("device.tsv")).unwrap();
    let clip = &bench.clip;
    writeln!(
        metadata,
        "desktop_units\t{}x{}",
        bounds.width(),
        bounds.height()
    )
    .unwrap();
    writeln!(
        metadata,
        "desktop_pixels\t{dw}x{dh}\nwindow_units\t{uw}x{uh}\npixel_density\t{density}"
    )
    .unwrap();
    writeln!(
        metadata,
        "sdl\t{}\ndisplay\t{}\nformat\t{:?}\ndesktop\t{}x{}",
        video.current_video_driver(),
        display.get_name().unwrap(),
        config.format,
        mode.w,
        mode.h
    )
    .unwrap();
    writeln!(metadata, "adapter\t{}\nbackend\t{:?}\nkind\t{:?}\nvendor\t{}\ndevice\t{}\ndriver\t{}\ndriver_info\t{}",
             info.name, info.backend, info.device_type, info.vendor, info.device, info.driver, info.driver_info).unwrap();
    writeln!(metadata, "width\t{w}\nheight\t{h}\nsync\t{:?}\nrefresh_hz\t{refresh}\nscale\t{}\nperiod_ns\t{}\nlatency\t{}",
             config.present_mode, window.display_scale(), period.map_or_else(|| "unavailable".to_string(), |p| p.to_string()), config.desired_maximum_frame_latency).unwrap();
    writeln!(
        metadata,
        "hz\t{hz}\nwarm\t{}\nsamples\t{}\nstate_hash\t{:016x}\ncapture_tick\t{}",
        clip.warm,
        clip.frames.len() - clip.warm,
        clip.hash,
        clip.frames[clip.capture].snap.tick
    )
    .unwrap();
    for preset in RenderQuality::ALL {
        eprintln!("{preset:?} {:?}", preset.settings());
        writeln!(metadata, "{preset:?}\t{}", preset.settings().render_scale).unwrap();
    }
    for repeat in (1..=repeats).chain([0]) {
        for preset in RenderQuality::ALL {
            eprintln!("starting {preset:?} repeat {repeat}");
            assert_eq!(
                window
                    .get_display()
                    .unwrap()
                    .get_mode()
                    .unwrap()
                    .refresh_rate,
                refresh
            );
            assert_eq!(window.pixel_density(), density);
            bench.run(&window, &surface, &mut pump, preset, repeat);
            assert!(!bench.ctx.device_lost());
        }
    }
    let focus = if smoke { "unchecked" } else { "verified" };
    writeln!(metadata, "focus\t{focus}").unwrap();
}
