//! `pin_app`: Kilohertz Pinball desktop reference player (library half).
//!
//! The modules live in a library target so integration tests (SDL headless
//! tests in `tests/`) can use them; `main.rs` is a thin binary on top
//! (Subphase 1.3 decision, see DECISIONS.md). Module directories were
//! pre-stubbed by Subphase 1.1 (PLAN.md §2.1, D3); each module names the
//! subphase that owns it.

#[cfg(not(target_arch = "wasm32"))]
pub mod dof;
pub mod mechanical_audio;
#[cfg(not(target_arch = "wasm32"))]
pub mod orchestrator;
#[cfg(not(target_arch = "wasm32"))]
pub mod platform;
#[cfg(not(target_arch = "wasm32"))]
pub mod profiler;
pub mod scene_audio;
#[cfg(not(target_arch = "wasm32"))]
pub mod ui;

/// The desktop table presentation modules without the native event loop.
#[cfg(target_arch = "wasm32")]
pub mod orchestrator {
    pub mod hud;
    pub mod table;
    pub mod view;
}
