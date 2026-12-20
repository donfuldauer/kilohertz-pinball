//! #534 KP-237 requirement "no per-frame allocation": after construction,
//! `TrailHistory::record`, `TrailHistory::collect` and the CPU ribbon build
//! (`build_vertices`, the body of `TrailRenderer::draw` before its upload)
//! never allocate on the calling thread (counting global allocator, the
//! pattern of `spec_debug_alloc.rs`). GPU-free.

use pin_render::trails::{
    MAX_TRAIL_VERTICES, TRAIL_CAPACITY, TrailColor, TrailHistory, TrailParams, TrailPoint,
    TrailSample, TrailVertex, build_vertices,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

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

/// Record, collect and build every frame of a long run with all 16 slots,
/// hidden balls, teleports and a tick going backwards: zero allocations.
#[test]
fn kp237_record_collect_build_never_allocate() {
    let mut h = TrailHistory::new();
    let mut points = vec![TrailPoint::default(); TRAIL_CAPACITY];
    let mut vertices = vec![TrailVertex::default(); MAX_TRAIL_VERTICES];
    let vp = pin_render::debug::Camera::ortho_top_down([0.0, 0.0], [1.0, 1.0]).view_proj;
    let params = TrailParams {
        enabled: true,
        length_ms: 1000,
        color: TrailColor::BallTint,
        ..TrailParams::default()
    };
    let before = allocs();
    let mut drawn = 0usize;
    for frame in 0..3000u64 {
        // A replay restart half way: ticks go backwards.
        let tick = if frame < 1500 {
            frame * 7
        } else {
            (frame - 1500) * 7
        };
        let samples: [Option<TrailSample>; 16] = std::array::from_fn(|i| {
            // Slot 3 is held in a mechanism every other second; slot 5 is
            // re-served (a jump) every 500 frames.
            if i == 3 && (frame / 140) % 2 == 1 {
                return None;
            }
            let jump = if i == 5 && frame % 500 == 0 { 0.4 } else { 0.0 };
            Some(TrailSample {
                position: [
                    0.05 * i as f32 + jump,
                    0.2 + 0.0005 * (frame % 1000) as f32,
                    0.0135,
                ],
                radius: 0.0135,
                tint: [1.0; 3],
                layer: (frame % 3) as u8,
            })
        });
        h.record(tick, &samples);
        for slot in 0..16 {
            drawn += h.collect(slot, 250, &mut points);
        }
        drawn += build_vertices(
            &h,
            &params,
            &vp,
            [1280.0, 720.0],
            &mut points,
            &mut vertices,
        );
    }
    let n = allocs() - before;
    assert_eq!(n, 0, "{n} allocations in 3000 frames");
    assert!(drawn > 0);
}
