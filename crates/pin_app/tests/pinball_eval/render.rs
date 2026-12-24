//! Offscreen frame timing and fixed-camera images (#648 req 5, 6).
use crate::json::{Json, obj, unavailable};
use crate::session::Frame;
use crate::stats::{distribution, percentile, sorted, spread};
use crate::tables::Table;
use crate::timing::Timings;
use image::ImageEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use pin_app::orchestrator::{
    CameraPreset, CameraRig, MachineFrame, TableRenderOptions, TableRenderer, TableVisuals,
};
use pin_core::schema::table::{FlipperShapeDef, MechKind, SplineKind};
use pin_render::gpu::{self, GpuContext, GpuOptions, wgpu};
use pin_render::pbr::math::transform_point;
use pin_render::pbr::{PbrCamera, ShadowSettings};
use pin_render::post::RenderQuality;
use std::path::Path;
use std::time::Instant;

pub const SIZE: (u32, u32) = (1920, 1080);
const PRESET: RenderQuality = RenderQuality::High;
const REPEATS: usize = 3;
/// Clip frames (60 per simulated second) rendered before timing starts: the
/// first 2 s, which also reach five live balls.
const WARMUP: usize = 120;
/// Simulated times of the images, ms.
const TICKS: [usize; 4] = [3000, 6000, 9000, 11_900];
const VIEW_TICK: usize = 6000;

pub struct Gpu {
    ctx: GpuContext,
    timestamps: Result<(), &'static str>,
}

impl Gpu {
    pub fn open() -> Gpu {
        let ctx = GpuContext::new_headless(&GpuOptions::for_app()).unwrap();
        let info = ctx.adapter_info();
        eprintln!("adapter: {info:?}");
        assert!(
            !software(&info) || std::env::var("PIN_EVAL_ALLOW_SOFTWARE").as_deref() == Ok("1"),
            "software adapter {:?}: timings would not describe a GPU",
            info.name
        );
        let offered = ctx
            .device()
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY);
        let period = ctx.queue().get_timestamp_period();
        let timestamps = if !offered {
            Err("the adapter has no timestamp queries")
        } else if !(period.is_finite() && period > 0.) {
            Err("the adapter reports no timestamp period")
        } else {
            #[cfg(target_os = "macos")]
            let valid = crate::timing::Timings::markers_work(&ctx);
            #[cfg(not(target_os = "macos"))]
            let valid = true;
            valid
                .then_some(())
                .ok_or("the adapter returns unusable timestamp pairs")
        };
        Gpu { ctx, timestamps }
    }

    pub fn json(&self) -> Json {
        let i = self.ctx.adapter_info();
        obj! {
            "adapter" => i.name.as_str(),
            "backend" => format!("{:?}", i.backend),
            "device_type" => format!("{:?}", i.device_type),
            "driver" => i.driver.as_str(),
            "driver_info" => i.driver_info.as_str(),
            "software" => software(&i),
            "gpu_timestamps" => self.timestamps.is_ok(),
            "resolution" => [SIZE.0, SIZE.1],
            "quality_preset" => format!("{PRESET:?}"),
            "profile" => if cfg!(debug_assertions) { "debug" } else { "release" },
        }
    }
}

fn software(i: &wgpu::AdapterInfo) -> bool {
    let name = i.name.to_lowercase();
    i.device_type == wgpu::DeviceType::Cpu
        || [
            "llvmpipe",
            "lavapipe",
            "swiftshader",
            "software",
            "basic render",
        ]
        .iter()
        .any(|s| name.contains(s))
}

struct Stage {
    visuals: TableVisuals,
    machine: MachineFrame,
}

impl Stage {
    fn of(table: &Table) -> Stage {
        let visuals = TableVisuals::of(&table.checked);
        let machine = MachineFrame::from_table(
            visuals.plan_bounds(),
            visuals.pitch_deg,
            visuals.cabinet_geometry.as_ref().unwrap(),
        );
        Stage { visuals, machine }
    }

    fn renderer(&self, gpu: &Gpu, camera: PbrCamera, shadows: bool) -> TableRenderer {
        let mut r = TableRenderer::new(
            &gpu.ctx,
            wgpu::TextureFormat::Bgra8Unorm,
            SIZE,
            &self.visuals,
            TableRenderOptions {
                shadows: if shadows {
                    PRESET.settings().shadows
                } else {
                    ShadowSettings::OFF
                },
                quality: Some(PRESET),
                ..Default::default()
            },
        )
        .unwrap();
        r.set_camera(camera);
        r
    }

    fn preset(&self, p: CameraPreset) -> PbrCamera {
        CameraRig::static_camera(&self.machine, p, aspect())
    }

    /// Table millimetres to the room, metres.
    fn room(&self, mm: [f32; 3]) -> [f32; 3] {
        transform_point(&self.machine.room_from_table, mm.map(|x| x * 1e-3))
    }
}

fn aspect() -> f32 {
    SIZE.0 as f32 / SIZE.1 as f32
}

/// Pixel position of a room point, `None` when it is outside the frame.
fn project(camera: &PbrCamera, p: [f32; 3]) -> Option<[f32; 2]> {
    let m = camera.view_proj();
    let clip: [f32; 4] =
        std::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
    let [x, y] = [clip[0] / clip[3], clip[1] / clip[3]];
    (clip[3] > 0. && x.abs() < 1. && y.abs() < 1.)
        .then(|| [(x + 1.) / 2. * SIZE.0 as f32, (1. - y) / 2. * SIZE.1 as f32])
}

struct View {
    name: &'static str,
    camera: PbrCamera,
    /// Room points that this view must show.
    subject: Vec<[f32; 3]>,
}

fn views(table: &Table, stage: &Stage) -> [View; 4] {
    let field = &table.layout.playfield;
    let (w, l) = (field.width, field.length);
    let look = |target_mm: [f32; 3], back: f32, up: f32, fov: f32| {
        let target = stage.room(target_mm);
        PbrCamera::look_at(
            [target[0], target[1] - back, target[2] + up],
            target,
            [0., 0., 1.],
            fov.to_radians(),
            aspect(),
            0.05,
            20.,
        )
    };
    let plan: Vec<_> = [[0., 0.], [w, 0.], [w, l], [0., l]]
        .map(|[x, y]| stage.room([x, y, 0.]))
        .to_vec();
    let mut whole = plan.clone();
    let (lo, hi) = stage.machine.backbox_box;
    whole.extend([lo, hi, [lo[0], lo[1], hi[2]], [hi[0], lo[1], lo[2]]]);

    let mut bats = Vec::new();
    for f in &table.manifest.flippers {
        let [x, y, z] = f.base_position;
        let FlipperShapeDef::StraightCapsule { length, .. } = f.shape else {
            panic!("straight bats only")
        };
        if f.collision_layer == 0 && y < 300. {
            bats.push(stage.room([x, y, z]));
            for turn in [0., f.sweep_angle_deg] {
                let (sin, cos) = (f.rest_angle_deg + turn).to_radians().sin_cos();
                bats.push(stage.room([x + cos * length, y + sin * length, z]));
            }
        }
    }
    assert!(bats.len() >= 6, "both lower flippers");

    // Apex Circuit: the three bumpers and the ramp's wire. Sky Deck has no
    // bumpers: the wire, the bridge, the upper deck and its drop bank.
    let mut upper: Vec<_> = table
        .manifest
        .mechs
        .iter()
        .filter(|m| {
            m.kind == MechKind::Bumper || (m.kind == MechKind::DropTarget && m.layer == Some(1))
        })
        .filter_map(|m| m.position)
        .collect();
    assert!(upper.len() >= 3, "bumpers or the upper bank");
    for s in &table.manifest.splines {
        if s.kind == SplineKind::Wireform {
            upper.extend([s.points[1], s.points[s.points.len() - 1]]);
        }
    }
    if table.id == "sky_deck" {
        for d in table.floors() {
            upper.extend(d.outline.iter().map(|[x, y]| [*x, *y, d.z]));
        }
    }
    [
        View {
            name: "overview",
            camera: stage.preset(CameraPreset::Standard),
            subject: whole,
        },
        View {
            name: "flipper_zone",
            camera: look([231., 190., 0.], 0.30, 0.42, 45.),
            subject: bats,
        },
        View {
            name: "bumper_ramp",
            camera: look([257., 790., 20.], 0.52, 0.62, 42.),
            subject: upper.iter().map(|p| stage.room(*p)).collect(),
        },
        View {
            name: "top_down",
            camera: stage.preset(CameraPreset::TopDown),
            subject: plan,
        },
    ]
}

struct Picture {
    size: (u32, u32),
    rgb: Vec<u8>,
}

impl Picture {
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = 3 * (y * self.size.0 + x) as usize;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    /// Unfiltered scanlines, which `run.py compare` can read directly.
    fn save(&self, path: &Path) {
        let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        PngEncoder::new_with_quality(file, CompressionType::Fast, FilterType::NoFilter)
            .write_image(
                &self.rgb,
                self.size.0,
                self.size.1,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
    }

    /// Four half-size panels, reading order, each pixel a 2x2 mean.
    fn sheet(panels: [&Picture; 4]) -> Picture {
        let (w, h) = panels[0].size;
        let mut rgb = Vec::with_capacity(panels[0].rgb.len());
        for y in 0..h {
            for x in 0..w {
                let p = panels[(2 * (y / (h / 2)) + x / (w / 2)) as usize];
                let (x, y) = (2 * (x % (w / 2)), 2 * (y % (h / 2)));
                let four = [
                    p.at(x, y),
                    p.at(x + 1, y),
                    p.at(x, y + 1),
                    p.at(x + 1, y + 1),
                ];
                rgb.extend(
                    (0..3).map(|c| (four.iter().map(|q| u32::from(q[c])).sum::<u32>() / 4) as u8),
                );
            }
        }
        Picture { size: (w, h), rgb }
    }
}

/// The subject is in frame, and its box holds a lit, varied picture.
fn check(view: &View, picture: &Picture) -> Json {
    let at: Vec<_> = view
        .subject
        .iter()
        .map(|p| {
            project(&view.camera, *p)
                .unwrap_or_else(|| panic!("{}: subject point {p:?} out of frame", view.name))
        })
        .collect();
    let range = |i: usize| {
        at.iter()
            .fold((f32::MAX, 0f32), |(lo, hi), p| (lo.min(p[i]), hi.max(p[i])))
    };
    let ((x0, x1), (y0, y1)) = (range(0), range(1));
    let mut luma = Vec::new();
    let mut colours = std::collections::BTreeSet::new();
    for i in 0..64 {
        for j in 0..64 {
            let mix = |a: f32, b: f32, k: i32| a + (b - a) * (k as f32 + 0.5) / 64.;
            let p = picture.at(mix(x0, x1, i) as u32, mix(y0, y1, j) as u32);
            colours.insert(p);
            let [r, g, b] = p.map(f64::from);
            luma.push(0.2126 * r + 0.7152 * g + 0.0722 * b);
        }
    }
    let luma = sorted(&luma);
    let (dark, bright) = (percentile(&luma, 5), percentile(&luma, 95));
    let mean = luma.iter().sum::<f64>() / luma.len() as f64;
    let j = obj! {
        "subject_box_px" => [x0, y0, x1, y1],
        "mean_luma" => mean,
        "p5_luma" => dark,
        "p95_luma" => bright,
        "distinct_colours_of_4096" => colours.len(),
    };
    assert!(
        mean > 8. && mean < 247. && bright - dark > 20. && colours.len() > 256,
        "{}: blank or flat picture {j:?}",
        view.name
    );
    j
}

fn frame_index(tick: usize) -> usize {
    tick * 60 / 1000 - 1
}

/// One picture on a fresh renderer, so no motion history is carried.
fn shoot(gpu: &Gpu, stage: &Stage, clip: &[Frame], view: &View, tick: usize) -> Picture {
    let mut r = stage.renderer(gpu, view.camera, true);
    let index = frame_index(tick);
    for f in &clip[..=index] {
        for &(c, at) in &f.commands {
            r.apply_display_command(c, at);
        }
    }
    let snap = &clip[index].snap;
    assert_eq!(snap.tick, tick as u64);
    let img = r.render_to_image(&gpu.ctx, &[], snap).unwrap();
    assert!(!gpu.ctx.device_lost());
    Picture {
        size: SIZE,
        rgb: img
            .pixels
            .chunks_exact(4)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
    }
}

pub fn images(gpu: &Gpu, table: &Table, clip: &[Frame], dir: &Path) -> Json {
    std::fs::create_dir_all(dir).unwrap();
    let stage = Stage::of(table);
    let views = views(table, &stage);
    let mut listed = Vec::new();
    let mut save = |name: String, picture: &Picture, about: Json| {
        let file = format!("{}_{name}.png", table.id);
        picture.save(&dir.join(&file));
        listed.push(obj! { "file" => file, "about" => about });
    };
    let shots: Vec<_> = views
        .iter()
        .map(|v| shoot(gpu, &stage, clip, v, VIEW_TICK))
        .collect();
    for (v, p) in views.iter().zip(&shots) {
        save(
            v.name.into(),
            p,
            obj! { "tick" => VIEW_TICK, "check" => check(v, p) },
        );
    }
    let distinct = |s: &[Picture]| {
        assert!((0..4).all(|i| (0..i).all(|j| s[i].rgb != s[j].rgb)));
    };
    distinct(&shots);
    let names: Vec<_> = views.iter().map(|v| v.name).collect();
    let all: [&Picture; 4] = std::array::from_fn(|i| &shots[i]);
    save(
        "sheet_views".into(),
        &Picture::sheet(all),
        obj! { "tick" => VIEW_TICK, "panels" => names },
    );
    let line: Vec<_> = TICKS
        .iter()
        .map(|t| shoot(gpu, &stage, clip, &views[0], *t))
        .collect();
    distinct(&line);
    let all: [&Picture; 4] = std::array::from_fn(|i| &line[i]);
    save(
        "sheet_timeline".into(),
        &Picture::sheet(all),
        obj! { "panels" => TICKS.map(|t| format!("overview at {t} ms")) },
    );
    obj! { "table" => table.id, "images" => listed }
}

struct Timed {
    frame_ms: Vec<f64>,
    cpu_ms: Vec<f64>,
    gpu_ms: Option<Vec<f64>>,
    draws: Vec<f64>,
    textured: Vec<f64>,
}

fn replay(gpu: &Gpu, stage: &Stage, clip: &[Frame], shadows: bool) -> Timed {
    let ctx = &gpu.ctx;
    let mut r = stage.renderer(gpu, stage.preset(CameraPreset::Standard), shadows);
    let target = ctx.device().create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("pinball_eval frame"),
        size: wgpu::Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: r.format(),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let samples = clip.len() - WARMUP;
    let mut timer = gpu.timestamps.is_ok().then(|| Timings::new(ctx, samples));
    let mut out = Timed {
        frame_ms: Vec::with_capacity(samples),
        cpu_ms: Vec::with_capacity(samples),
        gpu_ms: None,
        draws: Vec::with_capacity(samples),
        textured: Vec::with_capacity(samples),
    };
    for (index, frame) in clip.iter().enumerate() {
        let timed = index >= WARMUP;
        let start = Instant::now();
        for &(c, at) in &frame.commands {
            r.apply_display_command(c, at);
        }
        let mut submit = |cb| match &mut timer {
            Some(t) if timed => t.submit(ctx, cb),
            _ => {
                ctx.queue().submit([cb]);
            }
        };
        r.benchmark_reflections(ctx, &frame.snap, &mut submit)
            .unwrap();
        let mut encoder = ctx.device().create_command_encoder(&Default::default());
        r.encode(ctx.queue(), &mut encoder, &view, true, 0, &[], &frame.snap);
        submit(encoder.finish());
        let submitted = start.elapsed();
        gpu::wait_for_device(ctx.device(), gpu::READBACK_WAIT_TIMEOUT).unwrap();
        let done = start.elapsed();
        if timed {
            out.frame_ms.push(done.as_secs_f64() * 1e3);
            out.cpu_ms.push(submitted.as_secs_f64() * 1e3);
            out.draws.push(r.frame_draws().len() as f64);
            out.textured.push(r.frame_textured_draws() as f64);
            if let Some(t) = &mut timer {
                t.resolve(ctx);
            }
        }
    }
    assert!(!ctx.device_lost());
    out.gpu_ms = timer.map(|t| {
        t.finish(ctx)
            .iter()
            .map(|(total, _)| *total as f64 / 1e6)
            .collect()
    });
    out
}

/// Per-repeat distributions, then the median and spread over the repeats.
fn repeats_json(runs: &[Option<&Vec<f64>>], reason: &str) -> Json {
    let Some(runs) = runs.iter().copied().collect::<Option<Vec<_>>>() else {
        return unavailable(reason);
    };
    let over = |p: u32| {
        let v: Vec<_> = runs.iter().map(|r| percentile(&sorted(r), p)).collect();
        let s = sorted(&v);
        obj! { "median" => percentile(&s, 50), "spread" => s[s.len() - 1] - s[0] }
    };
    obj! {
        "repeats" => runs.iter().map(|r| distribution(r)).collect::<Vec<_>>(),
        "p50" => over(50),
        "p95" => over(95),
        "p99" => over(99),
    }
}

/// Frame and GPU time of the recorded multiball clip, shadows on and off.
pub fn timings(gpu: &Gpu, table: &Table, clip: &[Frame]) -> Json {
    let stage = Stage::of(table);
    let mut on = Vec::new();
    let mut off = Vec::new();
    for repeat in 0..REPEATS {
        // Alternate the order so that drift does not favour one side.
        for shadows in [repeat % 2 == 0, repeat % 2 != 0] {
            let run = replay(gpu, &stage, clip, shadows);
            if shadows { &mut on } else { &mut off }.push(run);
        }
    }
    let no_gpu = gpu.timestamps.err().unwrap_or_default();
    let side = |runs: &[Timed]| {
        let draws: Vec<_> = runs.iter().flat_map(|r| r.draws.iter().copied()).collect();
        let textured: Vec<_> = runs
            .iter()
            .flat_map(|r| r.textured.iter().copied())
            .collect();
        let frame: Vec<_> = runs.iter().map(|r| Some(&r.frame_ms)).collect();
        let cpu: Vec<_> = runs.iter().map(|r| Some(&r.cpu_ms)).collect();
        let gpu: Vec<_> = runs.iter().map(|r| r.gpu_ms.as_ref()).collect();
        obj! {
            "frame_ms" => repeats_json(&frame, ""),
            "cpu_encode_submit_ms" => repeats_json(&cpu, ""),
            "gpu_ms" => repeats_json(&gpu, no_gpu),
            "scene_draws" => spread(&draws),
            "textured_scene_draws" => spread(&textured),
        }
    };
    let cost = |get: fn(&Timed) -> Option<&Vec<f64>>| {
        let p50 = |r: &Timed| get(r).map(|v| percentile(&sorted(v), 50));
        let v: Option<Vec<_>> = on
            .iter()
            .zip(&off)
            .map(|(a, b)| Some(p50(a)? - p50(b)?))
            .collect();
        match v {
            Some(v) => obj! {
                "median" => percentile(&sorted(&v), 50),
                "per_repeat" => v,
            },
            None => unavailable(no_gpu),
        }
    };
    let measured = &clip[WARMUP..];
    let count =
        |f: fn(&Frame) -> usize| spread(&measured.iter().map(|x| f(x) as f64).collect::<Vec<_>>());
    obj! {
        "table" => table.id,
        "warmup_frames" => WARMUP,
        "frames_per_repeat" => measured.len(),
        "repeats" => REPEATS,
        "balls_drawn" => count(|f| f.snap.balls().len()),
        "lamps_lit" => count(|f| f.snap.lamps.iter().filter(|l| **l > 0.01).count()),
        "display_commands" =>
            measured.iter().map(|f| f.commands.len()).sum::<usize>(),
        "shadows_on" => side(&on),
        "shadows_off" => side(&off),
        "shadow_cost_p50_ms" => obj! {
            "frame" => cost(|t| Some(&t.frame_ms)),
            "gpu" => cost(|t| t.gpu_ms.as_ref()),
        },
        "gpu_draw_calls" => unavailable(
            "the renderer counts scene draws only, not the calls of its shadow, probe and post passes"),
        "pipeline_stalls" => unavailable("neither the renderer nor wgpu reports pipeline stalls"),
    }
}

pub fn self_check() {
    let camera = PbrCamera::look_at([0., -1., 0.], [0.; 3], [0., 0., 1.], 1., aspect(), 0.1, 9.);
    let [x, y] = project(&camera, [0.; 3]).unwrap();
    assert!((x - 960.).abs() < 0.1 && (y - 540.).abs() < 0.1);
    assert!(project(&camera, [0., -2., 0.]).is_none());
    let panel = |v| Picture {
        size: (4, 4),
        rgb: vec![v; 48],
    };
    let four = [1, 2, 3, 4].map(panel);
    let s = Picture::sheet(std::array::from_fn(|i| &four[i]));
    assert_eq!(
        [s.at(0, 0), s.at(2, 0), s.at(0, 2), s.at(3, 3)],
        [1u8, 2, 3, 4].map(|v| [v; 3])
    );
}
