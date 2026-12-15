//! Shared helpers of the Parts kit II spec tests (issue #106, KP-025,
//! SPEC §7.4 REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-007), written by the
//! Independent Tester from the brief and the published APIs alone: the mech
//! naming contract, the analytic collider oracle and its `MechSet`
//! cross-check, a minimal glb JSON reader (for the `visual_of` extra the
//! loader does not expose), fixture and shipped-table loaders and bundle
//! writers. Included with `#[path]`; an empty test crate on its own.
#![allow(dead_code)]

use glam::Vec3;
use pin_assets::{GltfScene, LoadedTable, MeshData, Vfs, load_gltf, load_table};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::table::{MagnetDef, MechDef, MechKind};
use pin_core::schema::{LayoutManifest, PhysicsDefaults, TableManifest};
use pin_physics::ball::MovingBodies;
use pin_physics::mech::{MechSet, MechSpec};
use pin_tablegen::layout::{GenError, GeneratedTable, generate, parse_layout, write_bundle};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The footprint tolerance of this unit (issue #106 acceptance 1), mm.
pub const FOOT_MM: f64 = 0.1;
/// SPEC §7.4 REQ-VIS-001 visual/collision tolerance (and the flush-decal
/// height), mm.
pub const TOL_MM: f64 = 0.5;
/// The shipped tables (read-only, `tables/<name>/`).
pub const SHIPPED: [&str; 4] = ["apex_circuit", "feature_lab", "greybox", "sky_deck"];
/// Every `MechKind` of #106 (the kinds the shipped tables use), in
/// declaration order; #282's `StandupTarget` is covered by `kind_parts`,
/// `default_sizes` and `analytic` and tested in `kp131_*.rs`.
pub const ALL_KINDS: [MechKind; 10] = [
    MechKind::Bumper,
    MechKind::Sling,
    MechKind::DropTarget,
    MechKind::Spinner,
    MechKind::Vuk,
    MechKind::Plunger,
    MechKind::Kickback,
    MechKind::Diverter,
    MechKind::NewtonBall,
    MechKind::Gate,
];
/// The kinds whose collider comes from the mech itself (`MechSet`).
pub const COLLIDER_KINDS: [MechKind; 6] = [
    MechKind::Bumper,
    MechKind::Sling,
    MechKind::Kickback,
    MechKind::DropTarget,
    MechKind::Spinner,
    MechKind::Plunger,
];
/// The sweep angles of the brief (degrees).
pub const ANGLES: [f32; 8] = [0.0, 30.0, 45.0, 90.0, 135.0, 200.0, 270.0, 359.0];

// ------------------------------------------------------------------ vectors

pub type V3 = [f64; 3];

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn f64v(a: [f32; 3]) -> V3 {
    [f64::from(a[0]), f64::from(a[1]), f64::from(a[2])]
}

/// An axis-aligned box, mm.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Aabb {
    pub lo: V3,
    pub hi: V3,
}

impl Aabb {
    pub fn empty() -> Aabb {
        Aabb {
            lo: [f64::INFINITY; 3],
            hi: [f64::NEG_INFINITY; 3],
        }
    }
    pub fn of(points: &[V3]) -> Aabb {
        let mut b = Aabb::empty();
        for p in points {
            b.grow(*p);
        }
        b
    }
    pub fn grow(&mut self, p: V3) {
        for ((lo, hi), v) in self.lo.iter_mut().zip(self.hi.iter_mut()).zip(p) {
            *lo = min_f64(*lo, v);
            *hi = max_f64(*hi, v);
        }
    }
    pub fn is_empty(&self) -> bool {
        (0..3).any(|k| self.lo[k] > self.hi[k])
    }
    /// Largest difference over the six faces (infinity when either is empty
    /// or not finite).
    pub fn face_error(&self, o: &Aabb) -> f64 {
        if self.is_empty() || o.is_empty() {
            return f64::INFINITY;
        }
        let mut e: f64 = 0.0;
        for k in 0..3 {
            let d = max_f64((self.lo[k] - o.lo[k]).abs(), (self.hi[k] - o.hi[k]).abs());
            if !d.is_finite() {
                return f64::INFINITY;
            }
            e = max_f64(e, d);
        }
        e
    }
}

// ------------------------------------------------------------------ meshes

/// Every primitive of the scene called `name`.
pub fn nodes<'a>(scene: &'a GltfScene, name: &str) -> Vec<&'a MeshData> {
    scene.meshes.iter().filter(|m| m.name == name).collect()
}

/// Whether the scene has a node called `name`.
pub fn has(scene: &GltfScene, name: &str) -> bool {
    scene.meshes.iter().any(|m| m.name == name)
}

/// World-space positions of a primitive, millimetres (column-major node
/// transform applied, metres to mm).
pub fn world_mm(m: &MeshData) -> Vec<V3> {
    let t = &m.transform;
    m.positions
        .iter()
        .map(|p| {
            let mut o = [0.0f64; 3];
            for (r, v) in o.iter_mut().enumerate() {
                *v = f64::from(t[0][r]) * f64::from(p[0])
                    + f64::from(t[1][r]) * f64::from(p[1])
                    + f64::from(t[2][r]) * f64::from(p[2])
                    + f64::from(t[3][r]);
                *v *= 1000.0;
            }
            o
        })
        .collect()
}

/// All world vertices (mm) of every primitive called `name`.
pub fn node_vertices(scene: &GltfScene, name: &str) -> Vec<V3> {
    nodes(scene, name).into_iter().flat_map(world_mm).collect()
}

/// The scene of a glb (written to a scratch folder and loaded with the
/// runtime loader and its default budgets).
pub fn scene_of(glb: &[u8], tag: &str) -> GltfScene {
    try_scene_of(glb, tag).unwrap_or_else(|e| panic!("load_gltf ({tag}): {e}"))
}

/// [`scene_of`] returning the loader's error.
pub fn try_scene_of(glb: &[u8], tag: &str) -> Result<GltfScene, String> {
    let dir = scratch(tag);
    std::fs::write(dir.0.join("playfield.glb"), glb).unwrap();
    let vfs = Vfs::open(&dir.0).map_err(|e| e.to_string())?;
    load_gltf(&vfs, "playfield.glb").map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ naming contract

/// The owner string of a mech (`mech:<id>`).
pub fn owner(id: &str) -> String {
    format!("mech:{id}")
}

/// The node of a moving part (`mech:<id>.<part>`).
pub fn moving_node(id: &str, part: &str) -> String {
    format!("mech:{id}.{part}")
}

/// The node of a static detail (`visual:mech:<id>#<detail>`).
pub fn static_node(id: &str, detail: &str) -> String {
    format!("visual:mech:{id}#{detail}")
}

/// The magnet cap node (`visual:magnet:<id>#cap`).
pub fn magnet_node(id: &str) -> String {
    format!("visual:magnet:{id}#cap")
}

/// Whether node `name` belongs to mech `id` under the naming contract
/// (`mech:<id>.<part>`, `visual:mech:<id>` or `visual:mech:<id>#<detail>`).
pub fn is_node_of(name: &str, id: &str) -> bool {
    if let Some(rest) = name.strip_prefix("mech:")
        && let Some(part) = rest.strip_prefix(id)
    {
        return part.starts_with('.') && part.len() > 1;
    }
    if let Some(rest) = name.strip_prefix("visual:mech:")
        && let Some(detail) = rest.strip_prefix(id)
    {
        return detail.is_empty() || (detail.starts_with('#') && detail.len() > 1);
    }
    false
}

/// Whether node `name` belongs to magnet `id`.
pub fn is_node_of_magnet(name: &str, id: &str) -> bool {
    match name
        .strip_prefix("visual:magnet:")
        .and_then(|r| r.strip_prefix(id))
    {
        Some(rest) => rest.is_empty() || rest.starts_with('#'),
        None => false,
    }
}

/// Whether a node name is a mech or magnet drawing (any id).
pub fn is_mech_drawing(name: &str) -> bool {
    name.starts_with("mech:")
        || name.starts_with("visual:mech:")
        || name.starts_with("visual:magnet:")
}

/// The required parts of a kind (brief requirement 1).
#[derive(Copy, Clone, Debug)]
pub struct KindParts {
    /// Moving pieces (`mech:<id>.<part>`).
    pub moving: &'static [&'static str],
    /// Static pieces (`visual:mech:<id>#<detail>`).
    pub fixed: &'static [&'static str],
    /// Contact nodes (moving part names) whose union matches the collider.
    pub contact: &'static [&'static str],
    /// Whether the mech itself has a collider (MechSet).
    pub collider: bool,
}

pub fn kind_parts(kind: MechKind) -> KindParts {
    let k = |moving, fixed, contact, collider| KindParts {
        moving,
        fixed,
        contact,
        collider,
    };
    match kind {
        MechKind::Bumper => k(
            &["ring", "skirt"],
            &["base", "body", "cap"],
            &["ring", "skirt"],
            true,
        ),
        MechKind::Sling => k(
            &["rubber", "arm"],
            &["cover", "base"],
            &["rubber", "arm"],
            true,
        ),
        MechKind::Kickback => k(&["rubber", "arm"], &["base"], &["rubber", "arm"], true),
        MechKind::DropTarget => k(&["face"], &["base", "frame"], &["face"], true),
        MechKind::Spinner => k(&["flap"], &["bracket", "pivot"], &["flap"], true),
        MechKind::Plunger => k(
            &["rod", "tip"],
            &["housing", "spring"],
            &["tip", "rod"],
            true,
        ),
        MechKind::Gate => k(&["flap"], &["bracket"], &["flap"], false),
        MechKind::Diverter => k(&["blade"], &["hinge", "base"], &["blade"], false),
        MechKind::NewtonBall => k(&["cradle"], &["rail", "post"], &[], false),
        MechKind::Vuk => k(&[], &["rim", "cup"], &[], false),
        MechKind::StandupTarget => k(&["face"], &["base"], &["face"], true),
    }
}

/// Every required node name of `def` (moving then static).
pub fn required_nodes(def: &MechDef) -> Vec<String> {
    let p = kind_parts(def.kind);
    p.moving
        .iter()
        .map(|m| moving_node(&def.id, m))
        .chain(p.fixed.iter().map(|d| static_node(&def.id, d)))
        .collect()
}

/// Every primitive whose node belongs to mech `id`.
pub fn mech_meshes<'a>(scene: &'a GltfScene, id: &str) -> Vec<&'a MeshData> {
    scene
        .meshes
        .iter()
        .filter(|m| is_node_of(&m.name, id))
        .collect()
}

/// The world bounds (mm) of the union of the contact nodes of `def`.
pub fn contact_bounds(scene: &GltfScene, def: &MechDef) -> Aabb {
    let mut b = Aabb::empty();
    for part in kind_parts(def.kind).contact {
        for p in node_vertices(scene, &moving_node(&def.id, part)) {
            b.grow(p);
        }
    }
    b
}

// ------------------------------------------------------------------ collider oracle

/// The brief's defaults (mm) of the kind-specific sizes: (radius, length,
/// height, thickness); `NaN` where the kind has none.
pub fn default_sizes(kind: MechKind) -> [f64; 4] {
    let n = f64::NAN;
    match kind {
        MechKind::Bumper => [30.0, n, 32.0, n],
        MechKind::Sling => [n, 100.0, 25.0, 10.0],
        MechKind::Kickback => [n, 25.0, 25.0, 12.0],
        MechKind::DropTarget | MechKind::StandupTarget => [n, 25.0, 32.0, 5.0],
        MechKind::Spinner => [28.0, 40.0, 42.0, 2.0],
        MechKind::Vuk => [12.0, n, n, n],
        MechKind::Plunger => [n, 24.0, 24.0, 12.0],
        _ => [n; 4],
    }
}

/// A solid of the analytic oracle (mm, world).
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Solid {
    /// Upright cylinder: plan centre, base z, radius, height.
    Cylinder {
        c: [f64; 2],
        z0: f64,
        r: f64,
        h: f64,
    },
    /// Oriented box: centre, orthonormal axes, half extents.
    Box { c: V3, axes: [V3; 3], half: V3 },
}

impl Solid {
    pub fn aabb(&self) -> Aabb {
        match *self {
            Solid::Cylinder { c, z0, r, h } => Aabb {
                lo: [c[0] - r, c[1] - r, z0],
                hi: [c[0] + r, c[1] + r, z0 + h],
            },
            Solid::Box { c, axes, half } => {
                let mut e = [0.0; 3];
                for (k, v) in e.iter_mut().enumerate() {
                    *v = (0..3).map(|i| axes[i][k].abs() * half[i]).sum();
                }
                Aabb {
                    lo: sub(c, e),
                    hi: add(c, e),
                }
            }
        }
    }

    /// Distance (mm) from `p` to the solid (0 inside).
    pub fn outside(&self, p: V3) -> f64 {
        match *self {
            Solid::Cylinder { c, z0, r, h } => {
                let rho = libm::hypot(p[0] - c[0], p[1] - c[1]);
                let dr = max_f64(rho - r, 0.0);
                let dz = max_f64(max_f64(z0 - p[2], p[2] - (z0 + h)), 0.0);
                libm::hypot(dr, dz)
            }
            Solid::Box { c, axes, half } => {
                let d = sub(p, c);
                let mut s = 0.0;
                for i in 0..3 {
                    let o = max_f64(dot(d, axes[i]).abs() - half[i], 0.0);
                    s += o * o;
                }
                libm::sqrt(s)
            }
        }
    }
}

/// The analytic model of one mech (brief "Collider model"): frame, layer,
/// collider solid (none for VUK, gate, diverter, Newton ball), VUK radius.
#[derive(Copy, Clone, Debug)]
pub struct MechGeom {
    pub kind: MechKind,
    /// `position`, mm (the playfield of the mech is at `pos[2]`).
    pub pos: V3,
    /// In-plane direction from `angle_deg` (default 90°).
    pub u: V3,
    /// `z × u`.
    pub side: V3,
    pub layer: u8,
    pub solid: Option<Solid>,
    /// VUK capture radius, mm.
    pub vuk_radius: f64,
}

fn or(v: Option<f32>, d: f64) -> f64 {
    v.map_or(d, f64::from)
}

/// The analytic collider of `def` from the brief's table and defaults.
pub fn analytic(def: &MechDef) -> MechGeom {
    let pos = f64v(def.position.unwrap_or([0.0; 3]));
    let a = or(def.angle_deg, 90.0).to_radians();
    let u = [libm::cos(a), libm::sin(a), 0.0];
    let side = [-u[1], u[0], 0.0];
    let z = [0.0, 0.0, 1.0];
    let [dr, dl, dh, dt] = default_sizes(def.kind);
    let (r, l, h, t) = (
        or(def.radius, dr),
        or(def.length, dl),
        or(def.height, dh),
        or(def.thickness, dt),
    );
    let solid = match def.kind {
        MechKind::Bumper => Some(Solid::Cylinder {
            c: [pos[0], pos[1]],
            z0: pos[2],
            r,
            h,
        }),
        MechKind::Sling
        | MechKind::Kickback
        | MechKind::DropTarget
        | MechKind::StandupTarget
        | MechKind::Plunger => Some(Solid::Box {
            c: add(pos, [0.0, 0.0, 0.5 * h]),
            axes: [u, side, z],
            half: [0.5 * t, 0.5 * l, 0.5 * h],
        }),
        // A thin plate hanging from the pivot (at `height`) down by the flap
        // length (`radius`), `length` wide along the pivot axis, `thickness`
        // thick along u (MechDef docs; pin_physics' spinner module).
        MechKind::Spinner => Some(Solid::Box {
            c: add(pos, [0.0, 0.0, h - 0.5 * r]),
            axes: [u, side, z],
            half: [0.5 * t, 0.5 * l, 0.5 * r],
        }),
        _ => None,
    };
    MechGeom {
        kind: def.kind,
        pos,
        u,
        side,
        layer: def.layer.unwrap_or(0),
        solid,
        vuk_radius: or(def.radius, 12.0),
    }
}

/// The physics truth: the rest-pose bounds (mm) of each mech's collider in
/// a `MechSet` built from the defs (`None` for kinds without a surface),
/// found by support probes: the closest surface point to a point 10 m away
/// along each axis direction is the body's extreme point in that direction.
pub fn mechset_bounds(defs: &[MechDef]) -> Vec<Option<Aabb>> {
    let set = mechset(defs);
    defs.iter()
        .enumerate()
        .map(|(i, d)| {
            let c = d.position.unwrap_or([0.0; 3]);
            let c = Vec3::new(c[0], c[1], c[2]) * 0.001;
            let mut b = Aabb::empty();
            for k in 0..3 {
                for s in [-1.0f32, 1.0] {
                    let mut dir = Vec3::ZERO;
                    dir[k] = s;
                    let bp = set.closest_point(i, 0.0, c + dir * 10.0)?;
                    let v = f64::from(bp.point[k]) * 1000.0;
                    if s < 0.0 {
                        b.lo[k] = v;
                    } else {
                        b.hi[k] = v;
                    }
                }
            }
            Some(b)
        })
        .collect()
}

/// The `MechSet` signed distance (mm) of world point `p` (mm) to mech `i`'s
/// collider at rest (`None` without a surface).
pub fn mechset_distance(set: &MechSet, i: usize, p: V3) -> Option<f64> {
    let q = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32) * 0.001;
    set.closest_point(i, 0.0, q)
        .map(|bp| f64::from(bp.distance) * 1000.0)
}

/// A `MechSet` of `defs` (builtin defaults).
pub fn mechset(defs: &[MechDef]) -> MechSet {
    let specs: Vec<MechSpec> = defs
        .iter()
        .map(|d| MechSpec::from_def(d, None, None))
        .collect();
    MechSet::new(&specs, &PhysicsDefaults::builtin())
        .unwrap_or_else(|e| panic!("MechSet::new: {e}"))
}

/// A `[[mechs]]` entry of `kind` at `pos` (mm) with every override unset.
pub fn mech(id: &str, kind: MechKind, pos: [f32; 3]) -> MechDef {
    MechDef {
        id: id.into(),
        kind,
        coil: None,
        switch: None,
        position: Some(pos),
        angle_deg: None,
        layer: None,
        radius: None,
        length: None,
        height: None,
        thickness: None,
        kick_speed_m_s: None,
        kick_reach: None,
        mass_g: None,
        force_n: None,
        stroke: None,
        spring_k_n_m: None,
        threshold_speed_m_s: None,
        inertia_kg_m2: None,
        damping_per_s: None,
        friction_rad_s2: None,
        scatter_scale: None,
        eject_speed_m_s: None,
        exit_layer: None,
        exit_offset: None,
        auto_pull: None,
    }
}

/// A `[[magnets]]` entry at `pos` (mm).
pub fn magnet(id: &str, number: u16, pos: [f32; 3]) -> MagnetDef {
    MagnetDef {
        id: id.into(),
        number,
        position: pos,
        k_coil: 2.0e-6,
        d_min: 8.0,
        range: 60.0,
        tau_ms: None,
    }
}

// ------------------------------------------------------------------ glb JSON

/// A JSON value (the subset glTF uses).
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(kv) => kv.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => &[],
        }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\n' | b'\r' | b'\t') {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> Result<(), String> {
        self.ws();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("expected `{}` at {}", c as char, self.i))
        }
    }
    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 64 {
            return Err("too deep".into());
        }
        self.ws();
        match self.s.get(self.i).copied() {
            Some(b'{') => {
                self.i += 1;
                let mut kv = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(Json::Obj(kv));
                }
                loop {
                    self.ws();
                    let k = self.string()?;
                    self.eat(b':')?;
                    let v = self.value(depth + 1)?;
                    kv.push((k, v));
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(Json::Obj(kv));
                        }
                        _ => return Err(format!("bad object at {}", self.i)),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                let mut a = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(Json::Arr(a));
                }
                loop {
                    a.push(self.value(depth + 1)?);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(Json::Arr(a));
                        }
                        _ => return Err(format!("bad array at {}", self.i)),
                    }
                }
            }
            Some(b'"') => self.string().map(Json::Str),
            Some(b't') if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Ok(Json::Bool(true))
            }
            Some(b'f') if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Ok(Json::Bool(false))
            }
            Some(b'n') if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Ok(Json::Null)
            }
            Some(_) => {
                let start = self.i;
                while self.i < self.s.len()
                    && matches!(
                        self.s[self.i],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[start..self.i])
                    .ok()
                    .and_then(|t| t.parse::<f64>().ok())
                    .map(Json::Num)
                    .ok_or_else(|| format!("bad number at {start}"))
            }
            None => Err("unexpected end".into()),
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.ws();
        if self.s.get(self.i) != Some(&b'"') {
            return Err(format!("expected string at {}", self.i));
        }
        self.i += 1;
        let mut out = Vec::new();
        while let Some(&c) = self.s.get(self.i) {
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|e| e.to_string()),
                b'\\' => {
                    let e = *self.s.get(self.i).ok_or("bad escape")?;
                    self.i += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'u' => {
                            let h = self.s.get(self.i..self.i + 4).ok_or("bad \\u")?;
                            self.i += 4;
                            let cp = u32::from_str_radix(std::str::from_utf8(h).unwrap_or("x"), 16)
                                .map_err(|e| e.to_string())?;
                            let ch = char::from_u32(cp).unwrap_or('\u{fffd}');
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        other => out.push(other),
                    }
                }
                _ => out.push(c),
            }
        }
        Err("unterminated string".into())
    }
}

/// Parses a JSON document.
pub fn parse_json(text: &[u8]) -> Result<Json, String> {
    let mut p = Parser { s: text, i: 0 };
    p.value(0)
}

/// The JSON chunk of a glb, parsed.
pub fn glb_json(glb: &[u8]) -> Json {
    assert!(glb.len() >= 20 && &glb[0..4] == b"glTF", "not a glb");
    let len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    assert_eq!(&glb[16..20], b"JSON", "first chunk is not JSON");
    parse_json(&glb[20..20 + len]).unwrap_or_else(|e| panic!("glb JSON: {e}"))
}

/// One glTF node as written: name, the merged extras (node keys over mesh
/// keys, as the loader merges them) and whether it has a mesh.
#[derive(Clone, Debug)]
pub struct RawNode {
    pub name: String,
    pub extras: BTreeMap<String, Json>,
    pub has_mesh: bool,
}

impl RawNode {
    pub fn extra_str(&self, k: &str) -> Option<&str> {
        self.extras.get(k).and_then(Json::str)
    }
}

/// The glb's nodes in file order.
pub fn raw_nodes(glb: &[u8]) -> Vec<RawNode> {
    let j = glb_json(glb);
    let meshes = j.get("meshes").map(Json::arr).unwrap_or(&[]);
    j.get("nodes")
        .map(Json::arr)
        .unwrap_or(&[])
        .iter()
        .map(|n| {
            let mut extras = BTreeMap::new();
            let mesh = n.get("mesh").and_then(Json::num).map(|m| m as usize);
            if let Some(Json::Obj(kv)) = mesh
                .and_then(|m| meshes.get(m))
                .and_then(|m| m.get("extras"))
            {
                for (k, v) in kv {
                    extras.insert(k.clone(), v.clone());
                }
            }
            if let Some(Json::Obj(kv)) = n.get("extras") {
                for (k, v) in kv {
                    extras.insert(k.clone(), v.clone());
                }
            }
            let name = n
                .get("name")
                .and_then(Json::str)
                .map(str::to_owned)
                .or_else(|| {
                    mesh.and_then(|m| meshes.get(m))
                        .and_then(|m| m.get("name"))
                        .and_then(Json::str)
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            RawNode {
                name,
                extras,
                has_mesh: mesh.is_some(),
            }
        })
        .collect()
}

// ------------------------------------------------------------------ fixtures

/// `crates/pin_tablegen/tests/fixtures/mech_kit`.
pub fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mech_kit")
}

/// The Appendix A example bundle of pin_assets (read-only): its rules,
/// backglass, audio and display files back every fixture bundle.
pub fn apex_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_assets/tests/fixtures/apex")
}

/// `tables/<name>` of the workspace (read-only).
pub fn shipped_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(name)
}

pub fn read_layout(path: &Path) -> LayoutManifest {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    parse_layout(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn read_table(path: &Path) -> TableManifest {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    TableManifest::from_toml_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The fixture layout (`fixtures/mech_kit/layout.toml`).
pub fn layout() -> LayoutManifest {
    read_layout(&fixture_dir().join("layout.toml"))
}

/// The sweep layout (an empty playfield with its border wall).
pub fn sweep_layout() -> LayoutManifest {
    read_layout(&fixture_dir().join("sweep_layout.toml"))
}

/// The fixture base table (`fixtures/mech_kit/table.toml`).
pub fn base_table() -> TableManifest {
    read_table(&fixture_dir().join("table.toml"))
}

/// The fixture base table for the sweep layout: its mechs and magnets
/// replaced, its `[[parts]]` bindings (to walls and posts the sweep layout
/// does not have) dropped.
pub fn table_with(mechs: Vec<MechDef>, magnets: Vec<MagnetDef>) -> TableManifest {
    let mut t = base_table();
    t.mechs = mechs;
    t.magnets = magnets;
    t.parts.clear();
    t
}

/// `generate` on the fixture.
pub fn generated() -> GeneratedTable {
    generate(&layout(), &base_table()).unwrap_or_else(|e| panic!("generate: {e}"))
}

/// `generate` that must succeed.
pub fn gen_ok(layout: &LayoutManifest, table: &TableManifest) -> GeneratedTable {
    generate(layout, table).unwrap_or_else(|e: GenError| panic!("generate: {e}"))
}

/// A shipped table's `layout.toml` and `table.toml`.
pub fn shipped(name: &str) -> (LayoutManifest, TableManifest) {
    let d = shipped_dir(name);
    (
        read_layout(&d.join("layout.toml")),
        read_table(&d.join("table.toml")),
    )
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A temporary folder, removed on drop.
pub struct Bundle(pub PathBuf);

impl Drop for Bundle {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An empty folder unique to this process, `tag` and call.
pub fn scratch(tag: &str) -> Bundle {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "pin_tablegen_mech_kit_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Bundle(dir)
}

impl Bundle {
    /// A fresh copy of the apex example bundle (plus the `backbox.glb` its
    /// backglass names).
    pub fn fresh(tag: &str) -> Bundle {
        let b = scratch(tag);
        copy_dir(&apex_dir(), &b.0);
        std::fs::write(b.0.join("backbox.glb"), b"placeholder").unwrap();
        b
    }

    /// `generated` written (with `write_bundle`) into a fresh bundle.
    pub fn with(generated: &GeneratedTable, tag: &str) -> Bundle {
        let b = Bundle::fresh(tag);
        write_bundle(generated, &b.0).unwrap_or_else(|e| panic!("write_bundle: {e}"));
        b
    }

    pub fn vfs(&self) -> Vfs {
        Vfs::open(&self.0).unwrap()
    }

    /// The bundle loaded with `pin_assets`: `load_table` and `load_gltf` of
    /// its playfield mesh.
    pub fn load(&self) -> (LoadedTable, GltfScene) {
        let vfs = self.vfs();
        let table = load_table(&vfs).unwrap_or_else(|e| panic!("load_table: {e}"));
        let scene = load_gltf(&vfs, &table.manifest.meta.playfield_mesh)
            .unwrap_or_else(|e| panic!("load_gltf: {e}"));
        (table, scene)
    }
}

/// The fixture generated, written and loaded.
pub fn fixture_bundle(tag: &str) -> (Bundle, GeneratedTable, LoadedTable, GltfScene) {
    let g = generated();
    let b = Bundle::with(&g, tag);
    let (t, s) = b.load();
    (b, g, t, s)
}

/// FNV-1a 64 of `bytes`, continuing from `h`.
pub fn fnv(h: &mut u64, bytes: &[u8]) {
    for &x in bytes {
        *h ^= u64::from(x);
        *h = h.wrapping_mul(0x100_0000_01b3);
    }
}

/// FNV-1a 64 offset basis.
pub const FNV0: u64 = 0xcbf2_9ce4_8422_2325;

/// The pre-#127 `NodeExtras` Debug layout (four fields, no `material`).
/// The text must stay exactly that layout: the goldens were produced from
/// the unmodified main-branch generator and must never be regenerated.
struct LegacyExtras<'a>(&'a pin_assets::gltf::NodeExtras);

impl std::fmt::Debug for LegacyExtras<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeExtras")
            .field("collision_layer", &self.0.collision_layer)
            .field("switch", &self.0.switch)
            .field("lamp", &self.0.lamp)
            .field("collider", &self.0.collider)
            .finish()
    }
}

/// D25 / SPEC §4.1: the `material` extra of a node, when present, is the
/// physics material named like the node's glTF material; when that name is
/// not a physics material name the extra must be absent. Returns whether the
/// extra was `Some`, or the problem found.
pub fn check_material_extra(scene: &GltfScene, m: &MeshData) -> Result<bool, String> {
    let name = m
        .material
        .and_then(|k| scene.materials.get(k))
        .map(|p| p.name.as_str());
    let want = name.and_then(pin_core::Material::from_name);
    match (m.extras.material, want) {
        (None, _) => Ok(false),
        (Some(got), Some(w)) if got == w => Ok(true),
        (got, _) => Err(format!(
            "`{}`: material extra {got:?} but glTF material {name:?}",
            m.name
        )),
    }
}

/// The digest of one primitive used by the sim-neutrality golden: name,
/// positions, normals, uvs, indices, transform, the material's content and
/// the extras (`fixtures/mech_kit/main_nodes.digests`).
pub fn node_digest(scene: &GltfScene, m: &MeshData) -> u64 {
    let mut h = FNV0;
    fnv(&mut h, m.name.as_bytes());
    for p in &m.positions {
        for c in p {
            fnv(&mut h, &c.to_bits().to_le_bytes());
        }
    }
    for n in &m.normals {
        for c in n {
            fnv(&mut h, &c.to_bits().to_le_bytes());
        }
    }
    for u in &m.uvs {
        for c in u {
            fnv(&mut h, &c.to_bits().to_le_bytes());
        }
    }
    for x in &m.indices {
        fnv(&mut h, &x.to_le_bytes());
    }
    for col in &m.transform {
        for c in col {
            fnv(&mut h, &c.to_bits().to_le_bytes());
        }
    }
    match m.material.and_then(|k| scene.materials.get(k)) {
        Some(mat) => {
            fnv(&mut h, b"M");
            fnv(&mut h, mat.name.as_bytes());
            for c in mat.base_color {
                fnv(&mut h, &c.to_bits().to_le_bytes());
            }
            fnv(&mut h, &mat.metallic.to_bits().to_le_bytes());
            fnv(&mut h, &mat.roughness.to_bits().to_le_bytes());
            for c in mat.emissive {
                fnv(&mut h, &c.to_bits().to_le_bytes());
            }
        }
        None => fnv(&mut h, b"-"),
    }
    fnv(&mut h, format!("{:?}", LegacyExtras(&m.extras)).as_bytes());
    h
}
