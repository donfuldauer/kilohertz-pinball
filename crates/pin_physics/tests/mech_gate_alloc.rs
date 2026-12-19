//! The passive one-way gate on the tick path: a tick with balls passing,
//! blocked and resting against two gates never allocates (counting global
//! allocator, per thread), and the scene ends in bit-identical state over
//! 10 runs.

#[path = "mech_util.rs"]
mod util;

use pin_core::ids::SwitchId;
use pin_core::schema::table::MechKind;
use pin_physics::mech::MechSpec;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use util::*;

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
    ALLOCS.with(Cell::get)
}

/// Two gates (one passing up the table, one down) and four balls.
fn scene() -> Table {
    let gate = |x: f32, angle: f32, sw: u16| {
        let mut s = MechSpec::new(MechKind::Gate, v(x, 0.0, 0.0)).with_switch(SwitchId(sw));
        s.params.angle_deg = Some(angle);
        s.params.radius = Some(30.0);
        s
    };
    let mut t = Table::new(&[gate(-0.1, 90.0, 1), gate(0.1, 270.0, 2)], world(&[]), 6.5);
    t.ball(-0.1, -0.05, v(0.0, 1.6, 0.0));
    t.ball(0.1, -0.05, v(0.0, 1.2, 0.0));
    t.ball(-0.1, 0.08, v(0.0, -0.5, 0.0));
    t.ball(0.1, 0.1, v(0.0, 0.0, 0.0));
    t
}

fn state_bits(t: &Table) -> Vec<u32> {
    let mut out = Vec::new();
    for (h, b) in t.solver.balls() {
        out.push(u32::from(h.0));
        for x in b
            .position
            .to_array()
            .into_iter()
            .chain(b.velocity.to_array())
            .chain(b.angular_velocity.to_array())
        {
            out.push(x.to_bits());
        }
    }
    for i in 0..t.mechs.len() {
        let (a, w) = t.mechs.gate_state(i).expect("gate");
        out.extend([
            a.to_bits(),
            w.to_bits(),
            u32::from(t.mechs.mech_switch_closed(i)),
        ]);
    }
    out
}

#[test]
fn counter_detects_allocation() {
    let before = allocs();
    let v = black_box(vec![1u8; 64]);
    assert!(allocs() > before);
    drop(v);
}

#[test]
fn gate_tick_does_not_allocate() {
    let mut t = scene();
    let mut opened = [false; 2];
    for i in 0..3000u32 {
        let before = allocs();
        t.tick();
        assert_eq!(allocs(), before, "tick {i} allocated");
        for (g, o) in opened.iter_mut().enumerate() {
            *o |= t.mechs.mech_switch_closed(g);
        }
    }
    assert_eq!(opened, [true, true], "both gates were swung");
}

#[test]
fn gate_scene_is_bit_identical_over_ten_runs() {
    let run = || {
        let mut t = scene();
        for _ in 0..3000 {
            t.tick();
        }
        state_bits(&t)
    };
    let first = run();
    for _ in 0..9 {
        assert_eq!(run(), first);
    }
}
