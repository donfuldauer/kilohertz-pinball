//! `layout.toml` to `.glb` generation.
//!
//! Owner: Subphase 4.3.
//!
//! [`generate`] turns a declarative [`LayoutManifest`]
//! and a hand-written base [`TableManifest`] (switches, coils, lamps, rules,
//! splines) into a bundle's `playfield.glb` and the matching `table.toml`;
//! [`write_bundle`] writes both into a bundle folder. The same inputs always
//! give byte-identical outputs.
//!
//! # What is generated
//!
//! The glTF uses the table frame (`x` across, `y` up the table, `z` the
//! playfield normal) in **metres**, one node per element with its own mesh
//! (one triangle primitive), identity transforms.
//!
//! | layout element | node(s) | collider | `table.toml` |
//! |---|---|---|---|
//! | `[playfield]` | `floor`: the playfield rectangle at z = 0 as one triangle mesh (layer 0, material `wood`) | yes | — |
//! | `[[decks]]` | `decks[i]`: the outline at `z` (window decks follow `slope_y`), one triangle mesh, layer `layer` | yes | — |
//! | `[[walls]]` | `walls[i]`: the polyline extruded from z = 0 to `wall_height` (zero-thickness, two-sided) | yes | — |
//! | `[[posts]]` | `posts[i]`: a cylinder to `wall_height`, material `rubber` or `steel` | yes | — |
//! | `[[lanes]]` | `tablegen:lanes[i].left` / `.right`: visual walls of the two rails | no | two level guide `[[splines]]` with those ids |
//! | `[[ramps]]` | `ramps[i]`: visual rails (wireform) or wall (guide) of the referenced spline | no | a `[[layer_transitions]]` entry `tablegen:ramps[i].entry` (0 to the spline's layer) when the spline's layer is not 0: the zone starts at the spline's first point and lies along its start tangent, `entry_width` long and wide (see `entry.rs`) |
//! | `[[inserts]]` | `inserts[i]`: the shape 0.1 mm above the floor, extras `lamp` | no | — |
//! | walls, posts, guide splines, rollover switches, flippers | `visual:<owner>` (and `visual:<owner>#<detail>`): the parts kit's visual nodes, after every other node (see [`crate::parts`]); a wall bound to a gate or diverter of the base table (`[[mechs]]` id `walls[i]`, see [`crate::parts::is_mech_bound`]) has **no** `visual:` node: the mech's moving `mech:<id>.<part>` node draws it (#281) | no | — |
//! | `[[mechs]]`, `[[magnets]]` | `mech:<id>.<part>` (moving) and `visual:mech:<id>#<detail>`, after the visual nodes above; a diverter's blade is its rest-set colliders (`<id>.off`) or a flush plate (see [`crate::parts`]) | no | — |
//!
//! Walls and posts take their height from their resolved part style
//! (`TableManifest::all_parts`; unset means `wall_height`), for the
//! collider and its visual alike.
//!
//! Collider nodes are their own collision geometry (a two-sided triangle
//! mesh): extras `collider: true`, `collision_layer`, and `material` (the
//! physics material name, also the glTF material's name). Guide and ramp
//! nodes are visual only (`collider: false`); their collision shape is the
//! spline the loader builds from `table.toml`, and their extras name it
//! (`guide` / `spline`). Collider meshes (faceted posts) and guide ribbons
//! (sampled from the loader-built spline) stay within 0.02 mm of the
//! collision shape. Wireform ramp rails are an exception: the physics rails
//! are zero-thickness curves, and the visual tubes (1.5 mm radius) are
//! centred on them, so their surface is 1.5 mm from the rail (the tube axes
//! follow the rails within the tolerance).
//!
//! Generated lane rails are checked with the loader's own spline check
//! (`pin_assets::validate::check_spline`): a rail that would draw any loader
//! error or authoring warning (too long, crossing itself, hairline gap, ...)
//! refuses its lane. The tool does not validate the rest of the base table
//! beyond the splines ramps reference; run `load_table` on the output.
//!
//! Generated `table.toml` entries have ids starting with
//! [`GENERATED_PREFIX`]; a re-run (with the generated `table.toml` as the
//! base) drops them first, so they are replaced, never duplicated.
//! `meta.playfield_mesh` is set to `playfield.glb`.
//!
//! [`generate_with_art`] (#109 KP-028) gives the same nodes
//! and `table.toml`, but its glb maps the playfield art
//! ([`PLAYFIELD_ART_FILE`], `pin_assetgen`'s `img_playfield`) onto the
//! floor with planar UVs (decks get the UVs too) and an appended
//! `playfield_art` material that the floor uses (#427 KP-181; decks keep
//! their flat material); [`generate`] stays without
//! it, because the loader refuses a glb whose image file is missing.
//!
//! A layout that cannot be generated validly is an error naming the element
//! (`walls[2]`, `lanes[0]`, ...); nothing is written. A ramp entry zone that
//! would overlap a transition from the ramp's layer back to layer 0 is such
//! an error. [`GeneratedTable::warnings`] holds findings that do not stop
//! generation: a transition leading to a layer `N > 0` that has no exit
//! zone (a transition from `N`) over area without a layer-`N` deck under it.
//! The same layer-exit lint (one implementation, in `entry.rs`) also runs
//! from `pin_tablegen validate <bundle>` as a `Feature::LayerExit` warning
//! of the clearance report, so hand-edited and older bundles get it too.
//!
//! The outputs must fit the loader's budgets. A generated `table.toml`
//! over `pin_assets::validate::MAX_MANIFEST_BYTES` is an error naming the
//! kind with the most generated entries (`lanes`: two rail splines each;
//! `ramps`: one entry transition each; `table.toml` when the hand-written
//! base alone is too big). Splines (hand-written and generated together)
//! over the loader's table-wide length or through-point total are an error
//! naming the lane, or the base's `splines[i]`, that passes it. A `playfield.glb` over a default
//! [`GltfLimits`] budget is an error naming the element (nodes, vertices,
//! indices, geometry bytes) or, for its JSON chunk, the kind with the most
//! nodes (`walls`, `inserts`, ...).

mod cli;
pub(crate) mod entry;
pub(crate) mod finishes;
pub(crate) mod geom;
pub(crate) mod glb;
mod guides;
pub(crate) mod materials;
pub(crate) mod mesh;
mod models;

pub use cli::{CliError, run_cli};

use core::fmt;
use glam::Vec3;
use pin_assets::GltfLimits;
use pin_assets::validate::{
    MAX_MANIFEST_BYTES, MAX_SPLINE_LENGTH_M, MAX_SPLINE_POINTS, MAX_TOTAL_SPLINE_LENGTH_M,
    MAX_TOTAL_SPLINE_POINTS, spline_length_m,
};
use pin_core::Material;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::LayoutManifest;
use pin_core::schema::cabinet::{
    CABINET_FILE, CabinetGeometry, CabinetManifest, playfield_attitude,
};
use pin_core::schema::layout::{InsertShape, LaneKind};
use pin_core::schema::table::{
    LayerTransitionDef, SplineDef, SplineKind, SwitchKind, TableManifest,
};
use pin_core::units::{mm_to_m, mm3_to_m};
use pin_physics::world::{CubicSpline, GuideCurve, Wireform};
use std::path::Path;

use crate::parts::{BACKBOX_PREFIX, FlipperStyle, VISUAL_PREFIX, flipper_visual_styled, kit};
use glb::{Extras, FlatMaterial, Node};
use mesh::Mesh;
use pin_core::schema::parts::{PartKind, PartLibrary, ResolvedPart};

/// Id prefix of every generated `table.toml` entry.
pub const GENERATED_PREFIX: &str = "tablegen:";
/// First line of every generated `table.toml`.
pub const GENERATED_HEADER: &str =
    "# Generated by pin_tablegen from layout.toml and a base table.toml.\n";
/// File name of the generated playfield glTF.
pub const PLAYFIELD_FILE: &str = "playfield.glb";
/// File name of the generated manifest.
pub const TABLE_FILE: &str = "table.toml";
/// Bundle path of the playfield art [`generate_with_art`] maps onto the
/// floor: `pin_assetgen`'s stable asset `img_playfield`.
pub const PLAYFIELD_ART_FILE: &str = "art/playfield.png";
/// Largest coordinate (absolute, mm) of any layout point, and largest
/// playfield width or length.
pub const MAX_COORD_MM: f32 = 5000.0;
/// Largest wall height, deck height, post radius, lane width, insert size
/// and ramp entry width, mm.
pub const MAX_SIZE_MM: f32 = 1000.0;
/// Smallest playfield size, wall height, deck height, post radius, lane
/// width, insert size and ramp entry width, mm: below it generated extents
/// (a ramp's entry zone) collapse in `f32` at playfield coordinates.
pub const MIN_SIZE_MM: f32 = 0.1;
/// Most points of one wall, lane or deck outline.
pub const MAX_ELEMENT_POINTS: usize = 1024;
/// Height of an insert above its floor, mm.
pub const INSERT_LIFT_MM: f32 = 0.1;
/// Radius of a visual wireform rail, mm.
const WIRE_RADIUS_MM: f32 = 1.5;
/// Sides of a visual wireform rail.
const WIRE_SIDES: usize = 8;

/// A generated bundle: `playfield.glb` and `table.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct GeneratedTable {
    /// `playfield.glb` bytes.
    pub glb: Vec<u8>,
    /// Optional bundle-local simulator settings read by [`generate_from_dir`].
    pub tuning: Option<Vec<u8>>,
    /// The merged manifest (equal to `table_toml` parsed).
    pub table: TableManifest,
    /// `table.toml` text.
    pub table_toml: String,
    /// Findings that do not stop generation, at `table.toml` paths: the
    /// layer-exit lint (a transition leads to a layer that has no exit zone
    /// over unsupported area; see the [module docs](self)). The command
    /// line prints them as `warning: ...` lines.
    pub warnings: Vec<pin_assets::ValidationError>,
}

/// Why a layout cannot be generated: the offending element (a TOML path of
/// `layout.toml` such as `walls[2]`, or `ramps[0]` for a missing spline)
/// and what is wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenError {
    /// Layout element, e.g. `walls[2]` or `playfield`.
    pub element: String,
    /// What is wrong.
    pub message: String,
}

impl GenError {
    fn new(element: impl Into<String>, message: impl Into<String>) -> Self {
        GenError {
            element: element.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for GenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.element, self.message)
    }
}

impl std::error::Error for GenError {}

/// Parses `layout.toml` text (the CLI's parse path). Errors name the file.
pub fn parse_layout(text: &str) -> Result<LayoutManifest, GenError> {
    LayoutManifest::from_toml_str(text).map_err(|e| GenError::new("layout.toml", e.to_string()))
}

/// Parses `layout.toml` bytes (UTF-8 required).
pub fn parse_layout_bytes(bytes: &[u8]) -> Result<LayoutManifest, GenError> {
    let text = core::str::from_utf8(bytes)
        .map_err(|e| GenError::new("layout.toml", format!("not valid UTF-8 text: {e}")))?;
    parse_layout(text)
}

/// Writes `playfield.glb` and `table.toml` into `dir` (created if needed).
///
/// Both files are staged under temporary names before either output is
/// replaced; an existing output is moved aside and restored if a later
/// replacement fails, so a failure leaves the previous pair in place.
///
/// Concurrent calls (threads or processes) targeting the same folder are
/// serialised by an exclusive lock on [`LOCK_FILE`] inside `dir`, held
/// through staging, replacement, rollback and cleanup. Only `dir` itself
/// needs to be writable.
pub fn write_bundle(generated: &GeneratedTable, dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))?;
    lock.lock()?;
    // The file guard releases the lock on return.
    write_bundle_locked(generated, dir)
}

/// The lock file [`write_bundle`] holds while writing into a bundle folder.
/// It stays in the folder after the write: removing a lock file another
/// writer may already have opened would let two writers in at once. Bundle
/// loading reads only the files the manifests name, so it is ignored.
pub const LOCK_FILE: &str = ".tablegen-lock";

fn write_bundle_locked(generated: &GeneratedTable, dir: &Path) -> std::io::Result<()> {
    let files = [
        (PLAYFIELD_FILE, generated.glb.as_slice()),
        (TABLE_FILE, generated.table_toml.as_bytes()),
    ];
    crate::backbox::cli::write_staged(&files, generated.tuning.as_deref(), dir)
}

/// Checks a finite value lies in `lo..=hi` (`lo` exclusive when
/// `positive`).
fn in_range(element: &str, what: &str, v: f32, positive: bool, hi: f32) -> Result<(), GenError> {
    let ok = v.is_finite() && v <= hi && if positive { v >= MIN_SIZE_MM } else { v >= -hi };
    if ok {
        Ok(())
    } else if positive {
        Err(GenError::new(
            element,
            format!("{what} must be a number from {MIN_SIZE_MM} to {hi} mm, got {v}"),
        ))
    } else {
        Err(GenError::new(
            element,
            format!("{what} must lie within ±{hi} mm, got {v}"),
        ))
    }
}

fn check_point(element: &str, what: &str, p: [f32; 2]) -> Result<(), GenError> {
    in_range(element, what, p[0], false, MAX_COORD_MM)?;
    in_range(element, what, p[1], false, MAX_COORD_MM)
}

/// Checks a point list: count, range, no point repeating the previous one.
fn check_points(element: &str, points: &[[f32; 2]], min: usize) -> Result<(), GenError> {
    if points.len() < min {
        return Err(GenError::new(
            element,
            format!("needs at least {min} points, got {}", points.len()),
        ));
    }
    if points.len() > MAX_ELEMENT_POINTS {
        return Err(GenError::new(
            element,
            format!(
                "has {} points, more than the {MAX_ELEMENT_POINTS} allowed",
                points.len()
            ),
        ));
    }
    for (j, &p) in points.iter().enumerate() {
        check_point(element, &format!("points[{j}]"), p)?;
        if j > 0 && p == points[j - 1] {
            return Err(GenError::new(
                element,
                format!("points[{j}] {p:?} repeats the previous point"),
            ));
        }
    }
    Ok(())
}

fn m2(p: [f32; 2]) -> [f64; 2] {
    [f64::from(mm_to_m(p[0])), f64::from(mm_to_m(p[1]))]
}

fn m3(p: [f32; 2], z_mm: f32) -> [f32; 3] {
    mm3_to_m([p[0], p[1], z_mm])
}

/// Material list built in order of first use.
#[derive(Default)]
struct Materials {
    textures: glb::ModelTextures,
    list: Vec<FlatMaterial>,
}

impl Materials {
    fn index(&mut self, m: FlatMaterial) -> usize {
        match self.list.iter().position(|x| x.name == m.name) {
            Some(i) => i,
            None => {
                self.list.push(m);
                self.list.len() - 1
            }
        }
    }

    fn physical(&mut self, m: Material) -> usize {
        self.index(materials::physical(m))
    }
}

/// Extras of a collider node.
fn collider(layer: u8, material: Material) -> Extras {
    Extras {
        collider: true,
        collision_layer: layer,
        lamp: None,
        mount: None,
        strings: vec![("material", material.name().to_owned())],
    }
}

/// The bounds `[x0, y0, x1, y1]` (mm) of a window's rectangular `outline`,
/// which must match the opening in the upper board. The 30 mm headroom
/// includes 3 mm clearance over a standard steel ball.
fn window_rect(
    e: &str,
    outline: &[[f32; 2]],
    z: f32,
    bounds: [f32; 2],
) -> Result<[f32; 4], GenError> {
    use pin_core::fmath::{max_f32, min_f32};
    if outline.len() != 4
        || outline.iter().enumerate().any(|(i, &[x, y])| {
            let [nx, ny] = outline[(i + 1) % 4];
            x <= 0.0 || y <= 0.0 || x >= bounds[0] || y >= bounds[1] || (x != nx && y != ny)
        })
    {
        return Err(GenError::new(
            e,
            "window requires an axis-aligned rectangle inside the playfield",
        ));
    }
    let [mut x0, mut y0] = outline[0];
    let [mut x1, mut y1] = outline[0];
    for &[x, y] in outline {
        x0 = min_f32(x0, x);
        x1 = max_f32(x1, x);
        y0 = min_f32(y0, y);
        y1 = max_f32(y1, y);
    }
    if x1 - x0 < 30.0 || y1 - y0 < 30.0 || !z.is_finite() || z > -30.0 {
        return Err(GenError::new(
            e,
            "window needs 30 mm ball clearance along each axis, including below z=0",
        ));
    }
    Ok([x0, y0, x1, y1])
}

/// The inclined floor of a window at `rect` ([`window_rect`]): the very same
/// triangles serve rendering and collision.
fn window_surface([x0, y0, x1, y1]: [f32; 4], z: f32, slope: f32) -> Mesh {
    let far = z + slope * (y1 - y0);
    let mut mesh = Mesh::default();
    let point = |x, y, z| [mm_to_m(x), mm_to_m(y), mm_to_m(z)];
    mesh.quad(
        point(x0, y0, z),
        point(x1, y0, z),
        point(x1, y1, far),
        point(x0, y1, far),
    );
    mesh
}

/// A window floor in a table without a `cabinet.toml`: checked against the
/// default cabinet's `pitch` (degrees) and depth.
fn window_mesh(
    e: &str,
    outline: &[[f32; 2]],
    z: f32,
    slope: f32,
    bounds: [f32; 2],
    pitch: f64,
) -> Result<Mesh, GenError> {
    let rect = window_rect(e, outline, z, bounds)?;
    // At pitch p, the y tangent in world-up coordinates is
    // sin(p) + slope * cos(p). A reverse deck must fall towards +y.
    if !slope.is_finite() || f64::from(slope) >= -libm::tan(pitch.to_radians()) {
        return Err(GenError::new(
            e,
            format!("window slope_y must reverse the default cabinet's {pitch:.2} degree pitch"),
        ));
    }
    let far = z + slope * (rect[3] - rect[1]);
    // Keep 20 mm below the surface for the backing board at the
    // classic cabinet's 220 mm mount, even discounting the pitch rise.
    if far < -200.0 {
        return Err(GenError::new(
            e,
            "window floor extends below the 200 mm cabinet depth budget",
        ));
    }
    Ok(window_surface(rect, z, slope))
}

/// Least depth (mm) between a window floor and the cabinet bottom, for the
/// backing board; the simulation requires the same.
const MIN_BACKING_DEPTH_MM: f64 = 20.0;

/// Height (mm) above the cabinet bottom of the playfield-frame point `p`
/// (mm), as the simulation computes it from the mount.
fn mounted_depth_mm(cabinet: &CabinetGeometry, p: [f32; 3]) -> f64 {
    let m = &cabinet.mount;
    let mp = f64::from(m.pitch_deg).to_radians();
    let mr = f64::from(m.roll_deg).to_radians();
    f64::from(m.height)
        + f64::from(p[0]) * libm::sin(mr)
        + f64::from(p[1]) * libm::sin(mp)
        + f64::from(p[2]) * libm::cos(mp) * libm::cos(mr)
}

/// A window floor in `cabinet`: checked, as the simulation does, against the
/// pitch and the depth its legs and mount give.
fn mounted_window_mesh(
    e: &str,
    outline: &[[f32; 2]],
    z: f32,
    slope: f32,
    bounds: [f32; 2],
    cabinet: &CabinetGeometry,
) -> Result<Mesh, GenError> {
    let rect = window_rect(e, outline, z, bounds)?;
    let pitch = playfield_attitude(cabinet).pitch_rad;
    if !slope.is_finite() || f64::from(slope) >= -libm::tan(pitch) {
        return Err(GenError::new(
            e,
            format!(
                "window slope_y must reverse the {:.2} degree pitch {CABINET_FILE} gives",
                pitch.to_degrees()
            ),
        ));
    }
    let too_deep = outline.iter().any(|&[x, y]| {
        let depth = mounted_depth_mm(cabinet, [x, y, z + slope * (y - rect[1])]);
        !depth.is_finite() || depth < MIN_BACKING_DEPTH_MM
    });
    if too_deep {
        return Err(GenError::new(
            e,
            format!(
                "window floor comes within {MIN_BACKING_DEPTH_MM} mm of the cabinet bottom \
                 at the mount {CABINET_FILE} gives"
            ),
        ));
    }
    Ok(window_surface(rect, z, slope))
}

/// The cabinet of the source folder `src`; `None` without a `cabinet.toml`.
fn source_cabinet(src: &Path) -> Result<Option<CabinetGeometry>, GenError> {
    let fail = |m: String| GenError::new(CABINET_FILE, m);
    let file = src.join(CABINET_FILE);
    match std::fs::symlink_metadata(&file) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err(fail("not a regular file".to_owned())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(fail(e.to_string())),
    }
    let bytes = crate::backbox::cli::read_capped(&file, CABINET_FILE, MAX_MANIFEST_BYTES as u64)
        .map_err(fail)?;
    let text = core::str::from_utf8(&bytes).map_err(|e| fail(e.to_string()))?;
    CabinetManifest::from_toml_str(text)
        .and_then(|m| m.resolve())
        .map(Some)
        .map_err(|e| fail(e.to_string()))
}

struct Builder<'a> {
    sweep_warnings: Vec<pin_assets::ValidationError>,
    layout: &'a LayoutManifest,
    base: &'a TableManifest,
    /// The source folder's cabinet, which window decks must fit.
    cabinet: Option<CabinetGeometry>,
    nodes: Vec<Node>,
    materials: Materials,
    splines: Vec<SplineDef>,
    transitions: Vec<LayerTransitionDef>,
    /// The loader's default glTF budgets, and the totals so far.
    limits: GltfLimits,
    vertices: u64,
    indices: u64,
    bin_bytes: u64,
    /// Every part of the table and layout, resolved (empty when they do
    /// not resolve; see `parts_error`).
    parts: Vec<ResolvedPart>,
    /// Why the parts did not resolve, reported after the layout's own
    /// checks.
    parts_error: Option<GenError>,
    /// Visual nodes of walls and posts, emitted after every collider node.
    visuals: Vec<StagedVisual>,
    /// Whether the glb maps the playfield art ([`generate_with_art`]).
    art: bool,
}

/// A visual node waiting for its material index.
struct StagedVisual {
    name: String,
    mesh: Mesh,
    material_id: String,
    extras: Extras,
}

/// The visual node of `owner` (or its detail `detail`): `collider: false`,
/// the owner's `collision_layer`, `visual_of` naming the owner.
fn visual_node(
    owner: &str,
    detail: Option<&str>,
    mesh: Mesh,
    layer: u8,
    material_id: String,
) -> StagedVisual {
    let name = match detail {
        Some(d) => format!("{VISUAL_PREFIX}{owner}#{d}"),
        None => format!("{VISUAL_PREFIX}{owner}"),
    };
    StagedVisual {
        name,
        mesh,
        material_id,
        extras: Extras {
            collider: false,
            collision_layer: layer,
            lamp: None,
            mount: None,
            strings: vec![("visual_of", owner.to_owned())],
        },
    }
}

/// The layout element a node was generated from (`posts[3]`, `lanes[0]`;
/// a visual node's owner's).
fn element_of(node: &str) -> &str {
    let name = node.strip_prefix(VISUAL_PREFIX).unwrap_or(node);
    let name = name.strip_prefix(GENERATED_PREFIX).unwrap_or(name);
    match name.find(']') {
        Some(end) => &name[..=end],
        None => name,
    }
}

/// The element kind (`posts`) of a node name.
fn kind_of(node: &str) -> &str {
    let e = element_of(node);
    e.split('[').next().unwrap_or(e)
}

/// The element kind ([`kind_of`]) most of `names` belong to, with its
/// count; ties go to the kind that appears first, and no names give
/// `(empty, 0)`. Deterministic: kinds are counted in order of first
/// appearance.
fn most_common_kind<'a>(
    names: impl IntoIterator<Item = &'a str>,
    empty: &'a str,
) -> (&'a str, usize) {
    let mut kinds: Vec<(&str, usize)> = Vec::new();
    for name in names {
        let k = kind_of(name);
        match kinds.iter_mut().find(|(n, _)| *n == k) {
            Some(entry) => entry.1 += 1,
            None => kinds.push((k, 1)),
        }
    }
    kinds
        .iter()
        .copied()
        .fold((empty, 0), |a, b| if b.1 > a.1 { b } else { a })
}

/// Generates `playfield.glb` and the merged `table.toml` from `layout` and
/// the hand-written `base` manifest (see the [module docs](self)).
///
/// # Errors
/// A [`GenError`] naming the first layout element that cannot be generated
/// validly: a value out of range, a repeated point, a self-intersecting
/// closed wall or deck outline, a lane too tight for its width or with
/// more than 4096 through-points per rail, a ramp whose spline is not in
/// `base` or starts vertically, a ramp entry zone overlapping a transition
/// from the ramp's layer to layer 0, an insert whose lamp is not in
/// `base`, a guide or ramp spline of `base` over the loader's point or
/// length limit, splines over the loader's table-wide totals, or outputs over the loader's budgets (see the
/// [module docs](self)).
pub fn generate(layout: &LayoutManifest, base: &TableManifest) -> Result<GeneratedTable, GenError> {
    generate_with_limits(layout, base, GltfLimits::default())
}

/// [`generate`] against the glb budgets `limits` instead of the loader's
/// defaults (a test seam: a lowered `max_json_bytes` exercises the JSON
/// guard without a huge layout).
fn generate_with_limits(
    layout: &LayoutManifest,
    base: &TableManifest,
    limits: GltfLimits,
) -> Result<GeneratedTable, GenError> {
    generate_inner(layout, base, limits, true, false)
}

/// [`generate`] with the playfield art mapped onto the floor (#109 KP-028): the same nodes (names,
/// geometry, extras), splines,
/// warnings and byte-identical `table_toml`, but `playfield.glb` gives the
/// floor and every deck planar `TEXCOORD_0` (`u = x / width`,
/// `v = 1 - y / length`) and appends a material `playfield_art` whose base
/// colour texture is the image [`PLAYFIELD_ART_FILE`] (relative to the
/// glb). Collider extras, and with them physics, are unchanged.
///
/// The floor references the `playfield_art` material (#427 KP-181), so the
/// app draws the art on it through the base colour texture; its physics
/// material stays its node `extras` (`wood`). Every other node, decks
/// included, keeps `generate`'s material.
///
/// The bundle must also hold that image (`pin_assetgen`'s
/// `generate_kit_for_layout` writes it): the loader refuses a glb whose
/// image is missing, which is why [`generate`] stays without the art.
///
/// # Errors
/// As [`generate`].
pub fn generate_with_art(
    layout: &LayoutManifest,
    base: &TableManifest,
) -> Result<GeneratedTable, GenError> {
    generate_inner(layout, base, GltfLimits::default(), true, true)
}

/// [`generate`] without the parts kit's visual nodes: the generator's
/// output before #104 (a test seam for the sim-neutrality proof).
#[cfg(test)]
pub(crate) fn generate_colliders_only(
    layout: &LayoutManifest,
    base: &TableManifest,
) -> Result<GeneratedTable, GenError> {
    generate_inner(layout, base, GltfLimits::default(), false, false)
}

/// Generates a playfield, applying optional `models.toml` in the source directory.
/// Window decks are checked against the mount of its `cabinet.toml`, if any,
/// as the simulation does, instead of `meta.pitch_deg` and the classic depth.
/// The plain in-memory generators never access the filesystem.
///
/// # Errors
/// Returns a generation error for invalid layouts, models, bindings or source files.
pub fn generate_from_dir(
    layout: &LayoutManifest,
    base: &TableManifest,
    src: &Path,
    art: bool,
) -> Result<GeneratedTable, GenError> {
    let mut generated = generate_source(layout, base, GltfLimits::default(), true, art, Some(src))?;
    let file = src.join("tuning.toml");
    match std::fs::symlink_metadata(&file) {
        Ok(m) if m.is_file() => {
            let bytes = crate::backbox::cli::read_capped(&file, "tuning.toml", 65536)
                .map_err(|e| GenError::new("tuning.toml", e))?;
            let text = std::str::from_utf8(&bytes)
                .map_err(|e| GenError::new("tuning.toml", e.to_string()))?;
            let config: toml::Table =
                toml::from_str(text).map_err(|e| GenError::new("tuning.toml", e.to_string()))?;
            if config
                .get("schema_version")
                .and_then(toml::Value::as_integer)
                != Some(1)
            {
                return Err(GenError::new("tuning.toml", "expected schema_version = 1"));
            }
            generated.tuning = Some(bytes);
        }
        Ok(_) => return Err(GenError::new("tuning.toml", "not a regular file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(GenError::new("tuning.toml", e.to_string())),
    }
    Ok(generated)
}

fn generate_inner(
    layout: &LayoutManifest,
    base: &TableManifest,
    limits: GltfLimits,
    visuals: bool,
    art: bool,
) -> Result<GeneratedTable, GenError> {
    generate_source(layout, base, limits, visuals, art, None)
}

fn generate_source(
    layout: &LayoutManifest,
    base: &TableManifest,
    limits: GltfLimits,
    visuals: bool,
    art: bool,
    src: Option<&Path>,
) -> Result<GeneratedTable, GenError> {
    let (mut parts, parts_error) = match base.all_parts(layout) {
        Ok(p) => (p, None),
        Err(e) => (Vec::new(), Some(parts_gen_error(&e.to_string()))),
    };
    let prepared;
    let base = if parts_error.is_none() && (!base.parts.is_empty() || !base.part_styles.is_empty())
    {
        prepared = finishes::prepare(layout, base, &mut parts)?;
        &prepared
    } else {
        base
    };
    // Only window decks depend on the mount.
    let cabinet = match src {
        Some(src) if layout.decks.iter().any(|d| d.window) => source_cabinet(src)?,
        _ => None,
    };
    let mut b = Builder {
        sweep_warnings: Vec::new(),
        layout,
        base,
        cabinet,
        nodes: Vec::new(),
        materials: Materials::default(),
        splines: Vec::new(),
        transitions: Vec::new(),
        limits,
        vertices: 0,
        indices: 0,
        bin_bytes: 0,
        parts,
        parts_error,
        visuals: Vec::new(),
        art,
    };
    b.playfield()?;
    for i in 0..layout.decks.len() {
        b.deck(i)?;
    }
    for i in 0..layout.walls.len() {
        b.wall(i)?;
    }
    for i in 0..layout.posts.len() {
        b.post(i)?;
    }
    for i in 0..layout.lanes.len() {
        b.lane(i)?;
    }
    for i in 0..layout.ramps.len() {
        b.ramp(i)?;
    }
    for i in 0..layout.inserts.len() {
        b.insert(i)?;
    }
    if let Some(e) = b.parts_error.take() {
        return Err(e);
    }
    b.solids()?;
    if visuals {
        b.visuals()?;
    }
    if let Some(src) = src {
        models::apply(&mut b, src)?;
    }
    b.finish()
}

/// A [`GenError`] for parts that do not resolve: the layout element the
/// message names (`part `posts[3]`` …), else `parts`.
fn parts_gen_error(message: &str) -> GenError {
    let named = message
        .split_once("part `")
        .and_then(|(_, rest)| rest.split_once('`'))
        .map(|(name, _)| name)
        .filter(|name| pin_core::schema::parts::parse_layout_bind(name).is_some());
    GenError::new(named.unwrap_or("parts"), message)
}

impl Builder<'_> {
    fn wall_height_m(&self) -> f32 {
        mm_to_m(self.layout.playfield.wall_height)
    }

    fn guide_height_m(&self, id: &str, layer: u8) -> f32 {
        mm_to_m(pin_assets::validate::guide_height_mm(
            self.layout,
            &self.parts,
            id,
            layer,
        ))
    }

    /// The resolved part named `name` (a layout element such as
    /// `posts[3]`).
    fn part(&self, name: &str) -> Option<&ResolvedPart> {
        self.parts.iter().find(|p| p.name == name)
    }

    /// The table part of `kind` bound to `id` of `section` (`"<id>"` or
    /// `"<section>:<id>"`).
    fn bound(&self, section: &str, id: &str, kind: PartKind) -> Option<&ResolvedPart> {
        self.parts.iter().find(|p| {
            p.kind == kind
                && p.bind.as_deref().is_some_and(|b| {
                    b == id
                        || b.strip_prefix(section)
                            .and_then(|r| r.strip_prefix(':'))
                            .is_some_and(|r| r == id)
                })
        })
    }

    /// Height (m) of the wall or post `element`: its resolved part's
    /// style height, else `playfield.wall_height`.
    fn part_height_m(&self, element: &str) -> Result<f32, GenError> {
        match self.part(element).and_then(|p| p.fields.height) {
            Some(h) => {
                in_range(element, "height", h, true, MAX_SIZE_MM)?;
                Ok(mm_to_m(h))
            }
            None => Ok(self.wall_height_m()),
        }
    }

    /// The look (library material id) of the layout element `element`
    /// whose collider plays as `physical`.
    fn look(&self, element: &str, physical: Material) -> String {
        self.part(element)
            .and_then(|p| p.material.as_ref())
            .map_or_else(|| physical.name().to_owned(), |m| m.def.id.clone())
    }

    /// Queues the visual node of `owner` (its collider's own `mesh`) and
    /// its detail nodes, emitted by [`Self::visuals`] after every collider.
    fn stage_visual(
        &mut self,
        owner: &str,
        layer: u8,
        mesh: Mesh,
        physical: Material,
        details: Vec<(&'static str, Mesh, String)>,
    ) {
        let look = self.look(owner, physical);
        self.visuals
            .push(visual_node(owner, None, mesh, layer, look));
        for (detail, mesh, material) in details {
            self.visuals
                .push(visual_node(owner, Some(detail), mesh, layer, material));
        }
    }

    /// Decoration of the post `element` (centre and radius m, height m):
    /// a rubber ring (rubber post or bound `rubber_ring`), a star plate
    /// (bound `star_post`) and a metal cap, all within the collider radius.
    fn post_details(
        &self,
        element: &str,
        centre: [f64; 2],
        r: f64,
        height: f32,
        rubber: bool,
    ) -> Vec<(&'static str, Mesh, String)> {
        let part = self.part(element);
        let kind = part.map_or(PartKind::Post, |p| p.kind);
        let material = self.look(
            element,
            if rubber {
                Material::Rubber
            } else {
                Material::Steel
            },
        );
        let trim = part
            .and_then(|p| p.trim_material.as_ref())
            .map_or_else(|| "chrome".to_owned(), |m| m.def.id.clone());
        let h = f64::from(height);
        let ring = |section_mm: f32| {
            let s = min_f64(f64::from(section_mm) * 1.0e-3, r);
            let z = if h > s {
                (f64::from(kit::RING_HEIGHT_MM) * 1.0e-3).clamp(0.5 * s, h - 0.5 * s)
            } else {
                0.5 * h
            };
            kit::post_ring(centre, r, s, z)
        };
        let cap = || kit::post_cap(centre, r, height, height + mm_to_m(kit::CAP_HEIGHT_MM));
        let mut out = Vec::new();
        match kind {
            PartKind::StarPost => {
                let points = part.and_then(|p| p.fields.star_points).unwrap_or(8);
                let top = height + mm_to_m(kit::STAR_PLATE_MM);
                out.push((
                    "star",
                    kit::post_star(centre, r, points, height, top),
                    material,
                ));
            }
            PartKind::RubberRing => {
                let section = part
                    .and_then(|p| p.fields.section)
                    .unwrap_or(kit::POST_RUBBER_SECTION_MM);
                out.push(("ring", ring(section), material));
                out.push(("cap", cap(), trim));
            }
            _ => {
                if rubber {
                    out.push(("ring", ring(kit::POST_RUBBER_SECTION_MM), material));
                }
                out.push(("cap", cap(), trim));
            }
        }
        out
    }

    /// The glTF material index of library material `id` (an existing
    /// material of that name is reused).
    fn library_material(&mut self, lib: &PartLibrary, id: &str) -> usize {
        if let Some(i) = self.materials.list.iter().position(|m| m.name == id) {
            return i;
        }
        let (key, tint) = id.split_once('#').map_or((id, None), |(key, rgb)| {
            (key, materials::parse_hex(&format!("#{rgb}")))
        });
        let mut flat = lib.material(key).map_or_else(
            || FlatMaterial {
                name: id.to_owned(),
                base_color: [0.8, 0.8, 0.8, 1.0],
                metallic: 0.0,
                roughness: 0.5,
            },
            kit::flat_material,
        );
        if let Some(rgb) = tint {
            flat.name = id.to_owned();
            flat.base_color[..3].copy_from_slice(&rgb.map(materials::srgb_to_linear));
        }
        self.materials.index(flat)
    }

    /// Pushes a staged visual node with its library material.
    fn push_visual(&mut self, lib: &PartLibrary, node: StagedVisual) -> Result<(), GenError> {
        let mat = self.library_material(lib, &node.material_id);
        self.push(node.name, node.mesh, mat, node.extras)
    }

    /// Adds every visual node (see `crate::parts`): walls and posts (as
    /// staged), guide splines, rollovers, flippers. After every collider
    /// node, so the existing nodes and materials keep their indices.
    fn visuals(&mut self) -> Result<(), GenError> {
        let lib = self
            .base
            .part_library()
            .or_else(|_| PartLibrary::builtin())
            .map_err(|e| GenError::new("parts", e.to_string()))?;
        for node in core::mem::take(&mut self.visuals) {
            self.push_visual(&lib, node)?;
        }
        self.guide_visuals(&lib)?;
        self.rollover_visuals(&lib)?;
        self.flipper_visuals(&lib)?;
        // Mechs and magnets (#106): built in `crate::parts`, appended last.
        let bound: Vec<crate::parts::BoundCollider<'_>> = (self.nodes.iter())
            .filter(|n| n.extras.collider)
            .map(|n| crate::parts::BoundCollider {
                name: &n.name,
                positions: &n.mesh.positions,
                normals: &n.mesh.normals,
                indices: &n.mesh.indices,
            })
            .collect();
        let defaults = pin_core::schema::MechDefaults::default();
        let mechs = crate::parts::table_visuals_with_layout(
            self.base,
            Some(self.layout),
            &defaults,
            &self.parts,
            &bound,
        )
        .map_err(|e| GenError::new(e.element, e.error.to_string()))?;
        for n in mechs {
            let mut node = visual_node(&n.owner, None, Mesh::default(), n.layer, n.mesh.material);
            (node.name, node.mesh) = (
                n.name,
                Mesh {
                    positions: n.mesh.positions,
                    normals: n.mesh.normals,
                    indices: n.mesh.indices,
                },
            );
            self.push_visual(&lib, node)?;
        }
        Ok(())
    }

    /// `visual:<spline id>` for every guide spline of the merged table, at
    /// the playfield wall height (4.3).
    fn guide_visuals(&mut self, lib: &PartLibrary) -> Result<(), GenError> {
        let base = self.base;
        let layout = self.layout;
        let rails = self.splines.clone();
        let default_look = lib
            .resolve_style(PartKind::LaneGuide.name())
            .ok()
            .and_then(|s| s.fields.material)
            .unwrap_or_else(|| Material::Steel.name().to_owned());
        for (i, s) in base.splines.iter().enumerate() {
            if s.kind == SplineKind::Guide && !s.id.starts_with(GENERATED_PREFIX) {
                check_spline_size(s).map_err(|m| {
                    GenError::new(format!("splines[{i}]"), format!("spline {:?}: {m}", s.id))
                })?;
            }
        }
        let guides = base
            .splines
            .iter()
            .filter(|s| !s.id.starts_with(GENERATED_PREFIX))
            .chain(&rails)
            .filter(|s| s.kind == SplineKind::Guide);
        for s in guides {
            let (points, closed) = loader_points(s);
            if points.len() < 2 || points.iter().any(|p| !p.is_finite()) {
                continue;
            }
            let built = if closed {
                CubicSpline::interpolate_closed(&points)
            } else {
                CubicSpline::interpolate(&points)
            };
            let Ok(spline) = built else {
                continue;
            };
            let samples = mesh::spline_samples(&spline);
            let mesh = mesh::ribbon(&samples, false, self.guide_height_m(&s.id, s.layer));
            // A generated rail looks like its lane; a hand-written guide
            // like the part bound to it (or to the layout ramp using it).
            let lane =
                s.id.starts_with(GENERATED_PREFIX)
                    .then(|| element_of(&s.id));
            let ramp = layout
                .ramps
                .iter()
                .position(|r| r.spline == s.id)
                .map(|n| format!("ramps[{n}]"));
            let look = lane
                .and_then(|e| self.part(e))
                .or_else(|| {
                    [
                        PartKind::LaneGuide,
                        PartKind::PlasticRamp,
                        PartKind::Wireform,
                    ]
                    .into_iter()
                    .find_map(|k| self.bound("splines", &s.id, k))
                })
                .or_else(|| ramp.as_deref().and_then(|e| self.part(e)))
                .and_then(|p| p.material.as_ref())
                .map_or_else(|| default_look.clone(), |m| m.def.id.clone());
            let node = visual_node(&s.id, None, mesh, s.layer, look);
            self.push_visual(lib, node)?;
        }
        Ok(())
    }

    /// `visual:rollover:<id>` for every rollover switch with a position.
    fn rollover_visuals(&mut self, lib: &PartLibrary) -> Result<(), GenError> {
        let base = self.base;
        for s in &base.switches {
            let Some(p) = s.position else {
                continue;
            };
            if s.kind != SwitchKind::Rollover
                || s.id.starts_with(BACKBOX_PREFIX)
                || !p.iter().all(|v| v.is_finite())
            {
                continue;
            }
            let at = mm3_to_m(p).map(f64::from);
            let owner = format!("rollover:{}", s.id);
            let mesh = kit::rollover_loop(at);
            let node = visual_node(&owner, None, mesh, s.layer, kit::WIRE_MATERIAL.into());
            self.push_visual(lib, node)?;
        }
        Ok(())
    }

    /// `visual:flipper:<id>` (bat at rest) with `#rubber` and `#shaft` for
    /// every flipper of the base table except the backbox's.
    fn flipper_visuals(&mut self, lib: &PartLibrary) -> Result<(), GenError> {
        let base = self.base;
        for (i, f) in base.flippers.iter().enumerate() {
            if f.id.starts_with(BACKBOX_PREFIX) {
                continue;
            }
            let mut style = FlipperStyle::builtin();
            if let Some(m) = self
                .bound("flippers", &f.id, PartKind::FlipperBat)
                .and_then(|p| p.material.as_ref())
            {
                style.bat_material = m.def.id.clone();
            }
            if let Some(p) = self.bound("flippers", &f.id, PartKind::FlipperRubber) {
                if let Some(m) = &p.material {
                    style.rubber_material = m.def.id.clone();
                }
                if let Some(s) = p.fields.section {
                    style.rubber_section_mm = s;
                }
            }
            let config = kit::flipper_config(f);
            let v = flipper_visual_styled(&config, config.rest_angle_deg, 0.0, &style)
                .map_err(|e| GenError::new(format!("flippers[{i}]"), e.to_string()))?;
            let owner = format!("flipper:{}", f.id);
            let parts = [
                (None, v.bat),
                (Some("rubber"), v.rubber),
                (Some("shaft"), v.shaft),
            ];
            for (detail, part) in parts {
                let mesh = Mesh {
                    positions: part.positions,
                    normals: part.normals,
                    indices: part.indices,
                };
                let node = visual_node(&owner, detail, mesh, f.collision_layer, part.material);
                self.push_visual(lib, node)?;
            }
        }
        Ok(())
    }

    /// Adds a node, refusing (naming its element) once the glb would exceed
    /// a default [`GltfLimits`] budget of the loader.
    fn push(
        &mut self,
        name: String,
        mesh: Mesh,
        material: usize,
        extras: Extras,
    ) -> Result<(), GenError> {
        let (v, i) = (mesh.positions.len() as u64, mesh.indices.len() as u64);
        (self.vertices, self.indices, self.bin_bytes) = self.budget(&name, v, i)?;
        self.nodes.push(Node {
            name,
            mesh,
            material,
            extras,
        });
        Ok(())
    }

    /// The glb's vertex, index and geometry byte totals with a further node
    /// `name` of `v` vertices and `i` indices; an error naming its element
    /// when they pass a budget. Takes counts, so that a large mesh can be
    /// refused before it is built.
    fn budget(&self, name: &str, v: u64, i: u64) -> Result<(u64, u64, u64), GenError> {
        let vertices = self.vertices + v;
        let indices = self.indices + i;
        // Positions and normals (12 bytes each per vertex), u32 indices,
        // and with the art the floor's and decks' UVs (8 bytes per vertex).
        let mut bin_bytes = self.bin_bytes + 24 * v + 4 * i;
        if self.art && glb::takes_art_uvs(name) {
            bin_bytes += 8 * v;
        }
        let n = self.nodes.len() + 1;
        let l = &self.limits;
        let over = if n > l.max_meshes || n > l.max_nodes {
            Some(format!(
                "{n} nodes, more than the {} meshes a playfield.glb may have",
                l.max_meshes.min(l.max_nodes)
            ))
        } else if vertices > l.max_vertices {
            Some(format!(
                "{vertices} vertices, more than the {} a playfield.glb may have",
                l.max_vertices
            ))
        } else if indices > l.max_indices {
            Some(format!(
                "{indices} indices, more than the {} a playfield.glb may have",
                l.max_indices
            ))
        } else if bin_bytes > l.max_buffer_bytes {
            Some(format!(
                "{bin_bytes} bytes of geometry, more than the {} a playfield.glb may have",
                l.max_buffer_bytes
            ))
        } else {
            None
        };
        if let Some(m) = over {
            return Err(GenError::new(
                element_of(name),
                format!("the layout needs {m}; use fewer or smaller elements"),
            ));
        }
        Ok((vertices, indices, bin_bytes))
    }

    fn playfield(&mut self) -> Result<(), GenError> {
        let pf = &self.layout.playfield;
        let e = "playfield";
        if self.layout.schema_version != pin_core::schema::SCHEMA_VERSION {
            return Err(GenError::new(
                "schema_version",
                format!("unsupported schema_version {}", self.layout.schema_version),
            ));
        }
        in_range(e, "width", pf.width, true, MAX_COORD_MM)?;
        in_range(e, "length", pf.length, true, MAX_COORD_MM)?;
        in_range(e, "wall_height", pf.wall_height, true, MAX_SIZE_MM)?;
        let (w, l) = (f64::from(mm_to_m(pf.width)), f64::from(mm_to_m(pf.length)));
        let outline = [[0.0, 0.0], [w, 0.0], [w, l], [0.0, l]];
        let mut mesh = Mesh::default();
        mesh.flat(&outline, &[[0, 1, 2], [0, 2, 3]], 0.0);
        let mat = self.materials.physical(Material::Wood);
        self.push("floor".into(), mesh, mat, collider(0, Material::Wood))?;
        Ok(())
    }

    fn deck(&mut self, i: usize) -> Result<(), GenError> {
        let d = &self.layout.decks[i];
        let e = format!("decks[{i}]");
        if !(1..=7).contains(&d.layer) {
            return Err(GenError::new(
                &e,
                format!(
                    "layer must be 1..=7 (layer 0 is the playfield floor), got {}",
                    d.layer
                ),
            ));
        }
        if !d.window {
            in_range(&e, "z", d.z, true, MAX_SIZE_MM)?;
            if d.slope_y != 0.0 {
                return Err(GenError::new(&e, "slope_y requires a window deck"));
            }
        }
        let mut outline = d.outline.clone();
        if outline.len() > 3 && outline.first() == outline.last() {
            outline.pop();
        }
        check_points(&e, &outline, 3)?;
        let mut poly: Vec<[f64; 2]> = outline.iter().map(|&p| m2(p)).collect();
        if let Some((a, c)) = geom::self_intersection(&poly) {
            return Err(GenError::new(
                &e,
                format!("the outline crosses or touches itself (edges {a} and {c})"),
            ));
        }
        let area = geom::signed_area2(&poly);
        if area == 0.0 {
            return Err(GenError::new(&e, "the outline has no area"));
        }
        if area < 0.0 {
            poly.reverse();
        }
        let tris = geom::triangulate(&poly)
            .ok_or_else(|| GenError::new(&e, "the outline cannot be triangulated"))?;
        let mut mesh = Mesh::default();
        if d.window {
            let pf = &self.layout.playfield;
            let bounds = [pf.width, pf.length];
            mesh = match &self.cabinet {
                Some(c) => mounted_window_mesh(&e, &outline, d.z, d.slope_y, bounds, c)?,
                None => {
                    // The simulation mounts such a table in the default
                    // preset, whatever `meta.pitch_deg` says.
                    let c = CabinetGeometry::default_preset()
                        .map_err(|m| GenError::new(CABINET_FILE, format!("default preset: {m}")))?;
                    let pitch = playfield_attitude(&c).pitch_rad.to_degrees();
                    window_mesh(&e, &outline, d.z, d.slope_y, bounds, pitch)?
                }
            };
        } else {
            mesh.flat(&poly, &tris, mm_to_m(d.z));
        }
        if let Some(thickness) = self.part(&e).and_then(|p| p.fields.thickness) {
            let too_deep = |p: &[f32; 3]| match &self.cabinet {
                Some(c) => {
                    let below = [p[0] * 1.0e3, p[1] * 1.0e3, p[2] * 1.0e3 - thickness];
                    mounted_depth_mm(c, below) < MIN_BACKING_DEPTH_MM
                }
                None => p[2] - mm_to_m(thickness) < -0.2,
            };
            if d.window && mesh.positions.iter().any(too_deep) {
                return Err(GenError::new(
                    &e,
                    match &self.cabinet {
                        Some(_) => "deck thickness leaves too little depth in the cabinet",
                        None => "deck thickness exceeds the window's 200 mm depth budget",
                    },
                ));
            }
            mesh::thicken_deck(&mut mesh, mm_to_m(thickness));
        }
        let mat = self.materials.physical(d.material);
        // Retain the physics material on the collider. The renderer hides
        // it in favour of its styled surface, just as for walls and posts.
        if self.look(&e, d.material) != d.material.name() {
            self.stage_visual(&e, d.layer, mesh.clone(), d.material, Vec::new());
        }
        self.push(e, mesh, mat, collider(d.layer, d.material))?;
        Ok(())
    }

    fn wall(&mut self, i: usize) -> Result<(), GenError> {
        let w = &self.layout.walls[i];
        let e = format!("walls[{i}]");
        let mut points = w.points.clone();
        if w.closed && points.len() > 3 && points.first() == points.last() {
            points.pop();
        }
        check_points(&e, &points, if w.closed { 3 } else { 2 })?;
        if w.closed {
            let poly: Vec<[f64; 2]> = points.iter().map(|&p| m2(p)).collect();
            if let Some((a, c)) = geom::self_intersection(&poly) {
                return Err(GenError::new(
                    &e,
                    format!(
                        "the closed wall crosses or touches itself (segments {a} and {c}); \
                         a closed wall must be a simple polygon"
                    ),
                ));
            }
        }
        let height = self.part_height_m(&e)?;
        let pts: Vec<[f32; 3]> = points.iter().map(|&p| m3(p, 0.0)).collect();
        let mesh = match self.part(&e).and_then(|p| p.fields.thickness) {
            Some(t) => mesh::solid_wall(&pts, w.closed, height, mm_to_m(t)).ok_or_else(|| {
                GenError::new(
                    &e,
                    "wall thickness produces intersecting faces or an unsafe mitre",
                )
            })?,
            None => mesh::ribbon(&pts, w.closed, height),
        };
        let mat = self.materials.physical(w.material);
        // A wall a gate or diverter binds is drawn by the mech's moving
        // node only (#281): a static copy would show the
        // closed wall while the mech is open.
        if !self.mech_bound(&e) {
            self.stage_visual(&e, 0, mesh.clone(), w.material, Vec::new());
        }
        self.push(e, mesh, mat, collider(0, w.material))?;
        Ok(())
    }

    /// Whether the collider node `name` is bound to a gate or diverter of
    /// the base table ([`crate::parts::is_mech_bound`]), so it gets no
    /// static `visual:` node (#281).
    fn mech_bound(&self, name: &str) -> bool {
        crate::parts::is_mech_bound(&self.base.mechs, name)
    }

    fn post(&mut self, i: usize) -> Result<(), GenError> {
        let p = self.layout.posts[i];
        let e = format!("posts[{i}]");
        check_point(&e, "position", p.position)?;
        in_range(&e, "radius", p.radius, true, MAX_SIZE_MM)?;
        let material = if p.rubber {
            Material::Rubber
        } else {
            Material::Steel
        };
        let height = self.part_height_m(&e)?;
        let (centre, r) = (m2(p.position), f64::from(mm_to_m(p.radius)));
        let mesh = mesh::post(centre, r, 0.0, height);
        let mat = self.materials.physical(material);
        let details = self.post_details(&e, centre, r, height, p.rubber);
        self.stage_visual(&e, 0, mesh.clone(), material, details);
        self.push(e, mesh, mat, collider(0, material))?;
        Ok(())
    }

    fn lane(&mut self, i: usize) -> Result<(), GenError> {
        let lane = &self.layout.lanes[i];
        let e = format!("lanes[{i}]");
        in_range(&e, "width", lane.width, true, MAX_SIZE_MM)?;
        let mut points = lane.points.clone();
        check_points(&e, &points, 2)?;
        let (first, last) = (points[0], points[points.len() - 1]);
        let gap = libm::hypot(f64::from(first[0] - last[0]), f64::from(first[1] - last[1]));
        let closed = gap <= guides::CLOSE_SNAP_MM;
        if closed {
            if points.len() < 4 {
                return Err(GenError::new(
                    &e,
                    format!(
                        "a closed lane (last point on the first) needs at least 4 points, got {}",
                        points.len()
                    ),
                ));
            }
            let n = points.len() - 1;
            points[n] = points[0];
            if points[n - 1] == points[n] {
                return Err(GenError::new(
                    &e,
                    "the closing point repeats the previous point",
                ));
            }
        } else if gap < guides::HAIRLINE_GAP_MM {
            return Err(GenError::new(
                &e,
                format!(
                    "the lane's ends are only {gap:.3} mm apart: close the lane (repeat the \
                     first point last) or open the gap"
                ),
            ));
        }
        let rails =
            guides::lane_rails(&points, lane.width, closed).map_err(|m| GenError::new(&e, m))?;
        let material = Material::Steel;
        let mat = self.materials.physical(material);
        for (side, rail) in ["left", "right"].into_iter().zip(rails) {
            let id = format!("{GENERATED_PREFIX}{e}.{side}");
            let samples = mesh::spline_samples(&rail.spline_m);
            let mesh = mesh::ribbon(&samples, false, self.guide_height_m(&id, 0));
            let extras = Extras {
                collider: false,
                collision_layer: 0,
                lamp: None,
                mount: None,
                strings: vec![
                    ("guide", id.clone()),
                    ("lane_kind", lane_kind(lane.kind).to_owned()),
                    ("material", material.name().to_owned()),
                ],
            };
            self.push(id.clone(), mesh, mat, extras)?;
            self.splines.push(SplineDef {
                id,
                kind: SplineKind::Guide,
                layer: 0,
                gauge: None,
                points: rail.points_mm,
                roll_deg: None,
            });
        }
        Ok(())
    }

    fn ramp(&mut self, i: usize) -> Result<(), GenError> {
        let r = &self.layout.ramps[i];
        let e = format!("ramps[{i}]");
        in_range(&e, "entry_width", r.entry_width, true, MAX_SIZE_MM)?;
        let spline = self
            .base
            .splines
            .iter()
            .find(|s| s.id == r.spline && !s.id.starts_with(GENERATED_PREFIX))
            .ok_or_else(|| {
                GenError::new(
                    &e,
                    format!(
                        "spline {:?} is not declared in the base table.toml [[splines]]",
                        r.spline
                    ),
                )
            })?;
        let bad = |m: String| GenError::new(&e, format!("spline {:?}: {m}", r.spline));
        check_spline_size(spline).map_err(bad)?;
        let (points, closed) = loader_points(spline);
        if points.len() < 2 || points.iter().any(|p| !p.is_finite()) {
            return Err(bad("needs at least 2 finite points".into()));
        }
        let centre = if closed {
            CubicSpline::interpolate_closed(&points)
        } else {
            CubicSpline::interpolate(&points)
        }
        .map_err(|err| bad(format!("does not construct: {err}")))?;
        let mat = self.materials.physical(Material::Steel);
        let mesh = match spline.kind {
            SplineKind::Wireform => {
                let roll = spline
                    .roll_deg
                    .clone()
                    .unwrap_or_else(|| vec![0.0; spline.points.len()]);
                let gauge = mm_to_m(spline.gauge.unwrap_or(0.0));
                let wf = Wireform::new(centre.clone(), &roll, gauge, Vec3::Z)
                    .map_err(|err| bad(format!("does not construct: {err}")))?;
                // Rolls are unbounded, so refuse by the sample count before
                // sampling.
                let (v, n) = wire_mesh_size(&wf);
                self.budget(&e, v, n)?;
                wire_mesh(&wf)
            }
            SplineKind::Guide => {
                GuideCurve::new(centre.clone(), 0.0)
                    .map_err(|err| bad(format!("does not construct: {err}")))?;
                let samples = mesh::spline_samples(&centre);
                mesh::ribbon(
                    &samples,
                    false,
                    self.guide_height_m(&spline.id, spline.layer),
                )
            }
        };
        let extras = Extras {
            collider: false,
            collision_layer: spline.layer,
            lamp: None,
            mount: None,
            strings: vec![
                ("spline", spline.id.clone()),
                ("material", Material::Steel.name().to_owned()),
            ],
        };
        self.push(e.clone(), mesh, mat, extras)?;
        if spline.layer != 0 {
            // The zone starts where the rails start (the spline's first
            // point) and lies along the start tangent (`entry.rs`).
            let p0 = spline.points[0];
            let zone = entry::entry_zone(p0, centre.tangent(0.0), r.entry_width).map_err(bad)?;
            // The loader requires min < max on every axis (after f32).
            if (0..3).any(|k| zone.min[k] >= zone.max[k]) {
                return Err(GenError::new(
                    &e,
                    format!(
                        "entry_width {} mm gives an empty entry zone at the spline's \
                         start {p0:?}; widen the entry",
                        r.entry_width
                    ),
                ));
            }
            let id = format!("{GENERATED_PREFIX}{e}.entry");
            // Never inside a zone that returns the ramp's layer to the
            // playfield: a promoted ball would drop straight back.
            let fallback = self
                .base
                .layer_transitions
                .iter()
                .filter(|t| !t.id.starts_with(GENERATED_PREFIX))
                .chain(&self.transitions)
                .find(|t| {
                    t.from_layer == spline.layer
                        && t.to_layer == 0
                        && entry::overlaps(&zone, &t.zone)
                });
            if let Some(t) = fallback {
                return Err(GenError::new(
                    &e,
                    format!(
                        "the generated entry zone {id:?} (min {:?}, max {:?}) overlaps the \
                         {} -> 0 transition {:?} (min {:?}, max {:?}); move that zone off the \
                         spline's start or start the spline elsewhere",
                        zone.min, zone.max, t.from_layer, t.id, t.zone.min, t.zone.max
                    ),
                ));
            }
            self.transitions.push(LayerTransitionDef {
                id,
                from_layer: 0,
                to_layer: spline.layer,
                zone,
            });
        }
        Ok(())
    }

    fn insert(&mut self, i: usize) -> Result<(), GenError> {
        let ins = &self.layout.inserts[i];
        let e = format!("inserts[{i}]");
        let lamp = self
            .base
            .lamps
            .iter()
            .find(|l| l.id == ins.lamp)
            .ok_or_else(|| {
                GenError::new(
                    &e,
                    format!(
                        "lamp {:?} is not declared in the base table.toml [[lamps]]",
                        ins.lamp
                    ),
                )
            })?;
        check_point(&e, "position", ins.position)?;
        in_range(&e, "size", ins.size, true, MAX_SIZE_MM)?;
        let rgb = lamp
            .color
            .as_deref()
            .and_then(materials::parse_hex)
            .unwrap_or([255, 255, 255]);
        let outline = insert_outline(ins.shape, m2(ins.position), f64::from(mm_to_m(ins.size)));
        let tris = geom::triangulate(&outline)
            .ok_or_else(|| GenError::new(&e, "the shape cannot be triangulated"))?;
        let mut mesh = Mesh::default();
        let part = self.part(&e);
        let lift = part.and_then(|p| p.fields.lift).unwrap_or(INSERT_LIFT_MM);
        mesh.flat(&outline, &tris, mm_to_m(lift));
        let mut finish = materials::insert(rgb);
        if let Some(p) = part
            && let Some(m) = &p.material
            && (m.def.id != "insert_lens" || self.base.materials.iter().any(|d| d.id == m.def.id))
        {
            finish = kit::flat_material(&m.def);
        }
        let mat = self.materials.index(finish);
        let extras = Extras {
            collider: false,
            collision_layer: 0,
            lamp: Some(ins.lamp.clone()),
            mount: None,
            strings: Vec::new(),
        };
        self.push(e, mesh, mat, extras)?;
        Ok(())
    }

    fn finish(self) -> Result<GeneratedTable, GenError> {
        let mut table = self.base.clone();
        table
            .splines
            .retain(|s| !s.id.starts_with(GENERATED_PREFIX));
        table
            .layer_transitions
            .retain(|t| !t.id.starts_with(GENERATED_PREFIX));
        table.splines.extend(self.splines);
        table.layer_transitions.extend(self.transitions);
        table.meta.playfield_mesh = PLAYFIELD_FILE.to_owned();
        let body = table
            .to_toml_string()
            .map_err(|e| GenError::new("table.toml", e.to_string()))?;
        let table_toml = format!(
            "{GENERATED_HEADER}\
             # Entries whose id starts with \"{GENERATED_PREFIX}\" are replaced on every run.\n\n{body}"
        );
        let table = TableManifest::from_toml_str(&table_toml)
            .map_err(|e| GenError::new("table.toml", format!("does not parse back: {e}")))?;
        if table_toml.len() > MAX_MANIFEST_BYTES {
            // Name the kind with the most generated entries (lanes add two
            // rail splines each, ramps one entry transition each; the
            // base's own generated entries were dropped above).
            let ids = table
                .splines
                .iter()
                .map(|s| s.id.as_str())
                .chain(table.layer_transitions.iter().map(|t| t.id.as_str()))
                .filter(|id| id.starts_with(GENERATED_PREFIX));
            let (kind, count) = most_common_kind(ids, TABLE_FILE);
            let message = if count == 0 {
                format!(
                    "the generated table.toml would be {} bytes, more than the \
                     {MAX_MANIFEST_BYTES} the loader reads, with no generated entries: the \
                     hand-written base table.toml is too big",
                    table_toml.len()
                )
            } else {
                format!(
                    "the generated table.toml would be {} bytes, more than the \
                     {MAX_MANIFEST_BYTES} the loader reads ({count} {kind} entries); use fewer \
                     or shorter {kind}",
                    table_toml.len()
                )
            };
            return Err(GenError::new(kind, message));
        }
        check_spline_totals(&table.splines)?;
        let mut warnings = entry::layer_exit_warnings(&table, &self.nodes);
        warnings.extend(self.sweep_warnings);
        let art = self.art.then(|| glb::PlayfieldArt {
            image_uri: PLAYFIELD_ART_FILE.to_owned(),
            width_m: mm_to_m(self.layout.playfield.width),
            length_m: mm_to_m(self.layout.playfield.length),
        });
        let textures = &self.materials.textures;
        let glb = if textures.images.is_empty() && textures.uvs.is_empty() {
            match &art {
                None => glb::write(&self.nodes, &self.materials.list),
                Some(a) => glb::write_with_art(&self.nodes, &self.materials.list, Some(a)),
            }
        } else {
            glb::write_textured(&self.nodes, &self.materials.list, art.as_ref(), textures)
        };
        let json = glb
            .get(12..16)
            .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        if u64::from(json) > self.limits.max_json_bytes {
            // Name the kind with the most nodes: it carries most of the JSON
            // (a visual node follows its owner, so only owners are counted).
            let owners = self
                .nodes
                .iter()
                .map(|n| n.name.as_str())
                .filter(|n| !n.starts_with(VISUAL_PREFIX));
            let (kind, count) = most_common_kind(owners, "layout.toml");
            return Err(GenError::new(
                kind,
                format!(
                    "the playfield.glb JSON would be {json} bytes, more than the {} the loader \
                     reads ({count} {kind} nodes); use fewer elements",
                    self.limits.max_json_bytes
                ),
            ));
        }
        Ok(GeneratedTable {
            glb,
            tuning: None,
            table,
            table_toml,
            warnings,
        })
    }
}

fn lane_kind(k: LaneKind) -> &'static str {
    match k {
        LaneKind::Inlane => "inlane",
        LaneKind::Outlane => "outlane",
        LaneKind::Shooter => "shooter",
        LaneKind::Orbit => "orbit",
    }
}

/// Refuses a spline over the loader's point count or length (sum of the
/// chords, computed as the loader does), so that sampling it stays bounded.
/// Non-finite points are left to the callers.
fn check_spline_size(s: &SplineDef) -> Result<(), String> {
    if s.points.len() > MAX_SPLINE_POINTS {
        return Err(format!(
            "has {} through-points; a spline may have at most {MAX_SPLINE_POINTS}",
            s.points.len()
        ));
    }
    let chords: f32 = s
        .points
        .windows(2)
        .map(|w| Vec3::from_array(mm3_to_m(w[0])).distance(Vec3::from_array(mm3_to_m(w[1]))))
        .sum();
    if chords > MAX_SPLINE_LENGTH_M {
        return Err(format!(
            "is {chords:.1} m long; a spline may be at most {MAX_SPLINE_LENGTH_M} m long"
        ));
    }
    Ok(())
}

/// Refuses splines over the loader's table-wide totals, summed as the loader
/// does: in order, over the splines that construct within the per-spline
/// limits (`load_table` reports the others).
fn check_spline_totals(splines: &[SplineDef]) -> Result<(), GenError> {
    let mut length_m = 0.0f32;
    let mut count = 0usize;
    for (i, s) in splines.iter().enumerate() {
        let (points, closed) = loader_points(s);
        if check_spline_size(s).is_err() || points.iter().any(|p| !p.is_finite()) {
            continue;
        }
        let built = if closed {
            CubicSpline::interpolate_closed(&points)
        } else {
            CubicSpline::interpolate(&points)
        };
        let Ok(spline) = built else {
            continue;
        };
        length_m += spline_length_m(&spline);
        count += points.len();
        let what = if length_m > MAX_TOTAL_SPLINE_LENGTH_M {
            format!("{MAX_TOTAL_SPLINE_LENGTH_M} m of splines")
        } else if count > MAX_TOTAL_SPLINE_POINTS {
            format!("{MAX_TOTAL_SPLINE_POINTS} spline through-points")
        } else {
            continue;
        };
        let element = if s.id.starts_with(GENERATED_PREFIX) {
            element_of(&s.id).to_owned()
        } else {
            format!("splines[{i}]")
        };
        return Err(GenError::new(
            element,
            format!(
                "a table may have at most {what} in all; spline {:?} goes past that \
                 ({length_m:.1} m, {count} points so far); use fewer or shorter lanes and splines",
                s.id
            ),
        ));
    }
    Ok(())
}

/// Through-points of `s` in metres as the loader takes them (a guide whose
/// ends are within 1 µm is snapped closed).
fn loader_points(s: &SplineDef) -> (Vec<Vec3>, bool) {
    let mut pts: Vec<Vec3> = s
        .points
        .iter()
        .map(|&p| Vec3::from_array(mm3_to_m(p)))
        .collect();
    let n = pts.len();
    let closed = s.kind == SplineKind::Guide && n >= 2 && pts[0].distance(pts[n - 1]) <= 1.0e-6;
    if closed {
        pts[n - 1] = pts[0];
    }
    (pts, closed)
}

/// Rail sample intervals per segment of a wireform: dense enough that the tube axes
/// stay within the facet tolerance of the rails, both for centre-line
/// curvature and for the rails swinging about it as the roll changes.
fn wire_steps(wf: &Wireform) -> Vec<usize> {
    /// Roll probes per segment for the roll-variation estimate.
    const ROLL_PROBES: usize = 32;
    let centre = wf.centerline();
    // Largest roll change per interval keeping the chord of a rail's arc
    // about the centre line (radius gauge / 2) within the tolerance.
    let half = f64::from(wf.gauge()) * 0.5;
    let max_roll_step = if half > mesh::FACET_TOLERANCE_M {
        2.0 * libm::acos(1.0 - mesh::FACET_TOLERANCE_M / half)
    } else {
        f64::INFINITY
    };
    centre
        .segments()
        .iter()
        .enumerate()
        .map(|(i, seg)| {
            let [p0, p1, p2, p3] = seg.p;
            let a = (p0 - p1 * 2.0 + p2).as_dvec3().length();
            let b = (p1 - p2 * 2.0 + p3).as_dvec3().length();
            // Rails bend somewhat more than the centre line: margin 4.
            let k = libm::sqrt(4.0 * 6.0 * max_f64(a, b) / (8.0 * mesh::FACET_TOLERANCE_M)).ceil();
            let mut variation = 0.0f64;
            let mut prev = f64::from(wf.roll_rad(i as f32));
            for j in 1..=ROLL_PROBES {
                let r = f64::from(wf.roll_rad(i as f32 + j as f32 / ROLL_PROBES as f32));
                variation += (r - prev).abs();
                prev = r;
            }
            // Margin 1.25 for roll changes between the probes.
            let k_roll = (1.25 * variation / max_roll_step).ceil();
            let k = max_f64(k, k_roll);
            if k.is_finite() {
                (k as usize).clamp(2, 4096)
            } else {
                4096
            }
        })
        .collect()
}

/// Rail sample parameters along a wireform ([`wire_steps`] per segment).
fn wire_samples(wf: &Wireform) -> Vec<f32> {
    let mut ts = vec![0.0f32];
    for (i, &k) in wire_steps(wf).iter().enumerate() {
        for j in 1..=k {
            ts.push(i as f32 + j as f32 / k as f32);
        }
    }
    ts
}

/// Vertex and index counts of [`wire_mesh`], without building it.
fn wire_mesh_size(wf: &Wireform) -> (u64, u64) {
    let steps: u64 = wire_steps(wf).iter().map(|&k| k as u64).sum();
    let around = 2 * WIRE_SIDES as u64;
    (around * (steps + 1), 6 * around * steps)
}

/// Two visual rail tubes along a wireform, sampled by [`wire_samples`].
fn wire_mesh(wf: &Wireform) -> Mesh {
    let ts = wire_samples(wf);
    let r = mm_to_m(WIRE_RADIUS_MM);
    let mut out = Mesh::default();
    for side in 0..2 {
        let mut pts = Vec::with_capacity(ts.len());
        let mut frames = Vec::with_capacity(ts.len());
        for &t in &ts {
            let (a, b) = wf.rail_points(t);
            pts.push(if side == 0 { a } else { b }.to_array());
            let f = wf.frame_at(t);
            frames.push((f.normal.to_array(), f.binormal.to_array()));
        }
        let tube = mesh::tube(&pts, &frames, r, WIRE_SIDES);
        let base = out.positions.len() as u32;
        out.positions.extend(tube.positions);
        out.normals.extend(tube.normals);
        out.indices.extend(tube.indices.iter().map(|k| k + base));
    }
    out
}

/// Counter-clockwise outline of an insert shape centred at `c` (m), `size`
/// m: circle of diameter `size`; equilateral triangle of side `size`
/// pointing up the table (+y); rectangle `size` wide by `size / 2` long;
/// arrow `size` long and `0.6 size` wide pointing +y.
fn insert_outline(shape: InsertShape, c: [f64; 2], size: f64) -> Vec<[f64; 2]> {
    let at = |x: f64, y: f64| [c[0] + x * size, c[1] + y * size];
    match shape {
        InsertShape::Circle => {
            let r = 0.5 * size;
            let n = mesh::circle_sides(r);
            (0..n)
                .map(|k| {
                    let u = mesh::ring(k, n);
                    [c[0] + r * u[0], c[1] + r * u[1]]
                })
                .collect()
        }
        InsertShape::Triangle => {
            let h = 0.75f64.sqrt();
            vec![
                at(-0.5, -h / 3.0),
                at(0.5, -h / 3.0),
                at(0.0, 2.0 * h / 3.0),
            ]
        }
        InsertShape::Rect => vec![
            at(-0.5, -0.25),
            at(0.5, -0.25),
            at(0.5, 0.25),
            at(-0.5, 0.25),
        ],
        InsertShape::Arrow => vec![
            at(-0.12, -0.5),
            at(0.12, -0.5),
            at(0.12, 0.0),
            at(0.3, 0.0),
            at(0.0, 0.5),
            at(-0.3, 0.0),
            at(-0.12, 0.0),
        ],
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod art_tests {
    //! #109 KP-028: the playfield art on the generated playfield, and `generate` unchanged.

    use super::*;
    use pin_assetgen::TableMeta;
    use pin_assetgen::art::{Image, title_band_mm};

    const SHIPPED: [&str; 4] = ["apex_circuit", "sky_deck", "greybox", "feature_lab"];

    /// SHA-256 of `generate`'s glb and `table_toml` for the shipped tables,
    /// recorded from origin/main 18d6ef8 before #109 changed the writer.
    /// Recomputed for the layouts at 2694c433 with authored finishes and Sky Deck's falcon_hit.
    /// The collider-only GLBs match 2694c433 on all four tables.
    const PRE_ART_DIGESTS: [(&str, &str, &str); 4] = [
        // #118 KP-037: re-recorded for the Apex Circuit v2 sources (fix
        // round 2: the closed top, the right-orbit gate and its coil; CI
        // fix: lamp colours, `gi_top_left` and the sling plastics moved).
        (
            "apex_circuit",
            "9ce008d1bee2bdb3548d4f033e74bc556416d8635f50e65c970de0ebf52868f6",
            "6fe520170de8ce8100af97144ee2a2cbab705571627e57295e24bfd59712cfa1",
        ),
        (
            "sky_deck",
            "e9afe94cdb99763ac18c680e5276021f678a132408a0f7eb3408c0bdf6fb68fc",
            "e7d29c11c198e86d4b603c4211b06c036cfad9388f875fb1ad7905106231f3f2",
        ),
        (
            "greybox",
            "e96d65f6e68f815627dca1d7d5be27cb131c8443ecf10ebac6d122ea90c7a0ff",
            "50d5e272ffc0922d31b114f46b18db0c0a7e809252e947523d8859cd736c4d0d",
        ),
        (
            "feature_lab",
            "4e41d4520165139aaca06a1723b1adaf9b53d07f918408e7af9a7e21c34ce493",
            "95eda848aaca3eff794a101539843396134a55e597fe18d73e316117c2af8517",
        ),
    ];

    fn shipped(name: &str) -> (LayoutManifest, TableManifest) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tables")
            .join(name);
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        let layout = parse_layout(&read("layout.toml")).unwrap();
        let base = TableManifest::from_toml_str(&read("table.toml")).unwrap();
        (layout, base)
    }

    /// The kit meta `pin_tablegen build` uses: title `meta.name`, palette
    /// `meta.palette`, seed 0.
    fn meta_of(base: &TableManifest) -> TableMeta {
        TableMeta {
            title: base.meta.name.clone(),
            palette: base
                .meta
                .palette
                .iter()
                .map(|c| crate::backbox::parse_hex(c).unwrap())
                .collect(),
            seed: 0,
        }
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let d =
            std::env::temp_dir().join(format!("pin_tablegen_art_{tag}_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes the art bundle (glb, table.toml, kit) of a shipped table into
    /// a fresh folder and loads its glb.
    fn art_bundle(
        name: &str,
    ) -> (
        std::path::PathBuf,
        GeneratedTable,
        pin_assets::GltfScene,
        LayoutManifest,
        TableManifest,
    ) {
        let (layout, base) = shipped(name);
        let g = generate_with_art(&layout, &base).unwrap();
        let dir = scratch(name);
        write_bundle(&g, &dir).unwrap();
        pin_assetgen::generate_kit_for_layout(&meta_of(&base), &layout, &base, &dir).unwrap();
        let vfs = pin_assets::Vfs::open(&dir).unwrap();
        let scene = pin_assets::load_gltf(&vfs, PLAYFIELD_FILE).unwrap();
        (dir, g, scene, layout, base)
    }

    /// Plain generation matches the recorded GLB and manifest for every shipped table.
    #[test]
    fn generate_is_unchanged() {
        for (t, glb, toml) in PRE_ART_DIGESTS {
            let (l, b) = shipped(t);
            let g = generate(&l, &b).unwrap();
            assert_eq!(pin_assetgen::sha256_hex(&g.glb), glb, "{t} glb");
            assert_eq!(
                pin_assetgen::sha256_hex(g.table_toml.as_bytes()),
                toml,
                "{t} table.toml"
            );
        }
    }

    /// And acceptance "Asset hashes stable; IDs resolve": the art
    /// bundle has the same nodes, extras, splines and table.toml as
    /// `generate`; two builds are byte-identical; `img_playfield` is
    /// `art/playfield.png`, the glb's image uri; the `playfield_art`
    /// material's image is the layout's size at 1 px/mm, the floor uses
    /// that material (#427 KP-181), and every other node keeps `generate`'s
    /// material.
    #[test]
    fn generate_with_art_matches_generate() {
        for t in SHIPPED {
            let (dir, g, scene, layout, base) = art_bundle(t);
            let plain = generate(&layout, &base).unwrap();
            assert_eq!(g.table_toml, plain.table_toml, "{t}");
            assert_eq!(g.table, plain.table, "{t}");
            assert_eq!(g.warnings, plain.warnings, "{t}");
            let pdir = scratch(&format!("{t}_plain"));
            write_bundle(&plain, &pdir).unwrap();
            let p = pin_assets::load_gltf(&pin_assets::Vfs::open(&pdir).unwrap(), PLAYFIELD_FILE)
                .unwrap();
            assert_eq!(p.meshes.len(), scene.meshes.len(), "{t}");
            for (a, b) in p.meshes.iter().zip(&scene.meshes) {
                assert_eq!(a.name, b.name, "{t}");
                assert_eq!(a.positions, b.positions, "{t} {}", a.name);
                assert_eq!(a.indices, b.indices, "{t} {}", a.name);
                assert_eq!(a.extras, b.extras, "{t} {}", a.name);
                if a.name == glb::FLOOR_NODE {
                    assert_eq!(p.materials[a.material.unwrap()].name, "wood", "{t}");
                    assert_eq!(b.material, Some(scene.materials.len() - 1), "{t}");
                    assert!(!b.uvs.is_empty(), "{t} floor UVs");
                    continue;
                }
                assert_eq!(a.material, b.material, "{t} {}", a.name);
                assert_eq!(
                    p.materials[a.material.unwrap()],
                    scene.materials[b.material.unwrap()],
                    "{t} {}",
                    a.name
                );
                assert_eq!(
                    b.uvs.is_empty(),
                    !(b.name == "floor" || b.name.starts_with("decks[")),
                    "{t} {}",
                    b.name
                );
            }
            let json = {
                let n = u32::from_le_bytes(g.glb[12..16].try_into().unwrap()) as usize;
                String::from_utf8(g.glb[20..20 + n].to_vec()).unwrap()
            };
            assert!(json.contains(&format!(
                "\"images\":[{{\"uri\":\"{PLAYFIELD_ART_FILE}\"}}]"
            )));
            let kit = pin_assetgen::KitManifest::read(&dir).unwrap();
            assert_eq!(kit.get("img_playfield").unwrap().path, PLAYFIELD_ART_FILE);
            let floor = scene.meshes.iter().find(|m| m.name == "floor").unwrap();
            let floor_mat = &scene.materials[floor.material.unwrap()];
            assert_eq!(floor_mat.name, glb::ART_MATERIAL, "{t}");
            assert!(floor_mat.base_color_image.is_some(), "{t}");
            assert_eq!(floor.extras.material, Some(pin_core::Material::Wood), "{t}");
            let mat = scene
                .materials
                .iter()
                .find(|m| m.name == glb::ART_MATERIAL)
                .unwrap();
            assert_eq!(mat.base_color, [1.0, 1.0, 1.0, 1.0], "{t}");
            let img = &scene.images[mat.base_color_image.unwrap()];
            assert_eq!(
                (img.width, img.height),
                (
                    layout.playfield.width.round() as u32,
                    layout.playfield.length.round() as u32
                ),
                "{t}"
            );
            // A second build is byte-identical.
            let dir2 = scratch(&format!("{t}_again"));
            let g2 = generate_with_art(&layout, &base).unwrap();
            write_bundle(&g2, &dir2).unwrap();
            pin_assetgen::generate_kit_for_layout(&meta_of(&base), &layout, &base, &dir2).unwrap();
            for f in [
                PLAYFIELD_FILE,
                PLAYFIELD_ART_FILE,
                "assets.toml",
                TABLE_FILE,
            ] {
                assert_eq!(
                    std::fs::read(dir.join(f)).unwrap(),
                    std::fs::read(dir2.join(f)).unwrap(),
                    "{t} {f}"
                );
            }
            for d in [dir, dir2, pdir] {
                std::fs::remove_dir_all(d).unwrap();
            }
        }
    }

    /// The floor's texture mapping inverted: pixel centre `(c + 0.5, r +
    /// 0.5)` of a `w × h` image to playfield mm, through the floor's UVs.
    struct UvFrame {
        /// u = a[0] x + a[1], v = b[0] y + b[1] (x, y in mm).
        a: [f64; 2],
        b: [f64; 2],
        w: f64,
        h: f64,
    }

    impl UvFrame {
        fn new(floor: &pin_assets::MeshData, w: u32, h: u32) -> UvFrame {
            let p = &floor.positions;
            let uv = &floor.uvs;
            // Vertices 0 (0, 0) and 2 (w, l) of the floor rectangle.
            let x = |i: usize| f64::from(p[i][0]) * 1000.0;
            let y = |i: usize| f64::from(p[i][1]) * 1000.0;
            let au = (f64::from(uv[2][0]) - f64::from(uv[0][0])) / (x(2) - x(0));
            let bv = (f64::from(uv[2][1]) - f64::from(uv[0][1])) / (y(2) - y(0));
            UvFrame {
                a: [au, f64::from(uv[0][0]) - au * x(0)],
                b: [bv, f64::from(uv[0][1]) - bv * y(0)],
                w: f64::from(w),
                h: f64::from(h),
            }
        }
        /// Image pixel coordinates (continuous) to playfield mm.
        fn to_mm(&self, c: f64, r: f64) -> [f64; 2] {
            let (u, v) = (c / self.w, r / self.h);
            [(u - self.a[1]) / self.a[0], (v - self.b[1]) / self.b[0]]
        }
        /// Playfield mm to image pixel coordinates (continuous).
        fn to_px(&self, x: f64, y: f64) -> [f64; 2] {
            [
                (self.a[0] * x + self.a[1]) * self.w,
                (self.b[0] * y + self.b[1]) * self.h,
            ]
        }
    }

    fn rgb_at(img: &pin_assets::ImageData, c: i64, r: i64) -> [u8; 3] {
        let o = (r as usize * img.width as usize + c as usize) * 4;
        [img.rgba8[o], img.rgba8[o + 1], img.rgba8[o + 2]]
    }

    /// Acceptance "top-down render" for the shipped tables: the art under
    /// each insert (the bounding box of its exact lamp-colour stroke, mapped
    /// through the floor's UVs back to mm) lies within 1 mm of the insert's
    /// mesh; the title band's mean colour seen from above (the floor
    /// textured through its UVs, sampled at 0.5 mm) matches the image's
    /// mean over the band within 5 %.
    #[test]
    fn acceptance_inserts_and_title_band_on_the_floor() {
        let mut checked = 0;
        for t in SHIPPED {
            let (dir, _, scene, layout, base) = art_bundle(t);
            let floor = scene.meshes.iter().find(|m| m.name == "floor").unwrap();
            // The art image is the `playfield_art` material's, which the
            // floor uses (#427 KP-181), and its UVs map the image.
            let mat = scene
                .materials
                .iter()
                .find(|m| m.name == glb::ART_MATERIAL)
                .unwrap();
            let img = &scene.images[mat.base_color_image.unwrap()];
            let f = UvFrame::new(floor, img.width, img.height);
            for m in scene.meshes.iter().filter(|m| m.extras.lamp.is_some()) {
                let lamp = m.extras.lamp.as_deref().unwrap();
                let rgb = base
                    .lamps
                    .iter()
                    .find(|l| l.id == lamp)
                    .and_then(|l| l.color.as_deref())
                    .and_then(materials::parse_hex)
                    .unwrap_or([255, 255, 255]);
                let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
                for p in &m.positions {
                    for k in 0..2 {
                        let v = f64::from(p[k]) * 1000.0;
                        lo[k] = min_f64(lo[k], v);
                        hi[k] = max_f64(hi[k], v);
                    }
                }
                let centre = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
                // The stroke reaches 3 mm out; search 1.5 mm further.
                let reach = 4.5;
                let a = f.to_px(lo[0] - reach, hi[1] + reach);
                let b = f.to_px(hi[0] + reach, lo[1] - reach);
                let (mut c0, mut r0, mut c1, mut r1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
                for r in (a[1] as i64).max(0)..=(b[1] as i64).min(i64::from(img.height) - 1) {
                    for c in (a[0] as i64).max(0)..=(b[0] as i64).min(i64::from(img.width) - 1) {
                        if rgb_at(img, c, r) == rgb {
                            (c0, r0, c1, r1) = (c0.min(c), r0.min(r), c1.max(c), r1.max(r));
                        }
                    }
                }
                assert!(c0 <= c1, "{t} {}: no stroke of {rgb:?}", m.name);
                let mid = f.to_mm((c0 + c1 + 1) as f64 / 2.0, (r0 + r1 + 1) as f64 / 2.0);
                let d = [mid[0] - centre[0], mid[1] - centre[1]];
                assert!(
                    libm::sqrt(d[0] * d[0] + d[1] * d[1]) <= 1.0,
                    "{t} {}: art centre {mid:?}, mesh centre {centre:?}",
                    m.name
                );
                checked += 1;
            }
            // Title band: the image's own mean over the band's pixels, and the
            // mean of the textured floor sampled from above.
            let band = title_band_mm(&layout);
            let (pa, pb) = (
                f.to_px(f64::from(band[0]), f64::from(band[3])),
                f.to_px(f64::from(band[2]), f64::from(band[1])),
            );
            let mut img_sum = [0.0f64; 3];
            let mut n = 0.0;
            for r in (pa[1] as i64)..(pb[1] as i64) {
                for c in (pa[0] as i64)..(pb[0] as i64) {
                    let p = rgb_at(img, c, r);
                    for k in 0..3 {
                        img_sum[k] += f64::from(p[k]);
                    }
                    n += 1.0;
                }
            }
            let mut view_sum = [0.0f64; 3];
            let mut m = 0.0;
            let mut y = f64::from(band[1]) + 0.25;
            while y < f64::from(band[3]) {
                let mut x = f64::from(band[0]) + 0.25;
                while x < f64::from(band[2]) {
                    let p = f.to_px(x, y);
                    let px = rgb_at(img, p[0] as i64, p[1] as i64);
                    for k in 0..3 {
                        view_sum[k] += f64::from(px[k]);
                    }
                    m += 1.0;
                    x += 0.5;
                }
                y += 0.5;
            }
            for k in 0..3 {
                let (a, b) = (img_sum[k] / n, view_sum[k] / m);
                assert!(
                    (a - b).abs() <= 0.05 * max_f64(a, 1.0),
                    "{t}: band channel {k}: image {a}, view {b}"
                );
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
        assert!(checked >= 4, "{checked} inserts checked");
    }

    /// `pin_tablegen build` writes `generate_with_art`'s glb and the layout
    /// art of `generate_kit_for_layout` (title `meta.name`, palette
    /// `meta.palette`, seed 0).
    #[test]
    fn build_writes_the_art_bundle() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/feature_lab");
        let dir = scratch("build");
        crate::backbox::build_from(&src, &dir).unwrap();
        let (layout, base) = shipped("feature_lab");
        // The physical entrance cup and its rim are part of the playfield
        // only when the backbox VUK has been resolved (#442).
        let bb = crate::backbox::parse_backbox_layout(
            &std::fs::read_to_string(src.join("backbox_layout.toml")).unwrap(),
        )
        .unwrap();
        let merged = crate::backbox::generate_backbox(&bb.backbox, &base).unwrap();
        let g = generate_with_art(&layout, &merged.table).unwrap();
        assert_eq!(std::fs::read(dir.join(PLAYFIELD_FILE)).unwrap(), g.glb);
        let art = pin_assetgen::art::playfield_from_layout(&meta_of(&base), &layout, &base);
        assert_eq!(
            std::fs::read(dir.join(PLAYFIELD_ART_FILE)).unwrap(),
            art.to_png().unwrap()
        );
        let vfs = pin_assets::Vfs::open(&dir).unwrap();
        assert!(pin_assets::load_gltf(&vfs, PLAYFIELD_FILE).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The JSON budget still applies to the art glb.
    #[test]
    fn art_json_budget() {
        let (layout, base) = shipped("greybox");
        let g = generate_with_art(&layout, &base).unwrap();
        let json = u64::from(u32::from_le_bytes(g.glb[12..16].try_into().unwrap()));
        let limits = |max_json_bytes| GltfLimits {
            max_json_bytes,
            ..GltfLimits::default()
        };
        assert!(generate_inner(&layout, &base, limits(json), true, true).is_ok());
        let e = generate_inner(&layout, &base, limits(json - 1), true, true).unwrap_err();
        assert!(e.message.contains("JSON"), "{e}");
        // The plain glb is smaller: it fits the art budget minus one.
        assert!(generate_inner(&layout, &base, limits(json - 1), true, false).is_ok());
    }

    /// R11: bounded random bytes through the layout parser, then the art
    /// generator and `generate_with_art`, never panic.
    #[test]
    fn random_bytes_through_parse_and_art() {
        let (_, base) = shipped("greybox");
        let meta = meta_of(&base);
        let mut rng = pin_assetgen::rng::Pcg32::new(109, 28);
        let seed = "schema_version = 1\n[playfield]\nwidth = 300.0\nlength = 500.0\nwall_height = 20.0\n\
                    [[inserts]]\nlamp = \"x\"\nposition = [100.0, 100.0]\nshape = \"arrow\"\nsize = 18.0\n";
        for i in 0..400 {
            let mut bytes = seed.as_bytes().to_vec();
            for _ in 0..1 + i % 8 {
                let k = rng.below(bytes.len() as u32) as usize;
                bytes[k] = rng.below(256) as u8;
            }
            if i % 50 == 0 {
                bytes = (0..rng.below(256)).map(|_| rng.below(256) as u8).collect();
            }
            if let Ok(lay) = parse_layout_bytes(&bytes) {
                let img: Image = pin_assetgen::art::playfield_from_layout(&meta, &lay, &base);
                assert!(img.width >= 1 && img.height >= 1);
                let _ = generate_with_art(&lay, &base);
            }
        }
    }
}
