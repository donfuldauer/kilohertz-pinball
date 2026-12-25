//! Building a [`Simulation`] from a table bundle.
//!
//! Owner: Subphase 2.5.
//!
//! [`Simulation::load`] opens the bundle with [`Vfs::open`] (folder or zip),
//! validates it with [`load_table`], and wires every part (all setup-time,
//! allocating):
//!
//! * **Static world** from `meta.playfield_mesh` (glTF, table frame: `x`
//!   across, `y` up the table, `z` the playfield normal, metres): every node
//!   with extras `collider: true` becomes a two-sided triangle mesh on
//!   `layer_bit(collision_layer)` (default layer 0), with the material of
//!   its extras `material` when present, else the one named by its glTF
//!   material (the generator writes the physics material name there;
//!   unknown names are wood). A spring owner instead contributes its
//!   triangle meshes to one translating body with a shared displacement.
//!   The glass check includes full travel in both directions.
//! * **Backbox colliders** (optional): when the bundle has
//!   [`BACKBOX_COLLIDERS_FILE`], its nodes become colliders the same way
//!   ([`backbox_colliders`], [`mesh_collider`]), each on a backbox layer
//!   4..=7, appended after the playfield glass in node order. Their
//!   geometry and the flippers on their layers grow the escape box instead
//!   of the playfield bounds (so the glass does not move), and the glass
//!   leaves those layers out (the backbox has its own glass panel). A
//!   backbox layer is the backbox's alone: a playfield collider, a guide or
//!   wireform, or a flipper whose base is outside the backbox geometry on
//!   one is a load error (it would lose its glass).
//! * **Splines**: guides become [`GuideCurve`]s with the bound guide height or playfield wall height
//!   (`[playfield] wall_height` of a `layout.toml` in the bundle, else
//!   [`DEFAULT_WALL_HEIGHT_MM`]); wireforms become [`Wireform`]s (gauge,
//!   `roll_deg`, up hint `+z`). Each collides on its own layer only.
//! * **Gravity** `9.81 m/s²` along the playfield attitude derived from the
//!   cabinet: the bundle's optional `cabinet.toml` resolved
//!   against its preset, or preset `classic_standard` when the bundle has
//!   none; [`playfield_attitude`] gives pitch `θ` (rear up pulls toward
//!   `−y`) and roll `φ` (right side up pulls toward `−x`) from the legs,
//!   levelers and mount, and [`attitude_gravity`] builds
//!   `g·(−sin φ, −cos φ·sin θ, −cos φ·cos θ)`. `meta.pitch_deg` is not used
//!   here (the bundle validator checks it). Then the 2.7 hooks
//!   ([`register_all`]) are registered; they capture no gravity: each reads
//!   the solver's gravity every sub-step through `ForceContext::gravity`, so
//!   it follows `BallSolver::set_gravity`.
//! * **Magnets** (main deck), **sensors** for every switch with a position
//!   and radius (or bound through glTF extras `switch`), **flippers**
//!   ([`FlipperSet`], body set 0) with the input staging router, **mechs**
//!   ([`MechSet`], body set 1) with the tilt bob on the `tilt` cabinet
//!   switch, and the diverter / gate / Newton-ball bindings described in
//! * **Script**: Lua or Wasm by the extension of `meta.script_entry`, with
//!   [`SimConfig::lua`] / [`SimConfig::wasm`] (the engine limits by
//!   default); `on_init` runs at tick 0 and its commands are applied.
//! * **Playfield glass** (a1-glass): once every source has fed the table
//!   bounds (collider meshes, splines, flippers, mechs, dispensers), a static
//!   [`Material::Acrylic`] box on every layer is added as the last collider
//!   and the world is built. Its underside is at `height`
//!   (mm, of the bundle's optional `glass.toml`) when that file exists, which must be at
//!   least the table geometry's max `z` (else [`SimError::Build`]);
//!   otherwise it is the old escape ceiling (bounds max `z` +
//!   [`BOUNDS_MARGIN_M`]). It is [`GLASS_THICKNESS_M`] thick and covers the
//!   bounds in `x`/`y` (with the margin). The escape box keeps its `x`/`y`
//!   and floor; its top is the glass's top face + [`BOUNDS_MARGIN_M`]
//!   ([`Simulation::escape_bounds`]). The glass never feeds the bounds.
//!
//! [`Simulation::load_snapshot`] builds from a [`BundleSnapshot`] (an
//! immutable in-memory copy, Subphase 6.0) so a caller can validate and
//! simulate exactly the same bytes; [`Simulation::load`] is
//! [`Simulation::load_from_vfs`] on a freshly opened bundle.

use arrayvec::ArrayVec;
use glam::{Mat4, Quat, Vec3};
use pin_assets::validate::FlipperStageHint;
use pin_assets::{
    AssetError, BACKBOX_COLLIDERS_FILE, GltfLimits, GltfScene, IdKind, LoadedTable, MeshData,
    TableIds, Vfs, load_gltf, load_gltf_with_limits, load_table,
};
use pin_core::fmath::{max_f32, min_f32};
use pin_core::ids::{
    CoilId, DispenserId, DiverterId, FlipperId, LampId, MagnetId, PersistKey, ProfileId, SceneId,
    SoundId, SwitchId,
};
use pin_core::input::CabinetInput;
use pin_core::profiles::{BUILTIN_PROFILE_NAMES, builtin_profile};
use pin_core::schema::table::{MechKind, SplineKind, SwitchKind};
use pin_core::schema::{
    Attitude, CABINET_FILE, CabinetGeometry, CabinetManifest, GLASS_FILE, GlassManifest,
    LayoutManifest, playfield_attitude,
};
use pin_core::snapshot::{FrameStateSnapshot, MAX_BALLS, MAX_DYNAMIC_MESHES};
use pin_core::{
    BallProfile, HostCommandQueue, HostCtx, HostView, Material, Pcg32, ScriptError, SeedableRng,
};
use pin_input::{FlipperStage, FlipperStagingRouter, IngestConfig, InputIngest, StagingEntry};
use pin_physics::ball::{
    BallEvents, BallSolver, BallSolverConfig, ImpactTarget, Magnet, NewtonChain, Sensor, SensorKind,
};
use pin_physics::ball_ext::register_all;
use pin_physics::flipper::FlipperSet;
use pin_physics::mech::{
    MechSet, MechSpec, SpringParams, SpringSet, TiltBob, TiltBobParams, TorsionParams,
};
use pin_physics::world::{
    ColliderHandle, CubicSpline, GuideCurve, LayerTransition, StaticShape, StaticWorld,
    StaticWorldBuilder, TransitionSet, Wireform, layers,
};
use pin_script::NameTables;
#[cfg(feature = "native-backends")]
use pin_script::lua::LuaScriptBackend;
#[cfg(feature = "native-backends")]
use pin_script::wasm::WasmScriptBackend;
use std::path::Path;

use crate::ball_search::{BallSearch, SearchPlan};
use crate::hash::Fnv64;
use crate::sim::{
    DiverterBinding, ExternalScript, FlipperDrive, GateBinding, NewtonBinding, Script, SimConfig,
    SimError, Simulation, SlotPlan, SlotSource, TroughZone,
};

/// Builds a host-supplied rules backend for
/// [`Simulation::load_from_vfs_with_script`] from the
/// table's `meta.script_entry`, that file's bytes and the table's name
/// tables. An `Err` aborts the load as [`SimError::Script`].
pub type ScriptFactory<'a> =
    &'a mut dyn FnMut(&str, &[u8], &NameTables) -> Result<Box<dyn ExternalScript>, ScriptError>;

/// Guide wall height when the bundle has no `layout.toml`, mm (the
/// example's `wall_height`).
pub const DEFAULT_WALL_HEIGHT_MM: f32 = 28.0;

/// Margin around the table's geometry beyond which a ball has escaped, m.
pub const BOUNDS_MARGIN_M: f32 = 0.05;

/// Thickness of the playfield glass, m. Its underside sits at the bundle's
/// `glass.toml` `height` when present, else [`BOUNDS_MARGIN_M`] above the
/// table's bounds max `z`; the escape ceiling is [`BOUNDS_MARGIN_M`] above
/// its top face.
pub const GLASS_THICKNESS_M: f32 = 0.025;

/// Height of a switch sensor's centre above the switch's playfield
/// position: the centre height of a standard 27 mm ball, m.
pub const SENSOR_LIFT_M: f32 = 0.0135;

/// Length of a Newton-ball mech's path when `length` is not given, mm.
pub const DEFAULT_NEWTON_PATH_MM: f32 = 50.0;

/// Gravity, m/s².
pub const GRAVITY_M_S2: f32 = 9.81;

mod snapshot;
mod tuning;

pub use snapshot::BundleSnapshot;

fn build_err(what: impl core::fmt::Display) -> SimError {
    SimError::Build(what.to_string())
}

/// FNV-1a 64 of every file of `vfs` (sorted paths; path bytes, length,
/// contents).
pub fn bundle_hash(vfs: &Vfs) -> Result<u64, SimError> {
    let mut names = vfs.list();
    names.sort();
    let mut h = Fnv64::new();
    for name in &names {
        let bytes = vfs.read(name)?;
        h.write(name.as_bytes());
        h.write_u8(0);
        h.write_u64(bytes.len() as u64);
        h.write(&bytes);
    }
    Ok(h.finish())
}

fn names_of<I: Copy>(ids: &TableIds, kind: IdKind, f: impl Fn(u16) -> I) -> Vec<(String, I)> {
    ids.entries(kind)
        .iter()
        .map(|(n, i)| (n.clone(), f(*i)))
        .collect()
}

/// The name tables the script sees (`pinball.sw`, …).
#[must_use]
pub fn name_tables(ids: &TableIds) -> NameTables {
    NameTables {
        switches: names_of(ids, IdKind::Switch, SwitchId),
        coils: names_of(ids, IdKind::Coil, CoilId),
        lamps: names_of(ids, IdKind::Lamp, LampId),
        magnets: names_of(ids, IdKind::Magnet, MagnetId),
        diverters: names_of(ids, IdKind::Diverter, DiverterId),
        flippers: names_of(ids, IdKind::Flipper, FlipperId),
        dispensers: names_of(ids, IdKind::Dispenser, DispenserId),
        profiles: names_of(ids, IdKind::Profile, ProfileId),
        sounds: names_of(ids, IdKind::Sound, SoundId),
        scenes: names_of(ids, IdKind::Scene, SceneId),
        persist: names_of(ids, IdKind::PersistKey, PersistKey),
    }
}

/// Builds the rules backend for `script_entry` with the configured limits.
#[cfg(feature = "native-backends")]
fn build_script(
    entry: &str,
    source: &[u8],
    names: &NameTables,
    cfg: &SimConfig,
) -> Result<Script, ScriptError> {
    let ext = Path::new(entry)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("lua") => Ok(Script::Lua(Box::new(LuaScriptBackend::new(
            source, names, cfg.lua,
        )?))),
        Some("wasm") => Ok(Script::Wasm(Box::new(WasmScriptBackend::new(
            source, names, cfg.wasm,
        )?))),
        // Any other extension: the same error `load_backend_with` gives.
        _ => match pin_script::load_backend_with(entry, source, names, cfg.lua, cfg.wasm) {
            Err(e) => Err(e),
            Ok(_) => Err(ScriptError::UnsupportedBackend(entry.to_owned())),
        },
    }
}

/// Without the built-in backends (`native-backends` off) every
/// `script_entry` is refused as [`ScriptError::UnsupportedBackend`] naming
/// the entry (the error `load_backend_with` gives for a backend that is not
/// built in); a host supplies its backend through
/// [`Simulation::load_from_vfs_with_script`].
#[cfg(not(feature = "native-backends"))]
fn build_script(
    entry: &str,
    _source: &[u8],
    _names: &NameTables,
    _cfg: &SimConfig,
) -> Result<Script, ScriptError> {
    // Another crate can enable pin_script features via Cargo unification.
    // The host-only sim must reject the entry before constructing any VM.
    Err(ScriptError::UnsupportedBackend(entry.to_owned()))
}

/// The ball profiles the solver knows, indexed by `ProfileId` (every
/// built-in, the Glo-Ball with the table's Magnus coefficient).
fn profiles(table: &LoadedTable) -> Vec<BallProfile> {
    BUILTIN_PROFILE_NAMES
        .iter()
        .filter_map(|&n| {
            let mut p = builtin_profile(n)?;
            if n == "uv_globall" {
                p.magnus_coeff = table.physics.globall_magnus_coeff;
            }
            Some(p)
        })
        .collect()
}

struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Bounds {
    fn new() -> Self {
        Self {
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
        }
    }

    fn add(&mut self, p: Vec3) {
        if p.is_finite() {
            self.min = Vec3::new(
                min_f32(self.min.x, p.x),
                min_f32(self.min.y, p.y),
                min_f32(self.min.z, p.z),
            );
            self.max = Vec3::new(
                max_f32(self.max.x, p.x),
                max_f32(self.max.y, p.y),
                max_f32(self.max.z, p.z),
            );
        }
    }

    /// Highest `z` of the geometry, before the margin (`-inf` when empty).
    fn max_z(&self) -> f32 {
        self.max.z
    }

    fn finish(&self) -> (Vec3, Vec3) {
        if self.min.x > self.max.x {
            return (Vec3::splat(-1.0), Vec3::splat(1.0));
        }
        (
            self.min - Vec3::splat(BOUNDS_MARGIN_M),
            self.max + Vec3::splat(BOUNDS_MARGIN_M),
        )
    }
}

/// The playfield glass for the finished table bounds `(lo, hi)` (margin
/// included): a box covering `lo..hi` in `x`/`y` whose underside is at
/// `under` (m). Returns the shape and the escape bounds (`lo` and `hi` in
/// `x`/`y` and the floor, with the top at the glass's top face +
/// [`BOUNDS_MARGIN_M`]).
fn glass_lid(lo: Vec3, hi: Vec3, under: f32) -> (StaticShape, (Vec3, Vec3)) {
    let half = GLASS_THICKNESS_M * 0.5;
    let shape = StaticShape::Cuboid {
        center: Vec3::new((lo.x + hi.x) * 0.5, (lo.y + hi.y) * 0.5, under + half),
        half_extents: Vec3::new((hi.x - lo.x) * 0.5, (hi.y - lo.y) * 0.5, half),
        rotation: Quat::IDENTITY,
    };
    let top = under + GLASS_THICKNESS_M;
    (shape, (lo, Vec3::new(hi.x, hi.y, top + BOUNDS_MARGIN_M)))
}

/// Underside of the playfield glass, m: `glass_height_m` when the bundle's
/// `glass.toml` sets it (an error if it is below the geometry's max `z`, `max_z`, before
/// the margin; equal is allowed), else the finished bounds' top `hi_z`
/// (max `z` + [`BOUNDS_MARGIN_M`]).
fn glass_underside(glass_height_m: Option<f32>, max_z: f32, hi_z: f32) -> Result<f32, SimError> {
    let Some(g) = glass_height_m else {
        return Ok(hi_z);
    };
    if g < max_z {
        return Err(build_err(format!(
            "glass.toml height {:.3} mm is below the table geometry's max z {:.3} mm",
            g * 1.0e3,
            max_z * 1.0e3
        )));
    }
    Ok(g)
}

impl Simulation {
    /// The box outside which a ball counts as escaped and is removed
    /// (`(min, max)`, m): the table bounds plus [`BOUNDS_MARGIN_M`] in `x`,
    /// `y` and below, and the playfield glass's top face plus
    /// [`BOUNDS_MARGIN_M`] above. The glass's underside (the bundle's
    /// `glass.toml` `height` when present, else the table bounds' max `z` +
    /// [`BOUNDS_MARGIN_M`]) is `max.z − GLASS_THICKNESS_M − BOUNDS_MARGIN_M`
    /// (to f32 rounding) when the bundle has no backbox colliders; with
    /// them, the box is grown to hold the backbox geometry and the flippers
    /// on its layers plus [`BOUNDS_MARGIN_M`] ([`backbox_colliders`]). A
    /// backbox layer shared with a playfield element is rejected at load.
    #[must_use]
    pub fn escape_bounds(&self) -> ([f32; 3], [f32; 3]) {
        (self.bounds.0.to_array(), self.bounds.1.to_array())
    }
}

const WINDOW_UNDERSIDE_M: f32 = -0.002;

/// Flight on a lower playfield stops against the transparent upper board.
/// Apertures are the swept footprint of each incoming centre-position zone.
/// Split the remaining pane into nonoverlapping rectangles once at load.
#[derive(Clone, Copy)]
struct Pane {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}
impl Pane {
    fn cut(self, hole: Self, pieces: &mut Vec<Self>) {
        let x0 = max_f32(self.x0, hole.x0);
        let x1 = min_f32(self.x1, hole.x1);
        let y0 = max_f32(self.y0, hole.y0);
        let y1 = min_f32(self.y1, hole.y1);
        if x0 >= x1 || y0 >= y1 {
            pieces.push(self);
            return;
        }
        pieces.extend(
            [
                Self { x1: x0, ..self },
                Self { x0: x1, ..self },
                Self {
                    x0,
                    x1,
                    y1: y0,
                    ..self
                },
                Self {
                    x0,
                    x1,
                    y0: y1,
                    ..self
                },
            ]
            .into_iter()
            .filter(|p| p.x0 < p.x1 && p.y0 < p.y1),
        );
    }
    fn shape(self) -> StaticShape {
        let lo = Vec3::new(self.x0, self.y0, WINDOW_UNDERSIDE_M);
        let hi = Vec3::new(self.x1, self.y1, 0.0);
        StaticShape::Cuboid {
            center: (lo + hi) * 0.5,
            half_extents: (hi - lo) * 0.5,
            rotation: Quat::IDENTITY,
        }
    }
}

// Spawn calls and dispenser contents may select any built-in, even a
// profile absent from balls.profiles. Apply the same union of allowed
// layers as the asset clearance lint. A transition needs both endpoints.
fn entry_radii(table: &LoadedTable, destination: u8) -> [f32; 8] {
    let mut radii = [0.0; 8];
    for name in BUILTIN_PROFILE_NAMES {
        let Some(profile) = builtin_profile(name) else {
            continue;
        };
        let mut allowed = [true; 8];
        let mut restrictions = table
            .manifest
            .balls
            .restrict
            .iter()
            .filter(|r| r.profile == name)
            .peekable();
        if restrictions.peek().is_some() {
            allowed.fill(false);
            for r in restrictions {
                for &layer in &r.layers {
                    allowed[usize::from(layer)] = true;
                }
            }
        }
        if allowed[usize::from(destination)] {
            for (r, eligible) in radii.iter_mut().zip(allowed) {
                if eligible {
                    *r = max_f32(*r, profile.radius_m());
                }
            }
        }
    }
    radii
}

struct LayerGeometry {
    guide_heights: Vec<f32>,
    ceilings: Vec<(u8, Pane)>,
}

/// Per-spline guide heights, m. A window layer leaves 2 mm between the
/// highest end of a vertical guide and the underside of the upper field,
/// matching the visible ribbon in pin_tablegen.
fn layer_geometry(
    vfs: &Vfs,
    table: &LoadedTable,
    cabinet: &CabinetGeometry,
) -> Result<LayerGeometry, SimError> {
    const LAYOUT: &str = "layout.toml";
    if !vfs.exists(LAYOUT) {
        return Ok(LayerGeometry {
            guide_heights: vec![DEFAULT_WALL_HEIGHT_MM * 1.0e-3; table.splines.len()],
            ceilings: Vec::new(),
        });
    }
    let bytes = vfs.read(LAYOUT)?;
    let text = String::from_utf8(bytes).map_err(|e| build_err(format!("{LAYOUT}: {e}")))?;
    let layout =
        LayoutManifest::from_toml_str(&text).map_err(|e| build_err(format!("{LAYOUT}: {e}")))?;
    let h = layout.playfield.wall_height;
    if !(h.is_finite() && h > 0.0) {
        return Err(build_err(format!(
            "{LAYOUT}: playfield.wall_height {h} must be positive"
        )));
    }

    let mut ceilings = Vec::new();
    for d in layout.decks.iter().filter(|d| d.window) {
        if ceilings.len() >= 256 {
            return Err(build_err(format!("{LAYOUT}: too many window panels")));
        }
        if !(1..=7).contains(&d.layer) || !d.z.is_finite() || d.z > -30.0 {
            return Err(build_err(format!(
                "{LAYOUT}: invalid window layer or depth"
            )));
        }
        let pitch = playfield_attitude(cabinet).pitch_rad;
        if !d.slope_y.is_finite() || f64::from(d.slope_y) >= -libm::tan(pitch) {
            return Err(build_err(format!(
                "{LAYOUT}: window slope must oppose the mounted pitch"
            )));
        }
        // The generator accepts an outline that repeats its first point last.
        let mut outline = d.outline.as_slice();
        if outline.len() == 5 && outline[0] == outline[4] {
            outline = &outline[..4];
        }
        let bounds = |k: usize| {
            let values = outline.iter().map(|p| p[k]);
            (
                values.clone().fold(f32::INFINITY, min_f32),
                values.fold(f32::NEG_INFINITY, max_f32),
            )
        };
        let (x0, x1) = bounds(0);
        let (y0, y1) = bounds(1);
        // A bounding box cannot represent a notch, a skew or a repeated
        // corner. Require four alternating nonzero axis-aligned edges.
        if outline.len() != 4
            || !(x0 > 0.0
                && x1 < layout.playfield.width
                && y0 > 0.0
                && y1 < layout.playfield.length)
            || x1 - x0 < 30.0
            || y1 - y0 < 30.0
            || outline.iter().enumerate().any(|(i, &[x, y])| {
                let [nx, ny] = outline[(i + 1) % 4];
                !x.is_finite()
                    || !y.is_finite()
                    || (x == nx) == (y == ny)
                    || (x == nx) == (x == outline[(i + 3) % 4][0])
            })
        {
            return Err(build_err(format!(
                "{LAYOUT}: invalid rectangular window corners"
            )));
        }
        // Use the actual mount (leg extension changes gravity but not
        // clearance inside the cabinet). The floor is affine, so its
        // least available depth occurs at one of the four vertices.
        let m = &cabinet.mount;
        let mp = f64::from(m.pitch_deg).to_radians();
        let mr = f64::from(m.roll_deg).to_radians();
        for &[x, y] in outline {
            let z = d.z + d.slope_y * (y - y0);
            let depth = f64::from(m.height)
                + f64::from(x) * libm::sin(mr)
                + f64::from(y) * libm::sin(mp)
                + f64::from(z) * libm::cos(mp) * libm::cos(mr);
            if !depth.is_finite() || depth < 20.0 {
                return Err(build_err(format!(
                    "{LAYOUT}: window backing would cross the cabinet bottom"
                )));
            }
        }
        let mut panes = vec![Pane {
            x0: x0 * 0.001,
            x1: x1 * 0.001,
            y0: y0 * 0.001,
            y1: y1 * 0.001,
        }];
        let radii = entry_radii(table, d.layer);
        for t in table
            .transitions
            .iter()
            .filter(|t| t.to_layer == d.layer && t.from_layer != d.layer)
        {
            let radius = radii[usize::from(t.from_layer)];
            // The layer changes after physics. A descending ball can still
            // be above the entire pane when it first takes the target layer.
            if radius == 0.0 || t.zone_max_m[2] + radius < WINDOW_UNDERSIDE_M {
                continue;
            }
            let aperture = Pane {
                x0: t.zone_min_m[0] - radius,
                y0: t.zone_min_m[1] - radius,
                x1: t.zone_max_m[0] + radius,
                y1: t.zone_max_m[1] + radius,
            };
            let mut pieces = Vec::new();
            for pane in panes {
                pane.cut(aperture, &mut pieces);
            }
            if pieces.len() + ceilings.len() > 256 {
                return Err(build_err(format!("{LAYOUT}: too many window openings")));
            }
            panes = pieces;
        }
        ceilings.extend(panes.into_iter().map(|p| (d.layer, p)));
    }
    let parts = table.manifest.all_parts(&layout).map_err(build_err)?;
    let guide_heights = table
        .splines
        .iter()
        .map(|s| pin_assets::validate::guide_height_mm(&layout, &parts, &s.name, s.layer) * 1.0e-3)
        .collect();
    Ok(LayerGeometry {
        guide_heights,
        ceilings,
    })
}

/// The glass underside height of the bundle's optional `glass.toml`, m
/// (`None` when the file is absent).
fn glass_height_m(vfs: &Vfs) -> Result<Option<f32>, SimError> {
    if !vfs.exists(GLASS_FILE) {
        return Ok(None);
    }
    let bytes = vfs.read(GLASS_FILE)?;
    let text = String::from_utf8(bytes).map_err(|e| build_err(format!("{GLASS_FILE}: {e}")))?;
    let glass =
        GlassManifest::from_toml_str(&text).map_err(|e| build_err(format!("{GLASS_FILE}: {e}")))?;
    Ok(Some(glass.height * 1.0e-3))
}

/// The bundle's cabinet geometry: its optional `cabinet.toml`
/// resolved against its preset, or preset `classic_standard` when the file
/// is absent. Setup-time only. Errors name `cabinet.toml`.
fn cabinet_geometry(vfs: &Vfs) -> Result<CabinetGeometry, SimError> {
    if !vfs.exists(CABINET_FILE) {
        return CabinetGeometry::default_preset()
            .map_err(|e| build_err(format!("{CABINET_FILE}: default preset: {e}")));
    }
    let bytes = vfs.read(CABINET_FILE)?;
    let text = String::from_utf8(bytes).map_err(|e| build_err(format!("{CABINET_FILE}: {e}")))?;
    CabinetManifest::from_toml_str(&text)
        .and_then(|m| m.resolve())
        .map_err(|e| build_err(format!("{CABINET_FILE}: {e}")))
}

/// The gravity vector for a playfield attitude, playfield frame (`x` across,
/// `y` up the table, `z` up from the surface), m/s²:
/// `GRAVITY_M_S2 · (−sin φ, −cos φ·sin θ, −cos φ·cos θ)` with pitch `θ` and
/// roll `φ`. Unit-norm composition (pitch, then roll), computed in `f64` with
/// `libm` and cast to `f32` per component..
pub fn attitude_gravity(att: Attitude) -> Vec3 {
    let g = f64::from(GRAVITY_M_S2);
    let (sp, cp) = (libm::sin(att.pitch_rad), libm::cos(att.pitch_rad));
    let (sr, cr) = (libm::sin(att.roll_rad), libm::cos(att.roll_rad));
    Vec3::new(
        // `0.0 - …` (not `-…`): a level cabinet gives `+0.0`, as before.
        (0.0 - g * sr) as f32,
        (-g * (cr * sp)) as f32,
        (-g * (cr * cp)) as f32,
    )
}

/// Collider nodes named after a mech: `<id>` / `<id>.on` (on) and
/// `<id>.off` (off).
fn bound_colliders(
    named: &[(String, ColliderHandle)],
    id: &str,
) -> (Vec<ColliderHandle>, Vec<ColliderHandle>) {
    let mut on = Vec::new();
    let mut off = Vec::new();
    for (name, h) in named {
        if let Some(rest) = name.strip_prefix(id) {
            match rest {
                "" | ".on" => on.push(*h),
                ".off" => off.push(*h),
                _ => {}
            }
        }
    }
    (on, off)
}

/// Most collider nodes a bundle's [`BACKBOX_COLLIDERS_FILE`] may hold;
/// re-exported from `pin_assets`, shared with the `pin_tablegen` generator.
pub use pin_assets::MAX_BACKBOX_COLLIDERS;

/// A static collider converted from one glTF collider node (a placed
/// triangle primitive with extras `collider: true`).
#[derive(Clone, Debug, PartialEq)]
pub struct MeshCollider {
    /// Node name (see [`pin_assets::MeshData::name`]).
    pub name: String,
    /// Two-sided triangle mesh: the node's positions through its world
    /// transform (table frame, m) and its triangle list.
    pub shape: StaticShape,
    /// `layer_bit(collision_layer)`; layer 0 when the node names none.
    pub layer_mask: u8,
    /// The node's extras `material` when present; otherwise the material
    /// named by its glTF material, and wood when it has none or the name is
    /// not a physics material.
    pub material: Material,
    /// Optional target switch, pulsed on fresh impacts.
    pub hit_switch: Option<String>,
    /// Optional coefficient of restitution for this surface.
    pub restitution: Option<f32>,
}

/// Converts collider node `mesh` of `scene` exactly as the loader does for
/// the playfield mesh and the backbox colliders. The collider's material is
/// `mesh.extras.material` when set; otherwise the glTF material's name is
/// looked up with [`Material::from_name`], falling back to wood.
#[must_use]
pub fn mesh_collider(scene: &GltfScene, mesh: &MeshData) -> MeshCollider {
    let m = Mat4::from_cols_array_2d(&mesh.transform);
    let vertices: Vec<Vec3> = mesh
        .positions
        .iter()
        .map(|&p| m.transform_point3(Vec3::from_array(p)))
        .collect();
    let indices: Vec<[u32; 3]> = mesh
        .indices
        .chunks_exact(3)
        .map(|t| [t[0], t[1], t[2]])
        .collect();
    let layer = mesh.extras.collision_layer.unwrap_or(0);
    let material = mesh.extras.material.unwrap_or_else(|| {
        mesh.material
            .and_then(|i| scene.materials.get(i))
            .and_then(|m| Material::from_name(&m.name))
            .unwrap_or(Material::Wood)
    });
    MeshCollider {
        name: mesh.name.clone(),
        shape: StaticShape::TriMesh { vertices, indices },
        layer_mask: layers::layer_bit(layer),
        hit_switch: mesh.extras.hit_switch.clone(),
        restitution: mesh.extras.restitution,
        material,
    }
}

/// Only dedicated target switches can be driven by solid surfaces. Resolve
/// names once, independently of the order of the collider primitives.
fn impact_targets<'a>(
    table: &'a LoadedTable,
    scene: &GltfScene,
) -> std::collections::BTreeMap<&'a str, (SwitchId, u8)> {
    let mut available: std::collections::BTreeMap<_, _> = table
        .switches
        .iter()
        .filter(|sw| {
            sw.kind == SwitchKind::Target
                && sw.position_m.is_none()
                && sw.radius_m.is_none()
                && !CabinetInput::ALL
                    .iter()
                    .any(|c| table.ids.switch(c.name()) == Some(sw.id))
                && !table.mechs.iter().any(|m| m.switch == Some(sw.id))
                && !table.flippers.iter().any(|f| f.eos_switch == sw.id)
        })
        .map(|sw| (sw.name.as_str(), (sw.id, layers::layer_bit(sw.layer))))
        .collect();
    for m in &scene.meshes {
        if let Some(name) = m.extras.switch.as_deref() {
            available.remove(name);
        }
    }
    available
}

fn backbox_err(what: impl core::fmt::Display) -> SimError {
    SimError::Asset(AssetError::Gltf(format!(
        "{BACKBOX_COLLIDERS_FILE}: {what}"
    )))
}

/// The colliders of the bundle's [`BACKBOX_COLLIDERS_FILE`], in glTF node
/// order, converted by [`mesh_collider`]; empty when the bundle has no such
/// file. Every node must be a collider (`collider: true`) on a backbox
/// layer (`collision_layer` given, 4..=7), with finite table-frame
/// vertices, and there are at most [`MAX_BACKBOX_COLLIDERS`].
///
/// # Errors
/// [`SimError::Asset`] ([`AssetError::Gltf`], or the read error): a
/// malformed or over-budget glTF, or a node breaking a rule above.
pub fn backbox_colliders(vfs: &Vfs) -> Result<Vec<MeshCollider>, SimError> {
    if !vfs.exists(BACKBOX_COLLIDERS_FILE) {
        return Ok(Vec::new());
    }
    let limits = GltfLimits {
        max_nodes: MAX_BACKBOX_COLLIDERS,
        max_meshes: MAX_BACKBOX_COLLIDERS,
        ..GltfLimits::default()
    };
    let scene = load_gltf_with_limits(vfs, BACKBOX_COLLIDERS_FILE, &limits)?;
    if scene.meshes.len() > MAX_BACKBOX_COLLIDERS {
        return Err(backbox_err(format!(
            "{} collider nodes exceed the limit of {MAX_BACKBOX_COLLIDERS}",
            scene.meshes.len()
        )));
    }
    let mut out = Vec::with_capacity(scene.meshes.len());
    for mesh in &scene.meshes {
        if matches!(
            mesh.extras.mount,
            Some(
                pin_assets::validate::Mount::Spring { .. }
                    | pin_assets::validate::Mount::Suspension { .. }
            )
        ) {
            return Err(backbox_err("spring mounts require playfield geometry"));
        }
        if !mesh.extras.collider {
            return Err(backbox_err(format!(
                "node {:?} is not a collider (extras.collider must be true)",
                mesh.name
            )));
        }
        if !matches!(mesh.extras.collision_layer, Some(4..=7)) {
            return Err(backbox_err(format!(
                "node {:?}: extras.collision_layer must be a backbox layer 4..=7, got {:?}",
                mesh.name, mesh.extras.collision_layer
            )));
        }
        let c = mesh_collider(&scene, mesh);
        if let StaticShape::TriMesh { vertices, .. } = &c.shape
            && !vertices.iter().all(|v| v.is_finite())
        {
            return Err(backbox_err(format!(
                "node {:?}: non-finite vertex in the table frame",
                mesh.name
            )));
        }
        out.push(c);
    }
    Ok(out)
}

/// Rejects a playfield element (named by `who`) on a backbox layer: the
/// playfield glass leaves the backbox layers out, so a playfield element
/// sharing one would lose its glass. A no-op when `backbox_mask` is 0.
fn reject_backbox_overlap(
    backbox_mask: u8,
    mask: u8,
    who: impl FnOnce() -> String,
) -> Result<(), SimError> {
    let shared = backbox_mask & mask;
    if shared == 0 {
        return Ok(());
    }
    Err(backbox_err(format!(
        "backbox layer {} is also used by {}",
        shared.trailing_zeros(),
        who()
    )))
}

/// The escape box `escape` grown to hold the backbox geometry `backbox`
/// plus [`BOUNDS_MARGIN_M`] (unchanged when `backbox` is empty).
fn escape_with_backbox(escape: (Vec3, Vec3), backbox: &Bounds) -> (Vec3, Vec3) {
    if backbox.min.x > backbox.max.x {
        return escape;
    }
    let margin = Vec3::splat(BOUNDS_MARGIN_M);
    let (lo, hi) = (backbox.min - margin, backbox.max + margin);
    (
        Vec3::new(
            min_f32(escape.0.x, lo.x),
            min_f32(escape.0.y, lo.y),
            min_f32(escape.0.z, lo.z),
        ),
        Vec3::new(
            max_f32(escape.1.x, hi.x),
            max_f32(escape.1.y, hi.y),
            max_f32(escape.1.z, hi.z),
        ),
    )
}

impl Simulation {
    /// The static collision world: the playfield mesh's colliders (glb
    /// node order), the playfield glass, then the bundle's backbox
    /// colliders ([`backbox_colliders`], node order).
    #[must_use]
    pub fn static_world(&self) -> &StaticWorld {
        &self.world
    }
}

impl Simulation {
    /// Loads the bundle at `bundle` (a folder, `.zip` or `.pinbundle`),
    /// builds the physics, input and script, runs the script's `on_init` and
    /// applies its commands. The tick counter starts at 0.
    ///
    /// Run it on a thread with at least
    /// [`pin_script::wasm::MIN_HOST_STACK_BYTES`] of stack for a Wasm script
    /// (see [`Simulation`]).
    ///
    /// # Errors
    /// [`SimError::Asset`] (bundle, manifest or glTF), [`SimError::Script`]
    /// (script load or the `on_init` top level), [`SimError::Build`]
    /// (physics construction).
    pub fn load(bundle: &Path, cfg: SimConfig) -> Result<Simulation, SimError> {
        let vfs = Vfs::open(bundle)?;
        Simulation::load_from_vfs(&vfs, cfg)
    }

    /// [`load`](Self::load) from a [`BundleSnapshot`]: every file is read
    /// from the snapshot's in-memory copy, never from disk, so the
    /// simulation is built from exactly the bytes a validator saw in the
    /// same snapshot ([`Simulation::table_hash`] equals
    /// [`BundleSnapshot::bundle_hash`]).
    ///
    /// # Errors
    /// As [`load`](Self::load).
    pub fn load_snapshot(
        snapshot: &BundleSnapshot,
        cfg: SimConfig,
    ) -> Result<Simulation, SimError> {
        Simulation::load_from_vfs(snapshot.vfs(), cfg)
    }

    /// [`load`](Self::load) from an open [`Vfs`] (a folder `Vfs` reads its
    /// files from disk during the call; use [`load_snapshot`](Self::load_snapshot)
    /// for an immutable copy).
    ///
    /// # Errors
    /// As [`load`](Self::load).
    pub fn load_from_vfs(vfs: &Vfs, cfg: SimConfig) -> Result<Simulation, SimError> {
        Simulation::load_from_vfs_inner(vfs, cfg, None)
    }

    /// [`load_from_vfs`](Self::load_from_vfs) with a host-supplied rules
    /// backend: `factory` receives `meta.script_entry`,
    /// that file's bytes and the table's name tables, instead of the
    /// built-in Lua / Wasm backend being chosen by extension. Everything
    /// else is identical: physics, ids, table hash, and `on_init` at tick 0
    /// with its commands applied from tick 1. This works with or without the
    /// `native-backends` feature.
    ///
    /// # Errors
    /// As [`load`](Self::load); an error from `factory` is
    /// [`SimError::Script`].
    pub fn load_from_vfs_with_script(
        vfs: &Vfs,
        cfg: SimConfig,
        factory: ScriptFactory<'_>,
    ) -> Result<Simulation, SimError> {
        Simulation::load_from_vfs_inner(vfs, cfg, Some(factory))
    }

    /// The shared body of [`load_from_vfs`](Self::load_from_vfs) (no
    /// factory: the built-in backends) and
    /// [`load_from_vfs_with_script`](Self::load_from_vfs_with_script).
    fn load_from_vfs_inner(
        vfs: &Vfs,
        cfg: SimConfig,
        factory: Option<ScriptFactory<'_>>,
    ) -> Result<Simulation, SimError> {
        let table_hash = bundle_hash(vfs)?;
        let table = load_table(vfs)?;
        let tuning = tuning::load(vfs)?;
        let scene = load_gltf(vfs, &table.manifest.meta.playfield_mesh)?;
        let cabinet_geom = cabinet_geometry(vfs)?;
        let LayerGeometry {
            guide_heights,
            ceilings,
        } = layer_geometry(vfs, &table, &cabinet_geom)?;
        let glass_m = glass_height_m(vfs)?;
        let mut bounds = Bounds::new();

        // Backbox colliders: only
        // when the bundle has the file. Their geometry and the flippers on
        // their layers feed the escape box, never the playfield glass. A
        // backbox layer is the backbox's alone: a playfield collider, a
        // guide or wireform, or a flipper based outside the backbox geometry
        // on one is a build error (the glass leaves those layers out).
        let backbox = backbox_colliders(vfs)?;
        let backbox_mask = backbox.iter().fold(0u8, |m, c| m | c.layer_mask);
        let mut backbox_bounds = Bounds::new();
        for c in &backbox {
            if let StaticShape::TriMesh { vertices, .. } = &c.shape {
                for &v in vertices {
                    backbox_bounds.add(v);
                }
            }
        }
        // The backbox geometry's box (vertices only, before any flipper base
        // joins `backbox_bounds`) plus the margin; empty when it has no
        // vertices, so no flipper base is inside it.
        let backbox_box = (
            backbox_bounds.min - Vec3::splat(BOUNDS_MARGIN_M),
            backbox_bounds.max + Vec3::splat(BOUNDS_MARGIN_M),
        );

        // One carriage per mount, shared by all material primitives. Keep
        // their geometry out of the fixed world, or the ball would also
        // rebound off a second, immovable copy at the original position.
        pin_assets::validate::validate_mount_drives(&scene, &table.manifest).map_err(build_err)?;
        let mounts = pin_assets::validate::spring_mounts(&scene).map_err(build_err)?;
        let mut springs = SpringSet::default();
        let mut mount_index = vec![None; scene.meshes.len()];
        for mount in &mounts {
            let linear: Vec<_> = mount
                .linear
                .iter()
                .map(|a| SpringParams {
                    axis: Vec3::from_array(a.axis),
                    travel_m: a.travel_mm * 0.001,
                    mass_kg: mount.mass_kg,
                    stiffness_n_m: a.stiffness_n_m,
                    damping_ns_m: a.damping_ns_m,
                })
                .collect();
            let angular: Vec<_> = mount
                .angular
                .iter()
                .map(|a| TorsionParams {
                    axis: Vec3::from_array(a.axis),
                    inertia_kg_m2: a.inertia_kg_m2,
                    stiffness_nm_rad: a.stiffness_nm_rad,
                    damping_nms_rad: a.damping_nms_rad,
                    travel_rad: a.travel_deg.to_radians(),
                })
                .collect();
            let index = springs
                .add_suspension(
                    Vec3::from_array(mount.pivot_mm) * 0.001,
                    mount.mass_kg,
                    &linear,
                    &angular,
                )
                .map_err(|e| build_err(format!("mount {}: {e}", mount.owner)))?;
            if let Some(inertia) = mount.transverse_inertia_kg_m2 {
                springs
                    .set_transverse_inertia(index, inertia)
                    .map_err(|e| build_err(format!("mount {}: {e}", mount.owner)))?;
            }
            for &mesh in &mount.mesh_indices {
                mount_index[mesh] = Some(index);
                // Include decorative pieces too. An ornament protruding above
                // its collider must still clear the glass at both end stops.
                let piece = &scene.meshes[mesh];
                let transform = Mat4::from_cols_array_2d(&piece.transform);
                for &p in &piece.positions {
                    let v = transform.transform_point3(Vec3::from_array(p));
                    let (lo, hi) = mount.travel_bounds_mm((v * 1000.).to_array());
                    bounds.add(Vec3::from_array(lo) * 0.001);
                    bounds.add(Vec3::from_array(hi) * 0.001);
                }
            }
        }

        // --- Static world. ---
        let mut builder = StaticWorldBuilder::new();
        let targets = impact_targets(&table, &scene);
        let response = |c: &MeshCollider| -> Result<_, SimError> {
            let switch = if let Some(name) = c.hit_switch.as_deref() {
                let &(id, _) = targets.get(name).filter(|(_, layer)| *layer == c.layer_mask)
                    .ok_or_else(|| build_err(format!("collider {:?}: hit_switch {name:?} requires a dedicated target switch on the same layer, without a sensor volume", c.name)))?;
                Some(id)
            } else {
                None
            };
            Ok((switch, c.restitution))
        };
        let mut materials = Vec::new();
        let mut named: Vec<(String, ColliderHandle)> = Vec::new();
        for (i, mesh) in scene
            .meshes
            .iter()
            .enumerate()
            .filter(|(_, m)| m.extras.collider)
        {
            let c = mesh_collider(&scene, mesh);
            reject_backbox_overlap(backbox_mask, c.layer_mask, || {
                format!("playfield collider {:?}", c.name)
            })?;
            if mount_index[i].is_none()
                && let StaticShape::TriMesh { vertices, .. } = &c.shape
            {
                for &v in vertices {
                    bounds.add(v);
                }
            }
            let binding = response(&c)?;
            if let Some(index) = mount_index[i] {
                springs
                    .add_mesh(
                        index,
                        c.shape,
                        c.layer_mask,
                        c.material,
                        binding.1,
                        binding.0,
                    )
                    .map_err(|e| build_err(format!("mount {}: {e}", c.name)))?;
                continue;
            }
            let h = builder.add_collider(c.shape, c.layer_mask, true);
            materials.push((h, c.material, binding));
            named.push((c.name, h));
        }
        // The world is built after the last `bounds.add` (dispensers), so the
        // playfield glass can sit on the final bounds; collider state set
        // before that (diverters' "on" colliders) waits in this list.
        let mut disabled_at_load: Vec<ColliderHandle> = Vec::new();

        // --- Splines. ---
        let mut guides = Vec::new();
        let mut guide_layers = Vec::new();
        let mut wireforms = Vec::new();
        let mut wireform_layers = Vec::new();
        for (s, height) in table.splines.iter().zip(guide_heights) {
            let through: Vec<Vec3> = s.points_m.iter().map(|&p| Vec3::from_array(p)).collect();
            for &p in &through {
                bounds.add(p);
            }
            let spline = if s.closed {
                CubicSpline::interpolate_closed(&through)
            } else {
                CubicSpline::interpolate(&through)
            }
            .map_err(|e| build_err(format!("spline {}: {e}", s.name)))?;
            match s.kind {
                SplineKind::Guide => {
                    let g = GuideCurve::new(spline, height)
                        .map_err(|e| build_err(format!("guide {}: {e}", s.name)))?;
                    reject_backbox_overlap(backbox_mask, layers::layer_bit(s.layer), || {
                        format!("guide {:?}", s.name)
                    })?;
                    guides.push(g);
                    guide_layers.push(layers::layer_bit(s.layer));
                }
                SplineKind::Wireform => {
                    let roll: Vec<f32> = table
                        .manifest
                        .splines
                        .iter()
                        .find(|d| d.id == s.name)
                        .and_then(|d| d.roll_deg.clone())
                        .unwrap_or_else(|| vec![0.0; through.len()]);
                    let w = Wireform::new(spline, &roll, s.gauge_m.unwrap_or(0.0), Vec3::Z)
                        .map_err(|e| build_err(format!("wireform {}: {e}", s.name)))?;
                    reject_backbox_overlap(backbox_mask, layers::layer_bit(s.layer), || {
                        format!("wireform {:?}", s.name)
                    })?;
                    wireforms.push(w);
                    wireform_layers.push(layers::layer_bit(s.layer));
                }
            }
        }

        // --- Solver: gravity first, then the 2.7 hooks. ---
        let mut defaults = table.manifest.contact_defaults();
        tuning.apply_pairs(&mut defaults)?;
        let mut solver_cfg = BallSolverConfig::from_defaults(&defaults);
        let attitude = playfield_attitude(&cabinet_geom);
        solver_cfg.gravity = attitude_gravity(attitude);
        solver_cfg.rolling_resistance = table.physics.rolling_resistance;
        solver_cfg.magnet_remanence_tau_s = table.physics.magnet_remanence_tau_ms * 1.0e-3;
        let mut solver = BallSolver::new(solver_cfg, &profiles(&table));
        for (h, m, (switch, e)) in materials {
            solver.set_collider_material(h, m);
            if (switch.is_some() || e.is_some())
                && !solver.set_surface_response(ImpactTarget::Collider(h), switch, e)
            {
                return Err(build_err("invalid playfield collider response"));
            }
        }
        for (i, &mask) in guide_layers.iter().enumerate() {
            solver.set_guide_layers(i, mask);
        }
        for (i, &mask) in wireform_layers.iter().enumerate() {
            solver.set_wireform_layers(i, mask);
        }
        tuning.apply_splines(&table, &mut solver, &targets)?;
        let remanence = register_all(&mut solver);

        let mut magnets = Vec::new();
        for m in &table.magnets {
            let sid = solver.add_magnet(Magnet {
                position: Vec3::from_array(m.position_m),
                k_coil: m.k_coil,
                d_min: m.d_min_m,
                range: m.range_m,
                layer_mask: layers::MAIN_DECK,
            });
            solver.set_magnet_remanence_tau(sid, m.tau_s);
            magnets.push((m.id, sid));
        }

        // --- Sensors and trough zones. ---
        let mut troughs = Vec::new();
        for sw in &table.switches {
            let zone = match (sw.position_m, sw.radius_m) {
                (Some(p), Some(r)) => Some((Vec3::from_array(p) + Vec3::Z * SENSOR_LIFT_M, r)),
                _ => scene
                    .meshes
                    .iter()
                    .find(|m| m.extras.switch.as_deref() == Some(sw.name.as_str()))
                    .and_then(|mesh| {
                        let m = Mat4::from_cols_array_2d(&mesh.transform);
                        let mut b = Bounds::new();
                        for &p in &mesh.positions {
                            b.add(m.transform_point3(Vec3::from_array(p)));
                        }
                        (b.min.x <= b.max.x).then(|| {
                            let c = (b.min + b.max) * 0.5;
                            let half = (b.max - b.min) * 0.5;
                            (
                                c + Vec3::Z * SENSOR_LIFT_M,
                                max_f32(max_f32(half.x, half.y), 0.005),
                            )
                        })
                    }),
            };
            let Some((center, radius)) = zone else {
                continue;
            };
            if !(center.is_finite() && radius.is_finite() && radius > 0.0) {
                continue;
            }
            let kind = if sw.kind == SwitchKind::Eddy {
                SensorKind::Eddy
            } else {
                SensorKind::Opto
            };
            let layer_mask = layers::layer_bit(sw.layer);
            solver.add_sensor(Sensor {
                switch: sw.id,
                kind,
                center,
                radius,
                layer_mask,
            });
            if sw.kind == SwitchKind::Trough {
                troughs.push(TroughZone {
                    switch: sw.id,
                    center,
                    radius,
                    layer_mask,
                });
            }
        }

        // --- Flippers and staging. ---
        let mut flippers = FlipperSet::with_tuning(
            &table.flippers,
            pin_physics::flipper::FlipperTuning::from_params(&table.physics),
        )
        .map_err(build_err)?;
        tuning.apply_flippers(&table, &mut flippers, &targets)?;
        let mut drives = ArrayVec::new();
        let mut staging = Vec::new();
        for (i, c) in table.flippers.iter().enumerate() {
            let flipper_name = || {
                table
                    .manifest
                    .flippers
                    .get(i)
                    .map_or_else(|| format!("{:?}", c.id), |d| d.id.clone())
            };
            flippers
                .check_rest_drive(c.id)
                .map_err(|reason| build_err(format!("flipper {:?}: {reason}", flipper_name())))?;
            let base = Vec3::from_array(c.base_position_mm) * 1.0e-3;
            if layers::layer_bit(c.collision_layer) & backbox_mask != 0 {
                let inside = base.cmpge(backbox_box.0).all() && base.cmple(backbox_box.1).all();
                if !inside {
                    let name = flipper_name();
                    return Err(backbox_err(format!(
                        "backbox layer {} is also used by flipper {name:?} whose base is \
                         outside the backbox geometry",
                        c.collision_layer
                    )));
                }
                backbox_bounds.add(base);
            } else {
                bounds.add(base);
            }
            drives.push(FlipperDrive {
                id: c.id,
                coil: c.coil,
                eos_switch: c.eos_switch,
                staged: false,
                held: false,
                pulse_until: 0,
                energised: false,
            });
            let stage = match table.flipper_stages.get(i) {
                Some(FlipperStageHint::Upper) => FlipperStage::Upper,
                _ => FlipperStage::Lower,
            };
            staging.push(StagingEntry {
                flipper: c.id,
                mode: c.staging,
                stage,
            });
        }
        let router = FlipperStagingRouter::new(&staging).map_err(build_err)?;

        // --- Mechs (and the bindings 2.4 leaves inert). ---
        let mut specs = Vec::new();
        let mut diverters = Vec::new();
        let mut gates = Vec::new();
        let mut newtons = Vec::new();
        // Dynamic mesh slots: one per mech, in manifest
        // order, at most MAX_DYNAMIC_MESHES.
        let mut slots: Vec<SlotPlan> =
            Vec::with_capacity(table.mechs.len().min(MAX_DYNAMIC_MESHES));
        let standard = crate::sim::profile_id("standard_steel").unwrap_or(ProfileId(0));
        for mech in &table.mechs {
            let def = table
                .manifest
                .mechs
                .iter()
                .find(|d| d.id == mech.name)
                .ok_or_else(|| build_err(format!("mech {} missing from table.toml", mech.name)))?;
            let spec = MechSpec::from_def(def, mech.coil, mech.switch);
            bounds.add(spec.position);
            let mut slot = slot_plan(mech.kind, &spec);
            let p = spec.position;
            specs.push(spec);
            match mech.kind {
                MechKind::Diverter => {
                    let (on, off) = bound_colliders(&named, &mech.name);
                    if let Some(id) = mech.diverter {
                        disabled_at_load.extend_from_slice(&on);
                        slot.source = SlotSource::Diverter(diverters.len());
                        diverters.push(DiverterBinding {
                            id,
                            on,
                            off,
                            active: false,
                        });
                    }
                }
                MechKind::Gate => {
                    let (colliders, _) = bound_colliders(&named, &mech.name);
                    slot.source = SlotSource::Gate(gates.len());
                    gates.push(GateBinding {
                        coil: mech.coil,
                        switch: mech.switch,
                        colliders,
                        held: false,
                        pulse_until: 0,
                        open: false,
                    });
                }
                MechKind::NewtonBall => {
                    let angle = def.angle_deg.unwrap_or(90.0).to_radians();
                    let dir = Vec3::new(libm::cosf(angle), libm::sinf(angle), 0.0);
                    let len_mm = def.length.unwrap_or(DEFAULT_NEWTON_PATH_MM);
                    pin_assets::validate::check_newton_path_mm(len_mm)
                        .map_err(|e| build_err(format!("newton_ball {}: {e}", mech.name)))?;
                    let len = len_mm * 1.0e-3;
                    let r = builtin_profile("standard_steel").map_or(0.0135, |p| p.radius_m());
                    let start = spec.position + Vec3::Z * r;
                    let path = CubicSpline::interpolate(&[start, start + dir * len])
                        .map_err(|e| build_err(format!("newton_ball {}: {e}", mech.name)))?;
                    let mut chain = NewtonChain::new(path, standard, &[0.0])
                        .map_err(|e| build_err(format!("newton_ball {}: {e}", mech.name)))?;
                    chain.set_layer_mask(layers::layer_bit(def.layer.unwrap_or(0)));
                    let index = solver.add_newton_chain(chain);
                    slot.source = SlotSource::Newton(newtons.len());
                    slot.path_start = start;
                    slot.path_length = len;
                    newtons.push(NewtonBinding {
                        chain: index,
                        switch: mech.switch,
                        layer: def.layer.unwrap_or(0),
                        closed: false,
                        slow_ticks: 0,
                        speed: 0.0,
                        // Rolling home from the load position is no strike.
                        reach: f32::INFINITY,
                    });
                }
                _ => {}
            }
            if slots.len() < MAX_DYNAMIC_MESHES {
                slot.position = match slot.source {
                    SlotSource::Gate(_) | SlotSource::Diverter(_) | SlotSource::Newton(_) => p,
                    SlotSource::Fixed if mech.kind == MechKind::Diverter => p,
                    _ => Vec3::ZERO,
                };
                slots.push(slot);
            }
        }
        let mut mechs = MechSet::new(&specs, &defaults).map_err(|e| build_err(format!("{e:?}")))?;
        tuning.apply_surfaces(&table, &mut mechs)?;
        // Hang the bob at equilibrium in the mounted cabinet. Changing
        // gravity on its first tick would swing a 120 mm rod by 13.6 mm
        // at the standard pitch, already outside the 12 mm contact ring.
        mechs.set_tilt_bob(TiltBob::new(tuning.tilt_bob.apply(TiltBobParams {
            gravity: solver.config().gravity,
            ..TiltBobParams::from_defaults(&defaults)
        })?));
        // Spinner pivots and axes come from the mech set (its own defaults).
        for (i, slot) in slots.iter_mut().enumerate() {
            if slot.source == SlotSource::Spinner {
                match mechs.spinner_pivot_axis(i) {
                    Some((pivot, axis)) => {
                        slot.position = pivot;
                        slot.axis = axis;
                    }
                    None => slot.source = SlotSource::Fixed,
                }
            }
        }
        let mut motor_coils = Vec::new();
        if let Some(motors) = pin_assets::validate::load_motors(vfs, &table).map_err(build_err)? {
            for name in motors.indexed_targets.iter().flat_map(|t| &t.switches) {
                if scene.meshes.iter().any(|m| {
                    m.extras.switch.as_ref() == Some(name)
                        || m.extras.hit_switch.as_ref() == Some(name)
                }) || backbox.iter().any(|m| m.hit_switch.as_ref() == Some(name))
                    || tuning.uses_switch(name)
                {
                    return Err(build_err(format!(
                        "motors.toml switch {name} also bound to a static sensor"
                    )));
                }
            }
            for (layer, position, height, radius) in motors
                .discs
                .iter()
                .map(|d| (d.layer, d.position, 0.3, d.radius))
                .chain(motors.indexed_targets.iter().map(|t| {
                    (
                        t.layer,
                        t.position,
                        t.height,
                        t.width * core::f32::consts::FRAC_1_SQRT_2,
                    )
                }))
            {
                reject_backbox_overlap(backbox_mask, layers::layer_bit(layer), || {
                    "motor assembly".to_owned()
                })?;
                let pivot = Vec3::from_array(position);
                bounds.add((pivot - Vec3::new(radius, radius, 0.)) * 0.001);
                bounds.add((pivot + Vec3::new(radius, radius, height)) * 0.001);
            }
            motor_coils = motors
                .discs
                .iter()
                .map(|d| &d.coil)
                .chain(motors.indexed_targets.iter().map(|t| &t.coil))
                .filter_map(|name| table.ids.coil(name))
                .collect();
            mechs
                .install_motors(
                    &motors,
                    |name| table.ids.coil(name),
                    |name| table.ids.switch(name),
                )
                .map_err(build_err)?;
        }
        if !springs.is_empty()
            && mechs.len() + mechs.motor_poses().len() + springs.len() > MAX_DYNAMIC_MESHES
        {
            return Err(build_err("spring mounts exceed dynamic mesh capacity"));
        }
        // Eject scatter: one Pcg32 per mech derived from the sim seed (only
        // VUKs draw; the sim's own generator is untouched).
        mechs.set_scatter_seed(cfg.seed);
        let cabinet =
            CabinetInput::ALL.map(|c| table.ids.switch(c.name()).unwrap_or(SwitchId(u16::MAX)));
        mechs.set_tilt_switch(Some(cabinet[CabinetInput::Tilt.index()]));
        let mut zones: Vec<LayerTransition> = table
            .transitions
            .iter()
            .map(|t| LayerTransition {
                from_layer: t.from_layer,
                to_layer: t.to_layer,
                min: Vec3::from_array(t.zone_min_m),
                max: Vec3::from_array(t.zone_max_m),
            })
            .collect();
        zones.extend_from_slice(mechs.transitions().zones());

        let dispensers = table
            .dispensers
            .iter()
            .map(|d| {
                bounds.add(Vec3::from_array(d.exit_position_m));
                (
                    d.id,
                    Vec3::from_array(d.exit_position_m),
                    Vec3::from_array(d.exit_velocity_m_s),
                )
            })
            .collect();

        // --- Playfield glass, then the world. ---
        // The ceiling is taken from the finished bounds (or the layout's
        // glass.toml) before the glass exists; the glass never feeds
        // `bounds`. Added last, so every existing collider handle is
        // unchanged.
        let (lo, hi) = bounds.finish();
        let under = glass_underside(glass_m, bounds.max_z(), hi.z)?;
        let (glass, escape_bounds) = glass_lid(lo, hi, under);
        // The backbox layers have their own glass panel (a backbox collider);
        // no playfield element uses them (rejected above), so none loses glass.
        let glass = builder.add_collider(glass, layers::ALL & !backbox_mask, true);
        solver.set_collider_material(glass, Material::Acrylic);
        let escape_bounds = escape_with_backbox(escape_bounds, &backbox_bounds);
        // Backbox colliders append after every playfield collider and the
        // glass (glb node order), so every existing handle is unchanged.
        for c in backbox {
            let (switch, e) = response(&c)?;
            let h = builder.add_collider(c.shape, c.layer_mask, true);
            if (switch.is_some() || e.is_some())
                && !solver.set_surface_response(ImpactTarget::Collider(h), switch, e)
            {
                return Err(build_err("invalid backbox collider response"));
            }
            solver.set_collider_material(h, c.material);
        }
        for (layer, pane) in ceilings {
            let mask = layers::layer_bit(layer);
            reject_backbox_overlap(backbox_mask, mask, || format!("window layer {layer}"))?;
            let handle = builder.add_collider(pane.shape(), mask, true);
            solver.set_collider_material(handle, Material::Acrylic);
        }
        let mut world = builder.build();
        for &h in &disabled_at_load {
            world.set_enabled(h, false);
        }

        // --- Script. ---
        let names = name_tables(&table.ids);
        let source = vfs.read(&table.manifest.meta.script_entry)?;
        let entry = &table.manifest.meta.script_entry;
        let script = match factory {
            Some(f) => Script::External(f(entry, &source, &names)?),
            None => build_script(entry, &source, &names, &cfg)?,
        };

        let search_plan = SearchPlan::new(&table, solver.profiles(), &motor_coils);
        let mut sim = Simulation {
            cfg,
            ids: table.ids,
            table_hash,
            world,
            guides,
            wireforms,
            transitions: TransitionSet::new(zones),
            solver,
            flippers,
            drives,
            mechs,
            springs,
            remanence,
            magnets,
            dispensers,
            diverters,
            gates,
            newtons,
            slots,
            troughs,
            bounds: escape_bounds,
            ingest: InputIngest::new(IngestConfig::default()),
            router,
            router_out: ArrayVec::new(),
            cabinet,
            script,
            view: HostView::default(),
            rng: Pcg32::seed_from_u64(cfg.seed),
            cmd: HostCommandQueue::default(),
            pending: ArrayVec::new(),
            cab_bits: [0; 4],
            phys_bits: [0; 4],
            drain_bits: [0; 4],
            forced_mask: [0; 4],
            forced_val: [0; 4],
            switch_hits: [0; 256],
            scores: [0; 256],
            scores_reported: [0; 4],
            lamps: [0.0; 256],
            gi: [1.0; 4],
            snapshot: FrameStateSnapshot::default(),
            events: BallEvents::new(),
            haptics: ArrayVec::new(),
            held_coils: vec![0; crate::sim::HELD_COIL_WORDS],
            out_scenes: ArrayVec::new(),
            out_sounds: ArrayVec::new(),
            out_scores: ArrayVec::new(),
            generations: [0; MAX_BALLS],
            prev_positions: [Vec3::ZERO; MAX_BALLS],
            tick: 0,
            counters: Default::default(),
            search: BallSearch::new(),
            search_plan,
            search_drains: [0; 4],
        };
        // Initial switch states (EOS closed at rest, ...) without edges.
        sim.collect_physics_bits();
        sim.view.switches = sim.compose_switches();
        sim.view.balls_in_play = sim.solver.ball_count().min(255) as u8;
        {
            let mut ctx = HostCtx {
                view: &sim.view,
                rng: &mut sim.rng,
                cmd: &mut sim.cmd,
            };
            pin_core::TableScriptBackend::on_init(sim.script.backend(), &mut ctx);
        }
        // No physics runs in load: on_init pulses count from tick 1.
        sim.apply_commands(sim.tick + 1);
        sim.update_flipper_drive();
        sim.collect_flipper_haptics();
        sim.update_gates();
        sim.publish_snapshot();
        sim.haptics.clear();
        Ok(sim)
    }
}

/// The dynamic mesh slot plan of a mech of `kind` built from `spec`
/// (direction from `angle_deg` as `MechSet` computes it); bindings, the
/// absolute position and the spinner pivot are filled in by the caller.
fn slot_plan(kind: MechKind, spec: &MechSpec) -> SlotPlan {
    let a = spec.params.angle_deg.unwrap_or(90.0).to_radians();
    let dir = Vec3::new(libm::cosf(a), libm::sinf(a), 0.0);
    let source = match kind {
        MechKind::DropTarget => SlotSource::Drop,
        MechKind::Sling | MechKind::Kickback | MechKind::Plunger => SlotSource::Slider,
        MechKind::Spinner => SlotSource::Spinner,
        // Gate, diverter and newton_ball get their binding from the caller;
        // bumper (ring kick not modelled) and VUK are fixed.
        _ => SlotSource::Fixed,
    };
    SlotPlan {
        source,
        position: Vec3::ZERO,
        dir,
        axis: Vec3::new(dir.y, -dir.x, 0.0),
        path_start: Vec3::ZERO,
        path_length: 0.0,
    }
}

#[cfg(test)]
pub(crate) mod external_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-triangle collider node whose glTF material is named `name`
    /// (when `Some`) and whose extras carry `extra`.
    fn collider_scene(name: Option<&str>, extra: Option<Material>) -> (GltfScene, MeshData) {
        let materials = name
            .map(|n| pin_assets::PbrMaterial {
                name: n.to_owned(),
                base_color: [1.0; 4],
                metallic: 0.0,
                roughness: 1.0,
                emissive: [0.0; 3],
                base_color_image: None,
                metallic_roughness_image: None,
                normal_image: None,
                emissive_image: None,
                double_sided: false,
            })
            .into_iter()
            .collect::<Vec<_>>();
        let mesh = MeshData {
            name: "Rail".to_owned(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            indices: vec![0, 1, 2],
            material: name.map(|_| 0),
            transform: Mat4::IDENTITY.to_cols_array_2d(),
            extras: pin_assets::NodeExtras {
                collider: true,
                material: extra,
                ..Default::default()
            },
            ..Default::default()
        };
        let scene = GltfScene {
            meshes: vec![mesh.clone()],
            materials,
            images: Vec::new(),
        };
        (scene, mesh)
    }

    #[test]
    fn material_extra_beats_the_gltf_material_name() {
        // GlTF extras: `material` overrides the material-name rule.
        let (scene, mesh) = collider_scene(Some("Paint"), Some(Material::Rubber));
        assert_eq!(mesh_collider(&scene, &mesh).material, Material::Rubber);
        let (scene, mesh) = collider_scene(Some("steel"), Some(Material::Ceramic));
        assert_eq!(mesh_collider(&scene, &mesh).material, Material::Ceramic);
        let (scene, mesh) = collider_scene(None, Some(Material::Acrylic));
        assert_eq!(mesh_collider(&scene, &mesh).material, Material::Acrylic);
    }

    #[test]
    fn material_name_rule_applies_without_the_extra() {
        let (scene, mesh) = collider_scene(Some("rubber"), None);
        assert_eq!(mesh_collider(&scene, &mesh).material, Material::Rubber);
        let (scene, mesh) = collider_scene(Some("Paint"), None);
        assert_eq!(mesh_collider(&scene, &mesh).material, Material::Wood);
        let (scene, mesh) = collider_scene(None, None);
        assert_eq!(mesh_collider(&scene, &mesh).material, Material::Wood);
    }

    #[test]
    fn glass_sits_on_the_old_ceiling_and_raises_only_the_escape_top() {
        let mut b = Bounds::new();
        b.add(Vec3::new(-0.01, 0.02, -0.03));
        b.add(Vec3::new(0.514, 1.07, 0.12));
        let (lo, hi) = b.finish();
        let (shape, (elo, ehi)) = glass_lid(lo, hi, hi.z);
        let StaticShape::Cuboid {
            center,
            half_extents,
            rotation,
        } = shape
        else {
            panic!("glass is not a cuboid: {shape:?}");
        };
        assert_eq!(rotation, Quat::IDENTITY);
        const { assert!(GLASS_THICKNESS_M >= 0.020) };
        let under = center.z - half_extents.z;
        let top = center.z + half_extents.z;
        assert!(
            (under - hi.z).abs() <= 1.0e-6,
            "underside {under} vs {}",
            hi.z
        );
        assert!((top - under - GLASS_THICKNESS_M).abs() <= 1.0e-6);
        for (c, h, l, u) in [
            (center.x, half_extents.x, lo.x, hi.x),
            (center.y, half_extents.y, lo.y, hi.y),
        ] {
            assert!((c - h - l).abs() <= 1.0e-6 && (c + h - u).abs() <= 1.0e-6);
        }
        // x/y and the floor keep the old escape box; the top clears the glass.
        assert_eq!(elo, lo);
        assert_eq!((ehi.x, ehi.y), (hi.x, hi.y));
        assert!(ehi.z >= top + BOUNDS_MARGIN_M - 1.0e-6);
        assert!((ehi.z - (hi.z + GLASS_THICKNESS_M + BOUNDS_MARGIN_M)).abs() <= 1.0e-6);
    }

    #[test]
    fn empty_bounds_still_get_a_glass() {
        let (lo, hi) = Bounds::new().finish();
        let (shape, (elo, ehi)) = glass_lid(lo, hi, hi.z);
        assert!(matches!(shape, StaticShape::Cuboid { .. }));
        assert_eq!(elo, Vec3::splat(-1.0));
        assert_eq!((ehi.x, ehi.y), (1.0, 1.0));
        assert!(ehi.z > 1.0 + GLASS_THICKNESS_M);
    }

    #[test]
    fn glass_height_sets_the_underside_and_the_escape_top() {
        let mut b = Bounds::new();
        b.add(Vec3::new(0.0, 0.0, 0.0));
        b.add(Vec3::new(0.514, 1.07, 0.092));
        let (lo, hi) = b.finish();
        let under = glass_underside(Some(0.112), b.max_z(), hi.z).unwrap();
        assert_eq!(under, 0.112);
        let (shape, (elo, ehi)) = glass_lid(lo, hi, under);
        let StaticShape::Cuboid {
            center,
            half_extents,
            ..
        } = shape
        else {
            panic!("glass is not a cuboid: {shape:?}");
        };
        assert!((center.z - half_extents.z - 0.112).abs() <= 1.0e-6);
        assert!((half_extents.z * 2.0 - GLASS_THICKNESS_M).abs() <= 1.0e-6);
        assert_eq!(elo, lo);
        assert_eq!((ehi.x, ehi.y), (hi.x, hi.y));
        assert!((ehi.z - (0.112 + GLASS_THICKNESS_M + BOUNDS_MARGIN_M)).abs() <= 1.0e-6);
    }

    #[test]
    fn glass_height_absent_is_the_old_ceiling_and_equal_max_z_is_allowed() {
        assert_eq!(glass_underside(None, 0.03, 0.08).unwrap(), 0.08);
        assert_eq!(glass_underside(Some(0.03), 0.03, 0.08).unwrap(), 0.03);
        assert_eq!(
            glass_underside(Some(1.0), f32::NEG_INFINITY, 1.0).unwrap(),
            1.0
        );
    }

    #[test]
    fn glass_height_below_the_geometry_is_an_error() {
        let Err(SimError::Build(msg)) = glass_underside(Some(0.02), 0.028, 0.078) else {
            panic!("expected a build error");
        };
        assert!(msg.contains("glass.toml height"), "{msg}");
        assert!(msg.contains("20") && msg.contains("28"), "{msg}");
    }
}
