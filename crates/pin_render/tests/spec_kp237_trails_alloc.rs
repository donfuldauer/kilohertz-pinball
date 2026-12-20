//! Independent spec test (KP-237, #534): `TrailHistory::record` and `collect` do not
//! allocate after construction ("no per-frame allocation").
//!
//! Uses the thread-local counting global allocator pattern of `spec_debug_alloc.rs`.

use pin_core::snapshot::MAX_BALLS;
use pin_render::trails::{TrailHistory, TrailPoint, TrailSample};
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

/// The counter is live: a boxed value is counted.
#[test]
fn counter_is_live() {
    let before = allocs();
    let b = std::hint::black_box(Box::new([0u8; 64]));
    assert!(allocs() > before, "an allocation must be counted");
    drop(b);
}

/// 10 000 `record` calls (hidden balls, teleports, wrap-around of the ring, a backwards tick)
/// and 10 000 `collect` calls allocate zero times.
#[test]
fn record_and_collect_never_allocate() {
    let mut h = TrailHistory::new();
    let mut out = vec![TrailPoint::default(); 512];
    let mut samples: [Option<TrailSample>; MAX_BALLS] = [None; MAX_BALLS];

    let before = allocs();
    let mut total = 0usize;
    let mut tick = 1u64;
    for i in 0..10_000u64 {
        tick += 1 + (i % 7);
        if i == 6000 {
            tick = 10; // replay restart: backwards tick
        }
        for (s, slot) in samples.iter_mut().enumerate() {
            let phase = (i + s as u64 * 13) % 500;
            *slot = if phase >= 480 {
                None // hidden in a mechanism
            } else {
                // Every 97th record teleports; the rest is a slow drift.
                let jump = if i % 97 == 0 { 1.5 } else { 0.0 };
                Some(TrailSample {
                    position: [0.0005 * (i % 1000) as f32 + jump, 0.1 * s as f32, 0.0135],
                    radius: 0.0135,
                    tint: [0.2, 0.4, 0.6],
                    layer: (s % 3) as u8,
                })
            };
        }
        h.record(tick, &samples);
    }
    for i in 0..10_000usize {
        let slot = i % (MAX_BALLS + 2);
        total += h.collect(slot, 50 + (i as u32 % 1100), &mut out);
    }
    let after = allocs();
    assert!(total > 0, "the histories were not empty");
    assert_eq!(
        after - before,
        0,
        "record/collect allocated {} times",
        after - before
    );
}
