//! KP-238 (#535) frame pacing on a real GPU (lavapipe in CI): the
//! playfield's present mode follows the pacing selection while the
//! backglass and score surfaces keep theirs, `desired_maximum_frame_latency`
//! is 1 on the playfield after creation and after every re-configure (2 on
//! the secondary surfaces), a software adapter keeps its lowest quality
//! whatever the pacing, and the FPS counter overlay passes its analytic
//! pixel checks (R12 order: analytic first, then the regression snapshot).
//!
//! GPU job only (`--features gpu-tests`, under `xvfb-run` on Linux): a
//! missing display or adapter is a failure. SDL is initialised once, in the
//! one window test (SDL3 takes the initialising thread as its main thread,
//! which X11 accepts; Cocoa does not, hence Linux only).
#![cfg(all(feature = "gpu-tests", target_os = "linux"))]

mod support;

use arrayvec::ArrayVec;
use pin_app::orchestrator::{
    AppSurfaces, FpsDebugHooks, FpsOverlay, TableRenderOptions, TableVisuals, load_checked,
    select_playfield_present_mode, validate_table,
};
use pin_app::platform::{WindowGuard, WindowKeeper};
use pin_app::ui::VsyncMode;
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::gpu::{
    GpuContext, GpuOptions, SurfaceOptions, SurfaceSet, SurfaceSource, SurfaceStatus,
    create_instance, create_surface, wgpu,
};
use pin_render::post::RenderQuality;
use pin_render::topology::{Rect, SurfaceRole};
use pin_sim::SimConfig;
use support::{greybox_bundle, on_big_stack};

const NATIVE: [&str; 4] = ["windows", "cocoa", "x11", "wayland"];

/// Frames rendered after each re-configure (a count, not a duration).
const FRAMES_PER_MODE: u64 = 4;

fn source(
    instance: &wgpu::Instance,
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
        // SAFETY: the keeper destroys a window only after the last guard
        // (one goes with each surface) is dropped.
        surface: unsafe { create_surface(instance, w) }.expect("create_surface"),
        logical_size: (lw, lh),
        pixel_size: (pw, ph),
        keep_alive: Some(keep_alive),
    }
}

fn table() -> (TableVisuals, FrameStateSnapshot) {
    let dir = greybox_bundle().to_path_buf();
    on_big_stack(move || {
        let checked = validate_table(&dir).expect("greybox validates");
        let sim = load_checked(&checked, SimConfig::default()).expect("greybox loads");
        (TableVisuals::of(&checked), *sim.snapshot())
    })
}

/// Every (vsync, vrr) request with the mode it selects on `offered`.
fn requests(offered: &[wgpu::PresentMode]) -> Vec<(VsyncMode, bool, wgpu::PresentMode)> {
    let mut out = Vec::new();
    for v in VsyncMode::ALL {
        for vrr in [false, true] {
            out.push((v, vrr, select_playfield_present_mode(v, vrr, offered).mode));
        }
    }
    out
}

/// Reqs 1, 6, 7: the debug view (`SurfaceSet`) and the table presenter
/// (`AppSurfaces`) on three real windows.
#[test]
fn kp238_surfaces_follow_pacing_and_keep_one_frame_queued() {
    let sdl = sdl3::init().expect("SDL_Init (a missing display is a failure here)");
    let video = sdl.video().expect("SDL video");
    let driver = video.current_video_driver();
    assert!(
        NATIVE.contains(&driver),
        "SDL video driver {driver:?} has no native windows (run under xvfb-run)"
    );
    let mk = |title: &str, x: i32, w: u32, h: u32| {
        let mut win = video
            .window(title, w, h)
            .position(x, 64)
            .build()
            .expect("window");
        win.raise();
        win
    };
    let mut keeper = WindowKeeper::new();
    let guards = [
        keeper.adopt(mk("kp238 playfield", 32, 160, 240)),
        keeper.adopt(mk("kp238 backglass", 224, 160, 120)),
        keeper.adopt(mk("kp238 score", 416, 192, 48)),
    ];
    let mut pump = sdl.event_pump().expect("pump");
    let roles = [
        SurfaceRole::Playfield,
        SurfaceRole::Backglass,
        SurfaceRole::Score,
    ];
    let opts = GpuOptions::from_env();
    let instance = create_instance(opts.backends);
    let sources: Vec<SurfaceSource> = keeper
        .windows()
        .zip(roles)
        .enumerate()
        .map(|(i, (w, role))| source(&instance, w, i, role, guards[i].clone()))
        .collect();
    let ctx = GpuContext::with_instance(instance, &opts, Some(&sources[0].surface))
        .expect("GPU adapter (a missing adapter is a failure here)");
    println!("[kp238] adapter {:?}", ctx.adapter_info());

    // ---- The debug view (no table): `SurfaceSet`.
    let mut set = SurfaceSet::new(&ctx, sources, SurfaceOptions::default()).expect("SurfaceSet");
    let offered = set.playfield_present_modes();
    assert!(
        !offered.is_empty(),
        "the playfield reports its present modes"
    );
    println!("[kp238] playfield offers {offered:?}");
    let before: Vec<_> = set.present_configs().collect();
    assert_eq!(before.len(), 3);
    assert_eq!(before[0].1, SurfaceRole::Playfield);
    assert_eq!(before[0].3, 1, "playfield latency 1 at creation");
    for c in &before[1..] {
        assert_eq!(c.3, 2, "secondary latency 2: {c:?}");
    }
    let cam = pin_render::debug::Camera::ortho_top_down_with_margin([0.0, 0.0], [0.52, 1.07], 0.01);
    let lines = pin_render::debug::DebugLines::new(16);
    // The debug view's FPS counter (req 3): painted into the playfield
    // frame through `FpsDebugHooks`, once per presented playfield frame.
    let mut dbg_fps = FpsOverlay::new(ctx.device(), set.formats().next().expect("format"));
    dbg_fps.set_text("60 FPS  16.7 ms (max 18.0)");
    for (v, vrr, mode) in requests(&offered) {
        set.set_playfield_present_mode(mode)
            .unwrap_or_else(|e| panic!("{v:?} vrr={vrr} {mode:?}: {e}"));
        let mut presented = false;
        for _ in 0..FRAMES_PER_MODE * 50 {
            while pump.poll_event().is_some() {}
            let paints = dbg_fps.paints();
            let st = set.render_with(&lines, &cam, &mut FpsDebugHooks::new(None, &mut dbg_fps));
            presented |= st[0] == SurfaceStatus::Presented;
            if st[0] == SurfaceStatus::Presented {
                assert_eq!(dbg_fps.paints(), paints + 1, "one counter paint per frame");
            }
            if presented {
                break;
            }
        }
        assert!(
            presented,
            "{v:?} vrr={vrr}: the playfield presented with {mode:?}"
        );
        let now: Vec<_> = set.present_configs().collect();
        assert_eq!((now[0].2, now[0].3), (mode, 1), "{v:?} vrr={vrr}");
        assert_eq!(&now[1..], &before[1..], "secondary surfaces unchanged");
        assert!(
            set.choices()
                .next()
                .is_some_and(|(_, r, c)| r == SurfaceRole::Playfield && c.mode() == mode)
        );
    }
    // A mode the playfield does not offer is refused, the surface unchanged.
    let missing = [
        wgpu::PresentMode::Mailbox,
        wgpu::PresentMode::Immediate,
        wgpu::PresentMode::FifoRelaxed,
    ]
    .into_iter()
    .find(|m| !offered.contains(m));
    if let Some(m) = missing {
        let was: Vec<_> = set.present_configs().collect();
        assert!(set.set_playfield_present_mode(m).is_err());
        assert_eq!(set.present_configs().collect::<Vec<_>>(), was);
    }
    let (sources, lost) = set.into_sources();
    assert!(lost.is_empty());

    // ---- The table presenter: `AppSurfaces` (forced presenter threads for
    // the secondary surfaces, the path a Fifo-only display takes).
    let (visuals, snap) = table();
    let mut s = AppSurfaces::new(
        &ctx,
        sources,
        SurfaceOptions {
            vrr: false,
            force_presenter_thread: true,
        },
        &visuals,
        TableRenderOptions::default(),
    )
    .expect("AppSurfaces");
    let software = pin_render::gpu::is_cpu_adapter(&ctx.adapter_info());
    let secondary: Vec<_> = s
        .slots()
        .skip(1)
        .map(|i| (i.role, i.mode, i.path))
        .collect();
    assert_eq!(s.playfield_present().map(|p| p.1), Some(1));
    assert_eq!(s.playfield_present_modes(), offered);
    let fmt = s.playfield_format().expect("playfield format");
    s.set_fps_overlay(FpsOverlay::new(ctx.device(), fmt));
    s.set_fps_text("60 FPS  16.7 ms (max 18.0)");
    let mut frame = snap;
    for (i, (v, vrr, mode)) in requests(&offered).into_iter().enumerate() {
        s.set_playfield_present_mode(mode)
            .unwrap_or_else(|e| panic!("{v:?} vrr={vrr} {mode:?}: {e}"));
        // Alternate the counter: painted only while visible.
        let visible = i % 2 == 0;
        s.set_fps_visible(visible);
        let paints = s.fps_overlay().unwrap().paints();
        let mut presented = 0;
        for k in 0..FRAMES_PER_MODE * 50 {
            while pump.poll_event().is_some() {}
            frame.tick = 1_000 + i as u64 * 1_000 + k;
            if s.render(&frame)[0] == SurfaceStatus::Presented {
                presented += 1;
                if presented == FRAMES_PER_MODE {
                    break;
                }
            }
        }
        assert_eq!(presented, FRAMES_PER_MODE, "{v:?} vrr={vrr}: {mode:?}");
        assert_eq!(s.playfield_present(), Some((mode, 1)), "{v:?} vrr={vrr}");
        let now: Vec<_> = s
            .slots()
            .skip(1)
            .map(|i| (i.role, i.mode, i.path))
            .collect();
        assert_eq!(now, secondary, "secondary surfaces unchanged");
        let painted = s.fps_overlay().unwrap().paints() - paints;
        if visible {
            assert_eq!(painted, FRAMES_PER_MODE, "counter painted on every frame");
        } else {
            assert_eq!(painted, 0, "a hidden counter paints nothing");
        }
        if software {
            assert_eq!(
                s.quality(),
                RenderQuality::Minimum,
                "software adapter stays lean"
            );
        }
    }
    drop(s);
    drop(ctx);
    drop(guards);
}

// ---- Req 3 / R12: the counter overlay's pixels ---------------------------

const W: u32 = 512;
const H: u32 = 120;
const BG: [f32; 4] = [0.5, 0.5, 0.5, 1.0];

fn luma(p: &[u8]) -> f32 {
    (0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])) / 255.0
}

/// Paints `text` with an [`FpsOverlay`] over a grey `W` x `H` Rgba8Unorm
/// target and reads it back (tightly packed RGBA8); also returns the
/// overlay's backdrop rectangle.
fn paint_counter(ctx: &GpuContext, text: &str) -> (Vec<u8>, [u32; 4]) {
    let device = ctx.device();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("kp238 fps target"),
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("kp238 fps"),
    });
    {
        let [r, g, b, a] = BG.map(f64::from);
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("kp238 background"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    let mut overlay = FpsOverlay::new(device, format);
    assert_eq!(overlay.format(), format);
    overlay.set_text(text);
    assert_eq!(overlay.text(), text);
    overlay.paint(ctx.queue(), &mut encoder, &view, (W, H));
    let row = (W * 4) as usize;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("kp238 readback"),
        size: (row * H as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row as u32),
                rows_per_image: Some(H),
            },
        },
        texture.size(),
    );
    ctx.queue().submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    pin_render::gpu::wait_for_device(device, std::time::Duration::from_secs(60)).expect("poll");
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .expect("map callback")
        .expect("map");
    let px = readback.get_mapped_range(..).expect("mapped").to_vec();
    readback.unmap();
    (px, overlay.rect_px())
}

/// Req 3 (R12 a, then b): the counter sits top-right, 6 px from the top and
/// right edges, holds at least 100 bright text pixels on a darkened
/// backdrop, and leaves every pixel outside its rectangle unchanged; then
/// the image is compared with the stored regression snapshot (lavapipe).
#[test]
fn kp238_counter_overlay_pixels() {
    let Some(ctx) = pin_render::gpu::context_for_tests("kp238_counter_overlay_pixels") else {
        return;
    };
    let (px, [x0, y0, x1, y1]) = paint_counter(&ctx, "60 FPS  16.7 ms (max 18.0)");
    // Placement: 6 px margin from the top and right edges.
    assert_eq!(y0, 6, "top margin");
    assert!((W - 7..=W - 6).contains(&x1), "right margin: x1 = {x1}");
    assert!(
        x0 > W / 3 && y1 < H / 2,
        "a small top-right box: {x0}..{x1} x {y0}..{y1}"
    );
    let bg = luma(&[127, 127, 127]);
    let (mut bright, mut dark, mut inside) = (0u32, 0u32, 0u32);
    for y in 0..H {
        for x in 0..W {
            let i = ((y * W + x) * 4) as usize;
            let p = &px[i..i + 4];
            if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                inside += 1;
                let l = luma(p);
                if l >= 0.9 {
                    bright += 1;
                }
                if l < bg * 0.5 {
                    dark += 1;
                }
            } else {
                // Outside: exactly the background (no change).
                assert!(
                    p.iter()
                        .zip([127u8, 127, 127, 255])
                        .all(|(a, b)| a.abs_diff(b) <= 1),
                    "pixel ({x},{y}) changed outside the counter: {p:?}"
                );
            }
        }
    }
    assert!(bright >= 100, "{bright} bright text pixels (< 100)");
    assert!(
        dark * 2 >= inside,
        "the backdrop darkens the box ({dark} of {inside} pixels below half the background)"
    );
    // An empty text paints nothing at all.
    let (empty, rect) = paint_counter(&ctx, "");
    assert_eq!(rect, [0; 4]);
    assert!(
        empty
            .chunks(4)
            .all(|p| p == [127, 127, 127, 255] || p == [128, 128, 128, 255])
    );

    // (b) The regression snapshot, only after the analytic checks passed:
    // lavapipe only (other backends rasterise text differently).
    let name = ctx.adapter_info().name.to_lowercase();
    if !name.contains("llvmpipe") {
        println!("[kp238] snapshot skipped on {name} (stored for lavapipe)");
        return;
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/impl_pacing_support/fps_counter_lavapipe.png");
    if std::env::var_os("PIN_UPDATE_SNAPSHOTS").is_some() {
        image::RgbaImage::from_raw(W, H, px.clone())
            .unwrap()
            .save(&path)
            .unwrap();
    }
    let want = image::open(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (PIN_UPDATE_SNAPSHOTS=1 writes it)", path.display()))
        .to_rgba8();
    assert_eq!(want.dimensions(), (W, H));
    let off = want
        .as_raw()
        .iter()
        .zip(&px)
        .filter(|(a, b)| a.abs_diff(**b) > 8)
        .count();
    assert!(
        off <= 40,
        "{off} channel values differ from the snapshot by more than 8"
    );
}
