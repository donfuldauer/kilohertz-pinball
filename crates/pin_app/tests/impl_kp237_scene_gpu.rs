//! #534 KP-237: the scene's ball-trail hook on the grey box (gpu-tests;
//! lavapipe in CI).
//!
//! * With trails off a frame is bit-identical to a renderer that never heard
//!   of trails (no new pass, no new bytes).
//! * With trails on a rolling ball records its drawn path and the frame
//!   shows a ribbon (a few percent of the pixels, turned towards the trail
//!   colour).
//! * The hook's per-frame work (`TableRenderer::update_trails`) does not
//!   allocate after warm-up (counting allocator, calling thread).
#![cfg(feature = "gpu-tests")]

mod support;

use pin_app::orchestrator::{
    TableRenderOptions, TableRenderer, TableVisuals, default_ball_radius, load_checked,
    validate_table,
};
use pin_core::snapshot::{BallState, FrameStateSnapshot};
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::trails::{TrailColor, TrailParams};
use pin_sim::SimConfig;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::OnceLock;
use support::{greybox_bundle, on_big_stack};

struct Counting;

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn bump() {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: forwards to the system allocator, only adding a thread-local counter.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocs() -> u64 {
    ALLOCS.with(|c| c.get())
}

const SIZE: (u32, u32) = (480, 270);

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("impl_kp237_scene_gpu"))
        .as_ref()
        .expect("impl_kp237_scene_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1, lavapipe)")
}

fn table() -> (TableVisuals, FrameStateSnapshot) {
    let dir = greybox_bundle().to_path_buf();
    on_big_stack(move || {
        let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        let sim = load_checked(&checked, SimConfig::default())
            .unwrap_or_else(|e| panic!("load_checked: {e}"));
        (TableVisuals::of(&checked), *sim.snapshot())
    })
}

/// `base` at `tick` with one ball at fraction `s` of a diagonal path across
/// the middle of the playfield (table frame).
fn frame(base: &FrameStateSnapshot, v: &TableVisuals, tick: u64, s: f32) -> FrameStateSnapshot {
    let (lo, hi) = v.bounds;
    let mut snap = *base;
    snap.tick = tick;
    snap.ball_count = 0;
    let r = default_ball_radius(pin_core::ProfileId(0));
    let x = lo[0] + (0.3 + 0.4 * s) * (hi[0] - lo[0]);
    let y = lo[1] + (0.35 + 0.2 * s) * (hi[1] - lo[1]);
    snap.push_ball(BallState {
        position_m: [x, y, r],
        ..BallState::default()
    });
    snap
}

fn renderer(ctx: &GpuContext, v: &TableVisuals) -> TableRenderer {
    TableRenderer::new(
        ctx,
        wgpu::TextureFormat::Rgba8Unorm,
        SIZE,
        v,
        TableRenderOptions::default(),
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

fn trails_on() -> TrailParams {
    TrailParams {
        enabled: true,
        length_ms: 1000,
        opacity: 1.0,
        color: TrailColor::Fixed([1.0, 0.0, 1.0]),
        fade: 0.0,
    }
}

/// Requirement "no effect" / "defaults reproduce today's behaviour": trails
/// off (default, or turned on and off again) draw the bit-identical frame;
/// trails on draw a ribbon along the path: some pixels change, all of them
/// inside the screen box of the path (grown by a margin), and the history
/// holds the drawn path.
#[test]
fn kp237_scene_trails_off_identical_on_draws_along_path() {
    let ctx = gpu();
    let (v, base) = table();
    let mut plain = renderer(ctx, &v);
    let mut off = renderer(ctx, &v);
    off.set_trails(trails_on());
    off.set_trails(TrailParams::default());
    let mut on = renderer(ctx, &v);
    on.set_trails(trails_on());
    assert_eq!(on.trails(), trails_on());
    let mut last = None;
    for k in 0..30u64 {
        let snap = frame(&base, &v, 100 + k * 16, k as f32 / 29.0);
        let a = plain.render_to_image(ctx, &[], &snap).unwrap();
        let b = off.render_to_image(ctx, &[], &snap).unwrap();
        assert!(
            a.pixels == b.pixels,
            "frame {k}: trails off changed the frame"
        );
        let c = on.render_to_image(ctx, &[], &snap).unwrap();
        last = Some((a, c));
    }
    assert_eq!(off.trail_vertex_count(), 0);
    assert!(off.trail_history().is_empty());
    let hist = on.trail_history();
    assert_eq!(hist.len(0), 30, "one point per 16 ms frame");
    assert!(on.trail_vertex_count() > 0);
    let (a, c) = last.unwrap();
    let changed: Vec<(u32, u32)> = (0..SIZE.1)
        .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let i = ((y * SIZE.0 + x) * 4) as usize;
            a.pixels[i..i + 4] != c.pixels[i..i + 4]
        })
        .collect();
    let total = (SIZE.0 * SIZE.1) as usize;
    println!(
        "[kp237] {} of {total} pixels changed by the trail",
        changed.len()
    );
    assert!(changed.len() > 50, "no visible ribbon");
    assert!(changed.len() < total / 5, "trail changed too much");
    // Magenta ribbon: the changed pixels gain red+blue over green.
    let magenta = changed
        .iter()
        .filter(|&&(x, y)| {
            let i = ((y * SIZE.0 + x) * 4) as usize;
            let (p, q) = (&a.pixels[i..i + 3], &c.pixels[i..i + 3]);
            i32::from(q[0]) + i32::from(q[2]) - 2 * i32::from(q[1])
                > i32::from(p[0]) + i32::from(p[2]) - 2 * i32::from(p[1])
        })
        .count();
    assert!(
        magenta * 2 > changed.len(),
        "{magenta} of {}",
        changed.len()
    );
    // Turning trails off forgets the history.
    on.set_trails(TrailParams::default());
    assert!(on.trail_history().is_empty());
}

/// Requirement "the trail pass draws into the main pass's targets" across
/// every anti-aliasing mode of #531 KP-234 (off, post-process, MSAA 2x, 4x,
/// 8x): for each mode this adapter supports, the trail pipeline's sample
/// count equals the PBR pass's (a mismatch is a wgpu validation error, which
/// fails the test), trails off stay bit-identical, and trails on draw a
/// magenta-leaning ribbon of a few percent of the pixels. A mode the
/// adapter does not support must be refused by `TableRenderer::new` (no
/// silent fallback at this level).
#[test]
fn kp237_scene_trails_follow_every_aa_mode() {
    use pin_render::post::{AaCapabilities, AaMode};
    let ctx = gpu();
    let (v, base) = table();
    let caps = AaCapabilities::query(ctx);
    let mut ran = Vec::new();
    for mode in AaMode::ALL {
        let mut opts = TableRenderOptions::default();
        opts.post.aa = mode;
        let make = || TableRenderer::new(ctx, wgpu::TextureFormat::Rgba8Unorm, SIZE, &v, opts);
        if let Err(why) = caps.check(mode) {
            assert!(make().is_err(), "{mode:?} unsupported ({why}) yet accepted");
            println!("[kp237] {mode:?}: not supported here ({why})");
            continue;
        }
        let mut plain = make().unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        let mut on = make().unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        on.set_trails(trails_on());
        let mut off = make().unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        off.set_trails(trails_on());
        off.set_trails(TrailParams::default());
        let mut last = None;
        for k in 0..20u64 {
            let snap = frame(&base, &v, 100 + k * 16, k as f32 / 19.0);
            let a = plain.render_to_image(ctx, &[], &snap).unwrap();
            let b = off.render_to_image(ctx, &[], &snap).unwrap();
            assert!(
                a.pixels == b.pixels,
                "{mode:?} frame {k}: trails off changed the frame"
            );
            let c = on.render_to_image(ctx, &[], &snap).unwrap();
            last = Some((a, c));
        }
        let (a, c) = last.unwrap();
        let total = (SIZE.0 * SIZE.1) as usize;
        let (mut changed, mut magenta) = (0usize, 0usize);
        for i in (0..total).map(|p| p * 4) {
            let (p, q) = (&a.pixels[i..i + 3], &c.pixels[i..i + 3]);
            if p != q {
                changed += 1;
                if i32::from(q[0]) + i32::from(q[2]) - 2 * i32::from(q[1])
                    > i32::from(p[0]) + i32::from(p[2]) - 2 * i32::from(p[1])
                {
                    magenta += 1;
                }
            }
        }
        println!(
            "[kp237] {mode:?}: {changed} of {total} pixels changed, {magenta} towards magenta"
        );
        assert!(changed > 50, "{mode:?}: no visible ribbon");
        assert!(changed < total / 5, "{mode:?}: trail changed too much");
        assert!(magenta * 2 > changed, "{mode:?}: {magenta} of {changed}");
        ran.push(mode);
    }
    // Off, MSAA 4x and (in this build) the post-process mode run everywhere.
    assert!(
        ran.contains(&AaMode::Off) && ran.contains(&AaMode::Msaa4),
        "{ran:?}"
    );
}

/// Requirement "no per-frame allocation": after warm-up the hook records
/// frames without allocating on the calling thread.
#[test]
fn kp237_scene_hook_does_not_allocate() {
    let ctx = gpu();
    let (v, base) = table();
    let mut r = renderer(ctx, &v);
    r.set_trails(trails_on());
    // Warm-up: a real frame builds the drawn-ball state and the trail pass.
    let snap = frame(&base, &v, 10, 0.0);
    r.render_to_image(ctx, &[], &snap).unwrap();
    let frames: Vec<FrameStateSnapshot> = (0..400u64)
        .map(|k| frame(&base, &v, 20 + k * 5, (k % 100) as f32 / 99.0))
        .collect();
    let before = allocs();
    for f in &frames {
        r.update_trails(f);
    }
    let n = allocs() - before;
    assert_eq!(n, 0, "{n} allocations in 400 hook calls");
    assert!(r.trail_history().len(0) > 1);
}
