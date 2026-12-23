//! A ramp too detailed for the glb is refused before its mesh is built.
//! One test only: the allocation counters are process-wide.

mod support;

use pin_core::schema::LayoutManifest;
use pin_core::schema::layout::{Playfield, Ramp};
use pin_core::schema::table::{SplineDef, SplineKind};
use pin_tablegen::layout::generate;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use support::apex_base;

/// The system allocator, recording the live and peak byte counts.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is forwarded unchanged to `System`.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(live, Relaxed);
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        // SAFETY: `p` came from `System.alloc` with layout `l`.
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn a_rolling_ramp_over_the_glb_budget_is_refused_before_it_is_built() {
    let points = 400;
    let mut base = apex_base();
    base.splines = vec![SplineDef {
        id: "w".into(),
        kind: SplineKind::Wireform,
        layer: 2,
        gauge: Some(19.0),
        points: (0..points)
            .map(|i| [100.0, 20.0 + 2.5 * i as f32, 40.0])
            .collect(),
        roll_deg: Some(
            (0..points)
                .map(|i| if i % 2 == 0 { 0.0 } else { 90_000.0 })
                .collect(),
        ),
    }];
    let layout = LayoutManifest {
        schema_version: 1,
        playfield: Playfield {
            width: 514.0,
            length: 1070.0,
            wall_height: 28.0,
        },
        walls: vec![],
        posts: vec![],
        lanes: vec![],
        ramps: vec![Ramp {
            spline: "w".into(),
            entry_width: 40.0,
        }],
        decks: vec![],
        inserts: vec![],
    };
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    let e = generate(&layout, &base).unwrap_err();
    let peak = PEAK.load(Relaxed) - before;
    assert_eq!(e.element, "ramps[0]", "{e}");
    assert!(e.message.contains("a playfield.glb may have"), "{e}");
    assert!(peak < 32 << 20, "peak {} MiB", peak >> 20);
}
