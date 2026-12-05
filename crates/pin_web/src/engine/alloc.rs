//! The module's global allocator (wasm32 only; D5, R4, REQ-WEB-003).
//!
//! [`HeapStatsAlloc`] forwards every call to `pin_sim`'s
//! [`CountingAlloc`] (so the allocation guard and its exempt scopes work
//! inside the module exactly as in a native test binary) and keeps heap
//! statistics: live bytes, peak live bytes and the number of allocations.
//! Native builds do not install it: a native test binary installs
//! `CountingAlloc` itself.
//!
//! **Unsafe code:** implementing `GlobalAlloc` is `unsafe` by definition;
//! this file and the wasm-bindgen glue are the crate's only exemptions
//! from `deny(unsafe_code)`. Every method forwards its arguments
//! unchanged and only adds relaxed atomic counter updates, which neither
//! allocate nor unwind.
#![allow(unsafe_code)]

use pin_sim::alloc_guard::CountingAlloc;
use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicU64, Ordering};

static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);

/// The counting allocator with heap statistics (see the module docs).
#[derive(Copy, Clone, Debug, Default)]
pub struct HeapStatsAlloc;

/// Heap statistics since the module started.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct HeapStats {
    /// Bytes currently allocated.
    pub live_bytes: u64,
    /// Most bytes allocated at once.
    pub peak_bytes: u64,
    /// Allocations and reallocations made.
    pub allocs: u64,
}

/// The current [`HeapStats`].
#[must_use]
pub fn heap_stats() -> HeapStats {
    HeapStats {
        live_bytes: LIVE.load(Ordering::Relaxed),
        peak_bytes: PEAK.load(Ordering::Relaxed),
        allocs: ALLOCS.load(Ordering::Relaxed),
    }
}

fn grew(by: u64) {
    let now = LIVE.fetch_add(by, Ordering::Relaxed) + by;
    PEAK.fetch_max(now, Ordering::Relaxed);
    ALLOCS.fetch_add(1, Ordering::Relaxed);
}

fn shrank(by: u64) {
    LIVE.fetch_sub(by, Ordering::Relaxed);
}

// SAFETY: every method forwards to `CountingAlloc` (itself a forwarder to
// the system allocator) with the same arguments and returns its result;
// the statistics are updated only after a successful call.
unsafe impl GlobalAlloc for HeapStatsAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `alloc`'s contract.
        let p = unsafe { CountingAlloc.alloc(layout) };
        if !p.is_null() {
            grew(layout.size() as u64);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        let p = unsafe { CountingAlloc.alloc_zeroed(layout) };
        if !p.is_null() {
            grew(layout.size() as u64);
        }
        p
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded unchanged.
        let p = unsafe { CountingAlloc.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            shrank(layout.size() as u64);
            grew(new_size as u64);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged.
        unsafe { CountingAlloc.dealloc(ptr, layout) };
        shrank(layout.size() as u64);
    }
}

/// The module's one global allocator.
#[global_allocator]
static GLOBAL: HeapStatsAlloc = HeapStatsAlloc;
