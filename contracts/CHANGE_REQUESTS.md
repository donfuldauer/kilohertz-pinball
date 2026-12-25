# Contract Change Requests

`pin_core` holds every cross-crate contract. Only
Subphase 1.1 wrote it freely. From then on, a change to anything in
`crates/pin_core/`, `physics_defaults.toml` or the fixtures in
`crates/pin_core/fixtures/` goes through this file (`docs/PROCESS.md` R2).

## Protocol

1. **Request.** The agent that needs the change appends a request below, using
   the template. One request per logical change.
2. **Classify.** The request says whether the change is **additive** or
   **breaking** (definitions below). If unsure, call it breaking.
3. **Separate PR.** The change is made in its own `pin_core`-only PR
   (prefix `[cr NNN]`), never mixed with the requesting subphase's own work.
   The PR updates `pin_core` tests and, if the on-disk schema changes, the
   fixtures and the schema documentation the request names (`docs/AUTHORING.md`,
   `docs/PARTS.md`, `docs/TELEMETRY_PROTOCOL.md`).
4. **Merge timing.**
   - Additive changes merge **immediately**, once `cargo test --workspace`,
     `cargo clippy --workspace --all-targets -- -D warnings` and
     `cargo fmt --check` pass.
   - Breaking changes merge **only between phases** (after the current phase's
     gate is recorded, before the next phase's first work
     unit starts), so no in-flight work unit has its contract changed
     underneath it. Every crate that uses the changed item is fixed in
     the same PR.
5. **Record.** The merger sets the request's status to `merged (<commit>)` or
   `rejected (<reason>)`, and logs any interpretation.
6. **Never wait.** While a request is pending, the requesting agent continues
   with a local workaround that does not edit `pin_core` (`docs/PROCESS.md` R8).

## Additive vs breaking

**Additive** (existing code and existing data files keep compiling and parsing
unchanged):
- a new type, function, method, constant, module or trait with a default method;
- a new `Option`/`#[serde(default)]` field on an on-disk schema type, or a new
  optional TOML section;
- a new enum variant on an on-disk enum that is only parsed (e.g. a new
  `SwitchKind`), as long as no exhaustive `match` outside `pin_core` breaks;
- a new built-in ball profile or material pair.

**Breaking** (anything else), for example:
- renaming or removing any public item, field, variant or TOML key;
- changing a field's type, units or meaning; changing a capacity
  (`MAX_BALLS`, `ArrayVec` sizes, ...);
- adding a public field to a struct that dependants construct with a literal
  (`FrameStateSnapshot`, `HostView`, `FlipperConfig`, `BallProfile`,
  `HostCommandQueue`, ...), or a variant to an enum that dependants `match`
  (`FlipperShape`, `FlipperStagingMode`, `InputEventKind`, `TelemetryKind`, ...);
- a new trait method without a default;
- making an existing TOML key required, or changing `schema_version`;
- any change to the telemetry wire format (`docs/TELEMETRY_PROTOCOL.md`), which also needs a
  `VERSION` bump.

## Template

```markdown
### CR-NNN: <short title>
- **Requested by:** Subphase <id> (<role>)
- **Status:** open | merged (<commit>) | rejected (<reason>)
- **Kind:** additive | breaking
- **Items:** <paths/items in pin_core, TOML keys, fixtures>
- **Change:** <exact signatures / TOML keys before → after>
- **Why:** <what the subphase cannot do without it>
- **Affected crates:** <list; "none" for additive>
- **Workaround meanwhile:** <what the requester does until it merges>
```

## Requests


### CR-001: `pin_core::spsc` bounded lock-free SPSC ring
- **Requested by:** Subphase 1.3 (Implementer)
- **Status:** merged (landed across wave-2 WIP snapshots cf246e2…e999444; approved in 1.3 review)
- **Kind:** additive
- **Items:** new file `crates/pin_core/src/spsc.rs`, new line `pub mod spsc;` in `crates/pin_core/src/lib.rs`; new tests `crates/pin_core/tests/spsc_stress.rs`, `crates/pin_core/tests/spsc_alloc.rs`.
- **Change:** new module, nothing existing changes:
  `pub fn channel<T: Copy + Send>(capacity: usize) -> (SpscProducer<T>, SpscConsumer<T>)` (panics if `capacity == 0`);
  `SpscProducer::{push(&mut self, T) -> Result<(), T>, len, is_empty, is_full, capacity}`;
  `SpscConsumer::{pop(&mut self) -> Option<T>, peek(&mut self) -> Option<T>, len, is_empty, capacity}`.
  Exact capacity (not rounded), FIFO, both ends `Send`; push/pop are wait-free, lock-free and allocation-free (only `channel` allocates).
- **Why:** the thread model: the main thread forwards timestamped `InputEvent`s to the sim thread (pin_app → pin_sim) and window events to the render thread (pin_app → pin_render) through SPSC rings; the ring type crosses crates, so it belongs in pin_core (Orchestrator Wave 2 decision "1.3 SPSC ring in pin_core").
- **Affected crates:** none (additive).
- **Workaround meanwhile:** none needed; the additive change is made in the new file as the brief allows.

### CR-002: `pin_core::sim` — the `SimStep` contract
- **Requested by:** Subphase 1.4 (Implementer)
- **Status:** merged (landed in Wave 3 WIP snapshots; approved with Subphase 1.4, see `[sp 1.4]` commit). Could not be a separate pin_core-only commit because the shared-tree WIP snapshots already carried it (as CR-001 in Wave 2).
- **Kind:** additive
- **Items:** new file `crates/pin_core/src/sim.rs` (with unit tests); in `crates/pin_core/src/lib.rs` one line `pub mod sim;`, one re-export line `pub use sim::{MAX_CATCH_UP_TICKS, SimStep, TICK_NS};` and one module-list doc line.
- **Change:** new module, nothing existing changes:
  `pub trait SimStep: Send { fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot); }`
  (tick is 1-based; `inputs` = events with timestamp ≤ end of the tick, in arrival order; the impl writes the whole snapshot and sets `out.tick = tick`);
  `pub const TICK_NS: u64 = 1_000_000;` `pub const MAX_CATCH_UP_TICKS: u32 = 8;`
  plus `impl<S: SimStep + ?Sized> SimStep for Box<S>` (so `Box<dyn SimStep>` is a `SimStep`) and the helper `pub const fn tick_end_ns(epoch_ns: u64, tick: u64) -> u64` (saturating `epoch_ns + tick·TICK_NS`).
- **Why:** the thread orchestrator (`pin_app`, 1.4) drives the sim through a trait object that `pin_sim` (2.5/6.0) implements, so the trait crosses crates (Orchestrator "Wave 3 brief decisions").
- **Affected crates:** none (additive).
- **Workaround meanwhile:** none needed; the additive change is made in the new file as the brief allows.

### CR-003: `pin_core::haptics` — rich haptic event type
- **Requested by:** Subphase 3.4 (Implementer)
- **Status:** merged (with Subphase 3.4, review round 2 pass; additive, verified by the Reviewer)
- **Kind:** additive
- **Items:** new file `crates/pin_core/src/haptics.rs`, new line `pub mod haptics;` in `crates/pin_core/src/lib.rs`.
- **Change:** new module, nothing existing changes (`HapticsTelemetryEvent` and its `to_telemetry_entry` stay as they are):
  `#[non_exhaustive] pub enum HapticKind { CoilFire { coil: CoilId }, EosHit { flipper: FlipperId }, Bumper { mech: u16 }, BallDrop { ball: u16, position_mm: [f32; 3] }, BallRoll { ball: u16, position_mm: [f32; 3], mass_kg: f32, speed_m_s: f32 }, Impulse { source: u16 } }` (`Copy`, `PartialEq`, `Debug`);
  `pub struct HapticEvent { pub tick: u64, pub kind: HapticKind, pub strength: f32 }` (`Copy`) with `new`, `source() -> u16`, `is_impulse() -> bool`, `position_mm() -> Option<[f32; 3]>`, `to_telemetry_event() -> Option<HapticsTelemetryEvent>`;
  `impl From<HapticsTelemetryEvent> for HapticEvent` (→ `HapticKind::Impulse`);
  source-id constants `SOURCE_CLASS_SHIFT`, `SOURCE_INDEX_MASK`, `SOURCE_CLASS_{COIL,EOS,BUMPER,BALL_DROP,BALL_ROLL}` and `pub const fn class_source(class: u16, index: u16) -> u16`.
- **Why:** deliverable 1 of 3.4 (haptics bus) needs coil fire, EOS hit, bumper, ball drop and ball roll (position, mass, speed) events; the existing event has only `(tick, source, strength)`. Lives in `pin_core` because the producer is the sim (`pin_sim`/`pin_physics`) and the consumers are `pin_input` (rumble), `pin_audio` (SSF, telemetry).
- **Affected crates:** none (additive; `HapticKind` is `#[non_exhaustive]`, so later kinds stay additive too).
- **Workaround meanwhile:** none needed; the brief allows the additive change in the new file.

### CR-004: kind-specific `[[mechs]]` parameters and a `[mechs]` section of `physics_defaults.toml`
- **Requested by:** Subphase 2.4 (Implementer); closes 1.1 review N7
- **Status:** merged (with Subphase 2.4, review round 2 pass; additive incl. the spinner `friction` extension, verified by the Reviewer)
- **Kind:** additive
- **Items:** `crates/pin_core/src/schema/table.rs` (`MechDef`, new `MechParams`), `crates/pin_core/src/schema/physics.rs` (new `MechDefaults` and per-kind default structs, new field `PhysicsDefaults::mechs`), `crates/pin_core/src/schema/mod.rs` and `crates/pin_core/src/lib.rs` (re-exports), `physics_defaults.toml` (new `[mechs.*]` tables).
- **Change:**
  - `MechDef` gains 19 optional fields, all `#[serde(default, skip_serializing_if = "Option::is_none")]`, in table units (lengths mm without a suffix, angles degrees, masses g, other quantities SI with the unit in the key, as `FlipperDef` does): `angle_deg`, `layer: u8`, `radius`, `length`, `height`, `thickness`, `kick_speed_m_s`, `kick_reach`, `mass_g`, `force_n`, `stroke`, `spring_k_n_m`, `threshold_speed_m_s`, `inertia_kg_m2`, `damping_per_s`, `eject_speed_m_s`, `exit_layer: u8`, `exit_offset: [f32; 3]`, `auto_pull`. Each kind reads the subset documented on the field; the others are ignored. New `MechDef::params(&self) -> MechParams`.
  - New `pub struct MechParams` (`Copy`, `Default`, all the same `Option` fields, table units): the per-mech overrides detached from the names, so `pin_physics` can take them without the string fields.
  - New `pub struct MechDefaults { bumper: BumperDefaults, sling: KickerDefaults, kickback: KickerDefaults, drop_target: DropTargetDefaults, spinner: SpinnerDefaults, vuk: VukDefaults, plunger: PlungerDefaults, tilt_bob: TiltBobDefaults }` (all SI, `deny_unknown_fields`), and `PhysicsDefaults::mechs: MechDefaults` with `#[serde(default)]`; `MechDefaults::default()` equals the shipped `[mechs]` section (unit-tested), so a `physics_defaults.toml` without `[mechs]` still parses.
  - Fix round 1 of 2.4 (still additive): `SpinnerDefaults::friction` (pivot friction, rad/s², `#[serde(default)]` = 60, key `friction` in `[mechs.spinner]`); sling defaults force 60 N, stroke 12 mm; drop-target rise speed 0.5 m/s.
  - `physics_defaults.toml`: new `[mechs.bumper]`, `[mechs.sling]`, `[mechs.kickback]`, `[mechs.drop_target]`, `[mechs.spinner]`, `[mechs.vuk]`, `[mechs.plunger]`, `[mechs.tilt_bob]` tables.
- **Why:** the `table.toml` schema says "kind-specific parameters default from physics_defaults.toml", but neither `MechDef` nor `PhysicsDefaults` had any such parameter (1.1 review N7). Subphase 2.4 needs per-mech geometry, coil force, spring, threshold and damping values with table overrides, so exit speeds come from parameters.
- **Affected crates:** none (additive: no `MechDef`/`PhysicsDefaults` struct literal exists outside `pin_core`; the new TOML keys are optional).
- **Workaround meanwhile:** none needed; the brief allows the additive change.

### CR-005: optional `area` of a `[balls] restrict` entry
- **Requested by:** Subphase 2.8 (Implementer)
- **Status:** merged (64ec5f9, PR #4, the Wave 0-5.2 stack merge that first carries `BallRestriction::area` in main; it landed in the working tree with Subphase 2.8 and could not be a separate pin_core-only commit; additive, confirmed by the 2.8 Reviewer)
- **Kind:** additive
- **Items:** `crates/pin_core/src/schema/table.rs` (`BallRestriction`), TOML key `balls.restrict[*].area`.
- **Change:** `BallRestriction` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub area: Vec<[f32; 2]>` — a plan-view polygon in mm (≥ 3 points, even-odd rule) the ball centre stays inside on the listed layers; empty / omitted = the whole layer (the old meaning). Existing TOML parses and serialises unchanged.
- **Why:** Subphase 2.8 verification 2 accepts the XL ball once "restricted to the main deck's open area". The main deck is one collision layer (layer 0) that also runs under the upper deck, so a layer list alone cannot keep the XL ball out from under a 65 mm deck; the clearance validator (`pin_tablegen::clearance`) needs the area to know where the ball may be.
- **Affected crates:** none (no `BallRestriction` struct literal exists outside `pin_core`; the key is optional).
- **Workaround meanwhile:** none needed; the additive change is made in the working tree.

### CR-006: steel–acrylic material pair (playfield glass)
- **Requested by:** Wave 6 work item a1-glass (task executor)
- **Status:** merged (1594b87, via merge 5afae2e, PR #24; additive)
- **Kind:** additive
- **Items:** `physics_defaults.toml` (one new `[[material_pairs]]` row); tests in `crates/pin_core/src/schema/physics.rs` (pair count 9 → 10, new `steel_acrylic_pair_is_symmetric`).
- **Change:** new row `materials = ["steel", "acrylic"]`, `restitution = 0.45`, `friction = 0.15` (provisional glass/acrylic values, engineering starting points). No Rust type, field or key changes; the file still parses with `deny_unknown_fields` and passes duplicate-pair detection.
- **Why:** a1-glass adds a static playfield glass (`Material::Acrylic`) over the table in `pin_sim`, so balls launched upward (the drop-target reset launch, Gate A1 EscapedBall) bounce back instead of leaving the escape box. Without a pair the contact would use the ball profile's fallback restitution (0.65 for steel) and friction 0.2.
- **Affected crates:** none (data only). Behaviour note: acrylic table colliders (e.g. the grey-box upper deck) now also use this pair for steel balls instead of the fallback; no committed replay or autoplay fixture uses acrylic.
- **Workaround meanwhile:** none.

### CR-007: optional `glass.toml` (`GlassManifest`)
- **Requested by:** Wave 6 work item a1-glass-height (task executor)
- **Status:** merged (d21ba7d, via merge d639eb1, PR #26; additive. The withdrawn first version 3062450 `Playfield.glass_height` reached main through the second parent 0f1b0af of d639eb1; d21ba7d removes its lines and it is not in the final contract)
- **Kind:** additive
- **Items:** new module `crates/pin_core/src/schema/glass.rs` with `GlassManifest { schema_version: u32, height: f32 }` and `pub const GLASS_FILE: &str = "glass.toml"`, re-exported from `pin_core::schema`; tests in `crates/pin_core/tests/glass_manifest.rs` and in `glass.rs`; the `glass.toml` schema documents the file.
- **Change:** a new optional bundle file `glass.toml` (`schema_version = 1`, `height` in mm: the height of the glass underside above the playfield surface). Absent: the simulator derives the glass from the table geometry (max z + 50 mm, unchanged behaviour). Present: `height` must be finite and > 0 (checked on parse and serialise); the simulator additionally requires it to be at least the geometry's maximum z. No existing type, field or file changes.
- **Why:** the 50 mm margin between the geometry's max z and the glass underside can never be sealed by any wall; the grey-box needs a table-set glass height so Gate A1 has zero EscapedBall.
- **Affected crates:** `pin_sim` reads it (new code only). None break: no existing struct changes.
- **Withdrawn first version:** an earlier revision added `Playfield.glass_height` (`Option<f32>`). It was withdrawn because adding a public field is breaking under the protocol (struct literals in `pin_tablegen`), and breaking changes merge only between waves.
- **Workaround meanwhile:** none.

### CR-008: HostCommandQueue doc: cleared at the start of the next script step
- **Requested by:** work item w8f-q4 (task executor)
- **Status:** merged (8f4c545 and d6c3aff, via merge f845d5f, PR #69; additive, docs only)
- **Kind:** additive
- **Items:** `crates/pin_core/src/script.rs` doc comments of the module and of `HostCommandQueue`
- **Change:** wording only, no type, field, signature or behaviour changes. Module doc: the sim applies the queue in tick step 3 and clears it at the start of the next script step (readable until then through `Simulation::last_commands()`). `HostCommandQueue` doc: commands issued by every callback in one script step (switch-edge callbacks, then `on_tick`, sharing the queue; `on_init`'s commands after load); applied in tick step 3, cleared at the start of the next script step, so after a tick the queue still holds the commands from all of that tick's callbacks (`Simulation::last_commands()`); capacities fixed.
- **Why:** PR #67 made the sim clear the queue at the start of the next script step and added `Simulation::last_commands()`, so the old text ("applied in tick step 3 and then cleared") is wrong.
- **Affected crates:** none
- **Workaround meanwhile:** none

### CR-009: pin_core clippy ban on std transcendentals
- **Requested by:** work item w8g-e (task executor); split out of PR #72 after review (contract protocol step 3)
- **Status:** merged (8050c3b, via merge 2f2c3c6, PR #74; additive, lint configuration only)
- **Kind:** additive
- **Items:** new file `crates/pin_core/clippy.toml` (crate-local `disallowed-methods` list, identical to `crates/pin_assets/clippy.toml` apart from the header comment)
- **Change:** lint configuration only; no type, field, signature, behaviour or on-disk schema change. Clippy now rejects std `f32`/`f64` transcendental methods in pin_core (0 call sites today), so future pin_core code must use `libm` (determinism rule).
- **Why:** decision w8g-e scoped the ban to every crate whose numbers reach sim state, replays or bundled assets; pin_core holds the shared contract maths. PR #72 added the other six crates; pin_core's file must come through this protocol.
- **Affected crates:** none (pin_core has no std transcendental call; no API change)
- **Workaround meanwhile:** none

### CR-010: `pin_core::fmath` portable `min`/`max`
- **Requested by:** work item #159 / KP-065 (task executor)
- **Status:** merged (7e1ddbf, via merge c20bbea, PR #189; additive. It landed under the [#159] work-item prefix instead of a separate [cr 010] commit: the commit changes only pin_core and this file, no sim crate adopts it in that commit, and the sim crates adopt `pin_core::fmath` in later commits)
- **Kind:** additive
- **Items:** new module `crates/pin_core/src/fmath.rs`, one `pub mod fmath;` line in `crates/pin_core/src/lib.rs` (plus a doc bullet), unit and property tests.
- **Change:** `min_f32`, `max_f32`, `min_f64`, `max_f64` (`(a, b)` in the order of `a.min(b)`), implemented with plain comparisons only, so the bits are identical on x86_64, aarch64 and wasm32 and equal std on x86_64. Rules: a tie, including +0 against -0 in either order, returns the second operand `b`; a NaN operand yields the other operand; both NaN returns the FIRST operand `a`, bits unchanged (no quieting). Measured std on x86_64 (rustc 1.97.0; debug, release and `target-cpu=native` agree), f32 bits, f64 analogous: min/max(+0,-0) = `80000000`; min/max(-0,+0) = `00000000`; (NaN, 1.0) and (1.0, NaN) for NaN payloads `7fc00000`, `7fa00001` (signalling), `ffc00000`, `7fc00005`, `ffa00002` = `3f800000` for both; (NaN_a, NaN_b) over those payloads = bits of NaN_a for both min and max (the brief assumed the second operand; the measurement shows the first, so the measurement was followed).
- **Why:** spike S7 §3: std `min`/`max` lower per ISA (`minss`/`maxss` vs `fminnm`/`fmaxnm`), so `max(+0,-0)` is `+0` on aarch64 and `-0` on x86_64; needs exact cross-target hashes.
- **Affected crates:** none (new code only; W03 adopts it in the sim crates later).
- **Workaround meanwhile:** none

### CR-011: Lamp scene positions and the `dynamic_meshes` slot convention
- **Requested by:** work item #88 / KP-008 (task executor)
- **Status:** merged (88cd024, via merge e3f01d3, PR #202; additive)
- **Kind:** additive
- **Items:** `LampDef::position`, `LampDef::radius` (`crates/pin_core/src/schema/table.rs`); TOML keys `lamps[*].position` and `lamps[*].radius`; documentation of the `FrameStateSnapshot::dynamic_meshes` / `dynamic_mesh_count` / `MeshTransform` slot convention and the new constant `snapshot::NEWTON_SWING_RANGE_RAD` (`crates/pin_core/src/snapshot.rs`); the `table.toml` schema.
- **Change:** `LampDef` gains `pub position: Option<[f32; 3]>` (mm, playfield coordinates) and `pub radius: Option<f32>` (mm, flashers only), both `#[serde(default, skip_serializing_if = "Option::is_none")]`; existing fields, keys and order unchanged, `deny_unknown_fields` unchanged, no new validation. Convention: `dynamic_meshes[i]` is the world transform (SI, quaternion `[x, y, z, w]`) of the moving part of the i-th `[[mechs]]` entry, one slot per mech, at most 64 published; per-kind meaning and the Newton cradle swing range (±π/2 rad) documented. `FrameStateSnapshot` layout, size (4000 bytes) and capacities unchanged.
- **Why:** the 3D scene needs to bind snapshot slots to mechs and to place GI bulbs, inserts and flashers without a breaking snapshot change.
- **Affected crates:** none (additive). `grep -rn "LampDef {" crates tests` finds only the definition in pin_core (no struct literal elsewhere).
- **Workaround meanwhile:** none

### CR-012: cabinet.toml schema, presets and playfield attitude
- **Requested by:** work item #89 / KP-009 (task executor)
- **Status:** merged (7533378, via merge 2ea3bba, PR #207; additive)
- **Kind:** additive
- **Items:** new module `crates/pin_core/src/schema/cabinet.rs` (`CabinetManifest`, the `*Override` partial types, `CabinetGeometry` and its section types, `Legs`, enums, `Grille`, `Attitude`, `TableEnvelope`, `playfield_attitude`, `preset_ids`, `rad_to_deg`, `deg_to_rad`, constants `CABINET_FILE`, `CABINET_PRESETS_TOML`, `DEFAULT_PRESET`, `MAX_GRILLES`, `MAX_ART_ENTRIES`, `MOUNT_ANGLE_LIMIT_DEG`, `PITCH_AGREEMENT_DEG`, `PITCH_ROUNDING_SLACK_DEG`); new data file `crates/pin_core/data/cabinet_presets.toml`; `crates/pin_core/src/schema/mod.rs` gains `pub mod cabinet;` and `pub use cabinet::{Attitude, CABINET_FILE, CabinetGeometry, CabinetManifest, TableEnvelope, playfield_attitude};`; the `cabinet.toml` schema; `libm.workspace = true` in `crates/pin_core/Cargo.toml` (workspace pin `=0.2.16`, Cargo.lock updated); tests `crates/pin_core/tests/kp009_cabinet.rs`, `kp009_attitude_alloc.rs`, fixture `crates/pin_core/tests/fixtures/cabinet.toml`.
- **Change:** a new optional bundle file `cabinet.toml` (`schema_version = 1`, `preset = "<id>"`, per-field overrides in mm and degrees, unknown keys rejected) with three presets. `CabinetManifest::resolve() -> Result<CabinetGeometry, SchemaError>`; `CabinetGeometry::{preset, default_preset, check_consistency, validate(&TableEnvelope), body_bottom_height_mm, floor_height_mm, lockdown_bar_top_height_mm, backbox_top_height_mm}`; `pub fn playfield_attitude(&CabinetGeometry) -> Attitude { pitch_rad: f64, roll_rad: f64 }` (pure, libm, no allocation). No existing type, field, file or behaviour changes; `table.toml` `meta.pitch_deg` stays required; the simulation does not read the attitude.
- **Why:** the cabinet and the playfield's tilt come from data.
- **Affected crates:** none (new code only; KP-010, KP-032 and the generator use it later).
- **Workaround meanwhile:** none

### CR-013: Part styles, material library, table theme and part placement
- **Requested by:** work item #90 / KP-010 (task executor)
- **Status:** pending (merges with the PR for #90)
- **Kind:** additive
- **Items:** new module `crates/pin_core/src/schema/parts.rs` (`MaterialDef`, `ResolvedMaterial`, `PartKind`, `Shape`, `StyleFields`, `StyleField`, `PartStyleDef`, `RingSize`, `PartDef`, `Placement`, `ResolvedPart`, `ResolvedStyle`, `PartLibrary`, `ThemeDef`, `Theme`, `check_physical_pairs`, `is_valid_id`, `parse_color`, `parse_layout_bind`, `layout_bind_kinds`, constants `MATERIALS_TOML`, `PART_STYLES_TOML`, `MAX_ID_LEN`, `MAX_MATERIALS`, `MAX_PART_STYLES`, `MAX_PARTS`, `MAX_STYLE_DEPTH`, `MAX_COORD_MM`, `MAX_SIZE_MM`, `MIN_SIZE_MM`, `MAX_ANGLE_DEG`, `MAX_POINTS`, `MAX_EMISSIVE_STRENGTH`, `MAX_PALETTE`, `MAX_FONTS`, `MAX_TITLE_LEN`, `MAX_MOTIF_LEN`, `DEFAULT_MOTIF`, `LAYOUT_SECTIONS`, `TABLE_SECTIONS`); new methods `TableManifest::{effective_theme, part_library, resolve_parts, all_parts, check_physical_pairs}` and `LayoutManifest::{resolve_parts, check_parts}`; `Material::BALL` and `Material::is_ball` (`crates/pin_core/src/materials.rs`); new data files `crates/pin_core/data/materials.toml` and `crates/pin_core/data/part_styles.toml`; `crates/pin_core/src/schema/mod.rs` gains `pub mod parts;` and re-exports; `TableManifest` gains `theme: Option<ThemeDef>`, `materials: Vec<MaterialDef>`, `part_styles: Vec<PartStyleDef>`, `parts: Vec<PartDef>` (all `#[serde(default)]`, skipped when empty); TOML keys `[theme]` (`title`, `palette`, `motif`, `fonts`), `[[materials]]` (`id`, `base_color`, `metallic`, `roughness`, `clearcoat`, `emissive`, `emissive_strength`, `alpha`, `translucent`, `uv_reactive`, `physical`), `[[part_styles]]` (`id`, `kind`, `base` and the style fields `shape`, `size`, `diameter`, `width`, `length`, `height`, `thickness`, `star_points`, `outline`, `ring_size`, `inner_diameter`, `section`, `material`, `trim_material`, `color`, `tube_radius`, `tube_sides`, `lift`), `[[parts]]` (`id`, `kind`, `style`, `bind`, `position`, `rotation_deg`, `material`, `overrides`); the parts schema of `table.toml`; tests `crates/pin_core/tests/kp010_*.rs`, fixture `crates/pin_core/tests/fixtures/parts_table.toml`.
- **Change:** `table.toml` may describe every playfield part by kind, style, dimensions, shape, material and placement in the playfield frame. Parsing `table.toml` validates the new sections (unknown keys, non-finite numbers, ranges, kind fields, style chains, names, binds to table elements, unknown or missing physical materials), and only when at least one of them is present. No existing type, field, key or file changed or was removed: `layout.toml` and its structs, `LampDef`, `MechDef`, `FlipperDef`, `SplineDef`, `SwitchDef`, `meta.palette` and the A.1 / A.3 fixtures are unchanged; the four shipped tables parse to equal values and resolve, from the built-ins alone, to the generator's current values. Gate review r1 (PR #269), still additive: `PartKind::LaneGuide` accepts the style field `width` and a `layout.toml` lane's `width` is carried into its `lane_guide` part (the lane's value wins); `PartKind::Decoration` accepts `star_points`, and `shape = "star"` without `star_points` is an error for every kind; `PartLibrary::resolve`, `LayoutManifest::resolve_parts` and `check_parts` reject what `table.toml` parsing rejects (both `material` and `overrides.material`, a second part bound to one layout element, a kind the layout section does not allow); `TableManifest::all_parts` applies `playfield.wall_height` to every `post`, `wall` and `lane_guide` without a height; a layout wall, post or deck takes its physical material from the element (a material inherited from the kind default gives way to it, the built-in library entry stands in when the table replaced that id with one that plays differently, and a part bound to one is not required to have a physical material at parse).
- **Why:** parts, styles, materials and theme come from data; this is the contract the generator, asset kit and renderer read from KP-011 on.
- **Affected crates:** none (new code and optional keys only; `TableManifest` has no struct literal outside pin_core).
- **Workaround meanwhile:** none

### CR-014: Flipper coil rise and fall time constants as physics tunables
- **Requested by:** work item #87 / KP-007 (task executor)
- **Status:** pending (merges with the PR for #87)
- **Kind:** additive
- **Items:** `crates/pin_core/src/schema/physics.rs`: `Tunables` gains `flipper_coil_rise_ms: Tunable` and `flipper_coil_fall_ms: Tunable` (each `#[serde(default = ...)]`: a file without the key gets default 16 ms, bounds 4–40 ms, and default 2 ms, bounds 0.5–8 ms); `PhysicsOverrides` gains `flipper_coil_rise_ms: Option<f32>` and `flipper_coil_fall_ms: Option<f32>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`, like the siblings); `PhysicsParams` gains `flipper_coil_rise_ms: f32` and `flipper_coil_fall_ms: f32`, filled by `PhysicsDefaults::resolve`; `physics_defaults.toml` gains the two `[tunables]` rows; TOML keys `[tunables] flipper_coil_rise_ms`, `[tunables] flipper_coil_fall_ms` and the same names in a table's `[physics]` section.
- **Change:** the flipper coil's first-order torque lag (rise toward a higher target, fall toward a lower one), until now the hard-coded `pin_physics::flipper::FlipperTuning` default (16 ms, 2 ms), becomes a pair of documented, bounded tunables in milliseconds (the `magnet_remanence_tau_ms` precedent: ms in the file, seconds in `FlipperTuning`). `pin_physics` adds `FlipperTuning::from_params(&PhysicsParams)` and the table loader builds its flippers with it. No existing type, field or key changed or was removed; an older `physics_defaults.toml` or `[physics]` section without the keys parses unchanged with the previous values.
- **Why:** the coil rise and fall time constants become physics tunables with bounds; KP-007 retunes the flipper feel defaults within the bounds.
- **Affected crates:** none (new fields only; `Tunables`, `PhysicsParams` and `PhysicsOverrides` have no struct literal outside pin_core, and `PhysicsOverrides` literals use `..Default::default()`).
- **Workaround meanwhile:** none

### CR-015: `plastic_ramp` parts may bind a wireform spline directly
- **Requested by:** work item #107 / KP-026 (task executor, Independent Tester)
- **Status:** pending
- **Kind:** additive (a table that parses today parses unchanged; one more bind is accepted)
- **Items:** `crates/pin_core/src/schema/parts.rs` `spline_kinds` (the kinds a `splines` bind accepts): `SplineKind::Wireform => &[PartKind::Wireform, PartKind::PlasticRamp]`; a `pin_core` test that `bind = "splines:<wireform id>"` (and the plain id) with `kind = "plastic_ramp"` parses and resolves.
- **Change:** the parts schema lists "spline wireform -> wireform or plastic_ramp" as an allowed bind, and the #107 contract draws a plastic ramp for a wireform "bound to the spline or to the `ramps[i]` whose spline it is". `TableManifest::from_toml_str` / `resolve_parts` reject the spline form today: "part `ramp_c` (`parts[2]`): kind `plastic_ramp` cannot bind to splines `wire_c` (allowed: wireform)". Only `bind = "ramps[i]"` works.
- **Why:** the parts schema: a plastic ramp on a wireform that has no layout `[[ramps]]` entry (no generated entry zone) cannot be styled at all.
- **Affected crates:** none (pin_tablegen's kit III reads resolved parts; no struct changes).
- **Workaround meanwhile:** bind the `plastic_ramp` part through the layout `ramps[i]` that references the spline (the #107 spec-test fixture `crates/pin_tablegen/tests/fixtures/spec_kp026/` does this for both of its plastic ramps).

### CR-016: `FlipperState::coil_energised`, the per-tick coil state of each flipper
- **Requested by:** work item #148 / KP-062 (task executor)
- **Status:** merged (c824f86, PR #323)
- **Kind:** breaking (a public field added to a struct that dependants construct with a literal)
- **Items:** `crates/pin_core/src/snapshot.rs` (`FlipperState`).
- **Change:** `FlipperState` gains `pub coil_energised: bool` (last field; `Default` false). It is true when the flipper's coil is energised during the tick the snapshot ends, by a staging/script command or a Thing Flip schedule, i.e. `FlipperSet::is_energised` evaluated after that tick's physics step; a press applied in tick N shows `true` in tick N's snapshot (no staging delay), and a release applied in tick N shows `false` in tick N's snapshot. It is a published view only and enters neither the replay state hash nor any seam digest. The contract-only commit fixes every literal site with `coil_energised: false`, so it changes no behaviour; `pin_sim`'s `publish_snapshot` starts writing the real value in #148's own commit.
- **Why:** measures the tick the coil is energised; no coil state reaches the app (`FlipperState` / `FrameStateSnapshot` carry no energised flag, haptic `CoilFire` events go to audio); the #82 windowed check a used the bat's first 1 degree of raise as a proxy. Breaking because `FlipperState` is constructed with a struct literal outside pin_core (CHANGE_REQUESTS "adding a public field to a struct that dependants construct with a literal"); no additive route exists inside #148's owned paths.
- **Affected crates:** pin_core (tests: `crates/pin_core/tests/triple_buffer_stress.rs`), pin_sim (`crates/pin_sim/src/tick/mod.rs` `publish_snapshot` and the test literal in `crates/pin_sim/src/autoplay/monitor.rs`), pin_render (the test literal in `crates/pin_render/tests/spec_debug_lines.rs`). These four are every `FlipperState {` literal without `..FlipperState::default()` in the repository (grep, `cargo check --workspace --all-targets` and `cargo check -p pin_render -p pin_app --all-targets --features gpu-tests` clean); pin_app and the others use `..FlipperState::default()` and are unaffected.
- **Workaround meanwhile:** none needed; the change lands first in its own commit.

### CR-017: `MechKind::StandupTarget`, a stand-up target mech
- **Requested by:** work item #282 / KP-131 (task executor)
- **Status:** pending (lands in the first, contract-only, commit of the PR for #282, like CR-016)
- **Kind:** breaking (a variant of an enum that dependants `match`)
- **Items:** `crates/pin_core/src/schema/table.rs` (`MechKind::StandupTarget`, TOML `"standup_target"`, the last variant, after `Gate`, so no existing variant's discriminant or serialisation moves); `crates/pin_core/src/schema/parts.rs` (`mech_kinds`: `MechKind::StandupTarget => &[PartKind::StandupTarget]`, so a `[[parts]]` `standup_target` may bind `mechs:<id>`; the existing bind of a `target` switch to `standup_target` is unchanged); every exhaustive `match` on `MechKind` fixed in the same commit.
- **Change:** a `[[mechs]]` entry may have `kind = "standup_target"`: a static plastic box (size from `length`, `height`, `thickness`, defaults from `[mechs.drop_target]`) the ball bounces off, whose `switch` closes while a ball touches it. The contract-only commit fixes every match with no behaviour change (pin_physics resolves the kind as inert, pin_tablegen draws nothing and reports no collider for it); #282's own commit adds the collider, the switch and the generated mesh.
- **Why:** the stand-up targets are among the mechanisms that have a collider and a visual, but the schema has no collider owner for one (a `[[switches]]` of kind `target` is a sensor with no collider). A new `MechKind` is the smallest owner.
- **Affected crates:** pin_core (`schema/table.rs`, `schema/parts.rs` and its kind-table test), pin_physics (`src/mech/spec.rs` `resolve`), pin_tablegen (`src/parts/mechs/mod.rs` `moving_parts`, `static_details`, `contact_parts`, `resolve_mech`; the test helper `tests/mech_kit_common.rs` `kind_parts`). `cargo check --workspace --all-targets` is otherwise clean (pin_sim's `load/mod.rs` match has a catch-all arm and needs no change; pin_app lists kinds in an array, no exhaustive match; its SDL3 build script cannot configure in the agent environment, checked by grep).
- **Workaround meanwhile:** none; the change lands first in its own commit.

### CR-018 — Height of a cabinet point with body roll
- **Requested by** #217 / KP-103 (task executor).
- **Status** Pending integration in the isolated contract commit for #217 with its affected callers.
- **Kind** Breaking. Both public functions gain a leading cabinet-frame x coordinate in millimetres.
- **Items** `CabinetGeometry::body_bottom_height_mm(x, y)` and `CabinetGeometry::floor_height_mm(x, y, z)` in `pin_core::schema::cabinet`.
- **Change** Evaluate the body-bottom plane through the mean leg contact point with the longitudinal and lateral slopes. Keep the old longitudinal arithmetic when roll is zero.
- **Reason** The body-bottom plane is the mean plane even with four independent, non-coplanar levelers. A y-only function cannot locate controls or cabinet corners on it.
- **Callers** `pin_core`, `pin_tablegen`, `pin_app` and their dimensional checks migrate together. No schema field, units, serialized data or attitude calculation changes.
- **Workaround meanwhile** Existing code remains correct for unrolled presets.

### CR-019 — opt-in telemetry session identity (#12)

- Requested by the telemetry reconnect investigation for #12.
- Status pending, in the contract-only commit preceding the app changes.
- Kind additive APIs with a separately versioned, incompatible v2 datagram.
- Items include pin_core/src/telemetry.rs and docs/TELEMETRY_PROTOCOL.md §9.
- V1 remains the default with its original header, codec, limits and validation.
  V2 extends the header by an ordered little-endian u64 session id.
- A real v1 encoder emitted identical bytes for a delayed old full-state
  lamp chunk and a restart at tick zero. After tick 1000 this causes a
  stale lamp rollback. The listener needs an explicit generation.
- Consumers include pin_audio, pin_app and tools/dof_bridge.
- Existing installations keep v1 until the listener supports v2.

### CR-020 — Flipper calibration on the reference physics profile

- **Requested by** #277 / KP-128.
- **Status** Open for the combined integration in #458. The owner authorized one PR covering the remaining work. CR-018 and CR-019 are integrated in 396c860c and 862a2a05 with callers on the same branch.
- **Kind** Breaking for trajectory fixtures. All previous TOML keys, limits, units and schema versions remain valid. Explicit parameter values are preserved.
- **Items** `physics_defaults.toml` and the corresponding `pin_core` default-value checks. Inertia becomes 0.000102 kg·m², power 3.0 N·m, return 0.05 N·m and rise time 10.2 ms.
- **Rationale** The stroke and cradle measurements for #277 depend on the calibrated profile and the position-dependent pull. Either change alone would require a separate set of short-lived replay baselines.
- **Callers** Physics, simulation, desktop, web and their trajectory fixtures use the same profile. Existing recordings requiring exact former trajectories need the prior engine build.
- **Verification** Independent desktop and browser self-tests measured the same new 10,000-tick state hash. The table illustration change in `pin_core/tests/kp010_tables.rs` only updates artwork assertions and leaves the schema intact.

### CR-021 — Optional driven playfield discs (#461)

- **Status** Staged for the owner-authorized combined delivery in #458, isolated contract commit.
- **Kind** Additive. Optional `motors.toml` adds a schema without changing existing manifests or snapshot layouts.
- **Items** `pin_core::schema::motors::{MOTORS_FILE, MotorManifest, Disc}`. Coil-controlled angular speed and spin-up time. File lengths are mm. Runtime length, angle and speed use SI.
- **Callers** Asset validation resolves coil names, the solver presents powered contact surfaces, and the renderer reads poses from unused dynamic mesh slots after ordinary mechs. Absence adds no slots.
- **Verification** Round-trip v1, invalid count, bounds and free-slot limits. Verify opposite rotation, stopped and airborne contacts and unchanged legacy replay.

### CR-022 — Four-sided indexing target (#461)

- **Status** Staged for the owner-authorized combined delivery in #458, isolated contract commit.
- **Kind** Additive. A second optional array in CR-021 specifies the square body, its drive and one switch per face.
- **Items** `pin_core::schema::motors::IndexedTarget`, the `motors.toml` schema. The coil advances by one quarter turn on a rising edge. No new host import or event type.
- **Callers** Asset validation, kinematic collision, script switch edges and rendering share manifest order. Target poses follow the discs in the same slot budget.
- **Verification** Check width, height, timing, single ownership of switches, visible and physical angle agreement, detent order and wraparound.

### CR-023 — Recessed playfield and longitudinal slope

- **Requested by** #461 / KP-198. Open for combined integration.
- **Classification** Additive optional on-disk keys in the `layout.toml` schema. Existing v1 files parse and serialize identically. The Rust struct literal change is source-breaking for direct constructors. This contract batch updates each such caller with the legacy defaults.
- **Items** `pin_core::schema::layout::Deck` gains `slope_y` (vertical mm per longitudinal mm, default 0) and `window` (default false). Both defaults are omitted on serialization. An explicit window identifies a rectangular lower deck on its own collision layer. Its `z` is the surface elevation in mm at the outline's smallest y. Height at y is `z + slope_y * (y - min_y)`.
- **Rationale** A transparent aperture reveals the same physical ball on a surface pitched in the opposite direction. Orienting geometry rather than reversing gravity preserves normal play on every other surface.
- **Consumers** Table generator and clearance, renderer, layer validation, native and web table loaders. Keep legacy decks level, above the main playfield, with the existing validation limits. The generator checks the window and travel envelope.
- **Verification** Round-trip a legacy deck with no new keys and an opted-in sloped deck. Exercise surface heights, clearance and rolling direction on generated geometry.

### Integration record for CR-018 through CR-023

The owner authorized combined delivery through #458. The contract changes and dependent
callers are isolated in commits within this branch. The final merge and checks govern
acceptance of these requests.

| Request | Contract evidence |
|---|---|
| CR-018 | 396c860c, cabinet point with body roll |
| CR-019 | 862a2a05, optional session identity for telemetry |
| CR-020 | c29e00c4 and baf5f9e7, measured flipper defaults and corresponding expectation |
| CR-021 and CR-022 | a8369501, optional motor schema. ca30fb09 includes the public `MotorManifest::check()` validation wrapper and the physics and simulation consumers. |
| CR-023 | d3bad1b6, signed deck pitch and window, with 579b2011 for direct Rust literals |

### CR-024 — Same-side flipper staging

- **Requested by** #499, cabinet input and table authors.
- **Status** Open for combined integration in #500, e3e40e96 and 988a48b9.
- **Kind** Breaking for Rust constructors and exhaustive patterns. Additive on disk.
- **Items** `schema::table::FlipperStagingDef::ParallelLinked`, the `table.toml` schema.
- **Change** Add `upper: bool` beside `input`. Omit false when writing and default to false when reading.
- **Why** An elevated bat role can share the lower bat's button even on one collision layer.
- **Affected crates** pin_core, pin_assets, pin_physics, pin_sim, pin_app and pin_web. Exercise both sides, dedicated controls and legacy links.
- **Workaround meanwhile** Keep the prior dedicated inputs on main until the linked tables and consumers land together.

### CR-025 — Pop and sling calibration

- **Requested by** #499, physics calibration.
- **Status** Open for combined integration in #500, 8d62ed8f and c9ccaa2e.
- **Kind** Breaking for trajectories and replays. No schema change.
- **Items** `physics_defaults.toml`, the physics defaults.
- **Change** Bumper kick speed 1.7 → 1.10 m/s and sling force 60 → 24 N. Replace the shared 1.5–4.0 m/s feel interval with 1.0–2.25 for pops and 1.15–2.75 for slings.
- **Why** The two devices transfer energy differently. Check timed departures separately against tracked reversals.
- **Affected crates** pin_core, pin_physics, pin_sim, pin_app and pin_web. Update deterministic traces together.
- **Workaround meanwhile** Keep previous defaults and their replay expectations together on main.

### CR-026 — Table contacts and tilt

- **Requested by** #499, custom table physics.
- **Status** Open for combined integration in #500, f744c0c7, 5f4e6fba and 75d294dd.
- **Kind** Breaking for exhaustive Rust literals. Additive on disk.
- **Items** `schema::table::TableManifest` and `schema::physics::PhysicsOverrides`, the `table.toml` schema.
- **Change** Add `material_pairs: Vec<MaterialPair>` (empty by default) and optional f32 fields `tilt_bob_length_mm`, `tilt_bob_gap_mm`, `tilt_bob_damping_per_s` and `tilt_bob_restitution`. Resolve settings through `contact_defaults(&self) -> PhysicsDefaults`.
- **Why** A table can change impact, sliding and nudge sensitivity independently. Check malformed pairs and compare matched drops and nudges.
- **Affected crates** pin_core, pin_assets, pin_tablegen, pin_physics, pin_sim, pin_app and pin_web.
- **Workaround meanwhile** Use global defaults until the loader and runtime merge together.

### CR-027 — Spinner and lift adjustments

- **Requested by** #499, mechanism authors.
- **Status** Open for combined integration in #500, 4ad7196d and 75d294dd.
- **Kind** Breaking for exhaustive Rust literals. Additive on disk.
- **Items** `schema::table::{MechDef, MechParams}`, the `table.toml` schema.
- **Change** Add `friction_rad_s2: Option<f32>` for spinners and `scatter_scale: Option<f32>` for vertical up-kickers. Absence preserves the prior behavior.
- **Why** Authors need different spin decay and lift consistency for individual assemblies. Test both spinner directions and three scatter settings.
- **Affected crates** pin_core, pin_assets, pin_physics and pin_sim.
- **Workaround meanwhile** Keep the existing bearing and scatter defaults on main.

The owner requested one follow-up PR for #499. As with CR-018 through CR-023,
acceptance of these requests depends on the combined merge with their consumers.
The request records were added during review, after implementation.

### CR-028 — Game-flow scripting surface

- **Requested by** #509 (KP-212, tracking #507), engine-owned game flow.
- **Status** Open.
- **Kind** Additive. No schema change; every existing method, field and caller is unchanged.
- **Items** `pin_core::script`.
- **Change** Add `PLAYER_SLOTS = 64`, `MAX_PLAYERS = 4`, `GameMode` (Standard, Practice, Arcade, OneBall, Time, Flips, Distance, Tournament), `Difficulty` (Easy, Normal default, Hard), `PowerUp` (BallSave, ScoreMultiplier, SuperSlowMotion), each with `index`/`from_index`, the read-only `GameView` snapshot (multiplier defaults to 1; `slot(i)` returns 0 out of range) and the open `mode_event` kinds 1–5 (0 reserved). Add six commands to `HostCommandQueue`: `report_score` (4 per step, the fifth is dropped with `QueueOverflow`), `award_extra_ball` (counter, 4 per step, the fifth is `QueueOverflow` and the counter stays 4), `start_ball_save` (last write wins, never overflows, 0 means no ball save), `award_power_up` (8 per step), `set_player_slot` (16 per step; a slot ≥ 64 is rejected, not stored, with `QueueOverflow`), `end_ball_now` (idempotent, never overflows). `len()` counts them and `clear()` resets them. Add seven default-no-op `TableScriptBackend` methods: `on_game_view`, `on_game_start`, `on_ball_start`, `on_ball_end`, `on_player_change`, `on_game_over`, `on_mode_event`.
- **Why** The engine owns game flow for tables with `[game]` in `table.toml`: players 1–4, balls, extra balls, ball save, tilt end of ball and game over, with per-player scores kept by the engine. Rules get 64 `i64` slots per player, saved and restored on each player change, and the command set above. `HostView` and `HostCtx` stay unchanged on purpose because exhaustive literals of them exist outside pin_core; game state arrives through `on_game_view` instead. An unused game-command set leaves the queue equal to its default, so replay digests do not move.
- **Affected crates** pin_core now; pin_sim (KP-215 game-flow service); pin_script and the guest SDK (KP-216 bindings).
- **Workaround meanwhile** Tables without `[game]` keep script-driven game flow.

### CR-029 — Game section and part adjustments

- **Requested by** #510 (KP-213, tracking #507), engine-owned game flow and adjustable parts.
- **Status** Open.
- **Kind** Additive on disk and for readers: a `table.toml` without `[game]` and `[[part_adjust]]` parses and serialises byte-identically. Breaking only for exhaustive Rust struct literals of `TableManifest` (new fields `game`, `part_adjust`); none exist outside pin_core (`grep -rn "TableManifest {" crates` finds only the definition, and no other file sets `cabinet_switches:`). `PartDef` is unchanged.
- **Items** `pin_core::schema::table` (`TableManifest`, new `GameSection`, `GameModeDef` and constants) and `pin_core::schema::parts` (new `PartAdjustDef`, `PlacementVariant`, `MAX_PART_ADJUST`), the `table.toml` schema.
- **Change** `TableManifest.game: Option<GameSection>` (`[game]`): `balls_per_game` u32 1–10 (default 3), `trough_switches` 1–8 `[[switches]]` ids, `shooter_switch`, `outlane_switches` 0–8 ids (default empty), `drain_switch`, `serve_coil` (`[[coils]]` id, required), `launch` (optional coil id; none = the player launches), `max_players` u32 1–4 (default 4), `ball_save_default_ms` u32 0–60 000 (default 0), `extra_ball_value` u32 0–1 000 000 000 (default 100 000), `modes` (snake_case `GameModeDef` names, no duplicates; empty = every mode). Switch names are pairwise distinct across roles. `GameSection::{supported_modes, supports, validate}`, `GameModeDef::mode` and `From<GameMode>`. Constants `DEFAULT_BALLS_PER_GAME`, `MAX_BALLS_PER_GAME`, `DEFAULT_GAME_MAX_PLAYERS`, `MAX_BALL_SAVE_DEFAULT_MS`, `MAX_EXTRA_BALL_VALUE`, `DEFAULT_EXTRA_BALL_VALUE`, `MAX_GAME_SWITCHES`. `TableManifest.part_adjust: Vec<PartAdjustDef>` (`[[part_adjust]]`, at most 256): `part` (a `[[parts]]` id or `posts[N]`), `easy` and `hard` variants (`position`, `rotation_deg`, `overrides` limited to `ring_size`, `inner_diameter`, `section`, `diameter`; a `posts[N]` target takes only `position` and `overrides.diameter`); Normal is the base placement. Three methods: `adjusted_parts(layout, difficulty)` (Normal equals `all_parts`), `at_difficulty(layout, difficulty) -> (TableManifest, LayoutManifest)` (variants applied, `part_adjust` emptied) and `check_adjustments(layout, cabinet, glass_height_mm)` (wall height, inside the playfield, no piercing beyond the contacts the base placement already has, cabinet contains table, for Easy, Normal and Hard). Every parse error names the key path.
- **Why** The engine owns game flow for tables that opt in (CR-028 gives rules the matching surface), so the table names its trough, shooter, outlane and drain switches, its serve and launch coils, balls and players; the outlane and drain switches also trigger the armed Arcade Super Slow-Motion power-up. `max_players` lets every table, the older reel and tally tables included, run and show up to four players. Operators adjust real machines; Easy and Hard placements give the same choice, with Tournament on Hard. Adjustments are a separate `[[part_adjust]]` list, not a `PartDef` field, because `PartDef` is built as a struct literal in pin_tablegen tests. The visual/collider (0.5 mm) and clearance validators live in pin_tablegen, which depends on pin_core, so KP-226 re-runs them per variant on the `at_difficulty` output; one placement drives visual and collider, so a variant moves both together.
- **Affected crates** pin_core now; pin_assets (loader), pin_sim (game-flow service, KP-215), pin_tablegen, pin_physics and pin_render (applying placements, KP-226).
- **Workaround meanwhile** Tables without `[game]` keep script-driven game flow; tables without `[[part_adjust]]` play their base placement at every difficulty.

### CR-030 — Game sessions and versioned recording headers

- **Requested by** #511 (KP-214, tracking #507), game contracts.
- **Status** Open.
- **Kind** Breaking for exhaustive Rust literals, patterns and replay error matches. The new readers support both recording versions. Older readers cannot read v2.
- **Items** `pin_core::session`, `pin_core::snapshot::FrameStateSnapshot`, `pin_sim::SimConfig`, `pin_sim::replay`, and the input and bot-game recording formats.
- **Change** Add `SessionSettings::new(SessionOptions) -> (SessionSettings, bool)` with a clamp flag and `options(self) -> SessionOptions`. Store the CR-028 mode and difficulty, all mode parameters, initial players and limit, physics preset and eight tuning inputs. Add `session: SessionSettings` to `SimConfig`, `Recording` and `GameRecording`. Add `session: SessionState` to the frame, a fixed-size view of settings, player scores and turn, ball, budgets, charges, timers, multiplier, slow motion and pause. Both `KHZREPL` and `KHZGAME` writers advance from v1 to v2 and append 40 session bytes to the 44-byte header. The payload layout and FNV-1a trailer stay the same. Readers map v1 to Standard, one player, Normal and Realistic. Invalid v2 settings give `ReplayError::BadSettings`. Checked playback and the new `replay_with_settings` and `replay_game_with_settings` report `ReplayError::SettingsMismatch` before stepping.
- **Why** Reproducing a run requires the same game-start choices. Displays need the same per-player state without allocating in the simulation tick.
- **Affected crates** pin_core, pin_sim, pin_web, pin_engine, pin_render and pin_app.
- **Workaround meanwhile** Keep v1 recordings and use the default session for existing runs. Consumers can use struct update syntax with defaults or the recording constructors. The published view starts idle until game flow populates it.

### CR-031: ceramic–acrylic and ceramic–steel material pairs

- **Requested by:** #648 (KP-268), material pairs of ceramic balls
- **Status:** open for combined integration in the KP-268 PR
- **Kind:** additive (a new material pair; two rows)
- **Items:** `physics_defaults.toml` (two new `[[material_pairs]]` rows); tests in `crates/pin_core/src/schema/physics.rs` (pair count 10 → 12, `steel_acrylic_pair_is_symmetric` asserts the new rows in both orders and that plastic and resin have no acrylic pair).
- **Change:** new rows `["ceramic", "acrylic"]` with `restitution = 0.50`, `friction = 0.14`; `["ceramic", "steel"]` with `restitution = 0.65`, `friction = 0.14`. Provisional engineering values, not measurements. No Rust type, field, key or `schema_version` change. A table's own `[[material_pairs]]` still takes precedence.
- **Why:** without a row, a surface contact used the ceramic profile's fallback restitution (0.78) and friction 0.2, so these balls bounced off the playfield glass, clear decks and steel guides as off rubber.
- **Held back:** `["plastic", "acrylic"]` (0.55 / 0.19). With it, Sky Deck expert soaks had 6 stuck games in 6,000 (seeds 1–6), against 2 without it. The balls jam in two existing pockets of that table, the left inlane mouth and the gap between the Falcon model and the wood wall beside it; the row can return once that geometry is fixed. Plastic balls keep the 0.84 / 0.2 fallback.
- **Affected crates:** none (data only). Behaviour note: the ceramic ball's restitution on acrylic and steel surfaces moves from 0.78 to the new values. Between a ceramic and a steel ball restitution stays 0.65, equal to the old fallback min(0.78, 0.65), and friction moves from 0.2 to 0.14. Contacts of steel balls with surfaces and with each other are bit-identical (`crates/pin_physics/tests/kp268_material_pairs.rs`).
- **Hashes moved:** all by the ceramic–steel row alone; the ceramic–acrylic row moves none. Seam digest `box` 0x7850af7058aace12 → 0x5ae76386635d13e8. The seven Apex Circuit web goldens, rolling `fnv`: `bot60` (Lua and Wasm) fca44abd46de7448 → 96ffa0e9c2966d15, `pat60` (Lua and Wasm) aa7b50db590de67f → 7158f919828a010a, `mb8` (Lua and Wasm) 740f0db9f80393ee → c98032f0c8e06c17, `soak` (Lua) a5ae933e648d89dc → c24a16ba79fd45c5. Unchanged: `replay_table.golden` (80d113cd80ddbf48) and its web golden, the other four seam digests, and the Sky Deck and Feature Lab goldens.
- **Recording refreshed:** `apex_circuit_bot60.khzrec`, because the bot chooses its inputs against the physics; the other eight web recordings are unchanged.
- **Integration:** the owner asked for one PR, so this request merges together with the rest of KP-268, following the combined-merge precedent of CR-018 to CR-027.
- **Workaround meanwhile:** none.

### CR-032: plastic–acrylic material pair

- **Requested by:** #651 (KP-270), requirement 5
- **Status:** open for combined integration in the KP-270 PR
- **Kind:** additive (one row)
- **Items:** `physics_defaults.toml` (one new `[[material_pairs]]` row); tests in `crates/pin_core/src/schema/physics.rs` (pair count 12 → 13, `steel_acrylic_pair_is_symmetric` asserts the new row in both orders and that resin still has no acrylic pair), `crates/pin_physics/tests/kp268_material_pairs.rs`, `crates/pin_physics/tests/feel_regress.rs` (the new pair in `c_normal_restitution_matches_the_pair_table`) and `crates/pin_app/tests/real_motion.rs` (the two scripted glo-ball trials of `upper_deck_roll_off_is_a_ballistic_drop` use new inputs, because the row changes the ball's path).
- **Change:** new row `["plastic", "acrylic"]` with `restitution = 0.55`, `friction = 0.19`. Provisional engineering values, not measurements. No Rust type, field, key or `schema_version` change. A table's own `[[material_pairs]]` still takes precedence.
- **Why:** without a row, a plastic ball on acrylic uses its profile's fallback restitution (0.84) and friction 0.2, so it bounces off the playfield glass and clear decks as off rubber. CR-031 held the row back because Sky Deck balls jammed more often with it. The ball search of the same issue now frees a ball at rest on every table, and the soak still reports each one.
- **Affected crates:** none (data only). Behaviour note: only contacts between a plastic ball and acrylic change. Contacts of steel balls are bit-identical (`crates/pin_physics/tests/kp268_material_pairs.rs`).
- **Hashes moved:** none. The five seam digests, `replay_table.golden` and every web golden (Apex Circuit, Feature Lab, Sky Deck) are the same with and without the row.
- **Recording refreshed:** none. The generators still make the inputs of all nine web recordings; they write v2 envelopes, and the committed v1 envelopes stay.
- **Integration:** merges together with the rest of #651, following the combined-merge precedent of CR-018 to CR-027 and CR-031.
- **Workaround meanwhile:** none.
