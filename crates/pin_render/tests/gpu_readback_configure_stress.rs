//! #319 (KP-145): readbacks on a device whose surface another thread keeps
//! reconfiguring never report a dropped `map_async` callback (gpu-tests;
//! SDL windows under Xvfb on Linux CI, pattern of `gpu_surface_hooks_window.rs`).
//!
//! Requirement sources: SPEC §4 Subphase 5.4 (device-loss rebuild: one
//! shared device, presenter threads configuring surfaces while other threads
//! read back) and SPEC §4 Subphase 7.1 deliverable 1 (the GPU frame timer
//! reads its timestamps through the same receive path).
//!
//! Background (DECISIONS "#318 KP-144 — Surface-configuring test moved out
//! of the shared lib-test context"): wgpu-core 30.0.1
//! `Device::configure_surface` runs `maintain(wait_indefinitely)`, which
//! collects the finished buffer-mapping callbacks of every thread on the
//! device and drops them uncalled when the configure then fails
//! (`GpuWaitTimeout` while another thread submits, `PreviousOutputExists`,
//! `Outdated`, ...). The contract under test: a readback whose buffer was
//! mapped returns `Ok` with its correct pixels, and the text
//! "map_async callback dropped without a result" never appears.
//!
//! Phase 1 (raw configure): thread A runs [`READBACKS`] readbacks through
//! three public entry points (`debug::render_offscreen`,
//! `post::PostChain::render_to_ldr`, `displays::render_lcd_to_image`) and
//! checks every image analytically; thread B configures one window's
//! surface over and over with a fixed table of sizes and the adapter's
//! present modes, acquires / presents / holds / drops surface textures
//! (holding one while configuring provokes `PreviousOutputExists`) and
//! submits small passes of its own, catching every configure error in an
//! error scope. Phase 2 (library surface path): the main thread renders a
//! `SurfaceSet` on a second window and resizes it every other frame (the
//! set reconfigures its surface) while thread A again reads back
//! [`PHASE2_READBACKS`] images.
//!
//! Every loop is bounded by counts (R6); no wall-clock assertion, no sleep.
//! One `GpuContext`, created after SDL and the windows and dropped before
//! `run` returns, so no two devices are ever alive at once.
//!
//! This is a `harness = false` target: `main` runs on the process main
//! thread, which owns SDL (required on macOS), and SDL is initialised once.
//! Without a native video driver it reports the target as skipped in
//! libtest's `ignored` form, or fails when `PIN_REQUIRE_GPU=1`; the dummy
//! driver is never used (sdl3's raw-window-handle impl panics on it,
//! DECISIONS 0.1 Q4). The target accepts libtest filters and `--list`
//! through `pin_testmain`.
#![cfg(feature = "gpu-tests")]

use arrayvec::ArrayVec;
use pin_render::debug::{Camera, DebugLine, DebugLines, render_offscreen};
use pin_render::displays::{ImageSet, LcdDrawList, LcdItem, LcdSpec, render_lcd_to_image};
use pin_render::gpu::{
    GpuContext, GpuError, GpuOptions, SurfaceOptions, SurfaceSet, SurfaceSource, SurfaceStatus,
    create_instance, create_surface, require_gpu, wgpu,
};
use pin_render::pbr::{HdrImage, PbrCamera};
use pin_render::post::{HdrInput, PostChain, PostConfig, PostFrame};
use pin_render::topology::{Rect, SurfaceRole, WindowEvent, WindowEventKind};
use std::sync::atomic::{AtomicBool, Ordering};

const NAME: &str = "gpu_readback_configure_stress";

/// Readbacks of phase 1 (thread A), a multiple of the three entry points.
const READBACKS: usize = 201;
/// Minimum configure-loop iterations of phase 1 (thread B); the loop also
/// keeps going while thread A still reads back.
const CONFIGURE_MIN: usize = 200;
/// Hard cap on configure-loop iterations of phase 1.
const CONFIGURE_CAP: usize = 50_000;
/// Readbacks of phase 2 (thread A against the `SurfaceSet`).
const PHASE2_READBACKS: usize = 90;
/// Minimum `SurfaceSet::render` frames of phase 2.
const PHASE2_FRAMES_MIN: usize = 60;
/// Hard cap on phase-2 frames (unpaced frames `yield_now`).
const PHASE2_FRAMES_CAP: usize = 200_000;
/// Attempts of the first configure before the adapter is judged unable to
/// configure the surface at all.
const PROBE_ATTEMPTS: usize = 4;

/// Surface sizes (physical pixels) the configure thread cycles through.
const SIZES: [(u32, u32); 6] = [
    (160, 120),
    (96, 64),
    (200, 150),
    (64, 96),
    (128, 128),
    (176, 88),
];

/// Present modes tried, in order; only those the adapter offers are used.
const MODES: [wgpu::PresentMode; 4] = [
    wgpu::PresentMode::Fifo,
    wgpu::PresentMode::Immediate,
    wgpu::PresentMode::Mailbox,
    wgpu::PresentMode::FifoRelaxed,
];

const NATIVE: [&str; 4] = ["windows", "cocoa", "x11", "wayland"];

/// The error text of a lost map callback (the defect this target guards).
const DROPPED: &str = "dropped";

fn skip(msg: &str) -> pin_testmain::Outcome {
    if require_gpu() {
        panic!("[{NAME}] PIN_REQUIRE_GPU=1 but {msg}");
    }
    pin_testmain::Outcome::Skipped(format!("[{NAME}] {msg}"))
}

/// Debug renderer clear colours: every channel `k / 255` exactly, so the
/// `Rgba8Unorm` readback is `k` (± 1 backend rounding).
const CLEARS: [[u8; 4]; 4] = [
    [0, 0, 255, 255],
    [0, 255, 0, 255],
    [51, 51, 51, 255],
    [204, 0, 102, 255],
];

/// Post-chain input colours (linear 0 or 1: the neutral chain's sRGB
/// encoding maps them to 0 / 255 exactly).
const POST_COLOURS: [[u8; 3]; 3] = [[255, 0, 255], [0, 255, 255], [255, 255, 0]];

/// LCD (background, left-half rectangle) colours.
const LCD_COLOURS: [([u8; 3], [u8; 3]); 3] = [
    ([0, 0, 40], [255, 0, 0]),
    ([255, 255, 255], [0, 0, 255]),
    ([0, 128, 0], [255, 255, 0]),
];

const DEBUG_PX: u32 = 32;
const POST_W: u32 = 16;
const POST_H: u32 = 8;
const LCD_W: u32 = 64;
const LCD_H: u32 = 36;

/// Per-channel tolerance of the analytic checks (the 8-bit rounding the
/// other GPU tests allow).
const TOL: u8 = 1;

fn near(got: &[u8], want: &[u8]) -> bool {
    got.iter().zip(want).all(|(a, b)| a.abs_diff(*b) <= TOL)
}

fn unorm(c: [u8; 4]) -> [f32; 4] {
    c.map(|v| f32::from(v) / 255.0)
}

/// The readback entry point of iteration `i`.
fn entry(i: usize) -> &'static str {
    [
        "debug::render_offscreen",
        "post::PostChain::render_to_ldr",
        "displays::render_lcd_to_image",
    ][i % 3]
}

/// Classifies a readback error: the dropped-callback text is named as such.
fn readback_failure(i: usize, e: &GpuError) -> String {
    let what = entry(i);
    match e {
        GpuError::Readback(m) if m.contains(DROPPED) => format!(
            "iteration {i} ({what}): DROPPED map_async callback reported for a readback: {e}"
        ),
        _ => format!("iteration {i} ({what}): readback error: {e}"),
    }
}

/// A white horizontal line at y = 0.5 over `CLEARS[i % 4]`, 32 × 32:
/// rows 0..=13 and 18..=31 are the clear colour exactly; rows 15 and 16
/// straddle the line and hold at least one full white row between them.
fn debug_iteration(ctx: &GpuContext, i: usize) -> Result<(), String> {
    let clear = CLEARS[(i / 3) % CLEARS.len()];
    let mut lines = DebugLines::new(4);
    lines.push(DebugLine::new(
        [0.0, 0.5, 0.0],
        [1.0, 0.5, 0.0],
        [1.0, 1.0, 1.0, 1.0],
    ));
    let camera = Camera::ortho_top_down([0.0, 0.0], [1.0, 1.0]);
    let px = render_offscreen(ctx, DEBUG_PX, DEBUG_PX, unorm(clear), &camera, &lines)
        .map_err(|e| readback_failure(i, &e))?;
    let n = DEBUG_PX as usize;
    if px.len() != n * n * 4 {
        return Err(format!("iteration {i} (debug): {} bytes", px.len()));
    }
    let mut lit = 0usize;
    for y in 0..n {
        for x in 0..n {
            let p = &px[(y * n + x) * 4..][..4];
            if !(14..=17).contains(&y) {
                if !near(p, &clear) {
                    return Err(format!(
                        "iteration {i} (debug): pixel ({x}, {y}) {p:?}, want clear {clear:?}"
                    ));
                }
            } else if p[0] > 128 && p[1] > 128 && p[2] > 128 {
                lit += 1;
            }
        }
    }
    if lit < n {
        return Err(format!(
            "iteration {i} (debug): {lit} white pixels in rows 14..=17, want >= {n}"
        ));
    }
    Ok(())
}

/// A flat `POST_COLOURS[i % 3]` image through the neutral chain: every LDR
/// pixel is that colour (0 / 255 channels).
fn post_iteration(ctx: &GpuContext, chain: &mut PostChain, i: usize) -> Result<(), String> {
    let c = POST_COLOURS[(i / 3) % POST_COLOURS.len()];
    let lin = c.map(|v| f32::from(v) / 255.0);
    let img = HdrImage {
        width: POST_W,
        height: POST_H,
        pixels: vec![[lin[0], lin[1], lin[2], 1.0]; (POST_W * POST_H) as usize],
    };
    let input = HdrInput::from_image(ctx, &img)
        .map_err(|e| format!("iteration {i} (post input upload): {e}"))?;
    let cam = PbrCamera::look_at(
        [0.0, -3.0, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        0.5,
        2.0,
        0.1,
        20.0,
    );
    let frame = PostFrame {
        camera: &cam,
        balls: &[],
    };
    let ldr = chain
        .render_to_ldr(ctx, &input.view, &frame)
        .map_err(|e| readback_failure(i, &e))?;
    if (ldr.width, ldr.height) != (POST_W, POST_H) || ldr.pixels.len() != (POST_W * POST_H) as usize
    {
        return Err(format!(
            "iteration {i} (post): {}x{} with {} pixels",
            ldr.width,
            ldr.height,
            ldr.pixels.len()
        ));
    }
    for (k, p) in ldr.pixels.iter().enumerate() {
        if !near(&p[..3], &c) {
            return Err(format!("iteration {i} (post): pixel {k} {p:?}, want {c:?}"));
        }
    }
    Ok(())
}

/// An LCD with background `bg` and an opaque `rect` colour over its left
/// half: left-half samples are `rect`, right-half samples are `bg`.
fn lcd_iteration(ctx: &GpuContext, i: usize) -> Result<(), String> {
    let (bg, rect) = LCD_COLOURS[(i / 3) % LCD_COLOURS.len()];
    let list = LcdDrawList {
        width: LCD_W,
        height: LCD_H,
        background: bg,
        items: vec![LcdItem::Rect {
            rect: [0.0, 0.0, (LCD_W / 2) as f32, LCD_H as f32],
            color: [rect[0], rect[1], rect[2], 255],
        }],
    };
    let spec = LcdSpec::new(LCD_W, LCD_H).expect("LCD spec");
    let img = render_lcd_to_image(ctx, spec, &list, &ImageSet::new(), LCD_W, LCD_H)
        .map_err(|e| readback_failure(i, &e))?;
    if (img.width, img.height) != (LCD_W, LCD_H) || img.pixels.len() != (LCD_W * LCD_H * 4) as usize
    {
        return Err(format!(
            "iteration {i} (lcd): {}x{} with {} bytes",
            img.width,
            img.height,
            img.pixels.len()
        ));
    }
    let (w, h) = (LCD_W - 1, LCD_H - 1);
    let samples = [
        (0, 0, rect),
        (0, h, rect),
        (8, h / 2, rect),
        (LCD_W / 2 - 4, h / 2, rect),
        (w, 0, bg),
        (w, h, bg),
        (LCD_W / 2 + 4, h / 2, bg),
        (w - 8, h / 2, bg),
    ];
    for (x, y, want) in samples {
        let p = &img.pixels[((y * LCD_W + x) * 4) as usize..][..4];
        if !near(&p[..3], &want) {
            return Err(format!(
                "iteration {i} (lcd): pixel ({x}, {y}) {p:?}, want {want:?}"
            ));
        }
    }
    Ok(())
}

/// Sets the flag when dropped, so the configure loop stops even if the
/// readback thread panics.
struct DoneOnDrop<'a>(&'a AtomicBool);

impl Drop for DoneOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Thread A: `n` readbacks cycling over the three entry points, each
/// checked analytically. Returns the number that passed, or the first
/// failure (iteration, entry point, verbatim error).
fn readback_loop(
    ctx: &GpuContext,
    n: usize,
    phase: &str,
    done: &AtomicBool,
) -> Result<usize, String> {
    let _done = DoneOnDrop(done);
    let mut chain = PostChain::new(ctx, POST_W, POST_H, wgpu::TextureFormat::Rgba8Unorm)
        .map_err(|e| format!("{phase}: PostChain::new: {e}"))?;
    chain.set_config(PostConfig::neutral());
    let mut ok = 0usize;
    for i in 0..n {
        let r = match i % 3 {
            0 => debug_iteration(ctx, i),
            1 => post_iteration(ctx, &mut chain, i),
            _ => lcd_iteration(ctx, i),
        };
        r.map_err(|e| format!("{phase}: {e}"))?;
        ok += 1;
    }
    Ok(ok)
}

/// Phase-1 configure statistics.
#[derive(Default, Debug)]
struct ConfigureStats {
    iterations: usize,
    configures: usize,
    failed: usize,
    /// Failure kinds (first line of the error, truncated) and their counts,
    /// in first-seen order.
    kinds: Vec<(String, usize)>,
    presented: usize,
    acquire_other: usize,
}

impl ConfigureStats {
    fn record(&mut self, e: &wgpu::Error) {
        self.failed += 1;
        let text = e.to_string();
        let kind: String = text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .chars()
            .take(90)
            .collect();
        match self.kinds.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, c)) => *c += 1,
            None => self.kinds.push((kind, 1)),
        }
    }
}

/// Runs `f` inside a validation error scope on this thread and returns the
/// captured error, if any (the way `SurfaceSet` configures).
fn scoped<T>(device: &wgpu::Device, f: impl FnOnce() -> T) -> (T, Option<wgpu::Error>) {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let v = f();
    (v, pollster::block_on(scope.pop()))
}

/// Configures `surface` with `config`, counting the attempt and a failure.
fn configure(
    device: &wgpu::Device,
    surface: &wgpu::Surface<'_>,
    config: &wgpu::SurfaceConfiguration,
    stats: &mut ConfigureStats,
) -> bool {
    stats.configures += 1;
    let ((), err) = scoped(device, || surface.configure(device, config));
    match err {
        None => true,
        Some(e) => {
            stats.record(&e);
            false
        }
    }
}

/// Acquires the current surface texture (errors captured; `None` unless a
/// texture was returned).
fn acquire(
    device: &wgpu::Device,
    surface: &wgpu::Surface<'_>,
    stats: &mut ConfigureStats,
) -> Option<wgpu::SurfaceTexture> {
    let (t, _err) = scoped(device, || surface.get_current_texture());
    match t {
        wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
            Some(t)
        }
        _ => {
            stats.acquire_other += 1;
            None
        }
    }
}

/// One clear pass into `view`, submitted (the configure thread's own work
/// in flight on the device).
fn clear_submit(ctx: &GpuContext, view: &wgpu::TextureView, j: usize) {
    let c = CLEARS[j % CLEARS.len()];
    let mut enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("stress clear"),
        });
    {
        let [r, g, b, a] = unorm(c).map(f64::from);
        let _pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("stress clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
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
    ctx.queue().submit([enc.finish()]);
}

/// Thread B: reconfigures `surface` until thread A is done and at least
/// [`CONFIGURE_MIN`] iterations ran (at most [`CONFIGURE_CAP`]). Iteration
/// `j` uses `SIZES[j % 6]` and the `j`-th offered present mode, then one of
/// four actions (`j % 4`):
/// 0. acquire, clear, submit, present;
/// 1. acquire and hold the texture while configuring the next size
///    (`PreviousOutputExists`), then drop it;
/// 2. submit an offscreen clear and configure again at once (work in flight);
/// 3. acquire and drop the texture unpresented.
fn configure_loop(
    ctx: &GpuContext,
    surface: &wgpu::Surface<'_>,
    base: &wgpu::SurfaceConfiguration,
    modes: &[wgpu::PresentMode],
    a_done: &AtomicBool,
) -> ConfigureStats {
    let device = ctx.device();
    let mut stats = ConfigureStats::default();
    let offscreen = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("stress offscreen"),
        size: wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let off_view = offscreen.create_view(&wgpu::TextureViewDescriptor::default());
    let cfg = |j: usize| {
        let (w, h) = SIZES[j % SIZES.len()];
        let mut c = base.clone();
        c.width = w;
        c.height = h;
        c.present_mode = modes[j % modes.len()];
        c
    };
    let mut j = 0usize;
    while j < CONFIGURE_CAP && (j < CONFIGURE_MIN || !a_done.load(Ordering::Acquire)) {
        let configured = configure(device, surface, &cfg(j), &mut stats);
        match j % 4 {
            0 => {
                if let Some(t) = acquire(device, surface, &mut stats) {
                    let view = t
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor::default());
                    clear_submit(ctx, &view, j);
                    drop(view);
                    let ((), _e) = scoped(device, || ctx.queue().present(t));
                    stats.presented += 1;
                }
            }
            1 => {
                let held = acquire(device, surface, &mut stats);
                if let Some(t) = &held {
                    let view = t
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor::default());
                    clear_submit(ctx, &view, j);
                }
                configure(device, surface, &cfg(j + 1), &mut stats);
                let ((), _e) = scoped(device, || drop(held));
            }
            2 => {
                clear_submit(ctx, &off_view, j);
                configure(device, surface, &cfg(j + 1), &mut stats);
            }
            _ => {
                if configured {
                    let t = acquire(device, surface, &mut stats);
                    let ((), _e) = scoped(device, || drop(t));
                }
            }
        }
        j += 1;
    }
    // Leave the surface configured and idle.
    configure(device, surface, base, &mut stats);
    stats.iterations = j;
    stats
}

/// First configure of the phase-1 surface on the main thread: `Err` with
/// the reason when the adapter cannot configure it at all.
fn probe(
    ctx: &GpuContext,
    surface: &wgpu::Surface<'_>,
    (w, h): (u32, u32),
) -> Result<(wgpu::SurfaceConfiguration, Vec<wgpu::PresentMode>), String> {
    let caps = surface.get_capabilities(ctx.adapter());
    let modes: Vec<_> = MODES
        .iter()
        .copied()
        .filter(|m| caps.present_modes.contains(m))
        .collect();
    if modes.is_empty() {
        return Err(format!(
            "surface offers none of {MODES:?} (offers {:?})",
            caps.present_modes
        ));
    }
    let mut base = surface
        .get_default_config(ctx.adapter(), w, h)
        .ok_or_else(|| "surface is not supported by the adapter".to_owned())?;
    base.present_mode = modes[0];
    let mut last = String::new();
    for _ in 0..PROBE_ATTEMPTS {
        let ((), err) = scoped(ctx.device(), || surface.configure(ctx.device(), &base));
        match err {
            None => return Ok((base, modes)),
            Some(e) => last = e.to_string(),
        }
    }
    Err(format!(
        "surface configure failed {PROBE_ATTEMPTS} times: {last}"
    ))
}

fn ev(kind: WindowEventKind) -> WindowEvent {
    WindowEvent {
        timestamp_ns: 0,
        window: 0,
        kind,
    }
}

fn main() {
    pin_testmain::libtest_main(NAME, run)
}

fn run() -> pin_testmain::Outcome {
    let sdl = match sdl3::init() {
        Ok(s) => s,
        Err(e) => return skip(&format!("SDL_Init: {e}")),
    };
    let video = match sdl.video() {
        Ok(v) => v,
        Err(e) => return skip(&format!("SDL video: {e}")),
    };
    let driver = video.current_video_driver();
    if !NATIVE.contains(&driver) {
        return skip(&format!(
            "SDL video driver {driver:?} has no native windows"
        ));
    }
    let mk = |title: &str, x: i32, w: u32, h: u32| {
        let mut win = video
            .window(title, w, h)
            .position(x, 64)
            .build()
            .expect("window");
        win.raise();
        win
    };
    // Phase 1 configures `raw_win`'s surface directly; phase 2 gives
    // `set_win` to a `SurfaceSet`. Side by side, neither covering the other.
    let raw_win = mk("pin_render stress raw configure", 64, 160, 120);
    let set_win = mk("pin_render stress surface set", 288, 160, 120);
    let mut pump = sdl.event_pump().expect("pump");
    let opts = GpuOptions::from_env();

    let instance = create_instance(opts.backends);
    // SAFETY: the windows outlive both surfaces (dropped at the end of `run`,
    // after the surfaces and the context).
    let raw_surface = match unsafe { create_surface(&instance, &raw_win) } {
        Ok(s) => s,
        Err(e) => return skip(&format!("create_surface: {e}")),
    };
    let ctx = match GpuContext::with_instance(instance, &opts, Some(&raw_surface)) {
        Ok(c) => c,
        Err(e) => return skip(&e.to_string()),
    };
    println!(
        "[{NAME}] adapter {:?} ({:?}) on {driver}",
        ctx.adapter_info().name,
        ctx.adapter_info().backend
    );

    // ---- Phase 1: raw `Surface::configure` loop against readbacks. ----
    let (base, modes) = match probe(&ctx, &raw_surface, raw_win.size_in_pixels()) {
        Ok(v) => v,
        Err(reason) => {
            println!("[{NAME}] surface cannot be configured on this adapter: {reason}");
            drop(raw_surface);
            drop(ctx);
            return skip(&format!("surface cannot be configured: {reason}"));
        }
    };
    println!(
        "[{NAME}] phase 1: format {:?}, present modes {modes:?}, sizes {SIZES:?}",
        base.format
    );
    let a_done = AtomicBool::new(false);
    let (phase1, stats) = std::thread::scope(|s| {
        let a = s.spawn(|| readback_loop(&ctx, READBACKS, "phase 1", &a_done));
        let b = s.spawn(|| configure_loop(&ctx, &raw_surface, &base, &modes, &a_done));
        // The main thread keeps SDL's event loop running (macOS delivers
        // window state through it) until both workers have returned.
        while !(a.is_finished() && b.is_finished()) {
            while pump.poll_event().is_some() {}
            std::thread::yield_now();
        }
        (
            a.join().expect("readback thread panicked"),
            b.join().expect("configure thread panicked"),
        )
    });
    let readbacks = match &phase1 {
        Ok(n) => *n,
        Err(_) => 0,
    };
    println!(
        "[{NAME}] readbacks {readbacks} ok, configures {} ({} failed)",
        stats.configures, stats.failed
    );
    println!(
        "[{NAME}] phase 1: {} configure-loop iterations, {} presented, {} acquires without a \
         texture; failure kinds {:?}",
        stats.iterations, stats.presented, stats.acquire_other, stats.kinds
    );
    if stats.failed == 0 {
        println!(
            "[{NAME}] NOTE: no configure failed; the dropped-callback path was not provoked on \
             this adapter"
        );
    }
    if let Err(e) = phase1 {
        panic!("[{NAME}] {e}");
    }
    assert_eq!(readbacks, READBACKS, "phase 1 readbacks");
    drop(raw_surface);

    // ---- Phase 2: the library's own surface path (`SurfaceSet`). ----
    let (lw, lh) = set_win.size();
    let mut viewports = ArrayVec::new();
    viewports.push((SurfaceRole::Playfield, Rect::new(0, 0, lw, lh)));
    let source = SurfaceSource {
        original_plan: None,
        window: 0,
        viewports,
        // SAFETY: as above; `set_win` outlives the set.
        surface: unsafe { create_surface(ctx.instance(), &set_win) }.expect("create_surface"),
        logical_size: (lw, lh),
        pixel_size: set_win.size_in_pixels(),
        keep_alive: None,
    };
    let mut set = SurfaceSet::new(
        &ctx,
        vec![source],
        SurfaceOptions {
            vrr: false,
            force_presenter_thread: false,
        },
    )
    .expect("SurfaceSet");
    let mut lines = DebugLines::new(8);
    lines.push(DebugLine::new(
        [0.1, 0.5, 0.0],
        [0.9, 0.5, 0.0],
        [0.0, 1.0, 0.0, 1.0],
    ));
    let camera = Camera::ortho_top_down([0.0, 0.0], [1.0, 1.0]);
    let a2_done = AtomicBool::new(false);
    let (phase2, frames, resizes, presented) = std::thread::scope(|s| {
        let a = s.spawn(|| readback_loop(&ctx, PHASE2_READBACKS, "phase 2", &a2_done));
        let (mut f, mut resizes, mut presented) = (0usize, 0usize, 0usize);
        while f < PHASE2_FRAMES_CAP && (f < PHASE2_FRAMES_MIN || !a2_done.load(Ordering::Acquire)) {
            while pump.poll_event().is_some() {}
            if f % 2 == 0 {
                let (w, h) = SIZES[(f / 2) % SIZES.len()];
                set.handle_window_event(&ev(WindowEventKind::PixelSizeChanged { w, h }));
                set.handle_window_event(&ev(WindowEventKind::Resized { w, h }));
                resizes += 1;
            }
            let st = set.render(&lines, &camera);
            presented += usize::from(st[0] == SurfaceStatus::Presented);
            if !set.frame_paced(&st) {
                std::thread::yield_now();
            }
            f += 1;
        }
        (
            a.join().expect("phase-2 readback thread panicked"),
            f,
            resizes,
            presented,
        )
    });
    let readbacks2 = match &phase2 {
        Ok(n) => *n,
        Err(_) => 0,
    };
    println!(
        "[{NAME}] surface-set phase: readbacks {readbacks2} ok, frames {frames} ({presented} \
         presented), resizes {resizes}"
    );
    if let Err(e) = phase2 {
        panic!("[{NAME}] {e}");
    }
    assert_eq!(readbacks2, PHASE2_READBACKS, "phase 2 readbacks");

    drop(set);
    drop(ctx);
    drop(set_win);
    drop(raw_win);
    println!("[{NAME}] ok");
    pin_testmain::Outcome::Passed
}
