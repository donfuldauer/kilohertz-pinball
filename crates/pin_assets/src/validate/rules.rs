//! The validation rules (beyond `pin_core`'s parse) and SI conversion.

use super::guide_lint::{self, GapLint};
use super::ids::{SUGGEST_WORK_BUDGET, suggest_within};
// Declared here (not in `validate/mod.rs`) so the module list there stays
// as it is; the file sits next to this one (#137).
#[path = "wireform_lint.rs"]
mod wireform_lint;
use super::{
    BACKGLASS_FILE, BackboxSi, DispenserSi, FlipperStageHint, IdKind, LoadedTable, MagnetSi,
    MechSi, ModeSi, ShotSi, SplineSi, SwitchSi, TABLE_FILE, TableIds, TransitionSi,
    ValidationError,
};
use crate::Vfs;
use crate::zip::normalize_path;
use glam::Vec3;
use pin_core::fmath::{max_f32, min_f32};
use pin_core::profiles::{BUILTIN_PROFILE_NAMES, builtin_profile};
use pin_core::schema::backglass::ScoreDisplayMode;
use pin_core::schema::table::{
    FlipperShapeDef, FlipperStagingDef, MechKind, SplineDef, SplineKind,
};
use pin_core::schema::{BackglassManifest, PhysicsParams, TableManifest};
use pin_core::snapshot::MAX_FLIPPERS;
use pin_core::units::{deg_to_rad, mm_to_m, mm3_to_m};
use pin_core::{
    CabinetInput, DiverterId, FlipperConfig, FlipperId, MagnetId, ProfileId, SceneId, SwitchId,
};
use pin_physics::world::{CubicSpline, GuideCurve, SplineError, Wireform};

/// Largest allowed gap, in degrees, between a `CurvedBanana` flipper's
/// authored `|arc_sweep_deg|` and the sweep its chord and radius imply,
/// `2 * asin(length / (2 * arc_radius))`. The arc is fixed by `length` and
/// `arc_radius`; the simulation reads only the sign of `arc_sweep_deg`, so
/// any visible disagreement means the authored number is not what is
/// simulated. One degree allows rounding in hand-written values.
pub(crate) const TOLERANCE_DEG: f64 = 1.0;

/// Highest collision layer.
const MAX_LAYER: u8 = 7;
/// Highest switch and lamp number (256-entry runtime tables).
const MAX_SWITCH_LAMP: u16 = 255;
/// Guides whose ends are this close (m) are snapped closed.
const CLOSE_SNAP_M: f32 = 1.0e-6;
/// Most through-points per spline. Real guides and wireforms have tens of
/// points; 4096 at the finest sensible spacing (1 mm) is 4 m of rail, more
/// than any playfield holds. It bounds the spline build and the lints
/// (4.1 fix task H round 2).
pub(super) const MAX_SPLINE_POINTS: usize = 4096;
/// Farthest a spline through-point may lie from the origin (m). With
/// [`guide_lint::MAX_SPLINE_LENGTH_M`] it keeps the guide lints' work linear
/// (4.1-H follow-up, Subphase 4.3); a playfield is about 1 m long.
const MAX_SPLINE_COORD_M: f32 = 10.0;
/// Most spline length in a whole table (m), by the same estimate as
/// [`guide_lint::MAX_SPLINE_LENGTH_M`], and most through-points. The guide
/// build and lints cost time per metre and per point, so the per-spline
/// limits alone let a manifest within its size limit hold thousands of
/// near-maximum splines (R11). Shipped tables have under 5 m and about 100
/// points in all.
pub(super) const MAX_TOTAL_SPLINE_LENGTH_M: f32 = 200.0;
pub(super) const MAX_TOTAL_SPLINE_POINTS: usize = 16_384;
/// Through-point spacing ratio above which a spline gets a warning.
const SPACING_RATIO_WARN: f32 = 3.0;
/// Score display sizes the renderer can build. They restate the bounds of
/// `DmdSpec::new` and `LcdSpec::new` in `pin_render`, which this crate does
/// not depend on; keep them equal.
const DMD_WIDTH: core::ops::RangeInclusive<u32> = 16..=512;
const DMD_HEIGHT: core::ops::RangeInclusive<u32> = 8..=256;
const LCD_SIDE: core::ops::RangeInclusive<u32> = 16..=8192;
/// Addressable persistent keys (`HostView::persist`).
const MAX_PERSIST_KEYS: usize = 64;

/// Everything computed from a valid table, waiting for the manifests.
pub(super) struct Parts {
    ids: TableIds,
    physics: PhysicsParams,
    flippers: Vec<FlipperConfig>,
    stages: Vec<FlipperStageHint>,
    switches: Vec<SwitchSi>,
    magnets: Vec<MagnetSi>,
    splines: Vec<SplineSi>,
    transitions: Vec<TransitionSi>,
    dispensers: Vec<DispenserSi>,
    mechs: Vec<MechSi>,
    shots: Vec<ShotSi>,
    modes: Vec<ModeSi>,
    backbox: Option<BackboxSi>,
}

impl Parts {
    pub(super) fn finish(
        self,
        manifest: TableManifest,
        backglass: BackglassManifest,
        warnings: Vec<ValidationError>,
    ) -> LoadedTable {
        LoadedTable {
            pitch_rad: deg_to_rad(manifest.meta.pitch_deg),
            manifest,
            backglass,
            ids: self.ids,
            physics: self.physics,
            flippers: self.flippers,
            flipper_stages: self.stages,
            switches: self.switches,
            magnets: self.magnets,
            splines: self.splines,
            transitions: self.transitions,
            dispensers: self.dispensers,
            mechs: self.mechs,
            shots: self.shots,
            modes: self.modes,
            backbox: self.backbox,
            warnings,
        }
    }
}

pub(super) struct Checker<'v> {
    /// The bundle; `None` when checking a lone spline ([`super::check_spline`]).
    vfs: Option<&'v Vfs>,
    pub(super) errors: Vec<ValidationError>,
    pub(super) warnings: Vec<ValidationError>,
    ids: TableIds,
    /// Suggestion work left for this manifest ([`suggest_within`]).
    suggest_budget: u64,
    /// Length (m) and through-points of the splines built so far
    /// ([`Checker::charge_spline`]).
    spline_length_m: f32,
    spline_points: usize,
    /// The table-wide spline limit was passed (and reported).
    splines_over: bool,
}

/// A ball profile the table names, for guide lint (c).
pub(super) struct Ball<'a> {
    name: &'a str,
    radius_m: f32,
    /// Layers `balls.restrict` allows it on; `None` when unrestricted.
    layers: Option<Vec<u8>>,
}

/// Tracks first declarations of names and numbers within one kind.
struct Seen<'a, T> {
    items: std::collections::HashMap<T, &'a str>,
}

impl<'a, T: Eq + core::hash::Hash> Seen<'a, T> {
    fn new() -> Self {
        Seen {
            items: std::collections::HashMap::new(),
        }
    }

    /// The path of an earlier declaration of `key`, or records this one.
    fn check(&mut self, key: T, path: &'a str) -> Option<&'a str> {
        match self.items.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => Some(e.get()),
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(path);
                None
            }
        }
    }
}

/// "unknown <label> <name>", with the suggestion when there is one.
fn unknown_message(label: &str, name: &str, hint: Option<&str>) -> String {
    match hint {
        Some(s) => format!("unknown {label} {name:?} (did you mean {s:?}?)"),
        None => format!("unknown {label} {name:?}"),
    }
}

/// Most entries of one kind: ids are `u16` in declaration order.
pub(super) const MAX_PER_KIND: usize = 1 << 16;

fn fmt3(v: [f32; 3]) -> String {
    format!("[{}, {}, {}]", v[0], v[1], v[2])
}

impl<'v> Checker<'v> {
    pub(super) fn new(vfs: &'v Vfs) -> Self {
        Checker {
            vfs: Some(vfs),
            errors: Vec::new(),
            warnings: Vec::new(),
            ids: TableIds::default(),
            suggest_budget: SUGGEST_WORK_BUDGET,
            spline_length_m: 0.0,
            spline_points: 0,
            splines_over: false,
        }
    }

    fn err(&mut self, file: &str, path: impl Into<String>, message: impl Into<String>) {
        self.errors.push(ValidationError::new(file, path, message));
    }

    fn warn(&mut self, file: &str, path: impl Into<String>, message: impl Into<String>) {
        self.warnings
            .push(ValidationError::new(file, path, message));
    }

    fn layer(&mut self, file: &str, path: impl Into<String>, layer: u8) {
        if layer > MAX_LAYER {
            self.err(
                file,
                path,
                format!("layer {layer} is out of range (0..={MAX_LAYER})"),
            );
        }
    }

    /// Error for an unresolved `name` among `candidates`, with a suggestion.
    fn unknown<'a>(
        &mut self,
        file: &str,
        path: impl Into<String>,
        label: &str,
        name: &str,
        candidates: impl Iterator<Item = &'a str>,
    ) {
        let hint = suggest_within(name, candidates, &mut self.suggest_budget);
        let message = unknown_message(label, name, hint);
        self.err(file, path, message);
    }

    /// Error for an unresolved `name` of `kind`, with a suggestion from the
    /// declared ids (borrowed, never copied per miss).
    fn unknown_id(&mut self, file: &str, path: impl Into<String>, kind: IdKind, name: &str) {
        let candidates = self.ids.entries(kind).iter().map(|(n, _)| n.as_str());
        let hint = suggest_within(name, candidates, &mut self.suggest_budget);
        let message = unknown_message(kind.label(), name, hint);
        self.err(file, path, message);
    }

    /// Resolves `name` in `kind`, reporting an error at `path` when it fails.
    fn resolve(&mut self, kind: IdKind, name: &str, path: impl Into<String>) -> Option<u16> {
        if let Some(id) = self.ids.get(kind, name) {
            return Some(id);
        }
        self.unknown_id(TABLE_FILE, path, kind, name);
        None
    }

    /// Checks that `file` is a valid bundle path naming an existing file.
    fn file_exists(&mut self, manifest: &str, path: impl Into<String>, file: &str) {
        match normalize_path(file) {
            Ok(norm) if !norm.is_empty() => {
                if !self.vfs.is_some_and(|v| v.exists(&norm)) {
                    self.err(
                        manifest,
                        path,
                        format!("file {file:?} does not exist in the bundle"),
                    );
                }
            }
            Ok(_) => self.err(manifest, path, "file path is empty"),
            Err(e) => self.err(manifest, path, format!("invalid file path {file:?}: {e}")),
        }
    }

    /// Runs every check; returns the SI parts when the table parsed.
    pub(super) fn run(
        &mut self,
        table: Option<&TableManifest>,
        backglass: Option<&BackglassManifest>,
    ) -> Option<Parts> {
        let parts = table.map(|t| self.table(t));
        if let Some(b) = backglass {
            self.backglass(b, table.is_some());
        }
        let mut parts = parts?;
        parts.ids = core::mem::take(&mut self.ids);
        parts.backbox = backglass.and_then(|b| {
            b.backbox.as_ref().map(|bb| BackboxSi {
                scene: bb.scene.clone(),
                camera_position_m: mm3_to_m(bb.camera.position),
                camera_look_at_m: mm3_to_m(bb.camera.look_at),
                fov_rad: deg_to_rad(bb.camera.fov_deg),
                collision_layer: bb.collision_layer,
            })
        });
        Some(parts)
    }

    fn intern(&mut self, t: &TableManifest) {
        // Switches: id = number; cabinet switches are implicitly declared.
        let paths: Vec<String> = (0..t.switches.len())
            .map(|i| format!("switches[{i}]"))
            .collect();
        let mut names = Seen::new();
        let mut numbers = Seen::new();
        for (i, s) in t.switches.iter().enumerate() {
            let p = &paths[i];
            if let Some(first) = names.check(s.id.as_str(), p) {
                self.err(
                    TABLE_FILE,
                    format!("{p}.id"),
                    format!("duplicate switch id {:?} (first declared at {first})", s.id),
                );
                continue;
            }
            if s.number > MAX_SWITCH_LAMP {
                self.err(
                    TABLE_FILE,
                    format!("{p}.number"),
                    format!("switch number {} exceeds {MAX_SWITCH_LAMP}", s.number),
                );
            } else if let Some(first) = numbers.check(s.number, p) {
                self.err(
                    TABLE_FILE,
                    format!("{p}.number"),
                    format!("switch number {} is already used by {first}", s.number),
                );
            }
            self.layer(TABLE_FILE, format!("{p}.layer"), s.layer);
            self.ids.push(IdKind::Switch, &s.id, s.number);
        }
        let mut cabinet = Seen::new();
        for input in CabinetInput::ALL {
            let n = t.cabinet_switches.number(input);
            let path = format!("cabinet_switches.{}", input.name());
            if n > MAX_SWITCH_LAMP {
                self.err(
                    TABLE_FILE,
                    &path,
                    format!("cabinet switch number {n} exceeds {MAX_SWITCH_LAMP}"),
                );
                continue;
            }
            if let Some(first) = cabinet.check(n, input.name()) {
                self.err(
                    TABLE_FILE,
                    &path,
                    format!(
                        "cabinet switch number {n} is already used by cabinet_switches.{first}"
                    ),
                );
                continue;
            }
            match self.ids.get(IdKind::Switch, input.name()) {
                // A declared switch may carry the cabinet input's name only
                // if it has the cabinet switch's number.
                Some(declared) if declared != n => {
                    let at = t
                        .switches
                        .iter()
                        .position(|s| s.id == input.name())
                        .unwrap_or(0);
                    self.err(
                        TABLE_FILE,
                        format!("switches[{at}].id"),
                        format!(
                            "switch id {:?} is reserved for cabinet switch number {n}, \
                             but this switch has number {declared}",
                            input.name()
                        ),
                    );
                }
                Some(_) => {}
                None => self.ids.push(IdKind::Switch, input.name(), n),
            }
        }

        // Coils, lamps, magnets, dispensers: id = number.
        macro_rules! numbered {
            ($list:expr, $section:literal, $label:literal, $kind:expr, $max:expr) => {{
                let mut names = Seen::new();
                let mut numbers = Seen::new();
                let paths: Vec<String> = (0..$list.len())
                    .map(|i| format!(concat!($section, "[{}]"), i))
                    .collect();
                for (i, item) in $list.iter().enumerate() {
                    let p = &paths[i];
                    if let Some(first) = names.check(item.id.as_str(), p) {
                        self.err(
                            TABLE_FILE,
                            format!("{p}.id"),
                            format!(
                                concat!("duplicate ", $label, " id {:?} (first declared at {})"),
                                item.id, first
                            ),
                        );
                        continue;
                    }
                    if item.number > $max {
                        self.err(
                            TABLE_FILE,
                            format!("{p}.number"),
                            format!(concat!($label, " number {} exceeds {}"), item.number, $max),
                        );
                    } else if let Some(first) = numbers.check(item.number, p) {
                        self.err(
                            TABLE_FILE,
                            format!("{p}.number"),
                            format!(
                                concat!($label, " number {} is already used by {}"),
                                item.number, first
                            ),
                        );
                    }
                    self.ids.push($kind, &item.id, item.number);
                }
            }};
        }
        numbered!(t.coils, "coils", "coil", IdKind::Coil, u16::MAX);
        numbered!(t.lamps, "lamps", "lamp", IdKind::Lamp, MAX_SWITCH_LAMP);
        numbered!(t.magnets, "magnets", "magnet", IdKind::Magnet, u16::MAX);
        numbered!(
            t.dispensers,
            "dispensers",
            "dispenser",
            IdKind::Dispenser,
            u16::MAX
        );

        // Declaration-order kinds and kinds without ids (unique names only).
        self.ordered(
            t.flippers.iter().map(|f| f.id.as_str()),
            "flippers",
            Some(IdKind::Flipper),
        );
        // The simulation refuses more; past MAX_PER_KIND `ordered` reported it.
        if (MAX_FLIPPERS + 1..=MAX_PER_KIND).contains(&t.flippers.len()) {
            self.err(
                TABLE_FILE,
                "flippers",
                format!(
                    "too many flipper entries: {} (max {MAX_FLIPPERS})",
                    t.flippers.len()
                ),
            );
        }
        self.ordered(
            t.sounds.iter().map(|s| s.id.as_str()),
            "sounds",
            Some(IdKind::Sound),
        );
        self.ordered(
            t.scenes.iter().map(|s| s.id.as_str()),
            "scenes",
            Some(IdKind::Scene),
        );
        self.ordered(t.mechs.iter().map(|m| m.id.as_str()), "mechs", None);
        let mut diverter = 0u16;
        for m in t.mechs.iter().take(MAX_PER_KIND) {
            if m.kind == MechKind::Diverter && self.ids.get(IdKind::Diverter, &m.id).is_none() {
                self.ids.push(IdKind::Diverter, &m.id, diverter);
                diverter = diverter.wrapping_add(1);
            }
        }
        self.ordered(t.splines.iter().map(|s| s.id.as_str()), "splines", None);
        self.ordered(
            t.layer_transitions.iter().map(|s| s.id.as_str()),
            "layer_transitions",
            None,
        );
        self.ordered(t.shots.iter().map(|s| s.id.as_str()), "shots", None);
        self.ordered(t.modes.iter().map(|s| s.id.as_str()), "modes", None);
        if let Some(persist) = &t.persist
            && persist.keys.len() > MAX_PER_KIND
        {
            self.err(
                TABLE_FILE,
                "persist.keys",
                format!(
                    "too many persist key entries: {} (max {MAX_PER_KIND})",
                    persist.keys.len()
                ),
            );
        } else if let Some(persist) = &t.persist {
            let mut seen = Seen::new();
            let paths: Vec<String> = (0..persist.keys.len())
                .map(|i| format!("persist.keys[{i}]"))
                .collect();
            for (i, key) in persist.keys.iter().enumerate() {
                if let Some(first) = seen.check(key.as_str(), &paths[i]) {
                    self.err(
                        TABLE_FILE,
                        &paths[i],
                        format!("duplicate persist key {key:?} (first declared at {first})"),
                    );
                } else {
                    self.ids.push(IdKind::PersistKey, key, i as u16);
                }
            }
            if persist.keys.len() > MAX_PERSIST_KEYS {
                self.warn(
                    TABLE_FILE,
                    "persist.keys",
                    format!(
                        "{} persist keys declared; only the first {MAX_PERSIST_KEYS} are addressable",
                        persist.keys.len()
                    ),
                );
            }
        }
        for (i, name) in BUILTIN_PROFILE_NAMES.iter().enumerate() {
            self.ids.push(IdKind::Profile, name, i as u16);
        }
    }

    /// Unique names; with `kind`, ids in declaration order from 0.
    fn ordered<'a>(
        &mut self,
        names: impl Iterator<Item = &'a str>,
        section: &str,
        kind: Option<IdKind>,
    ) {
        let names: Vec<&str> = names.collect();
        if names.len() > MAX_PER_KIND {
            let label: &str = match kind {
                Some(k) => k.label(),
                None => section.trim_end_matches('s'),
            };
            self.err(
                TABLE_FILE,
                section,
                format!(
                    "too many {label} entries: {} (max {MAX_PER_KIND})",
                    names.len()
                ),
            );
            return;
        }
        let paths: Vec<String> = (0..names.len())
            .map(|i| format!("{section}[{i}]"))
            .collect();
        let mut seen = Seen::new();
        for (i, name) in names.iter().enumerate() {
            if let Some(first) = seen.check(*name, &paths[i]) {
                let label = match kind {
                    Some(k) => k.label(),
                    None => section.trim_end_matches('s'),
                };
                self.err(
                    TABLE_FILE,
                    format!("{}.id", paths[i]),
                    format!("duplicate {label} id {name:?} (first declared at {first})"),
                );
            } else if let Some(kind) = kind {
                self.ids.push(kind, name, i as u16);
            }
        }
    }

    fn table(&mut self, t: &TableManifest) -> Parts {
        self.intern(t);
        let physics = t.contact_defaults().resolve(t.physics.as_ref());

        // Meta files.
        self.file_exists(TABLE_FILE, "meta.playfield_mesh", &t.meta.playfield_mesh);
        self.file_exists(TABLE_FILE, "meta.script_entry", &t.meta.script_entry);
        if t.meta.script_backend().is_none() {
            self.err(
                TABLE_FILE,
                "meta.script_entry",
                format!(
                    "script_entry {:?} must end in .lua or .wasm",
                    t.meta.script_entry
                ),
            );
        }

        // Balls.
        for (i, p) in t.balls.profiles.iter().enumerate() {
            self.resolve(IdKind::Profile, p, format!("balls.profiles[{i}]"));
        }
        for (i, r) in t.balls.restrict.iter().enumerate() {
            self.resolve(
                IdKind::Profile,
                &r.profile,
                format!("balls.restrict[{i}].profile"),
            );
            for (j, &l) in r.layers.iter().enumerate() {
                self.layer(TABLE_FILE, format!("balls.restrict[{i}].layers[{j}]"), l);
            }
        }

        // Physical parameters that must be positive (N9).
        for (i, s) in t.switches.iter().enumerate() {
            if let Some(r) = s.radius
                && (r.is_nan() || r <= 0.0)
            {
                self.err(
                    TABLE_FILE,
                    format!("switches[{i}].radius"),
                    format!("switch radius must be positive, got {r}"),
                );
            }
        }
        for (i, m) in t.magnets.iter().enumerate() {
            for (field, v) in [("d_min", m.d_min), ("range", m.range)] {
                if v.is_nan() || v <= 0.0 {
                    self.err(
                        TABLE_FILE,
                        format!("magnets[{i}].{field}"),
                        format!("magnet {field} must be positive, got {v}"),
                    );
                }
            }
            if m.k_coil.is_nan() || m.k_coil < 0.0 {
                self.err(
                    TABLE_FILE,
                    format!("magnets[{i}].k_coil"),
                    format!("magnet k_coil must not be negative, got {}", m.k_coil),
                );
            }
            if let Some(v) = m.tau_ms
                && (v.is_nan() || v < 0.0)
            {
                self.err(
                    TABLE_FILE,
                    format!("magnets[{i}].tau_ms"),
                    format!("magnet tau_ms must not be negative, got {v}"),
                );
            }
        }

        let tau = t.physics.as_ref().and_then(|p| p.magnet_remanence_tau_ms);
        if let Some(v) = tau
            && (v.is_nan() || v < 0.0)
        {
            self.err(
                TABLE_FILE,
                "physics.magnet_remanence_tau_ms",
                format!("magnet_remanence_tau_ms must not be negative, got {v}"),
            );
        }

        // Switches (SI).
        let switches = t
            .switches
            .iter()
            .map(|s| SwitchSi {
                id: SwitchId(s.number),
                name: s.id.clone(),
                kind: s.kind,
                layer: s.layer,
                position_m: s.position.map(mm3_to_m),
                radius_m: s.radius.map(mm_to_m),
            })
            .collect();

        // Magnets.
        let magnets = t
            .magnets
            .iter()
            .map(|m| MagnetSi {
                id: MagnetId(m.number),
                name: m.id.clone(),
                position_m: mm3_to_m(m.position),
                k_coil: m.k_coil,
                d_min_m: mm_to_m(m.d_min),
                range_m: mm_to_m(m.range),
                tau_s: m.tau_ms.unwrap_or(physics.magnet_remanence_tau_ms) / 1000.0,
            })
            .collect();

        // Flippers.
        let mut stages = Vec::with_capacity(t.flippers.len());
        for (i, f) in t.flippers.iter().enumerate() {
            let p = format!("flippers[{i}]");
            self.resolve(IdKind::Coil, &f.coil, format!("{p}.coil"));
            self.resolve(IdKind::Switch, &f.eos_switch, format!("{p}.eos_switch"));
            if let FlipperStagingDef::AutoSensorThingFlip { trigger_switch, .. } = &f.staging {
                self.resolve(
                    IdKind::Switch,
                    trigger_switch,
                    format!("{p}.staging.trigger_switch"),
                );
            }
            self.layer(
                TABLE_FILE,
                format!("{p}.collision_layer"),
                f.collision_layer,
            );
            if let FlipperShapeDef::CurvedBanana {
                length,
                arc_radius,
                arc_sweep_deg,
                ..
            } = f.shape
                && let Some(msg) = banana_sweep_lint(length, arc_radius, arc_sweep_deg)
            {
                self.warn(TABLE_FILE, format!("{p}.shape.arc_sweep_deg"), msg);
            }
            let upper_input = matches!(
                f.staging,
                FlipperStagingDef::DedicatedButton { input }
                    | FlipperStagingDef::ParallelLinked { input, .. }
                    if matches!(input, CabinetInput::LeftUpper | CabinetInput::RightUpper)
            );
            let linked_upper = matches!(
                f.staging,
                FlipperStagingDef::ParallelLinked { upper: true, .. }
            );
            stages.push(if upper_input || linked_upper || f.collision_layer != 0 {
                FlipperStageHint::Upper
            } else {
                FlipperStageHint::Lower
            });
        }

        // Splines. Every ball the table names (balls.profiles,
        // balls.restrict and dispenser contents), with the layers
        // balls.restrict allows it on (None: any layer), feeds lint (c).
        let mut balls: Vec<Ball<'_>> = Vec::new();
        for name in t
            .balls
            .profiles
            .iter()
            .chain(t.balls.restrict.iter().map(|r| &r.profile))
            .chain(t.dispensers.iter().flat_map(|d| d.contents.iter()))
        {
            if balls.iter().any(|b| b.name == name.as_str()) {
                continue;
            }
            let Some(profile) = builtin_profile(name) else {
                continue;
            };
            let mut restricted = t
                .balls
                .restrict
                .iter()
                .filter(|r| &r.profile == name)
                .peekable();
            let layers = restricted
                .peek()
                .is_some()
                .then(|| restricted.flat_map(|r| r.layers.iter().copied()).collect());
            balls.push(Ball {
                name,
                radius_m: profile.radius_m(),
                layers,
            });
        }
        let splines = t
            .splines
            .iter()
            .enumerate()
            .filter_map(|(i, s)| self.spline(i, s, &balls))
            .collect();

        // Layer transitions.
        let mut transitions = Vec::with_capacity(t.layer_transitions.len());
        for (i, lt) in t.layer_transitions.iter().enumerate() {
            let p = format!("layer_transitions[{i}]");
            self.layer(TABLE_FILE, format!("{p}.from_layer"), lt.from_layer);
            self.layer(TABLE_FILE, format!("{p}.to_layer"), lt.to_layer);
            let (min, max) = (lt.zone.min, lt.zone.max);
            let bad: Vec<&str> = ["x", "y", "z"]
                .into_iter()
                .enumerate()
                .filter(|&(a, _)| min[a] >= max[a])
                .map(|(_, n)| n)
                .collect();
            if !bad.is_empty() {
                self.err(
                    TABLE_FILE,
                    format!("{p}.zone"),
                    format!(
                        "zone min {} must be below max {} on every axis (fails on {})",
                        fmt3(min),
                        fmt3(max),
                        bad.join(", ")
                    ),
                );
            }
            transitions.push(TransitionSi {
                name: lt.id.clone(),
                from_layer: lt.from_layer,
                to_layer: lt.to_layer,
                zone_min_m: mm3_to_m(min),
                zone_max_m: mm3_to_m(max),
            });
        }

        // Dispensers.
        let mut dispensers = Vec::with_capacity(t.dispensers.len());
        for (i, d) in t.dispensers.iter().enumerate() {
            let contents = d
                .contents
                .iter()
                .enumerate()
                .filter_map(|(j, c)| {
                    self.resolve(IdKind::Profile, c, format!("dispensers[{i}].contents[{j}]"))
                        .map(ProfileId)
                })
                .collect();
            dispensers.push(DispenserSi {
                id: pin_core::DispenserId(d.number),
                name: d.id.clone(),
                exit_position_m: mm3_to_m(d.exit_position),
                exit_velocity_m_s: d.exit_velocity,
                contents,
            });
        }

        // Mechs.
        let mut mechs = Vec::with_capacity(t.mechs.len());
        for (i, m) in t.mechs.iter().enumerate() {
            let coil = m.coil.as_ref().and_then(|c| {
                self.resolve(IdKind::Coil, c, format!("mechs[{i}].coil"))
                    .map(pin_core::CoilId)
            });
            let switch = m.switch.as_ref().and_then(|s| {
                self.resolve(IdKind::Switch, s, format!("mechs[{i}].switch"))
                    .map(SwitchId)
            });
            if m.kind == MechKind::NewtonBall
                && let Some(length) = m.length
                && let Err(e) = super::check_newton_path_mm(length)
            {
                self.err(TABLE_FILE, format!("mechs[{i}].length"), e);
            }
            let diverter = (m.kind == MechKind::Diverter)
                .then(|| self.ids.get(IdKind::Diverter, &m.id).map(DiverterId))
                .flatten();
            mechs.push(MechSi {
                name: m.id.clone(),
                kind: m.kind,
                coil,
                switch,
                diverter,
                position_m: m.position.map(mm3_to_m),
            });
        }

        // Shots.
        let mut shots = Vec::with_capacity(t.shots.len());
        for (i, s) in t.shots.iter().enumerate() {
            if s.sequence.is_empty() {
                self.err(
                    TABLE_FILE,
                    format!("shots[{i}].sequence"),
                    "shot sequence is empty",
                );
            }
            let sequence = s
                .sequence
                .iter()
                .enumerate()
                .filter_map(|(j, name)| {
                    self.resolve(IdKind::Switch, name, format!("shots[{i}].sequence[{j}]"))
                        .map(SwitchId)
                })
                .collect();
            shots.push(ShotSi {
                name: s.id.clone(),
                sequence,
                window_s: s.window_ms as f32 / 1000.0,
            });
        }

        // Modes.
        let mut modes = Vec::with_capacity(t.modes.len());
        for (i, m) in t.modes.iter().enumerate() {
            if let Some(scene) = self.resolve(
                IdKind::Scene,
                &m.start_scene,
                format!("modes[{i}].start_scene"),
            ) {
                modes.push(ModeSi {
                    name: m.id.clone(),
                    start_scene: SceneId(scene),
                });
            }
        }

        // Sounds and scenes.
        for (i, s) in t.sounds.iter().enumerate() {
            self.file_exists(TABLE_FILE, format!("sounds[{i}].file"), &s.file);
        }
        for (i, s) in t.scenes.iter().enumerate() {
            self.file_exists(TABLE_FILE, format!("scenes[{i}].file"), &s.file);
        }

        // DOF.
        if let Some(dof) = &t.dof {
            for (i, m) in dof.map.iter().enumerate() {
                if let Some(c) = &m.coil {
                    self.resolve(IdKind::Coil, c, format!("dof.map[{i}].coil"));
                }
                if let Some(s) = &m.switch {
                    self.resolve(IdKind::Switch, s, format!("dof.map[{i}].switch"));
                }
                if let Some(l) = &m.lamp {
                    self.resolve(IdKind::Lamp, l, format!("dof.map[{i}].lamp"));
                }
            }
        }

        // Flipper configs (only when every name resolved).
        let flippers = if self.errors.is_empty() {
            t.flippers
                .iter()
                .enumerate()
                .filter_map(|(i, f)| {
                    f.to_config(FlipperId(i as u16), &self.ids, &physics)
                        .map_err(|e| {
                            self.errors.push(ValidationError::new(
                                TABLE_FILE,
                                format!("flippers[{i}]"),
                                e.to_string(),
                            ))
                        })
                        .ok()
                })
                .collect()
        } else {
            Vec::new()
        };

        Parts {
            ids: TableIds::default(),
            physics,
            flippers,
            stages,
            switches,
            magnets,
            splines,
            transitions,
            dispensers,
            mechs,
            shots,
            modes,
            backbox: None,
        }
    }

    fn spline_error(&mut self, path: &str, e: SplineError) {
        self.err(TABLE_FILE, path, format!("spline does not construct: {e}"));
    }

    fn length_error(&mut self, p: &str, length_m: f32) {
        self.err(
            TABLE_FILE,
            format!("{p}.points"),
            format!(
                "the spline is {length_m:.1} m long; a spline may be at most {} m long",
                guide_lint::MAX_SPLINE_LENGTH_M
            ),
        );
    }

    /// Counts a spline against the table-wide limits; `false` once they are
    /// passed. Called before the guide build and the lints, the costly part.
    fn charge_spline(&mut self, s: &SplineDef, length_m: f32) -> bool {
        if self.splines_over {
            return false;
        }
        self.spline_length_m += length_m;
        self.spline_points += s.points.len();
        let what = if self.spline_length_m > MAX_TOTAL_SPLINE_LENGTH_M {
            format!("at most {MAX_TOTAL_SPLINE_LENGTH_M} m of splines")
        } else if self.spline_points > MAX_TOTAL_SPLINE_POINTS {
            format!("at most {MAX_TOTAL_SPLINE_POINTS} spline through-points")
        } else {
            return true;
        };
        self.splines_over = true;
        self.err(
            TABLE_FILE,
            "splines",
            format!(
                "a table may have {what} in all; spline {:?} goes past that \
                 ({:.1} m, {} points so far)",
                s.id, self.spline_length_m, self.spline_points
            ),
        );
        false
    }

    /// A checker without a bundle, for [`super::check_spline`].
    pub(super) fn detached() -> Self {
        Checker {
            vfs: None,
            errors: Vec::new(),
            warnings: Vec::new(),
            ids: TableIds::default(),
            suggest_budget: SUGGEST_WORK_BUDGET,
            spline_length_m: 0.0,
            spline_points: 0,
            splines_over: false,
        }
    }

    /// Checks one spline as the table check does, with no ball profiles
    /// (lint (c) is skipped).
    pub(super) fn lone_spline(&mut self, i: usize, s: &SplineDef) {
        let _ = self.spline(i, s, &[]);
    }

    fn spline(&mut self, i: usize, s: &SplineDef, balls: &[Ball<'_>]) -> Option<SplineSi> {
        let p = format!("splines[{i}]");
        self.layer(TABLE_FILE, format!("{p}.layer"), s.layer);
        if s.points.len() < 2 {
            self.err(
                TABLE_FILE,
                format!("{p}.points"),
                format!("a spline needs at least 2 points, got {}", s.points.len()),
            );
            return None;
        }
        if s.points.len() > MAX_SPLINE_POINTS {
            self.err(
                TABLE_FILE,
                format!("{p}.points"),
                format!(
                    "a spline may have at most {MAX_SPLINE_POINTS} through-points, got {}; \
                     split it into several splines or use fewer points",
                    s.points.len()
                ),
            );
            return None;
        }
        let mut points: Vec<[f32; 3]> = s.points.iter().map(|&q| mm3_to_m(q)).collect();
        if let Some(j) = points.iter().position(|&q| {
            let d = Vec3::from_array(q).length();
            d.is_nan() || d > MAX_SPLINE_COORD_M
        }) {
            self.err(
                TABLE_FILE,
                format!("{p}.points[{j}]"),
                format!(
                    "point {} lies {:.1} m from the origin; spline points must lie within \
                     {MAX_SPLINE_COORD_M} m of it",
                    fmt3(s.points[j]),
                    Vec3::from_array(points[j]).length()
                ),
            );
            return None;
        }
        let chords: f32 = points
            .windows(2)
            .map(|w| Vec3::from_array(w[0]).distance(Vec3::from_array(w[1])))
            .sum();
        if chords > guide_lint::MAX_SPLINE_LENGTH_M {
            self.length_error(&p, chords);
            return None;
        }
        let mut ok = true;
        for j in 1..points.len() {
            if points[j] == points[j - 1] {
                self.err(
                    TABLE_FILE,
                    format!("{p}.points[{j}]"),
                    format!(
                        "point {} repeats the previous point {}",
                        fmt3(s.points[j]),
                        fmt3(s.points[j - 1])
                    ),
                );
                ok = false;
            }
        }
        let roll_deg: Vec<f32> = match &s.roll_deg {
            Some(r) => {
                if r.len() != s.points.len() {
                    self.err(
                        TABLE_FILE,
                        format!("{p}.roll_deg"),
                        format!(
                            "{} roll angles given for {} points (one per point is required)",
                            r.len(),
                            s.points.len()
                        ),
                    );
                    ok = false;
                }
                r.clone()
            }
            None => vec![0.0; s.points.len()],
        };
        let gauge_m = s.gauge.map(mm_to_m);
        if s.kind == SplineKind::Wireform {
            match s.gauge {
                Some(g) if g > 0.0 => {}
                Some(g) => {
                    self.err(
                        TABLE_FILE,
                        format!("{p}.gauge"),
                        format!("wireform gauge must be positive, got {g}"),
                    );
                    ok = false;
                }
                None => {
                    self.err(TABLE_FILE, format!("{p}.gauge"), "a wireform needs a gauge");
                    ok = false;
                }
            }
        }
        if !ok {
            return None;
        }

        // Near-closed guides are snapped closed (2.1 review).
        let first = Vec3::from_array(points[0]);
        let last_index = points.len() - 1;
        let closed = s.kind == SplineKind::Guide
            && first.distance(Vec3::from_array(points[last_index])) <= CLOSE_SNAP_M;
        if closed {
            points[last_index] = points[0];
            if points[last_index - 1] == points[last_index] {
                self.err(
                    TABLE_FILE,
                    format!("{p}.points[{last_index}]"),
                    "closing point repeats the previous point after snapping closed",
                );
                return None;
            }
        }
        let through: Vec<Vec3> = points.iter().map(|&q| Vec3::from_array(q)).collect();
        let built = if closed {
            CubicSpline::interpolate_closed(&through)
        } else {
            CubicSpline::interpolate(&through)
        };
        let spline = match built {
            Ok(spline) => spline,
            Err(SplineError::TooFewPoints) if closed => {
                self.err(
                    TABLE_FILE,
                    format!("{p}.points"),
                    format!(
                        "a closed guide needs at least 4 points (3 distinct), got {}",
                        points.len()
                    ),
                );
                return None;
            }
            Err(e) => {
                self.spline_error(&format!("{p}.points"), e);
                return None;
            }
        };
        let length: f32 = guide_lint::segment_lengths(&spline).iter().sum();
        if length > guide_lint::MAX_SPLINE_LENGTH_M {
            self.length_error(&p, length);
            return None;
        }
        if !self.charge_spline(s, length) {
            return None;
        }
        // The near-cusp lint reads the centerline before `Wireform::new`
        // consumes it; it warns only once the wireform builds.
        let near_cusp = match s.kind {
            SplineKind::Wireform => wireform_lint::near_cusp(&spline),
            SplineKind::Guide => None,
        };
        let constructed = match s.kind {
            SplineKind::Guide => GuideCurve::new(spline, 0.0).map(Some),
            SplineKind::Wireform => {
                Wireform::new(spline, &roll_deg, gauge_m.unwrap_or(0.0), Vec3::Z).map(|_| None)
            }
        };
        let guide = match constructed {
            Ok(guide) => guide,
            Err(e) => {
                self.spline_error(&p, e);
                return None;
            }
        };

        // A wireform centerline whose speed nearly vanishes: a warning
        // (#137; known limit).
        if let Some(c) = near_cusp {
            self.warn(TABLE_FILE, p.clone(), wireform_lint::message(c));
        }

        // Uneven through-point spacing: a warning (2.1 item).
        let spacing: Vec<f32> = through.windows(2).map(|w| w[0].distance(w[1])).collect();
        let (lo, hi) = spacing
            .iter()
            .fold((f32::INFINITY, 0.0f32), |(lo, hi), &d| {
                (min_f32(lo, d), max_f32(hi, d))
            });
        if lo > 0.0 && hi / lo > SPACING_RATIO_WARN {
            self.warn(
                TABLE_FILE,
                format!("{p}.points"),
                format!(
                    "uneven through-point spacing: {:.1} mm to {:.1} mm (ratio {:.1} > {SPACING_RATIO_WARN}); \
                     the curve may overshoot between points",
                    lo * 1000.0,
                    hi * 1000.0,
                    hi / lo
                ),
            );
        }
        if let Some(guide) = &guide {
            // The widest ball allowed on this guide's layer.
            let widest = balls
                .iter()
                .filter(|b| b.layers.as_ref().is_none_or(|l| l.contains(&s.layer)))
                .fold(None, |w: Option<&Ball<'_>>, b| match w {
                    Some(w) if w.radius_m >= b.radius_m => Some(w),
                    _ => Some(b),
                });
            self.guide_lints(&p, guide, closed, &spacing, widest);
        }
        Some(SplineSi {
            name: s.id.clone(),
            kind: s.kind,
            layer: s.layer,
            gauge_m,
            points_m: points,
            roll_rad: roll_deg.iter().map(|&d| deg_to_rad(d)).collect(),
            closed,
        })
    }

    /// Guide authoring lints (b)–(d), warnings at `splines[i]` (see
    /// [`guide_lint`](super::guide_lint)). `spacing[j]` is the distance from
    /// through-point `j` to `j + 1`, metres.
    fn guide_lints(
        &mut self,
        p: &str,
        guide: &GuideCurve,
        closed: bool,
        spacing: &[f32],
        widest: Option<&Ball<'_>>,
    ) {
        let bends = guide_lint::segment_bends(guide.spline());
        let mm = |m: f64| m * 1000.0;
        if let Some((bend, j, s)) = guide_lint::spacing_lint(&bends, spacing, closed) {
            let seg = bend.t.floor() as usize;
            let what = if bend.radius_m == 0.0 {
                "the curve reverses (a cusp, radius 0.0 mm)".to_owned()
            } else {
                format!("the radius of curvature is {:.1} mm", mm(bend.radius_m))
            };
            self.warn(
                TABLE_FILE,
                p,
                format!(
                    "through-point spacing {:.1} mm (points[{j}] to points[{}]) is not below the \
                     bend next to it: between points[{seg}] and points[{}] {what}; \
                     add through-points or soften the bend",
                    s * 1000.0,
                    j + 1,
                    seg + 1
                ),
            );
        }
        let bend = guide_lint::tightest_of(&bends);
        if !guide.is_level()
            && let Some(ball) = widest
            && f64::from(ball.radius_m) > bend.radius_m
        {
            self.warn(
                TABLE_FILE,
                p,
                format!(
                    "ball profile {:?} (radius {:.1} mm) is wider than this sloped guide's \
                     tightest bend (radius {:.1} mm, near points[{}]); the ball slides \
                     slowly there: soften the bend or build the ramp as a wireform",
                    ball.name,
                    ball.radius_m * 1000.0,
                    mm(bend.radius_m),
                    bend.t.round() as usize
                ),
            );
        }
        match guide_lint::gap_lint(guide, closed, &bends) {
            Some(GapLint::Hairline(gap)) => self.warn(
                TABLE_FILE,
                p,
                format!(
                    "the open ends are only {:.3} mm apart (hairline gap); close the guide or open the gap",
                    gap * 1000.0
                ),
            ),
            Some(GapLint::EndNearWall { distance, t }) => self.warn(
                TABLE_FILE,
                p,
                format!(
                    "an open end is only {:.3} mm from the guide's own wall near points[{}]; \
                     close the guide or open the gap",
                    distance * 1000.0,
                    t.round() as usize
                ),
            ),
            Some(GapLint::DoublesBack { t: Some(t) }) => self.warn(
                TABLE_FILE,
                p,
                format!(
                    "the curve doubles back or touches itself near points[{}] (no clearance \
                     proven); even out the through-point spacing or move the points apart",
                    t.round() as usize
                ),
            ),
            // Only `GuideCurve::reach()` is 0: either an open end comes within
            // about 0.1 mm of the guide's own wall, or the guide is a long
            // coil whose clearance (lane) table ran out of budget. The physics
            // API cannot tell these apart, so the text covers both and names
            // no location (4.1-H follow-ups (b), (c); 4.3).
            Some(GapLint::DoublesBack { t: None }) => self.warn(
                TABLE_FILE,
                p,
                "no clearance could be proven along this guide, so balls may slide slowly \
                 along it: either an open end nearly touches the guide's own wall (close the \
                 guide or open the gap), or the guide is a long coil whose clearance table ran \
                 out of budget (split it into several guides or use fewer turns)",
            ),
            None => {}
        }
    }

    fn backglass(&mut self, b: &BackglassManifest, table_parsed: bool) {
        let f = BACKGLASS_FILE;
        for (i, layer) in b.translite.layers.iter().enumerate() {
            self.file_exists(f, format!("translite.layers[{i}].file"), &layer.file);
            if let Some(mask) = &layer.lamp_mask
                && !b.lamp_masks.iter().any(|m| &m.id == mask)
            {
                self.unknown(
                    f,
                    format!("translite.layers[{i}].lamp_mask"),
                    "lamp mask",
                    mask,
                    b.lamp_masks.iter().map(|m| m.id.as_str()),
                );
            }
        }
        let mut seen = Seen::new();
        let paths: Vec<String> = (0..b.lamp_masks.len())
            .map(|i| format!("lamp_masks[{i}]"))
            .collect();
        for (i, m) in b.lamp_masks.iter().enumerate() {
            let p = &paths[i];
            if let Some(first) = seen.check(m.id.as_str(), p) {
                self.err(
                    f,
                    format!("{p}.id"),
                    format!(
                        "duplicate lamp mask id {:?} (first declared at {first})",
                        m.id
                    ),
                );
            }
            self.file_exists(f, format!("{p}.file"), &m.file);
            if table_parsed && self.ids.get(IdKind::Lamp, &m.lamp).is_none() {
                self.unknown_id(f, format!("{p}.lamp"), IdKind::Lamp, &m.lamp);
            }
        }
        let sd = &b.score_display;
        match sd.mode {
            ScoreDisplayMode::Dmd if sd.dmd.is_none() => self.err(
                f,
                "score_display.dmd",
                "score_display.mode is \"dmd\" but there is no score_display.dmd table",
            ),
            ScoreDisplayMode::Lcd if sd.lcd.is_none() => self.err(
                f,
                "score_display.lcd",
                "score_display.mode is \"lcd\" but there is no score_display.lcd table",
            ),
            _ => {}
        }
        let dmd = sd.dmd.iter().flat_map(|d| {
            [
                ("dmd.width", d.width, DMD_WIDTH),
                ("dmd.height", d.height, DMD_HEIGHT),
            ]
        });
        let lcd = sd.lcd.iter().flat_map(|l| {
            [
                ("lcd.width", l.width, LCD_SIDE),
                ("lcd.height", l.height, LCD_SIDE),
            ]
        });
        for (field, v, range) in dmd.chain(lcd) {
            if !range.contains(&v) {
                self.err(
                    f,
                    format!("score_display.{field}"),
                    format!("{field} must be {range:?}, got {v}"),
                );
            }
        }
        if let Some(bb) = &b.backbox {
            let c = &bb.camera;
            if !(c.fov_deg > 0.0 && c.fov_deg < 180.0) {
                self.err(
                    f,
                    "backbox.camera.fov_deg",
                    format!(
                        "fov_deg must be between 0 and 180 (exclusive), got {}",
                        c.fov_deg
                    ),
                );
            }
            // Compared in metres, as the renderer sees them.
            if mm3_to_m(c.position) == mm3_to_m(c.look_at) {
                self.err(
                    f,
                    "backbox.camera.look_at",
                    format!("look_at must differ from position, got {}", fmt3(c.look_at)),
                );
            }
            self.file_exists(f, "backbox.scene", &bb.scene);
            if !(4..=7).contains(&bb.collision_layer) {
                self.err(
                    f,
                    "backbox.collision_layer",
                    format!(
                        "layer {} must be 4..=7 (layers 0-3 are the playfield, upper deck, wireform and subway)",
                        bb.collision_layer
                    ),
                );
            }
        }
    }
}

/// The warning text for a `CurvedBanana` whose authored sweep disagrees with
/// the one its chord and radius imply, or `None` when it agrees (within
/// [`TOLERANCE_DEG`]) or when the arc cannot exist (non-finite values,
/// `arc_radius <= 0`, chord longer than the diameter): those are not this
/// lint's concern.
pub(crate) fn banana_sweep_lint(length_mm: f32, radius_mm: f32, sweep_deg: f32) -> Option<String> {
    let (l, r, s) = (
        f64::from(length_mm),
        f64::from(radius_mm),
        f64::from(sweep_deg),
    );
    if !(l.is_finite() && r.is_finite() && s.is_finite()) || r <= 0.0 {
        return None;
    }
    let ratio = l / (2.0 * r);
    if !(-1.0..=1.0).contains(&ratio) {
        return None;
    }
    let implied = (2.0 * libm::asin(ratio)).to_degrees();
    ((s.abs() - implied).abs() > TOLERANCE_DEG).then(|| {
        format!(
            "arc_sweep_deg: authored |sweep| {:.1} deg, but length {l} mm on arc_radius {r} mm \
             implies {implied:.1} deg (tolerance {TOLERANCE_DEG} deg); the arc is fixed by length \
             and radius, and only the sign of arc_sweep_deg is used (bend direction)",
            s.abs()
        )
    })
}

#[cfg(test)]
mod banana_lint_tests {
    use super::banana_sweep_lint as lint;

    #[test]
    fn impossible_arcs_are_silent() {
        for (l, r, s) in [
            (250.0, 100.0, 30.0),
            (80.0, 0.0, 30.0),
            (80.0, -5.0, 30.0),
            (f32::NAN, 100.0, 30.0),
            (80.0, f32::NAN, 30.0),
            (80.0, 100.0, f32::NAN),
            (80.0, 100.0, f32::INFINITY),
            (f32::INFINITY, 100.0, 30.0),
        ] {
            assert!(lint(l, r, s).is_none(), "{l} {r} {s}");
        }
    }

    #[test]
    fn chord_equal_to_diameter_is_a_half_turn() {
        assert!(lint(200.0, 100.0, 180.0).is_none());
        assert!(lint(200.0, 100.0, 30.0).is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CodeRabbit PR 4: 10 000 references to an unknown coil among 10 000
    /// declared coils are all reported, but suggestion work stops at the
    /// per-manifest budget instead of running 10^8 distance computations.
    #[test]
    fn suggestion_work_is_bounded_per_manifest() {
        let mut checker = Checker::detached();
        for i in 0..10_000u16 {
            checker.ids.push(IdKind::Coil, &format!("c{i:05}"), i);
        }
        for i in 0..10_000 {
            assert_eq!(
                checker.resolve(IdKind::Coil, "c0000x", format!("mechs[{i}].coil")),
                None
            );
        }
        assert_eq!(checker.errors.len(), 10_000);
        assert_eq!(checker.suggest_budget, 0);
        let hinted = checker
            .errors
            .iter()
            .filter(|e| e.message.contains("did you mean"))
            .count();
        assert!(hinted > 0 && hinted < 1_000, "{hinted} suggestions");
        assert_eq!(
            checker.errors[0].message,
            "unknown coil \"c0000x\" (did you mean \"c00000\"?)"
        );
        assert_eq!(checker.errors[9_999].message, "unknown coil \"c0000x\"");
    }
    /// #137: a wireform whose centerline nearly stops (61 mm
    /// then 300 mm along one line) loads with one near-cusp warning at its
    /// own `splines[i]` path; the same points as a guide, or a wireform of
    /// equal steps, draw none. Warnings only: no error.
    #[test]
    fn near_cusp_wireform_warns_and_guide_does_not() {
        use pin_core::schema::table::SplineDef;
        let def = |kind: SplineKind, step: f32| SplineDef {
            id: "w".into(),
            kind,
            layer: 2,
            gauge: (kind == SplineKind::Wireform).then_some(19.0),
            points: vec![
                [100.0, 100.0, 30.0],
                [100.0, 100.0 + step, 30.0],
                [100.0, 400.0 + step, 30.0],
            ],
            roll_deg: None,
        };
        let near = |e: &ValidationError| e.message.contains("nearly vanishes");
        let (errors, warnings) = super::super::check_spline(3, &def(SplineKind::Wireform, 61.0));
        assert!(errors.is_empty(), "{errors:?}");
        let hits: Vec<_> = warnings.iter().filter(|w| near(w)).collect();
        assert_eq!(hits.len(), 1, "{warnings:?}");
        assert_eq!(hits[0].path, "splines[3]");
        assert_eq!(hits[0].file, TABLE_FILE);
        assert!(
            hits[0].message.contains("points[0] and points[1]"),
            "{}",
            hits[0].message
        );
        let (_, warnings) = super::super::check_spline(3, &def(SplineKind::Guide, 61.0));
        assert!(!warnings.iter().any(near), "{warnings:?}");
        let (errors, warnings) = super::super::check_spline(3, &def(SplineKind::Wireform, 300.0));
        assert!(
            errors.is_empty() && !warnings.iter().any(near),
            "{warnings:?}"
        );
    }
}
