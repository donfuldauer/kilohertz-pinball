//! `pin_tablegen`: Procedural table generator: layout.toml to .glb, clearance checks, backbox.
//!
//! Module directories are pre-stubbed by Subphase 1.1 (PLAN.md §2.1, D3); each
//! module names the subphase that owns it.
//!
//! [`layout`] (Subphase 4.3) turns a declarative `layout.toml` and a base
//! `table.toml` into a bundle's `playfield.glb` and merged `table.toml`; the
//! `pin_tablegen` binary is its command line
//! (`pin_tablegen <layout.toml> --table <table.toml> --out <bundle_dir>`).
//! Authoring rules: `docs/AUTHORING.md`.
//! [`cabinet`] (KP-029) turns a resolved `cabinet.toml` geometry into `cabinet.glb`.
//! [`parts`] (KP-024) is the parts kit: visual meshes generated from the colliders'
//! parameters and the REQ-VIS-001 / REQ-VIS-006 bundle validator rules.

pub mod backbox;
pub mod cabinet;
pub mod clearance;
#[path = "cad.rs"]
pub mod interchange;
pub mod layout;
pub mod parts;

pub use layout::{
    GenError, GeneratedTable, LOCK_FILE, PLAYFIELD_ART_FILE, generate, generate_with_art,
    write_bundle,
};
