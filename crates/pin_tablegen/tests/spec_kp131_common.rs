//! Shared helpers of the KP-131 (issue #282) stand-up target spec tests,
//! written by the Independent Tester from the brief alone: the analytic
//! collider box of a `standup_target` `[[mechs]]` entry, a minimal world
//! vertex reader for glb nodes, fixture loaders and bundle writers.
//!
//! Included with `#[path = "spec_kp131_common.rs"] mod common;`. Compiled on
//! its own it is an empty test crate.
#![allow(dead_code)]

use pin_assets::{GltfScene, LoadedTable, MeshData, Vfs, load_gltf, load_table};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::table::{MechDef, MechKind, SwitchDef, SwitchKind};
use pin_core::schema::{LayoutManifest, TableManifest};
use pin_tablegen::layout::{GeneratedTable, generate, parse_layout, write_bundle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Footprint tolerance (`MECH_FOOTPRINT_TOLERANCE_MM`), mm.
pub const FOOT_MM: f64 = 0.1;
/// Visual-vs-collider tolerance and flush height (`VISUAL_TOLERANCE_MM`), mm.
pub const TOL_MM: f64 = 0.5;
/// The shipped tables (read-only).
pub const SHIPPED: [&str; 4] = ["apex_circuit", "feature_lab", "greybox", "sky_deck"];
/// Drop-target defaults of `PhysicsDefaults::builtin()` (SPEC Appendix A.1), mm.
pub const DEFAULT_SIZE_MM: [f64; 3] = [25.0, 32.0, 5.0];

pub type V3 = [f64; 3];

// ------------------------------------------------------------------ the collider box

/// The collider box of a stand-up target, from the brief's contract.
#[derive(Copy, Clone, Debug)]
pub struct BoxMm {
    /// `position` (x, y, z), mm.
    pub pos: V3,
    /// Face normal `u = (cos a, sin a, 0)`.
    pub u: V3,
    /// `side = (-sin a, cos a, 0)`.
    pub side: V3,
    /// Half extents along (u, side, z): (thickness/2, length/2, height/2).
    pub half: V3,
}

impl BoxMm {
    /// Box of a stand-up at `pos` (mm) turned `angle_deg`, with sizes
    /// `[length, height, thickness]` mm.
    pub fn new(pos: V3, angle_deg: f64, size: [f64; 3]) -> BoxMm {
        let a = angle_deg.to_radians();
        BoxMm {
            pos,
            u: [libm::cos(a), libm::sin(a), 0.0],
            side: [-libm::sin(a), libm::cos(a), 0.0],
            half: [size[2] / 2.0, size[0] / 2.0, size[1] / 2.0],
        }
    }

    /// Box of the stand-up `def` (defaults for absent sizes).
    pub fn of(def: &MechDef) -> BoxMm {
        let p = def.position.expect("position");
        BoxMm::new(
            [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])],
            f64::from(def.angle_deg.unwrap_or(90.0)),
            [
                def.length.map_or(DEFAULT_SIZE_MM[0], f64::from),
                def.height.map_or(DEFAULT_SIZE_MM[1], f64::from),
                def.thickness.map_or(DEFAULT_SIZE_MM[2], f64::from),
            ],
        )
    }

    /// The box frame (u, side, z relative to the box centre) of world `p`.
    pub fn local(&self, p: V3) -> V3 {
        let d = [p[0] - self.pos[0], p[1] - self.pos[1]];
        [
            d[0] * self.u[0] + d[1] * self.u[1],
            d[0] * self.side[0] + d[1] * self.side[1],
            p[2] - (self.pos[2] + self.half[2]),
        ]
    }

    /// Distance from `p` to the solid box (0 inside), mm.
    pub fn distance(&self, p: V3) -> f64 {
        let l = self.local(p);
        let mut s = 0.0;
        for (lk, hk) in l.iter().zip(self.half) {
            let o = max_f64(lk.abs() - hk, 0.0);
            s += o * o;
        }
        s.sqrt()
    }

    /// The largest absolute difference between the bounds of `points` in the
    /// box frame and the six faces of the box, mm. `f64::INFINITY` for no
    /// points.
    pub fn face_error(&self, points: &[V3]) -> f64 {
        if points.is_empty() {
            return f64::INFINITY;
        }
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for p in points {
            let l = self.local(*p);
            for (k, lk) in l.iter().enumerate() {
                lo[k] = min_f64(lo[k], *lk);
                hi[k] = max_f64(hi[k], *lk);
            }
        }
        let mut e: f64 = 0.0;
        for (k, h) in self.half.iter().enumerate() {
            e = max_f64(e, (lo[k] + h).abs());
            e = max_f64(e, (hi[k] - h).abs());
        }
        e
    }

    /// Whether `p` is within `tol` mm of the box or flush with the playfield
    /// of the mech (|z - position.z| <= tol, or |z| <= tol).
    pub fn near_or_flush(&self, p: V3, tol: f64) -> bool {
        self.distance(p) <= tol || p[2].abs() <= tol || (p[2] - self.pos[2]).abs() <= tol
    }
}

// ------------------------------------------------------------------ meshes

/// Every primitive called `name`.
pub fn nodes<'a>(scene: &'a GltfScene, name: &str) -> Vec<&'a MeshData> {
    scene.meshes.iter().filter(|m| m.name == name).collect()
}

/// World positions (mm) of a primitive (column-major transform applied,
/// metres to mm).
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

/// `mech:<id>.face`.
pub fn face_name(id: &str) -> String {
    format!("mech:{id}.face")
}

/// Whether node `name` belongs to mech `id`: `mech:<id>.<part>`, `mech:<id>`,
/// `visual:mech:<id>` or `visual:mech:<id>#<detail>`.
pub fn is_node_of(name: &str, id: &str) -> bool {
    let a = format!("mech:{id}");
    let b = format!("visual:mech:{id}");
    name == a
        || name == b
        || name.starts_with(&format!("{a}."))
        || name.starts_with(&format!("{b}#"))
}

/// Every primitive of mech `id`.
pub fn mech_meshes<'a>(scene: &'a GltfScene, id: &str) -> Vec<&'a MeshData> {
    scene
        .meshes
        .iter()
        .filter(|m| is_node_of(&m.name, id))
        .collect()
}

/// Total vertex count of mech `id`.
pub fn mech_vertex_count(scene: &GltfScene, id: &str) -> usize {
    mech_meshes(scene, id)
        .iter()
        .map(|m| m.positions.len())
        .sum()
}

// ------------------------------------------------------------------ definitions

/// A stand-up `[[mechs]]` entry at `pos` (mm) with every override unset.
pub fn standup(id: &str, switch: Option<&str>, pos: [f32; 3]) -> MechDef {
    MechDef {
        id: id.into(),
        kind: MechKind::StandupTarget,
        coil: None,
        switch: switch.map(str::to_owned),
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

/// A `[[switches]]` target entry with no position.
pub fn target_switch(id: &str, number: u16) -> SwitchDef {
    SwitchDef {
        id: id.into(),
        number,
        kind: SwitchKind::Target,
        layer: 0,
        position: None,
        radius: None,
    }
}

// ------------------------------------------------------------------ fixtures

/// `crates/pin_tablegen/tests/fixtures/spec_kp131`.
pub fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/spec_kp131")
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

/// The fixture layout.
pub fn layout() -> LayoutManifest {
    read_layout(&fixture_dir().join("layout.toml"))
}

/// The fixture table text.
pub fn table_text() -> String {
    std::fs::read_to_string(fixture_dir().join("table.toml")).unwrap()
}

/// The fixture base table: a bumper, `standup_1` and a sling, in that order.
pub fn base_table() -> TableManifest {
    read_table(&fixture_dir().join("table.toml"))
}

/// The fixture table with its `[[mechs]]` replaced by `mechs`, one target
/// switch `sw_<id>` added per stand-up that names `sw_<id>` as its switch.
pub fn table_with(mechs: Vec<MechDef>) -> TableManifest {
    let mut t = base_table();
    let mut n = 100u16;
    for m in &mechs {
        if let Some(s) = &m.switch
            && !t.switches.iter().any(|x| &x.id == s)
        {
            t.switches.push(target_switch(s, n));
            n += 1;
        }
    }
    t.mechs = mechs;
    t
}

/// `generate` that must succeed.
pub fn gen_ok(layout: &LayoutManifest, table: &TableManifest) -> GeneratedTable {
    generate(layout, table).unwrap_or_else(|e| panic!("generate: {e}"))
}

/// The fixture generated.
pub fn generated() -> GeneratedTable {
    gen_ok(&layout(), &base_table())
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
        "pin_tablegen_kp131_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Bundle(dir)
}

impl Bundle {
    /// `generated` written (with `write_bundle`) over a fresh copy of the
    /// apex example bundle (plus the `backbox.glb` its backglass names).
    pub fn with(generated: &GeneratedTable, tag: &str) -> Bundle {
        let b = scratch(tag);
        copy_dir(&apex_dir(), &b.0);
        std::fs::write(b.0.join("backbox.glb"), b"placeholder").unwrap();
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

/// `generated` written and loaded.
pub fn bundle_of(g: &GeneratedTable, tag: &str) -> (Bundle, LoadedTable, GltfScene) {
    let b = Bundle::with(g, tag);
    let (t, s) = b.load();
    (b, t, s)
}

/// FNV-1a 64 of `bytes`.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}
