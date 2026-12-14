//! Shared helpers of the KP-130 (issue #281) spec tests, written by the
//! Independent Tester from the brief and the published APIs alone: a sweep
//! layout of N walls, gate / diverter mech fixtures, wall-shaped collider
//! ribbons for `mech_visual`, and finding filters. Included with `#[path]`
//! and re-exporting `mech_kit_common.rs`; an empty test crate on
//! its own.
#![allow(dead_code)]

#[path = "mech_kit_common.rs"]
pub mod common;

pub use common::*;
use pin_assets::{GltfScene, LoadedTable, MeshData, NodeExtras};
use pin_core::schema::table::{MechDef, MechKind};
use pin_core::schema::{LayoutManifest, TableManifest};
use pin_tablegen::layout::{GeneratedTable, parse_layout};
use pin_tablegen::parts::{VisualFinding, VisualReport, VisualRule};

/// Plan points (mm) of wall `i` (`i >= 1`) of [`layout_n`].
pub fn wall_pts(i: usize) -> ([f32; 2], [f32; 2]) {
    let y = 60.0 + 45.0 * i as f32;
    (
        [40.0 + 10.0 * (i % 3) as f32, y],
        [220.0, y + 20.0 * (i % 2) as f32],
    )
}

/// Midpoint (mm, z = 0) of wall `i` of [`layout_n`].
pub fn wall_mid(i: usize) -> [f32; 3] {
    let (a, b) = wall_pts(i);
    [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1]), 0.0]
}

/// A layout with `n` walls: `walls[0]` is the border, `walls[1..n]` are
/// 2-point segments 45 mm apart.
pub fn layout_n(n: usize) -> LayoutManifest {
    let mut t = String::from(
        "schema_version = 1\n[playfield]\nwidth = 514.0\nlength = 1070.0\nwall_height = 28.0\n\
         [[walls]]\npoints = [[0.0, 0.0], [0.0, 1070.0], [514.0, 1070.0], [514.0, 0.0]]\nmaterial = \"wood\"\n",
    );
    for i in 1..n {
        let (a, b) = wall_pts(i);
        t.push_str(&format!(
            "[[walls]]\npoints = [[{:.1}, {:.1}], [{:.1}, {:.1}]]\nmaterial = \"wood\"\n",
            a[0], a[1], b[0], b[1]
        ));
    }
    parse_layout(&t).unwrap_or_else(|e| panic!("layout_n({n}): {e}"))
}

/// A `[[mechs]]` entry `walls[wall]` of `kind` at the midpoint of that wall.
pub fn wall_mech(wall: usize, kind: MechKind) -> MechDef {
    mech(&format!("walls[{wall}]"), kind, wall_mid(wall))
}

/// The base table with exactly `mechs`.
pub fn table_of(mechs: Vec<MechDef>) -> TableManifest {
    table_with(mechs, vec![])
}

/// `generate` of `n` walls with `mechs`.
pub fn gen_n(n: usize, mechs: Vec<MechDef>) -> GeneratedTable {
    gen_ok(&layout_n(n), &table_of(mechs))
}

/// The generated table written and loaded.
pub fn loaded(g: &GeneratedTable, tag: &str) -> (Bundle, LoadedTable, GltfScene) {
    let b = Bundle::with(g, tag);
    let (t, s) = b.load();
    (b, t, s)
}

/// Whether node `name` is the static drawing of wall `w`
/// (`visual:walls[w]` or `visual:walls[w]#...`).
pub fn is_wall_drawing(name: &str, w: usize) -> bool {
    let base = format!("visual:walls[{w}]");
    name == base || name.strip_prefix(&base).is_some_and(|r| r.starts_with('#'))
}

/// Every finding except DrawnPassThrough (a ramp rule, not under test).
pub fn findings(r: &VisualReport) -> Vec<&VisualFinding> {
    r.errors
        .iter()
        .chain(&r.warnings)
        .filter(|f| !matches!(f.rule, VisualRule::DrawnPassThrough))
        .collect()
}

pub fn dump(fs: &[&VisualFinding]) -> String {
    fs.iter()
        .map(|f| {
            format!(
                "  [{:?}] part `{}` {}: {}: {}\n",
                f.rule, f.part, f.file, f.path, f.message
            )
        })
        .collect()
}

pub fn assert_clean(what: &str, r: &VisualReport) {
    let f = findings(r);
    assert!(
        f.is_empty(),
        "{what}: expected no finding, got:\n{}",
        dump(&f)
    );
}

/// A non-collider copy of the triangles of `src` named `name`.
pub fn drawing_copy(src: &MeshData, name: &str) -> MeshData {
    let mut m = src.clone();
    m.name = name.into();
    m.extras = NodeExtras {
        collider: false,
        ..NodeExtras::default()
    };
    m
}

/// The world bounds (mm) of every primitive called `name`.
pub fn bounds_of(scene: &GltfScene, name: &str) -> Aabb {
    Aabb::of(&node_vertices(scene, name))
}

// ------------------------------------------------------------------ ribbons

/// A wall-shaped collider: a box over plan segment `a`-`b` (mm), `t` thick,
/// `h` tall, standing on z = 0. Owned buffers (metres) for a `BoundCollider`.
#[derive(Clone, Debug)]
pub struct Ribbon {
    pub name: String,
    pub a: [f64; 2],
    pub b: [f64; 2],
    pub t: f64,
    pub h: f64,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

impl Ribbon {
    pub fn new(name: &str, a: [f64; 2], b: [f64; 2], t: f64, h: f64) -> Ribbon {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l = libm::hypot(dx, dy);
        let (nx, ny) = (-dy / l * 0.5 * t, dx / l * 0.5 * t);
        let plan = [
            [a[0] - nx, a[1] - ny],
            [b[0] - nx, b[1] - ny],
            [b[0] + nx, b[1] + ny],
            [a[0] + nx, a[1] + ny],
        ];
        let mut positions = Vec::new();
        for z in [0.0, h] {
            for p in plan {
                positions.push([
                    (p[0] * 0.001) as f32,
                    (p[1] * 0.001) as f32,
                    (z * 0.001) as f32,
                ]);
            }
        }
        let mut indices = vec![0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7];
        for k in 0..4u32 {
            let k1 = (k + 1) % 4;
            indices.extend([k, k1, 4 + k1, k, 4 + k1, 4 + k]);
        }
        Ribbon {
            name: name.into(),
            a,
            b,
            t,
            h,
            normals: vec![[0.0, 0.0, 1.0]; positions.len()],
            positions,
            indices,
        }
    }

    /// World bounds (mm).
    pub fn bounds(&self) -> Aabb {
        Aabb::of(
            &self
                .positions
                .iter()
                .map(|p| f64v(*p).map(|v| v * 1000.0))
                .collect::<Vec<_>>(),
        )
    }

    /// Whether plan point `(x, y)` (mm) is inside the ribbon's footprint.
    pub fn contains_plan(&self, x: f64, y: f64) -> bool {
        let (dx, dy) = (self.b[0] - self.a[0], self.b[1] - self.a[1]);
        let l = libm::hypot(dx, dy);
        let (ux, uy) = (dx / l, dy / l);
        let (px, py) = (x - self.a[0], y - self.a[1]);
        let s = px * ux + py * uy;
        let n = -px * uy + py * ux;
        s >= -1e-3 && s <= l + 1e-3 && n.abs() <= 0.5 * self.t + 1e-3
    }
}

/// The union of the bounds of `rs`.
pub fn union_bounds(rs: &[&Ribbon]) -> Aabb {
    let mut u = Aabb::empty();
    for r in rs {
        let b = r.bounds();
        u.grow(b.lo);
        u.grow(b.hi);
    }
    u
}
