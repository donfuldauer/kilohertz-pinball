//! #179 KP-085 Independent Tester tests of the web loop (frame loop, frame guard, startup self-test),
//! compiled into one test binary to keep the CI runner's disk use down (each
//! `pin_web` test binary statically links the sim, Lua and wasmi). Run it
//! with `cargo test -p pin_web --test spec_web_loop`.

mod frame;
mod frame_guard;
mod selftest;

/// The single counting allocator of this binary: the allocation tests in
/// `frame` count per thread through `pin_sim::alloc_guard`.
#[global_allocator]
static GLOBAL: pin_sim::alloc_guard::CountingAlloc = pin_sim::alloc_guard::CountingAlloc;
