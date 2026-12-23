//! `pin_core`: every cross-crate contract of Kilohertz Pinball.
//!
//! * [`ids`]: interned `u16` identifiers (no `String` crosses into the sim thread).
//! * [`units`]: mm/g/deg ⇄ SI conversion helpers.
//! * [`triple_buffer`]: lock-free, allocation-free sim → render snapshot hand-off.
//! * [`snapshot`]: fixed-capacity [`FrameStateSnapshot`].
//! * [`profiles`]: data-driven [`BallProfile`]s and the seven built-ins.
//! * [`flipper`]: runtime flipper contract.
//! * [`fmath`]: portable `min`/`max` with target-independent bits (CR-010).
//! * [`session`]: game-start settings and published session state.
//! * [`script`]: scripting contract.
//! * [`input`]: input events, cabinet inputs and haptics events.
//! * [`materials`]: material pairs (restitution and friction).
//! * [`schema`]: on-disk TOML schemas; part styles, the material
//!   library and the table theme in [`schema::parts`].
//! * [`sim`]: the 1 kHz [`SimStep`] contract the orchestrator drives (CR-002).
//! * [`telemetry`]: UDP telemetry protocol v1.
//!
//! Changes after Subphase 1.1 go through `contracts/CHANGE_REQUESTS.md`.

pub mod flipper;
pub mod fmath;
pub mod haptics;
pub mod ids;
pub mod input;
pub mod materials;
pub mod profiles;
pub mod schema;
pub mod script;
pub mod session;
pub mod sim;
pub mod snapshot;
pub mod spsc;
pub mod telemetry;
pub mod triple_buffer;
pub mod units;

pub use flipper::{FlipperConfig, FlipperShape, FlipperStagingMode};
pub use ids::{
    CoilId, DispenserId, DiverterId, FlipperId, LampId, MagnetId, PersistKey, ProfileId, SceneId,
    SoundId, SwitchId,
};
pub use input::{CabinetAxis, CabinetInput, HapticsTelemetryEvent, InputEvent, InputEventKind};
pub use materials::{Material, MaterialPair};
pub use profiles::{BallProfile, builtin_profile};
pub use schema::{BackglassManifest, LayoutManifest, PhysicsDefaults, SchemaError, TableManifest};
pub use script::{
    HostCommandQueue, HostCtx, HostView, ScriptError, SwitchEdge, TableScriptBackend,
};
pub use session::{SessionSettings, SessionState};
pub use sim::{MAX_CATCH_UP_TICKS, SimStep, TICK_NS};
pub use snapshot::FrameStateSnapshot;
pub use triple_buffer::{TripleBuffer, TripleReader, TripleWriter};

/// Fixed-capacity vector used by the scripting contract (re-exported for dependants).
pub use arrayvec::ArrayVec;
/// Seeding and drawing traits for [`Pcg32`] (re-exported so dependants need no extra pin).
pub use rand_core::{Rng, SeedableRng};
/// The sim-owned, seeded random generator handed to scripts.
pub use rand_pcg::Pcg32;
