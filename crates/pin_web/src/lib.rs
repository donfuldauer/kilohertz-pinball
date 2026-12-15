//! `pin_web`: the browser reference player using `pin_engine` (D43, SPEC §0, §1, §2.2; REQ-WEB-001,
//! REQ-WEB-002, REQ-WEB-003, REQ-WEB-005, REQ-WEB-006, REQ-WEB-007).
//!
//! One `wasm32-unknown-unknown` module runs the same `pin_sim`,
//! `pin_script` and `pin_assets` code as the desktop app:
//!
//! * [`loader`]: bundle bytes → [`pin_assets::Vfs`] under
//!   [`loader::WEB_ZIP_LIMITS`] (SPEC §3.5 web additions), the 32 MiB file
//!   size check before any copy, and [`loader::load_bundle`].
//! * [`engine`]: the loaded table ([`engine::Engine`], the boxed
//!   `Simulation`), the rules backend chosen from `script_entry`
//!   ([`engine::RulesBackend`]: Lua or wasmi), the panic hook and, on wasm32
//!   only, the counting global allocator and the wasm-bindgen exports.
//! * [`headless`]: headless replay, the same Rust code natively and in the
//!   module, emitting one [`headless::TickDigest`] per tick
//!   (`state_hash`, `ext_hash`, command-queue hash), plus the Lua stream
//!   check and the sandbox, probe, budget and Wasm corpora whose lines the
//!   Node parity check compares with native.
//! * `fixtures` (native only): builds the included tables' bundle zips and
//!   the replay fixtures (tests and the `pin_web_fixtures` binary).
//! * [`frame`]: the single-threaded web loop (D44; REQ-WEB-017,
//!   REQ-WEB-018, REQ-WEB-019): due 1 ms ticks per animation frame (at
//!   most 50, the rest dropped and counted), the hidden-tab pause, the 8 ms
//!   frame guard and the "rules too slow" signal, inputs placed by
//!   `event.timeStamp`, and the validated `f64` tick API.
//! * [`selftest`]: the startup self-test (REQ-WEB-009): the embedded CI
//!   fixture replay, the glam operation digests, Lua's deepest legal C
//!   recursion and the no-JIT detection.
//! * [`web`], [`input`], [`ui`]: browser lifecycle, input and presentation.
//!
//! # Features
//!
//! `lua` (vendored Lua 5.4 with KHZ 1-38) and `wasmi` (the instrumented
//! Wasm rules module run by wasmi 2.0.3), both on by default. A build with
//! neither compiles and refuses a table's rules with an error naming the
//! missing backend.
//!
//! # Unsafe code
//!
//! Denied crate-wide. The only exemptions are the wasm32 global allocator
//! (`engine::alloc`, a `GlobalAlloc` implementation) and the wasm-bindgen
//! export glue (`engine::exports` and `web`), both wasm32-only.
#![deny(unsafe_code)]

pub mod engine;
#[cfg(not(target_arch = "wasm32"))]
pub mod fixtures;
pub mod frame;
pub mod headless;
pub mod input;
pub mod loader;
pub mod selftest;
pub mod ui;
pub mod web;

pub use engine::{Engine, RulesBackend, RulesKind};
pub use frame::{FrameError, FrameLoop, FrameReport};
pub use headless::{HeadlessError, RecordingKind, TickDigest, format_digests, replay};
pub use loader::{LoadError, MAX_FILE_SIZE, WEB_ZIP_LIMITS, check_file_size, load_bundle};
pub use selftest::{Check, JitVerdict, SelfTestReport};

#[cfg(all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl")))]
mod renderer;
