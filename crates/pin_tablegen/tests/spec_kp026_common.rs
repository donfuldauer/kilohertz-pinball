//! Shared helpers of the Parts kit III spec tests (issue #107, KP-026,
//! SPEC §7.4 REQ-VIS-001 / REQ-VIS-004 / REQ-VIS-006), written by the
//! Independent Tester from the brief and the published APIs alone: the
//! kit III node-naming contract, the wireform rail oracle built from
//! `pin_physics::world` exactly as the loader builds it, plan-view
//! footprints of the layer-0 walls and posts, a ball-reachable-region
//! oracle (flood fill in the ball centre's configuration space), a minimal
//! glb JSON reader (for the `visual_of` extra the loader does not expose),
//! fixture, shipped-table and bundle helpers, and the sim-neutrality digest
//! of `fixtures/mech_kit/main_nodes.digests`. Included with `#[path]`; an
//! empty test crate on its own.
#![allow(dead_code)]

use glam::Vec3;
use pin_assetgen::{TableMeta, cli::parse_palette, generate_kit_for_layout_hd};
use pin_assets::{GltfScene, LoadedTable, MeshData, Vfs, load_gltf, load_table};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::table::{SplineDef, SplineKind};
use pin_core::schema::{LayoutManifest, TableManifest};
use pin_core::units::{mm_to_m, mm3_to_m};
use pin_physics::world::{CubicSpline, Wireform};
use pin_tablegen::backbox::build_from_hd;
use pin_tablegen::layout::{GenError, GeneratedTable, generate, parse_layout, write_bundle};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// SPEC §7.4 REQ-VIS-001: visual and collision surfaces agree within 0.5 mm.
pub const TOL_MM: f64 = 0.5;
/// `FLUSH_MM` of the parts contract: a flush piece is at most this high
/// above its playfield, mm.
pub const FLUSH_MM: f64 = 0.5;
/// Brief requirement 3: plan bounds equal the style dimensions within this.
pub const BOUNDS_MM: f64 = 0.1;
/// Brief requirement 3: "bottom face at exactly z (within 1 µm in f32 after
/// the metre conversion)".
pub const EXACT_MM: f64 = 0.001;
/// The standard ball's diameter, mm (27 mm steel ball).
pub const BALL_DIAMETER_MM: f64 = 27.0;
/// Default wire tube radius, mm (SPEC A.5 built-in `wireform` style).
pub const WIRE_RADIUS_MM: f64 = 1.5;
/// Brief requirement 9: the vertex budget of one owner part.
pub const MAX_OWNER_VERTICES: usize = 3000;
/// The shipped tables (read-only, `tables/<name>/`).
pub const SHIPPED: [&str; 4] = ["apex_circuit", "feature_lab", "greybox", "sky_deck"];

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
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn norm(a: V3) -> f64 {
    libm::sqrt(dot(a, a))
}
pub fn dist(a: V3, b: V3) -> f64 {
    norm(sub(a, b))
}
pub fn f64v(a: [f32; 3]) -> V3 {
    [f64::from(a[0]), f64::from(a[1]), f64::from(a[2])]
}
/// A physics vector (m) in mm.
pub fn mm_of(v: Vec3) -> V3 {
    scale(f64v(v.to_array()), 1000.0)
}

/// Distance from `p` to the segment `a`–`b`.
pub fn point_segment_distance(p: V3, a: V3, b: V3) -> f64 {
    let ab = sub(b, a);
    let l2 = dot(ab, ab);
    if l2 <= 0.0 {
        return dist(p, a);
    }
    let t = (dot(sub(p, a), ab) / l2).clamp(0.0, 1.0);
    dist(p, add(a, scale(ab, t)))
}

/// Distance from `p` to the triangle `a b c` (closest-point regions,
/// Ericson 5.1.5); a degenerate triangle falls back to its edges.
pub fn point_triangle_distance(p: V3, a: V3, b: V3, c: V3) -> f64 {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let n = cross(ab, ac);
    if norm(n) <= 1e-12 * max_f64(dot(ab, ab) + dot(ac, ac), 1e-30) {
        return min_f64(
            point_segment_distance(p, a, b),
            min_f64(
                point_segment_distance(p, b, c),
                point_segment_distance(p, c, a),
            ),
        );
    }
    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return dist(p, a);
    }
    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return dist(p, b);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return dist(p, add(a, scale(ab, v)));
    }
    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return dist(p, c);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return dist(p, add(a, scale(ac, w)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return dist(p, add(b, scale(sub(c, b), w)));
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    dist(p, add(a, add(scale(ab, v), scale(ac, w))))
}

/// Plan (z dropped) distance from `p` to triangle `t`.
pub fn plan_triangle_distance(p: V3, t: &[V3; 3]) -> f64 {
    let f = |v: V3| [v[0], v[1], 0.0];
    point_triangle_distance(f(p), f(t[0]), f(t[1]), f(t[2]))
}

/// An axis-aligned box, mm.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Aabb {
    pub lo: V3,
    pub hi: V3,
}

impl Aabb {
    pub fn of(points: &[V3]) -> Aabb {
        let mut b = Aabb {
            lo: [f64::INFINITY; 3],
            hi: [f64::NEG_INFINITY; 3],
        };
        for p in points {
            for (k, v) in p.iter().enumerate() {
                b.lo[k] = min_f64(b.lo[k], *v);
                b.hi[k] = max_f64(b.hi[k], *v);
            }
        }
        b
    }
    pub fn size(&self) -> V3 {
        sub(self.hi, self.lo)
    }
    pub fn centre(&self) -> V3 {
        scale(add(self.hi, self.lo), 0.5)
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

/// World-space positions of a primitive, millimetres.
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

/// World triangles (mm) of a primitive.
pub fn tris_mm(m: &MeshData) -> Vec<[V3; 3]> {
    let w = world_mm(m);
    m.indices
        .chunks_exact(3)
        .filter(|c| c.iter().all(|&i| (i as usize) < w.len()))
        .map(|c| [w[c[0] as usize], w[c[1] as usize], w[c[2] as usize]])
        .collect()
}

/// All world vertices (mm) of every primitive called `name`.
pub fn node_vertices(scene: &GltfScene, name: &str) -> Vec<V3> {
    nodes(scene, name).into_iter().flat_map(world_mm).collect()
}

/// All world triangles (mm) of every primitive called `name`.
pub fn node_tris(scene: &GltfScene, name: &str) -> Vec<[V3; 3]> {
    nodes(scene, name).into_iter().flat_map(tris_mm).collect()
}

/// The glTF material name of a primitive.
pub fn material_name<'a>(scene: &'a GltfScene, m: &MeshData) -> Option<&'a str> {
    m.material
        .and_then(|k| scene.materials.get(k))
        .map(|mat| mat.name.as_str())
}

pub const IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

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

/// The kit III group of a node (NODE-NAMING CONTRACT order): wireform
/// splines, lamps, `[[parts]]`, apron, trough cover.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Wire,
    Lamp,
    Part,
    Apron,
    TroughCover,
}

/// Whether `name` is `prefix` itself or `prefix#<detail>`.
pub fn is_owner_node(name: &str, prefix: &str) -> bool {
    match name.strip_prefix(prefix) {
        Some(rest) => rest.is_empty() || (rest.starts_with('#') && rest.len() > 1),
        None => false,
    }
}

/// The wireform spline ids of a table drawn by kit III (kind wireform, id
/// not `tablegen:`).
pub fn wire_ids(t: &TableManifest) -> Vec<(usize, &SplineDef)> {
    t.splines
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind == SplineKind::Wireform && !s.id.starts_with("tablegen:"))
        .collect()
}

/// The kit III classification of node `name` under the contract: (group,
/// index of the owner in its table section), or `None` for any other node.
pub fn kit3_class(name: &str, t: &TableManifest) -> Option<(Group, usize)> {
    for (i, s) in wire_ids(t) {
        if is_owner_node(name, &format!("visual:{}", s.id)) {
            return Some((Group::Wire, i));
        }
    }
    if let Some(rest) = name.strip_prefix("visual:lamp:") {
        let id = rest.split('#').next().unwrap_or("");
        let i = t
            .lamps
            .iter()
            .position(|l| l.id == id)
            .unwrap_or(usize::MAX);
        return Some((Group::Lamp, i));
    }
    if let Some(rest) = name.strip_prefix("visual:part:") {
        let id = rest.split('#').next().unwrap_or("");
        let i = t
            .parts
            .iter()
            .position(|p| p.id == id)
            .unwrap_or(usize::MAX);
        return Some((Group::Part, i));
    }
    if is_owner_node(name, "visual:apron") {
        return Some((Group::Apron, 0));
    }
    if is_owner_node(name, "visual:trough_cover") {
        return Some((Group::TroughCover, 0));
    }
    None
}

/// Whether a node is a kit II drawing (mech or magnet).
pub fn is_mech_drawing(name: &str) -> bool {
    name.starts_with("mech:")
        || name.starts_with("visual:mech:")
        || name.starts_with("visual:magnet:")
}

/// The owner (`visual_of`) of a kit III node.
pub fn kit3_owner(name: &str) -> String {
    let body = name.strip_prefix("visual:").unwrap_or(name);
    body.split('#').next().unwrap_or("").to_owned()
}

/// The contract's per-node rules for node `name`: present, `collider:
/// false`, `collision_layer` = `layer`, identity transform (world space),
/// string extra `visual_of` = `owner`, finite positions and normals,
/// in-range indices.
pub fn node_contract(
    scene: &GltfScene,
    raw: &[RawNode],
    name: &str,
    owner: &str,
    layer: u8,
) -> Vec<String> {
    let mut bad = Vec::new();
    let prims = nodes(scene, name);
    if prims.is_empty() {
        bad.push(format!("`{name}` missing"));
        return bad;
    }
    for m in prims {
        if m.extras.collider {
            bad.push(format!("`{name}` is a collider"));
        }
        if m.extras.collision_layer != Some(layer) {
            bad.push(format!(
                "`{name}` collision_layer {:?}, want {layer}",
                m.extras.collision_layer
            ));
        }
        if m.transform != IDENTITY {
            bad.push(format!("`{name}` has a node transform {:?}", m.transform));
        }
        bad.extend(mesh_sanity(name, m));
    }
    let r: Vec<&RawNode> = raw.iter().filter(|r| r.name == name).collect();
    if r.is_empty() || r.iter().any(|r| r.extra_str("visual_of") != Some(owner)) {
        bad.push(format!(
            "`{name}` visual_of {:?}, want `{owner}`",
            r.iter()
                .map(|r| r.extra_str("visual_of"))
                .collect::<Vec<_>>()
        ));
    }
    bad
}

/// Finite positions, finite unit normals (one per position), a triangle
/// list with in-range indices and at least one triangle.
pub fn mesh_sanity(name: &str, m: &MeshData) -> Vec<String> {
    let mut bad = Vec::new();
    if m.positions.iter().flatten().any(|c| !c.is_finite()) {
        bad.push(format!("`{name}` has a non-finite position"));
    }
    if m.normals.len() != m.positions.len() {
        bad.push(format!(
            "`{name}` has {} normals for {} positions",
            m.normals.len(),
            m.positions.len()
        ));
    }
    for n in &m.normals {
        let l = libm::sqrt(n.iter().map(|c| f64::from(*c) * f64::from(*c)).sum::<f64>());
        if !l.is_finite() || (l - 1.0).abs() > 1e-3 {
            bad.push(format!("`{name}` has a normal {n:?} of length {l}"));
            break;
        }
    }
    if m.indices.is_empty() || !m.indices.len().is_multiple_of(3) {
        bad.push(format!("`{name}` has {} indices", m.indices.len()));
    }
    if m.indices.iter().any(|&i| i as usize >= m.positions.len()) {
        bad.push(format!("`{name}` has an index out of range"));
    }
    bad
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

/// The byte range of the JSON chunk of a glb.
pub fn json_range(glb: &[u8]) -> std::ops::Range<usize> {
    assert!(glb.len() >= 20 && &glb[0..4] == b"glTF", "not a glb");
    let len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    assert_eq!(&glb[16..20], b"JSON", "first chunk is not JSON");
    20..20 + len
}

/// The JSON chunk of a glb, parsed.
pub fn glb_json(glb: &[u8]) -> Json {
    parse_json(&glb[json_range(glb)]).unwrap_or_else(|e| panic!("glb JSON: {e}"))
}

/// One glTF node as written: name and the merged extras (node keys over
/// mesh keys, as the loader merges them).
#[derive(Clone, Debug)]
pub struct RawNode {
    pub name: String,
    pub extras: BTreeMap<String, Json>,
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
            RawNode { name, extras }
        })
        .collect()
}

/// The glb with every JSON string `"visual:<rest>"` equal to `name`
/// renamed in place to `"visual_<rest>"` (same length, so the chunk
/// lengths stay valid; the #104 CLI fixture technique). Panics when the
/// name does not occur.
pub fn rename_in_place(glb: &[u8], name: &str) -> Vec<u8> {
    let r = json_range(glb);
    let pat = format!("\"{name}\"");
    let pat = pat.as_bytes();
    let mut out = glb.to_vec();
    let mut n = 0;
    let mut i = r.start;
    while i + pat.len() <= r.end {
        if &out[i..i + pat.len()] == pat {
            // `"visual:` -> `"visual_`
            out[i + 7] = b'_';
            n += 1;
            i += pat.len();
        } else {
            i += 1;
        }
    }
    assert!(n > 0, "`{name}` does not occur in the glb JSON");
    assert!(name.starts_with("visual:"));
    out
}

// ------------------------------------------------------------------ styles

/// The plastic ramp style a wireform is bound to (SPEC A.5 built-in
/// `plastic_ramp`: width 60, height 25, thickness 3,
/// `plastic_translucent`; overrides and the part's `material` win).
#[derive(Clone, Debug, PartialEq)]
pub struct RampStyle {
    pub part: String,
    pub width: f64,
    pub height: f64,
    pub thickness: f64,
    pub material: String,
}

/// What a wireform spline is drawn with: tube radius (mm) and material of
/// the bound `wireform` part, and the bound `plastic_ramp` part.
#[derive(Clone, Debug, PartialEq)]
pub struct WireStyle {
    pub radius: f64,
    pub material: Option<String>,
    pub ramp: Option<RampStyle>,
}

/// Whether `bind` names spline `id` (`<id>`, `splines:<id>`, or a layout
/// `ramps[i]` whose spline is `id`).
pub fn binds_spline(bind: &str, id: &str, layout: &LayoutManifest) -> bool {
    if bind == id || bind == format!("splines:{id}") {
        return true;
    }
    layout
        .ramps
        .iter()
        .enumerate()
        .any(|(i, r)| r.spline == id && bind == format!("ramps[{i}]"))
}

/// The style of wireform `id` (built-in styles only; the fixtures name no
/// custom `[[part_styles]]`).
pub fn wire_style(layout: &LayoutManifest, t: &TableManifest, id: &str) -> WireStyle {
    use pin_core::schema::parts::PartKind;
    let mut s = WireStyle {
        radius: WIRE_RADIUS_MM,
        material: None,
        ramp: None,
    };
    for p in &t.parts {
        let Some(b) = &p.bind else { continue };
        if !binds_spline(b, id, layout) {
            continue;
        }
        let o = p.overrides.clone().unwrap_or_default();
        let mat = p.material.clone().or(o.material.clone());
        match p.kind {
            PartKind::Wireform => {
                if let Some(r) = o.tube_radius {
                    s.radius = f64::from(r);
                }
                s.material = mat;
            }
            PartKind::PlasticRamp => {
                s.ramp = Some(RampStyle {
                    part: p.id.clone(),
                    width: f64::from(o.width.unwrap_or(60.0)),
                    height: f64::from(o.height.unwrap_or(25.0)),
                    thickness: f64::from(o.thickness.unwrap_or(3.0)),
                    material: mat.unwrap_or_else(|| "plastic_translucent".into()),
                });
            }
            _ => {}
        }
    }
    s
}

/// The node names the contract allows for wireform `id`: the contact node,
/// `#support<k>` and, for a plastic ramp, `#floor`, `#wall_left`,
/// `#wall_right`, `#flap`.
pub fn allowed_wire_name(name: &str, id: &str, ramp: bool) -> bool {
    let base = format!("visual:{id}");
    let Some(rest) = name.strip_prefix(&base) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    if let Some(k) = rest.strip_prefix("#support") {
        return !k.is_empty()
            && k.bytes().all(|c| c.is_ascii_digit())
            && (k == "0" || !k.starts_with('0'));
    }
    ramp && matches!(rest, "#floor" | "#wall_left" | "#wall_right" | "#flap")
}

/// The support indices of wireform `id` in `scene`, in node order.
pub fn support_indices(scene: &GltfScene, id: &str) -> Vec<usize> {
    let pre = format!("visual:{id}#support");
    scene
        .meshes
        .iter()
        .filter_map(|m| m.name.strip_prefix(&pre).and_then(|k| k.parse().ok()))
        .collect()
}

// ------------------------------------------------------------------ wireform oracle

/// The physics wireform of `def`, built as the loader builds it: points mm
/// to m (`mm3_to_m`), an open natural `CubicSpline`, `roll_deg` (zeros
/// when absent), gauge mm to m, up hint +z.
pub fn physics_wireform(def: &SplineDef) -> Result<Wireform, String> {
    let through: Vec<Vec3> = def
        .points
        .iter()
        .map(|&p| Vec3::from_array(mm3_to_m(p)))
        .collect();
    let spline = CubicSpline::interpolate(&through).map_err(|e| e.to_string())?;
    let roll = def
        .roll_deg
        .clone()
        .unwrap_or_else(|| vec![0.0; through.len()]);
    Wireform::new(spline, &roll, mm_to_m(def.gauge.unwrap_or(0.0)), Vec3::Z)
        .map_err(|e| e.to_string())
}

/// One sample of the oracle: parameter, centre, frame (mm, unit vectors)
/// and the two rail points.
#[derive(Copy, Clone, Debug)]
pub struct RailSample {
    pub t: f32,
    pub centre: V3,
    pub tangent: V3,
    pub normal: V3,
    pub binormal: V3,
    pub rails: [V3; 2],
}

/// The physics rails sampled so that consecutive samples of the centre
/// line and of each rail are at most 1 mm apart.
pub fn rail_samples(w: &Wireform) -> Vec<RailSample> {
    let max_t = w.centerline().max_t();
    let mut per_seg = 32usize;
    loop {
        let n = per_seg * w.centerline().segment_count();
        let s: Vec<RailSample> = (0..=n)
            .map(|k| {
                let t = if k == n {
                    max_t
                } else {
                    max_t * (k as f32) / (n as f32)
                };
                let f = w.frame_at(t);
                let (a, b) = w.rail_points(t);
                RailSample {
                    t,
                    centre: mm_of(w.centerline().point(t)),
                    tangent: f64v(f.tangent.to_array()),
                    normal: f64v(f.normal.to_array()),
                    binormal: f64v(f.binormal.to_array()),
                    rails: [mm_of(a), mm_of(b)],
                }
            })
            .collect();
        let gap = s
            .windows(2)
            .map(|p| {
                max_f64(
                    dist(p[0].centre, p[1].centre),
                    max_f64(
                        dist(p[0].rails[0], p[1].rails[0]),
                        dist(p[0].rails[1], p[1].rails[1]),
                    ),
                )
            })
            .fold(0.0, max_f64);
        if gap <= 1.0 || per_seg >= 8192 {
            return s;
        }
        per_seg *= 2;
    }
}

/// The rail polylines (mm) of the samples.
pub fn rail_lines(s: &[RailSample]) -> [Vec<V3>; 2] {
    [
        s.iter().map(|r| r.rails[0]).collect(),
        s.iter().map(|r| r.rails[1]).collect(),
    ]
}

/// Distance from `p` to a polyline, and the index of the segment's start.
pub fn polyline_distance(p: V3, line: &[V3]) -> (f64, usize) {
    if line.len() == 1 {
        return (dist(p, line[0]), 0);
    }
    let mut best = (f64::INFINITY, 0);
    for (i, w) in line.windows(2).enumerate() {
        let d = point_segment_distance(p, w[0], w[1]);
        if d < best.0 {
            best = (d, i);
        }
    }
    best
}

/// The sample of the centre line nearest to `p`.
pub fn nearest_sample(p: V3, s: &[RailSample]) -> usize {
    let mut best = (f64::INFINITY, 0);
    for (i, r) in s.iter().enumerate() {
        let d = dist(p, r.centre);
        if d < best.0 {
            best = (d, i);
        }
    }
    best.1
}

/// The coordinates of `p` in the frame of its nearest centre-line sample:
/// (sample index, offset along the binormal, offset along the normal).
pub fn frame_coords(p: V3, s: &[RailSample]) -> (usize, f64, f64) {
    let i = nearest_sample(p, s);
    let d = sub(p, s[i].centre);
    (i, dot(d, s[i].binormal), dot(d, s[i].normal))
}

/// The three REQ-VIS-001 tube checks of brief requirement 1 on the
/// vertices and triangles of `visual:<id>` against the physics rails
/// (`radius` mm):
///
/// (i) the tube's centre line lies within 0.5 mm of the rail curve: at
///     every rail sample at least `radius` + 1 mm from the rail's ends,
///     the cross-section of the tube surface by the plane through the
///     sample normal to the rail (the segments where triangles cross the
///     plane, within 2 × `radius` + 1 mm of the sample) has its
///     length-weighted centroid within 0.5 mm of the sample (the per-ring
///     centroid, generalised to rings at any angle to the rail);
/// (ii) every vertex lies within `radius` + 0.5 mm of a rail;
/// (iii) every rail sample lies within `radius` + 0.5 mm of the tube
///     surface (the whole of both rails is drawn).
///
/// Returns the worst numbers and a list of violations.
pub struct TubeReport {
    pub max_out: f64,
    pub worst_axis: f64,
    pub worst_cover: f64,
    pub problems: Vec<String>,
}

/// The length-weighted centroid of the cross-section of `tris` by the
/// plane through `p` normal to `t`, within `reach` mm of `p` (None when
/// the plane cuts nothing there).
pub fn section_centroid(tris: &[[V3; 3]], p: V3, t: V3, reach: f64) -> Option<V3> {
    let mut acc = [0.0; 3];
    let mut total = 0.0;
    for tri in tris {
        let d = tri.map(|v| dot(sub(v, p), t));
        let mut pts: Vec<V3> = Vec::with_capacity(2);
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            if (d[a] < 0.0) != (d[b] < 0.0) {
                let f = d[a] / (d[a] - d[b]);
                pts.push(add(tri[a], scale(sub(tri[b], tri[a]), f)));
            }
        }
        if pts.len() != 2 {
            continue;
        }
        let mid = scale(add(pts[0], pts[1]), 0.5);
        if dist(mid, p) > reach {
            continue;
        }
        let l = dist(pts[0], pts[1]);
        acc = add(acc, scale(mid, l));
        total += l;
    }
    (total > 0.0).then(|| scale(acc, 1.0 / total))
}

pub fn tube_check(
    id: &str,
    verts: &[V3],
    tris: &[[V3; 3]],
    s: &[RailSample],
    radius: f64,
) -> TubeReport {
    let lines = rail_lines(s);
    let mut r = TubeReport {
        max_out: 0.0,
        worst_axis: 0.0,
        worst_cover: 0.0,
        problems: Vec::new(),
    };
    if verts.is_empty() {
        r.problems.push(format!("`visual:{id}` has no vertex"));
        return r;
    }
    for v in verts {
        let (d0, _) = polyline_distance(*v, &lines[0]);
        let (d1, _) = polyline_distance(*v, &lines[1]);
        let d = min_f64(d0, d1);
        r.max_out = max_f64(r.max_out, d);
        if d > radius + TOL_MM {
            r.problems.push(format!(
                "(ii) `visual:{id}` vertex {v:?} is {d:.3} mm from the rails (radius {radius})"
            ));
        }
    }
    for (k, line) in lines.iter().enumerate() {
        let mut along = vec![0.0f64; line.len()];
        for j in 1..line.len() {
            along[j] = along[j - 1] + dist(line[j - 1], line[j]);
        }
        let total = along[line.len() - 1];
        for (j, p) in line.iter().enumerate() {
            let d = tris
                .iter()
                .map(|t| point_triangle_distance(*p, t[0], t[1], t[2]))
                .fold(f64::INFINITY, min_f64);
            r.worst_cover = max_f64(r.worst_cover, d);
            if d > radius + TOL_MM {
                r.problems.push(format!(
                    "(iii) rail {k} of `{id}` at {p:?} is {d:.3} mm from the tube surface"
                ));
            }
            // (i): cross-section centroid away from the end caps.
            if j == 0
                || j + 1 == line.len()
                || along[j] < radius + 1.0
                || total - along[j] < radius + 1.0
            {
                continue;
            }
            let t = sub(line[j + 1], line[j - 1]);
            let tl = norm(t);
            if tl <= 0.0 {
                continue;
            }
            let t = scale(t, 1.0 / tl);
            match section_centroid(tris, *p, t, 2.0 * radius + 1.0) {
                Some(c) => {
                    let e = dist(c, *p);
                    r.worst_axis = max_f64(r.worst_axis, e);
                    if e > TOL_MM {
                        r.problems.push(format!(
                            "(i) rail {k} of `{id}` at {p:?}: the tube's cross-section is centred {e:.3} mm away, at {c:?}"
                        ));
                    }
                }
                None => r.problems.push(format!(
                    "(i) rail {k} of `{id}` at {p:?}: no tube around the rail there"
                )),
            }
        }
    }
    // At most 6 problems of each check, so every failing check shows.
    let mut seen = [0usize; 3];
    r.problems.retain(|p| {
        let k = if p.starts_with("(iii)") {
            2
        } else if p.starts_with("(ii)") {
            1
        } else {
            0
        };
        seen[k] += 1;
        seen[k] <= 6
    });
    r
}

/// The smallest radius of curvature (mm) of either rail, from circles
/// through rail points about 3 mm apart (the rails' sharpest bend).
pub fn min_rail_radius(s: &[RailSample]) -> f64 {
    let mut best = f64::INFINITY;
    for line in rail_lines(s) {
        // Resample by arc length, about 3 mm apart.
        let mut pts = vec![line[0]];
        for p in &line[1..] {
            if dist(*p, pts[pts.len() - 1]) >= 3.0 {
                pts.push(*p);
            }
        }
        for w in pts.windows(3) {
            let (a, b, c) = (dist(w[0], w[1]), dist(w[1], w[2]), dist(w[0], w[2]));
            let area2 = norm(cross(sub(w[1], w[0]), sub(w[2], w[0])));
            if area2 > 1e-12 {
                best = min_f64(best, a * b * c / (2.0 * area2));
            }
        }
    }
    best
}

// ------------------------------------------------------------------ footprints

/// The plan triangles (mm) of every layer-0 `walls[i]` and `posts[i]`
/// collider of a scene (the support and bulb rule of contract 7).
pub fn wall_post_footprint(scene: &GltfScene) -> Vec<[V3; 3]> {
    scene
        .meshes
        .iter()
        .filter(|m| {
            m.extras.collider
                && m.extras.collision_layer.unwrap_or(0) == 0
                && (m.name.starts_with("walls[") || m.name.starts_with("posts["))
        })
        .flat_map(tris_mm)
        .collect()
}

/// Whether plan point `p` lies inside the footprint grown by `grow` mm.
pub fn in_footprint(p: V3, foot: &[[V3; 3]], grow: f64) -> bool {
    foot.iter().any(|t| {
        let lo = [
            min_f64(t[0][0], min_f64(t[1][0], t[2][0])) - grow,
            min_f64(t[0][1], min_f64(t[1][1], t[2][1])) - grow,
        ];
        let hi = [
            max_f64(t[0][0], max_f64(t[1][0], t[2][0])) + grow,
            max_f64(t[0][1], max_f64(t[1][1], t[2][1])) + grow,
        ];
        p[0] >= lo[0]
            && p[0] <= hi[0]
            && p[1] >= lo[1]
            && p[1] <= hi[1]
            && plan_triangle_distance(p, t) <= grow
    })
}

/// The ball-reachable region of the layer-0 playfield, on a 2 mm grid: the
/// ball centre's free space (at least a ball radius, less 2 mm of grid
/// slack, from every layer-0 obstacle) flood-filled from the free cell
/// nearest the playfield's middle, then grown by the ball radius less
/// 2.5 mm (so only points clearly under a reachable ball count).
///
/// Obstacles: every layer-0 node except the `floor`, the inserts, the kit
/// III nodes and nodes that stay within 1 mm of the playfield (flush
/// pieces): walls, posts, lane rails, guide ribbons, mech drawings and the
/// flipper bats at rest.
pub struct Reach {
    pub x0: f64,
    pub y0: f64,
    pub h: f64,
    pub nx: usize,
    pub ny: usize,
    /// Cells under a reachable ball.
    pub body: Vec<bool>,
    /// Number of reachable centre cells.
    pub reached: usize,
}

fn edt_1d(f: &[f64], d: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    let mut first = None;
    for (q, fq) in f.iter().enumerate() {
        if fq.is_finite() {
            first = Some(q);
            break;
        }
    }
    let Some(q0) = first else {
        for x in d.iter_mut() {
            *x = f64::INFINITY;
        }
        return;
    };
    v[0] = q0;
    for q in q0 + 1..n {
        if !f[q].is_finite() {
            continue;
        }
        loop {
            let p = v[k];
            let s = ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64))
                / (2.0 * q as f64 - 2.0 * p as f64);
            if s <= z[k] {
                if k == 0 {
                    v[0] = q;
                    z[0] = f64::NEG_INFINITY;
                    z[1] = f64::INFINITY;
                    break;
                }
                k -= 1;
                continue;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f64::INFINITY;
            break;
        }
    }
    k = 0;
    for (q, dq) in d.iter_mut().enumerate() {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let p = v[k];
        let dx = q as f64 - p as f64;
        *dq = dx * dx + f[p];
    }
}

/// Squared Euclidean distance transform (in cells²) of `seed` cells.
fn edt(seed: &[bool], nx: usize, ny: usize) -> Vec<f64> {
    let mut g = vec![0.0f64; nx * ny];
    let n = nx.max(ny);
    let (mut f, mut d, mut v, mut z) = (
        vec![0.0; n],
        vec![0.0; n],
        vec![0usize; n],
        vec![0.0; n + 1],
    );
    for x in 0..nx {
        for y in 0..ny {
            f[y] = if seed[y * nx + x] { 0.0 } else { f64::INFINITY };
        }
        edt_1d(&f[..ny], &mut d[..ny], &mut v[..ny], &mut z[..=ny]);
        for y in 0..ny {
            g[y * nx + x] = d[y];
        }
    }
    let mut out = vec![0.0f64; nx * ny];
    for y in 0..ny {
        f[..nx].copy_from_slice(&g[y * nx..(y + 1) * nx]);
        edt_1d(&f[..nx], &mut d[..nx], &mut v[..nx], &mut z[..=nx]);
        out[y * nx..(y + 1) * nx].copy_from_slice(&d[..nx]);
    }
    out
}

impl Reach {
    pub fn compute(scene: &GltfScene, table: &TableManifest, width: f64, length: f64) -> Reach {
        let h = 2.0;
        let (x0, y0) = (-30.0, -30.0);
        let nx = ((width + 60.0) / h) as usize + 1;
        let ny = ((length + 60.0) / h) as usize + 1;
        let mut blocked = vec![false; nx * ny];
        for m in &scene.meshes {
            if m.extras.collision_layer.unwrap_or(0) != 0
                || m.name == "floor"
                || m.name.starts_with("inserts[")
                || kit3_class(&m.name, table).is_some()
            {
                continue;
            }
            let tris = tris_mm(m);
            let top = tris
                .iter()
                .flat_map(|t| t.iter().map(|v| v[2]))
                .fold(f64::NEG_INFINITY, max_f64);
            if top <= 1.0 {
                continue;
            }
            for t in &tris {
                let lo_x = min_f64(t[0][0], min_f64(t[1][0], t[2][0])) - h;
                let hi_x = max_f64(t[0][0], max_f64(t[1][0], t[2][0])) + h;
                let lo_y = min_f64(t[0][1], min_f64(t[1][1], t[2][1])) - h;
                let hi_y = max_f64(t[0][1], max_f64(t[1][1], t[2][1])) + h;
                let cx0 = max_f64(((lo_x - x0) / h).floor(), 0.0) as usize;
                let cx1 = ((((hi_x - x0) / h).ceil()) as usize).min(nx - 1);
                let cy0 = max_f64(((lo_y - y0) / h).floor(), 0.0) as usize;
                let cy1 = ((((hi_y - y0) / h).ceil()) as usize).min(ny - 1);
                for cy in cy0..=cy1 {
                    for cx in cx0..=cx1 {
                        let c = [x0 + cx as f64 * h, y0 + cy as f64 * h, 0.0];
                        if !blocked[cy * nx + cx] && plan_triangle_distance(c, t) <= 0.75 * h {
                            blocked[cy * nx + cx] = true;
                        }
                    }
                }
            }
        }
        let r = BALL_DIAMETER_MM / 2.0;
        let d2 = edt(&blocked, nx, ny);
        let free: Vec<bool> = d2.iter().map(|&d| libm::sqrt(d) * h >= r - 2.0).collect();
        // Seed: the free cell nearest the playfield's middle.
        let (mx, my) = (width / 2.0, length * 0.55);
        let mut seed = None;
        let mut best = f64::INFINITY;
        for cy in 0..ny {
            for cx in 0..nx {
                let i = cy * nx + cx;
                if !free[i] {
                    continue;
                }
                let (x, y) = (x0 + cx as f64 * h, y0 + cy as f64 * h);
                if x < 0.0 || y < 0.0 || x > width || y > length {
                    continue;
                }
                let d = libm::hypot(x - mx, y - my);
                if d < best {
                    best = d;
                    seed = Some(i);
                }
            }
        }
        let mut reach = vec![false; nx * ny];
        let mut stack: Vec<usize> = seed.into_iter().collect();
        for &s in &stack {
            reach[s] = true;
        }
        let mut reached = 0;
        while let Some(i) = stack.pop() {
            reached += 1;
            let (cx, cy) = (i % nx, i / nx);
            let mut push = |j: usize| {
                if free[j] && !reach[j] {
                    reach[j] = true;
                    stack.push(j);
                }
            };
            if cx > 0 {
                push(i - 1);
            }
            if cx + 1 < nx {
                push(i + 1);
            }
            if cy > 0 {
                push(i - nx);
            }
            if cy + 1 < ny {
                push(i + nx);
            }
        }
        let d2 = edt(&reach, nx, ny);
        let body = d2.iter().map(|&d| libm::sqrt(d) * h <= r - 2.5).collect();
        Reach {
            x0,
            y0,
            h,
            nx,
            ny,
            body,
            reached,
        }
    }

    /// Whether plan point `p` lies under a reachable ball.
    pub fn covers(&self, p: V3) -> bool {
        let cx = ((p[0] - self.x0) / self.h).round();
        let cy = ((p[1] - self.y0) / self.h).round();
        if cx < 0.0 || cy < 0.0 || cx >= self.nx as f64 || cy >= self.ny as f64 {
            return false;
        }
        self.body[cy as usize * self.nx + cx as usize]
    }
}

// ------------------------------------------------------------------ fixtures

/// `crates/pin_tablegen/tests/fixtures/spec_kp026`.
pub fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/spec_kp026")
}

/// `crates/pin_tablegen/tests/fixtures/mech_kit` (read-only; the
/// sim-neutrality golden's synthetic case).
pub fn mech_kit_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mech_kit")
}

/// The Appendix A example bundle of pin_assets (read-only).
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

/// The fixture layout.
pub fn layout() -> LayoutManifest {
    read_layout(&fixture_dir().join("layout.toml"))
}

/// The fixture base table.
pub fn base_table() -> TableManifest {
    read_table(&fixture_dir().join("table.toml"))
}

/// `generate` on the fixture.
pub fn generated() -> GeneratedTable {
    gen_ok(&layout(), &base_table())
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

/// `generate` on a shipped table.
pub fn shipped_generated(name: &str) -> GeneratedTable {
    let (l, t) = shipped(name);
    generate(&l, &t).unwrap_or_else(|e| panic!("{name}: generate: {e}"))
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
        "pin_tablegen_spec_kp026_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Bundle(dir)
}

impl Bundle {
    /// `generated` written (with `write_bundle`) into a fresh copy of the
    /// apex example bundle, with the fixture's `layout.toml` beside it.
    pub fn with(generated: &GeneratedTable, tag: &str) -> Bundle {
        let b = scratch(tag);
        copy_dir(&apex_dir(), &b.0);
        std::fs::write(b.0.join("backbox.glb"), b"placeholder").unwrap();
        std::fs::copy(fixture_dir().join("layout.toml"), b.0.join("layout.toml")).unwrap();
        write_bundle(generated, &b.0).unwrap_or_else(|e| panic!("write_bundle: {e}"));
        b
    }

    pub fn vfs(&self) -> Vfs {
        Vfs::open(&self.0).unwrap()
    }

    /// The bundle loaded with `pin_assets`.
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

/// A whole bundle of shipped table `name` in `out`: `build_from_hd` when the
/// table has a backbox layout, else its `build.sh` steps in process
/// (`generate_with_art` + `write_bundle`, the copied sources and `display/*.toml`,
/// the layout-aware asset kit and scene media), as `mech_kit_shipped.rs` does.
pub fn build_shipped(name: &str, out: &Path) {
    let src = shipped_dir(name);
    if src.join("backbox_layout.toml").is_file() {
        build_from_hd(&src, out).unwrap_or_else(|e| panic!("{name}: build: {e}"));
        return;
    }
    let (layout, base) = shipped(name);
    let g = pin_tablegen::generate_with_art(&layout, &base)
        .unwrap_or_else(|e| panic!("{name}: generate_with_art: {e}"));
    write_bundle(&g, out).unwrap_or_else(|e| panic!("{name}: write_bundle: {e}"));
    for f in [
        "rules.lua",
        "backglass.toml",
        "layout.toml",
        "glass.toml",
        "cabinet.toml",
        "rules.wasm",
    ] {
        if src.join(f).is_file() {
            std::fs::copy(src.join(f), out.join(f)).unwrap();
        }
    }
    std::fs::create_dir_all(out.join("display")).unwrap();
    let mut scenes: Vec<_> = std::fs::read_dir(src.join("display"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    scenes.sort();
    for p in scenes {
        std::fs::copy(&p, out.join("display").join(p.file_name().unwrap())).unwrap();
    }
    let meta = TableMeta {
        title: base.meta.name.clone(),
        palette: parse_palette(&base.meta.palette.join(",")).unwrap(),
        seed: 0,
    };
    generate_kit_for_layout_hd(&meta, &layout, &base, out)
        .unwrap_or_else(|e| panic!("{name}: pin_assetgen: {e}"));
}

// ------------------------------------------------------------------ digests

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

/// The digest of one primitive used by the sim-neutrality golden
/// (`fixtures/mech_kit/main_nodes.digests`, the #106 tester's
/// `node_digest`): name, positions, normals, uvs, indices, transform, the
/// material's content and the extras.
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

/// The golden of the main-branch generator: case → (table.toml (len,
/// hash), nodes [(name, hash)]).
pub type Golden = BTreeMap<String, ((usize, u64), Vec<(String, u64)>)>;

/// Parses `fixtures/mech_kit/main_nodes.digests` (read-only).
pub fn golden() -> Golden {
    let text = include_str!("fixtures/mech_kit/main_nodes.digests");
    let mut g = Golden::new();
    for line in text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
    {
        let f: Vec<&str> = line.split(' ').collect();
        let e = g.entry(f[0].to_owned()).or_insert(((0, 0), Vec::new()));
        let hash = u64::from_str_radix(f[f.len() - 1], 16).unwrap();
        match f[1] {
            "table.toml" => e.0 = (f[2].parse().unwrap(), hash),
            "node" => {
                assert_eq!(f[2].parse::<usize>().unwrap(), e.1.len(), "{line}");
                e.1.push((f[3..f.len() - 1].join(" "), hash));
            }
            other => panic!("golden line kind {other}"),
        }
    }
    g
}
