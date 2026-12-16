//! Kilohertz Pinball for custom game hosts and table editors.
//!
//! Build geometry with [`cad::generate`]. Validate a captured bundle with
//! [`validate_snapshot`] before starting play. The host owns time, input
//! collection and presentation. Advance [`Simulation`] through [`SimStep`]
//! and consume the snapshot and per-tick outputs before the next tick.
//!
//! Default builds include native Lua and Wasmtime. Disable defaults for
//! CAD or custom rules factories. Enable `lua` and/or `wasmi` for the
//! portable runner (including wasm32).
#![forbid(unsafe_code)]

pub use pin_assets as assets;
pub use pin_core as core;
pub use pin_core::{FrameStateSnapshot, InputEvent, LayoutManifest, SimStep, TableManifest};
pub use pin_input as input;
pub use pin_physics as physics;
pub use pin_script as script;
pub use pin_sim as sim;
pub use pin_sim::cli::SIM_THREAD_STACK_BYTES;
pub use pin_sim::load::BundleSnapshot;
pub use pin_sim::{SimConfig, SimError, Simulation};
pub use pin_tablegen as cad;

mod action;
pub use action::{ActionCap, ActionLed};
pub mod portable;
mod validation;
#[cfg(feature = "native-backends")]
pub use validation::load_checked;
#[cfg(not(target_arch = "wasm32"))]
pub use validation::validate_table;
pub use validation::{ValidatedTable, validate_snapshot};
