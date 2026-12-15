//! Independent Tester helpers of the #114 KP-033 spec tests ("the app draws
//! the whole machine", SPEC §7.1 REQ-VIEW-001 / -004 / -005, §7.3
//! REQ-CAB-001 / -002). Black-box: everything here uses only the public API
//! that existed before #114 (`validate_table`, `load_checked`,
//! `TableVisuals::of`, `TableRenderer::{new, set_camera, render_to_image}`,
//! `MachineFrame`, `CameraRig`, `CameraPreset`) plus the cabinet generator
//! (`pin_tablegen::cabinet`) and the glTF loader (`pin_assets`).
//!
//! * The grey-box bundle (a copy of `tests/support`'s builder).
//! * The generated `cabinet.glb` of a cabinet geometry, loaded through
//!   `pin_assets::load_gltf` from a scratch folder, as triangles in the
//!   cabinet frame (SPEC Appendix A.4).
//! * Where the cabinet stands in the room: the placements the brief's frame
//!   rules allow ([`placements`], docs/DECISIONS.md "#114 KP-033 (tester) —
//!   Cabinet placement used by the spec tests").
//! * A CPU rasteriser of those triangles through a room camera: per pixel,
//!   the nearest cabinet triangle (the playfield glass is left out: it is
//!   see-through). A node's region is its pixels, eroded by 2 px, under
//!   every allowed placement (the intersection), so it holds only pixels the
//!   node covers wherever the implementation puts it.
//! * Region statistics on rendered images (mean colour, luma in linear
//!   light, standard deviation, mean absolute difference).
#![allow(dead_code)]

pub mod glb;

use pin_app::orchestrator::{
    MachineFrame, TableRenderOptions, TableRenderer, TableVisuals, ValidatedTable, load_checked,
    validate_table,
};
use pin_assetgen::{TableMeta, generate_kit_for_layout_hd};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::schema::table::TableManifest;
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, wgpu};
use pin_render::pbr::math::PbrCamera;
use pin_sim::SimConfig;
use pin_tablegen::layout::parse_layout;
use pin_tablegen::{generate_with_art, write_bundle};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Column-major 4×4 (`m[col][row]`).
pub type Mat4 = [[f32; 4]; 4];
/// A point or vector, `f64`.
pub type V3 = [f64; 3];

// ---------------------------------------------------------------------------
// Bundle
// ---------------------------------------------------------------------------

/// `tables/<name>` (the sources).
pub fn table_src(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(name)
}

/// Files copied unchanged from `tables/greybox` into the bundle (as
/// `tables/greybox/build.sh` does).
pub const COPIED: [&str; 8] = [
    "rules.lua",
    "backglass.toml",
    "layout.toml",
    "glass.toml",
    "display/scene_attract.toml",
    "display/scene_score.toml",
    "display/scene_game_over.toml",
    "display/scene_powerball_mania.toml",
];

fn parse_hex(c: &str) -> [u8; 3] {
    let h = c.trim_start_matches('#');
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).expect("palette colour");
    [b(0), b(2), b(4)]
}

/// Builds the grey-box bundle into `out_dir` (what `tables/greybox/build.sh`
/// does): the generated `playfield.glb` (with the playfield art UVs) and
/// merged `table.toml`, the copied sources and the placeholder kit.
pub fn build_greybox_bundle(out_dir: &Path) {
    let src = table_src("greybox");
    let layout_text = std::fs::read_to_string(src.join("layout.toml")).expect("layout.toml");
    let table_text = std::fs::read_to_string(src.join("table.toml")).expect("table.toml");
    let layout = parse_layout(&layout_text).expect("layout.toml parses");
    let base = TableManifest::from_toml_str(&table_text).expect("table.toml parses");
    let generated =
        generate_with_art(&layout, &base).unwrap_or_else(|e| panic!("pin_tablegen: {e}"));
    write_bundle(&generated, out_dir).expect("write bundle");
    for f in COPIED {
        let to = out_dir.join(f);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(src.join(f), &to).unwrap_or_else(|e| panic!("copy {f}: {e}"));
    }
    let meta = TableMeta {
        title: base.meta.name.clone(),
        palette: base.meta.palette.iter().map(|c| parse_hex(c)).collect(),
        seed: 0,
    };
    generate_kit_for_layout_hd(&meta, &layout, &base, out_dir).expect("placeholder kit");
}

/// A fresh scratch directory under the target dir.
pub fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let p = base.join(format!(
        "pin_app_kp033_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// The grey-box bundle, built once per test binary.
pub fn greybox_bundle() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = scratch("greybox_bundle");
        build_greybox_bundle(&d);
        d
    })
}

/// Runs `f` on a thread with an 8 MiB stack.
pub fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

// ---------------------------------------------------------------------------
// Table
// ---------------------------------------------------------------------------

/// A validated table, its visuals and its load-time snapshot.
pub struct Table {
    /// The validated bundle.
    pub checked: ValidatedTable,
    /// `TableVisuals::of(&checked)`.
    pub visuals: TableVisuals,
    /// The snapshot right after `load_checked`.
    pub snap: FrameStateSnapshot,
}

/// Validates and loads the bundle at `dir`.
pub fn load_table(dir: &Path) -> Table {
    let dir = dir.to_path_buf();
    on_big_stack(move || {
        let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        let sim = load_checked(&checked, SimConfig::default())
            .unwrap_or_else(|e| panic!("load_checked: {e}"));
        let visuals = TableVisuals::of(&checked);
        let snap = *sim.snapshot();
        Table {
            checked,
            visuals,
            snap,
        }
    })
}

/// The grey box, loaded once per test binary.
pub fn greybox() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| load_table(greybox_bundle()))
}

/// The grey box's machine frame: its plan and pitch in the default cabinet
/// (the grey box has no `cabinet.toml`, so it gets `classic_standard`,
/// REQ-CAB-004).
pub fn frame_of(v: &TableVisuals) -> MachineFrame {
    MachineFrame::from_table(v.plan_bounds(), v.pitch_deg, &default_geometry())
}

/// `CabinetGeometry::default_preset()`.
pub fn default_geometry() -> CabinetGeometry {
    CabinetGeometry::default_preset().expect("default cabinet preset")
}

// ---------------------------------------------------------------------------
// GPU
// ---------------------------------------------------------------------------

/// The GPU context of this test binary (never skips: PIN_REQUIRE_GPU=1).
pub fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| pin_render::gpu::context_for_tests("spec_kp033"))
        .as_ref()
        .expect("spec_kp033 needs a GPU adapter (PIN_REQUIRE_GPU=1, lavapipe); it never skips")
}

/// A renderer of `v` at `size` with `opts`.
pub fn renderer_with(
    ctx: &GpuContext,
    v: &TableVisuals,
    size: (u32, u32),
    opts: TableRenderOptions,
) -> TableRenderer {
    TableRenderer::new(ctx, wgpu::TextureFormat::Rgba8Unorm, size, v, opts)
        .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

/// A renderer of `v` at `size` with `TableRenderOptions::default()`.
pub fn renderer(ctx: &GpuContext, v: &TableVisuals, size: (u32, u32)) -> TableRenderer {
    renderer_with(ctx, v, size, TableRenderOptions::default())
}

/// Sets `cam` and renders `snap` twice, returning the second frame: the
/// post chain keeps the previous camera for motion blur, so the first frame
/// after a camera change is blurred by the jump (see
/// `camera_impl_render_gpu.rs`); the second one is the settled view.
pub fn render_settled(
    ctx: &GpuContext,
    r: &mut TableRenderer,
    cam: PbrCamera,
    snap: &FrameStateSnapshot,
) -> RgbaImage {
    r.set_camera(cam);
    let _ = r.render_to_image(ctx, &[], snap).expect("render");
    r.render_to_image(ctx, &[], snap).expect("render")
}

/// Where the spec images go: `$KP033_IMAGE_DIR`, else
/// `<target dir>/images/kp033_spec`.
pub fn image_dir() -> PathBuf {
    let d = std::env::var_os("KP033_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../images/kp033_spec"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Saves `img` as `<image_dir>/<name>.png`.
pub fn save(img: &RgbaImage, name: &str) -> PathBuf {
    let path = image_dir().join(format!("{name}.png"));
    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
    println!("[kp033_spec] wrote {}", path.display());
    path
}

/// The room's clear colour: a frame whose every pixel looks at empty sky
/// (the eye 6 m above the floor, above the 4 m back wall, looking straight
/// up), reduced to its most frequent colour.
pub fn clear_colour(ctx: &GpuContext, v: &TableVisuals) -> [u8; 3] {
    let mut r = renderer(ctx, v, (64, 36));
    let cam = PbrCamera::look_at(
        [0.0, 0.5, 6.0],
        [0.0, 0.5, 10.0],
        [0.0, 1.0, 0.0],
        40f32.to_radians(),
        64.0 / 36.0,
        0.05,
        30.0,
    );
    let img = render_settled(ctx, &mut r, cam, &greybox().snap);
    let mut counts: std::collections::BTreeMap<[u8; 3], usize> = Default::default();
    for p in img.pixels.chunks(4) {
        *counts.entry([p[0], p[1], p[2]]).or_default() += 1;
    }
    let (c, n) = counts.into_iter().max_by_key(|(_, n)| *n).unwrap();
    assert!(
        n * 10 >= 9 * 64 * 36,
        "the sky frame is not uniform: the most frequent colour {c:?} covers only {n} px"
    );
    c
}

// ---------------------------------------------------------------------------
// Colour
// ---------------------------------------------------------------------------

/// sRGB 8-bit → linear.
pub fn srgb_to_linear(c: u8) -> f64 {
    let c = f64::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Rec. 709 luma of an sRGB pixel, in linear light.
pub fn luma(p: &[u8]) -> f64 {
    0.2126 * srgb_to_linear(p[0]) + 0.7152 * srgb_to_linear(p[1]) + 0.0722 * srgb_to_linear(p[2])
}

// ---------------------------------------------------------------------------
// Matrices and projection
// ---------------------------------------------------------------------------

/// `m · [p, 1]` (`f64`).
pub fn apply4(m: &Mat4, p: V3) -> [f64; 4] {
    let mut o = [0.0f64; 4];
    for (r, v) in o.iter_mut().enumerate() {
        *v = f64::from(m[0][r]) * p[0]
            + f64::from(m[1][r]) * p[1]
            + f64::from(m[2][r]) * p[2]
            + f64::from(m[3][r]);
    }
    o
}

/// The affine part of `m` applied to `p`.
pub fn apply_point(m: &Mat4, p: V3) -> V3 {
    let o = apply4(m, p);
    [o[0], o[1], o[2]]
}

/// Pixel `(x right, y down)` of a room point through `cam` for a `w × h`
/// image, or `None` behind the eye.
pub fn pixel(cam: &PbrCamera, p: V3, w: u32, h: u32) -> Option<[f64; 2]> {
    let c = apply4(&cam.view_proj(), p);
    (c[3] > 1e-6).then(|| {
        [
            (c[0] / c[3] * 0.5 + 0.5) * f64::from(w),
            (0.5 - c[1] / c[3] * 0.5) * f64::from(h),
        ]
    })
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: V3) -> V3 {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if l > 0.0 {
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        [0.0; 3]
    }
}

// ---------------------------------------------------------------------------
// Cabinet
// ---------------------------------------------------------------------------

/// One node of the generated `cabinet.glb`, in the cabinet frame (m).
#[derive(Clone, Debug)]
pub struct CabNode {
    /// Node name (one of `NODE_NAMES`).
    pub name: String,
    /// Triangles, world (cabinet frame) positions.
    pub tris: Vec<[V3; 3]>,
    /// The node's world translation (the pivot of a moving node).
    pub pivot: V3,
    /// Material name.
    pub material: String,
}

impl CabNode {
    /// Axis-aligned bounds `(min, max)` of the node's triangles.
    pub fn bounds(&self) -> (V3, V3) {
        bounds_of(self.tris.iter().flat_map(|t| t.iter().copied()))
    }

    /// The node moved by `d` (m).
    pub fn moved(&self, d: V3) -> CabNode {
        CabNode {
            name: self.name.clone(),
            tris: self.tris.iter().map(|t| t.map(|p| add(p, d))).collect(),
            pivot: add(self.pivot, d),
            material: self.material.clone(),
        }
    }
}

/// Bounds of points (`([inf; 3], [-inf; 3])` when empty).
pub fn bounds_of(pts: impl Iterator<Item = V3>) -> (V3, V3) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in pts {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (lo, hi)
}

/// The generated cabinet of a geometry.
#[derive(Clone, Debug)]
pub struct Cabinet {
    /// Nodes with a mesh, in file order.
    pub nodes: Vec<CabNode>,
}

impl Cabinet {
    /// Generates `cabinet.glb` for `geom` and loads it through
    /// `pin_assets::load_gltf` from a scratch folder.
    pub fn generate(geom: &CabinetGeometry) -> Cabinet {
        let generated = pin_tablegen::cabinet::generate_cabinet(geom)
            .unwrap_or_else(|e| panic!("generate_cabinet: {e}"));
        assert_eq!(
            generated.nodes,
            pin_tablegen::cabinet::NODE_NAMES.map(String::from)
        );
        let dir = scratch("cabinet_glb");
        std::fs::write(
            dir.join(pin_tablegen::cabinet::CABINET_GLB_FILE),
            &generated.glb,
        )
        .unwrap();
        let vfs = pin_assets::Vfs::open(&dir).expect("open scratch dir");
        let scene = pin_assets::load_gltf(&vfs, pin_tablegen::cabinet::CABINET_GLB_FILE)
            .unwrap_or_else(|e| panic!("load cabinet.glb: {e}"));
        let _ = std::fs::remove_dir_all(&dir);
        let nodes = scene
            .meshes
            .iter()
            .map(|m| {
                let world: Vec<V3> = m
                    .positions
                    .iter()
                    .map(|p| apply_point(&m.transform, p.map(f64::from)))
                    .collect();
                let tris = m
                    .indices
                    .chunks_exact(3)
                    .map(|t| {
                        [
                            world[t[0] as usize],
                            world[t[1] as usize],
                            world[t[2] as usize],
                        ]
                    })
                    .collect();
                CabNode {
                    name: m.name.clone(),
                    tris,
                    pivot: [
                        f64::from(m.transform[3][0]),
                        f64::from(m.transform[3][1]),
                        f64::from(m.transform[3][2]),
                    ],
                    material: m
                        .material
                        .and_then(|i| scene.materials.get(i))
                        .map(|g| g.name.clone())
                        .unwrap_or_default(),
                }
            })
            .collect();
        Cabinet { nodes }
    }

    /// The default (`classic_standard`) cabinet, generated once.
    pub fn default_cabinet() -> &'static Cabinet {
        static C: OnceLock<Cabinet> = OnceLock::new();
        C.get_or_init(|| Cabinet::generate(&default_geometry()))
    }

    /// The node called `name`.
    pub fn node(&self, name: &str) -> &CabNode {
        self.nodes
            .iter()
            .find(|n| n.name == name)
            .unwrap_or_else(|| panic!("cabinet.glb has no node {name}"))
    }

    /// Bounds of the nodes whose name satisfies `pick`.
    pub fn bounds_where(&self, pick: impl Fn(&str) -> bool) -> (V3, V3) {
        bounds_of(
            self.nodes
                .iter()
                .filter(|n| pick(&n.name))
                .flat_map(|n| n.tris.iter().flat_map(|t| t.iter().copied())),
        )
    }

    /// The cabinet moved by `d` (cabinet frame → room).
    pub fn moved(&self, d: V3) -> Cabinet {
        Cabinet {
            nodes: self.nodes.iter().map(|n| n.moved(d)).collect(),
        }
    }

    /// The cabinet placed by `p` (cabinet frame → room).
    pub fn placed(&self, p: &Placement) -> Cabinet {
        Cabinet {
            nodes: self.nodes.iter().map(|n| n.moved(p.of(&n.name))).collect(),
        }
    }

    /// The cabinet with node `name` replaced by `node`.
    pub fn with_node(&self, name: &str, node: CabNode) -> Cabinet {
        Cabinet {
            nodes: self
                .nodes
                .iter()
                .map(|n| {
                    if n.name == name {
                        node.clone()
                    } else {
                        n.clone()
                    }
                })
                .collect(),
        }
    }
}

/// Whether `name` is a body node (`cabinet.body.*`).
pub fn is_body(name: &str) -> bool {
    name.starts_with("cabinet.body.")
}

/// Whether `name` is a leg node: shaft, bracket or leveler.
pub fn is_leg(name: &str) -> bool {
    name.starts_with("cabinet.leg.")
}

/// Whether `name` is one of the backbox nodes the `MachineFrame::backbox_box`
/// encloses (shell, speaker panel, translite frame).
pub fn is_backbox_box_node(name: &str) -> bool {
    matches!(
        name,
        "cabinet.backbox.shell"
            | "cabinet.backbox.speaker_panel"
            | "cabinet.backbox.translite_frame"
    )
}

/// One accepted placement of the generated cabinet in the room: the
/// translation (cabinet frame → room, m) of the body, trim, controls and
/// backbox, and that of the legs (shafts, brackets, levelers).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Translation of every node but the legs.
    pub body: V3,
    /// Translation of the leg nodes.
    pub legs: V3,
}

impl Placement {
    /// The translation of node `name`.
    pub fn of(&self, name: &str) -> V3 {
        if is_leg(name) { self.legs } else { self.body }
    }
}

/// The placements under which the tests accept the generated cabinet in
/// the room of `frame` (docs/DECISIONS.md "#114 KP-033 (tester) — Cabinet
/// placement used by the spec tests").
///
/// `MachineFrame` is not a rigid copy of the generated cabinet: it keeps the
/// floor face at `z = 0` (legs on the floor), lifts the body so the
/// playfield's front edge is at the renderer's front-edge height (0.80 m)
/// when the cabinet's own mount puts it elsewhere, and places the body rear
/// and the backbox from the playfield's **rear** edge. So the body, trim,
/// controls and backbox are accepted under either anchor that meets the
/// box's top faces ([`Anchors::front_lifted`], [`Anchors::rear`]: they
/// differ by `MachineFrame`'s rear rule), and the legs, which span the floor
/// to the lifted body, under those and on the floor
/// ([`Anchors::front_floor`]). Regions are taken under all of them
/// ([`stable_region`]: intersection; [`possible_region`]: union).
pub fn placements(frame: &MachineFrame, cab: &Cabinet, geom: &CabinetGeometry) -> Vec<Placement> {
    let a = Anchors::of(frame, cab, geom);
    let all = [
        Placement {
            body: a.front_lifted,
            legs: a.front_floor,
        },
        Placement {
            body: a.front_lifted,
            legs: a.front_lifted,
        },
        Placement {
            body: a.rear,
            legs: a.rear,
        },
    ];
    let mut out: Vec<Placement> = Vec::new();
    for p in all {
        let same = |a: V3, b: V3| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-4);
        if !out
            .iter()
            .any(|o| same(o.body, p.body) && same(o.legs, p.legs))
        {
            out.push(p);
        }
    }
    out
}

/// The three anchor translations of [`placements`].
#[derive(Clone, Copy, Debug)]
pub struct Anchors {
    /// Front face on the box's, levelers on the floor.
    pub front_floor: V3,
    /// Front face on the box's, playfield front edge at its mount height.
    pub front_lifted: V3,
    /// Backbox front-bottom corner on `backbox_box`'s.
    pub rear: V3,
}

impl Anchors {
    /// The anchors of `cab` (generated from `geom`) in `frame`.
    pub fn of(frame: &MachineFrame, cab: &Cabinet, geom: &CabinetGeometry) -> Anchors {
        let (blo, bhi) = cab.bounds_where(is_body);
        let (flo, fhi) = (
            frame.cabinet_box.0.map(f64::from),
            frame.cabinet_box.1.map(f64::from),
        );
        let tx = 0.5 * (flo[0] + fhi[0]) - 0.5 * (blo[0] + bhi[0]);
        let ty = flo[1] - blo[1];
        let (lo, _) = cab.bounds_where(|n| !n.starts_with("cabinet.backbox."));
        let floor = flo[2] - lo[2];
        let pf_front_mm = geom.floor_height_mm(
            f64::from(geom.mount.offset_x),
            f64::from(geom.mount.inset),
            f64::from(geom.mount.height),
        );
        let lifted = playfield_front_height(frame) - pf_front_mm * 1e-3;
        let (bblo, _) = cab.bounds_where(is_backbox_box_node);
        let fb = frame.backbox_box.0.map(f64::from);
        Anchors {
            front_floor: [tx, ty, floor],
            front_lifted: [tx, ty, lifted],
            rear: [tx, fb[1] - bblo[1], fb[2] - bblo[2]],
        }
    }
}

/// The 1 mm face checks of the generated cabinet against `frame`'s boxes
/// (REQ-CAB-001, REQ-VIEW-001): each face is compared under the anchor
/// translation that fixes it (front and floor faces: front-anchored; rear,
/// top and backbox faces: rear-anchored; x faces: centred). Returns one
/// line per face that is off by more than `tol` (m).
pub fn alignment_failures(
    frame: &MachineFrame,
    cab: &Cabinet,
    geom: &CabinetGeometry,
    tol: f64,
) -> Vec<String> {
    let a = Anchors::of(frame, cab, geom);
    let mut out = Vec::new();
    let mut face = |what: &str, got: f64, want: f32| {
        let d = got - f64::from(want);
        if d.abs() > tol || !got.is_finite() {
            out.push(format!(
                "{what}: cabinet {got:.4} vs MachineFrame {want:.4} (off {:.1} mm)",
                d * 1e3
            ));
        }
    };
    let (cb0, cb1) = frame.cabinet_box;
    // The body, legs and trim (no backbox).
    let (blo, bhi) = cab.bounds_where(is_body);
    let (lo, _) = cab
        .bounds_where(|n| !n.starts_with("cabinet.backbox.") && !n.starts_with("cabinet.blade."));
    let (ff, rr) = (a.front_floor, a.rear);
    face("cabinet_box min x (body)", blo[0] + ff[0], cb0[0]);
    face("cabinet_box max x (body)", bhi[0] + ff[0], cb1[0]);
    face(
        "cabinet_box min y (body front face)",
        blo[1] + ff[1],
        cb0[1],
    );
    face(
        "cabinet_box min z (levelers on the floor)",
        lo[2] + ff[2],
        cb0[2],
    );
    face("cabinet_box max y (body rear face)", bhi[1] + rr[1], cb1[1]);
    let top = cab
        .bounds_where(|n| {
            is_body(n) || n.starts_with("cabinet.rail.") || n == "cabinet.lockdown_bar"
        })
        .1[2];
    face(
        "cabinet_box max z (body, rails and bar top)",
        top + rr[2],
        cb1[2],
    );
    // Side panels (x faces).
    let (sl0, sl1) = cab.node("cabinet.body.side_left").bounds();
    let (sr0, sr1) = cab.node("cabinet.body.side_right").bounds();
    face("left_side min x", sl0[0] + ff[0], frame.left_side.0[0]);
    face("left_side max x", sl1[0] + ff[0], frame.left_side.1[0]);
    face("right_side min x", sr0[0] + ff[0], frame.right_side.0[0]);
    face("right_side max x", sr1[0] + ff[0], frame.right_side.1[0]);
    // Backbox: every face under the rear anchor.
    let (bb0, bb1) = cab.bounds_where(is_backbox_box_node);
    for k in 0..3 {
        let axis = ["x", "y", "z"][k];
        face(
            &format!("backbox_box min {axis}"),
            bb0[k] + rr[k],
            frame.backbox_box.0[k],
        );
        face(
            &format!("backbox_box max {axis}"),
            bb1[k] + rr[k],
            frame.backbox_box.1[k],
        );
    }
    // The score-display window: the display quad's x and z extent.
    let (d0, d1) = cab.node("cabinet.backbox.display").bounds();
    let sd = frame.score_display;
    face("score_display left x", d0[0] + rr[0], sd[0][0]);
    face("score_display right x", d1[0] + rr[0], sd[1][0]);
    face("score_display bottom z", d0[2] + rr[2], sd[0][2]);
    face("score_display top z", d1[2] + rr[2], sd[2][2]);
    out
}

/// Room height of the centre of the playfield's front edge (the renderer's
/// table placement: 0.80 m).
pub fn playfield_front_height(frame: &MachineFrame) -> f64 {
    let (lo, hi) = (frame.plan.0.map(f64::from), frame.plan.1.map(f64::from));
    apply_point(&frame.room_from_table, [0.5 * (lo[0] + hi[0]), lo[1], 0.0])[2]
}

// ---------------------------------------------------------------------------
// CPU rasteriser (which cabinet node each pixel shows)
// ---------------------------------------------------------------------------

/// No triangle at this pixel.
pub const NONE: u32 = u32::MAX;

/// Per pixel, the index of the nearest triangle of a list (or [`NONE`]),
/// through a room camera; pixel centres at `(x + 0.5, y + 0.5)`.
#[derive(Clone, Debug)]
pub struct IdBuffer {
    /// Width, px.
    pub w: u32,
    /// Height, px.
    pub h: u32,
    /// Triangle index per pixel, row-major.
    pub tri: Vec<u32>,
    /// Node index of each triangle.
    pub tri_node: Vec<u32>,
    /// Outward unit normal of each triangle (from its winding: CCW front).
    pub tri_normal: Vec<V3>,
    /// Node names, by node index.
    pub node_names: Vec<String>,
}

/// Rasterises `cab` (room frame) through `cam` at `w × h`. Nodes whose name
/// satisfies `skip` are not drawn (the see-through glass).
pub fn rasterise(
    cab: &Cabinet,
    cam: &PbrCamera,
    w: u32,
    h: u32,
    skip: impl Fn(&str) -> bool,
) -> IdBuffer {
    let vp = cam.view_proj();
    let mut buf = IdBuffer {
        w,
        h,
        tri: vec![NONE; (w * h) as usize],
        tri_node: Vec::new(),
        tri_normal: Vec::new(),
        node_names: cab.nodes.iter().map(|n| n.name.clone()).collect(),
    };
    let mut depth = vec![0.0f64; (w * h) as usize];
    for (ni, node) in cab.nodes.iter().enumerate() {
        if skip(&node.name) {
            continue;
        }
        for t in &node.tris {
            let id = buf.tri_node.len() as u32;
            buf.tri_node.push(ni as u32);
            buf.tri_normal
                .push(norm(cross(sub(t[1], t[0]), sub(t[2], t[0]))));
            let c = t.map(|p| apply4(&vp, p));
            // Triangles reaching behind the near plane are not drawn (no
            // camera used for regions puts a cabinet part there).
            if c.iter().any(|c| c[3] <= f64::from(cam.near) * 0.5) {
                continue;
            }
            let s: [[f64; 3]; 3] = c.map(|c| {
                [
                    (c[0] / c[3] * 0.5 + 0.5) * f64::from(w),
                    (0.5 - c[1] / c[3] * 0.5) * f64::from(h),
                    1.0 / c[3],
                ]
            });
            let area = (s[1][0] - s[0][0]) * (s[2][1] - s[0][1])
                - (s[2][0] - s[0][0]) * (s[1][1] - s[0][1]);
            if area.abs() < 1e-12 {
                continue;
            }
            let x0 = s
                .iter()
                .map(|p| p[0])
                .fold(f64::INFINITY, f64::min)
                .floor()
                .max(0.0) as i64;
            let x1 = s
                .iter()
                .map(|p| p[0])
                .fold(f64::NEG_INFINITY, f64::max)
                .ceil()
                .min(f64::from(w)) as i64;
            let y0 = s
                .iter()
                .map(|p| p[1])
                .fold(f64::INFINITY, f64::min)
                .floor()
                .max(0.0) as i64;
            let y1 = s
                .iter()
                .map(|p| p[1])
                .fold(f64::NEG_INFINITY, f64::max)
                .ceil()
                .min(f64::from(h)) as i64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                    let e = |a: [f64; 3], b: [f64; 3]| {
                        (b[0] - a[0]) * (py - a[1]) - (px - a[0]) * (b[1] - a[1])
                    };
                    let w0 = e(s[1], s[2]) / area;
                    let w1 = e(s[2], s[0]) / area;
                    let w2 = e(s[0], s[1]) / area;
                    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                        continue;
                    }
                    let iw = w0 * s[0][2] + w1 * s[1][2] + w2 * s[2][2];
                    let k = (y as u32 * w + x as u32) as usize;
                    if iw > depth[k] {
                        depth[k] = iw;
                        buf.tri[k] = id;
                    }
                }
            }
        }
    }
    buf
}

/// A set of pixels (row-major mask).
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    /// Width, px.
    pub w: u32,
    /// Height, px.
    pub h: u32,
    /// Mask, row-major.
    pub mask: Vec<bool>,
}

impl Region {
    /// The empty region.
    pub fn empty(w: u32, h: u32) -> Region {
        Region {
            w,
            h,
            mask: vec![false; (w * h) as usize],
        }
    }

    /// A rectangle `[x0, x1) × [y0, y1)` (clipped to the image).
    pub fn rect(w: u32, h: u32, x0: i64, y0: i64, x1: i64, y1: i64) -> Region {
        let mut r = Region::empty(w, h);
        for y in y0.max(0)..y1.min(i64::from(h)) {
            for x in x0.max(0)..x1.min(i64::from(w)) {
                r.mask[(y as u32 * w + x as u32) as usize] = true;
            }
        }
        r
    }

    /// Number of pixels.
    pub fn count(&self) -> usize {
        self.mask.iter().filter(|m| **m).count()
    }

    /// Pixels in both.
    pub fn and(&self, o: &Region) -> Region {
        Region {
            w: self.w,
            h: self.h,
            mask: self
                .mask
                .iter()
                .zip(&o.mask)
                .map(|(a, b)| *a && *b)
                .collect(),
        }
    }

    /// Pixels in either.
    pub fn or(&self, o: &Region) -> Region {
        Region {
            w: self.w,
            h: self.h,
            mask: self
                .mask
                .iter()
                .zip(&o.mask)
                .map(|(a, b)| *a || *b)
                .collect(),
        }
    }

    /// Pixels not in `o`.
    pub fn minus(&self, o: &Region) -> Region {
        Region {
            w: self.w,
            h: self.h,
            mask: self
                .mask
                .iter()
                .zip(&o.mask)
                .map(|(a, b)| *a && !*b)
                .collect(),
        }
    }

    /// Grown by `r` px (Chebyshev).
    pub fn dilate(&self, r: i64) -> Region {
        let mut out = Region::empty(self.w, self.h);
        let (w, h) = (i64::from(self.w), i64::from(self.h));
        for y in 0..h {
            for x in 0..w {
                if !self.mask[(y * w + x) as usize] {
                    continue;
                }
                for yy in (y - r).max(0)..=(y + r).min(h - 1) {
                    for xx in (x - r).max(0)..=(x + r).min(w - 1) {
                        out.mask[(yy * w + xx) as usize] = true;
                    }
                }
            }
        }
        out
    }

    /// Shrunk by `r` px: a pixel stays when every pixel within Chebyshev
    /// distance `r` is in the region (pixels near the image border drop).
    pub fn erode(&self, r: i64) -> Region {
        let mut out = Region::empty(self.w, self.h);
        let (w, h) = (i64::from(self.w), i64::from(self.h));
        for y in 0..h {
            for x in 0..w {
                let mut all = true;
                'n: for yy in y - r..=y + r {
                    for xx in x - r..=x + r {
                        if xx < 0
                            || yy < 0
                            || xx >= w
                            || yy >= h
                            || !self.mask[(yy * w + xx) as usize]
                        {
                            all = false;
                            break 'n;
                        }
                    }
                }
                out.mask[(y * w + x) as usize] = all;
            }
        }
        out
    }

    /// Pixel coordinates in the region, row-major.
    pub fn pixels(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        let w = self.w;
        self.mask
            .iter()
            .enumerate()
            .filter(|(_, m)| **m)
            .map(move |(i, _)| (i as u32 % w, i as u32 / w))
    }

    /// Bounding rectangle `(x0, y0, x1, y1)` (exclusive max) or `None`.
    pub fn bbox(&self) -> Option<(u32, u32, u32, u32)> {
        let mut b: Option<(u32, u32, u32, u32)> = None;
        for (x, y) in self.pixels() {
            b = Some(match b {
                None => (x, y, x + 1, y + 1),
                Some((a, c, d, e)) => (a.min(x), c.min(y), d.max(x + 1), e.max(y + 1)),
            });
        }
        b
    }
}

impl IdBuffer {
    /// Pixels whose nearest triangle belongs to a node satisfying `pick`
    /// and whose normal satisfies `facing`.
    pub fn region(&self, pick: impl Fn(&str) -> bool, facing: impl Fn(V3) -> bool) -> Region {
        let mut r = Region::empty(self.w, self.h);
        for (k, t) in self.tri.iter().enumerate() {
            if *t == NONE {
                continue;
            }
            let n = self.tri_node[*t as usize] as usize;
            if pick(&self.node_names[n]) && facing(self.tri_normal[*t as usize]) {
                r.mask[k] = true;
            }
        }
        r
    }

    /// Pixels showing any cabinet triangle.
    pub fn any(&self) -> Region {
        self.region(|_| true, |_| true)
    }
}

/// The pixels node(s) `pick` cover under **every** placement in `moves`,
/// each eroded by `erode_px` (the intersection), through `cam` at `w × h`.
/// The glass is not drawn (see-through).
#[allow(clippy::too_many_arguments)]
pub fn stable_region(
    cab: &Cabinet,
    moves: &[Placement],
    cam: &PbrCamera,
    w: u32,
    h: u32,
    erode_px: i64,
    pick: &dyn Fn(&str) -> bool,
    facing: &dyn Fn(V3) -> bool,
) -> Region {
    let mut out: Option<Region> = None;
    for m in moves {
        let ids = rasterise(&cab.placed(m), cam, w, h, |n| n == "cabinet.glass");
        let r = ids.region(pick, facing).erode(erode_px);
        out = Some(match out {
            None => r,
            Some(o) => o.and(&r),
        });
    }
    out.unwrap_or_else(|| Region::empty(w, h))
}

/// The pixels any of node(s) `pick` cover under **any** placement in
/// `moves` (the union, not eroded): where the node may appear.
pub fn possible_region(
    cab: &Cabinet,
    moves: &[Placement],
    cam: &PbrCamera,
    w: u32,
    h: u32,
    pick: &dyn Fn(&str) -> bool,
) -> Region {
    let mut out = Region::empty(w, h);
    for m in moves {
        let ids = rasterise(&cab.placed(m), cam, w, h, |n| n == "cabinet.glass");
        out = out.or(&ids.region(pick, |_| true));
    }
    out
}

// ---------------------------------------------------------------------------
// Region statistics
// ---------------------------------------------------------------------------

/// Statistics of an image over a region.
#[derive(Clone, Copy, Debug)]
pub struct Stats {
    /// Pixel count.
    pub n: usize,
    /// Mean sRGB value per channel (0..255).
    pub mean: [f64; 3],
    /// Mean luma, linear light.
    pub luma: f64,
    /// Standard deviation of the linear luma.
    pub luma_sd: f64,
    /// Number of distinct RGB colours.
    pub distinct: usize,
}

/// Statistics of `img` over `r`.
pub fn stats(img: &RgbaImage, r: &Region) -> Stats {
    let mut n = 0usize;
    let mut sum = [0.0f64; 3];
    let mut l = Vec::new();
    let mut colours = std::collections::BTreeSet::new();
    for (x, y) in r.pixels() {
        let p = img.pixel(x, y);
        n += 1;
        for k in 0..3 {
            sum[k] += f64::from(p[k]);
        }
        l.push(luma(&p));
        colours.insert([p[0], p[1], p[2]]);
    }
    let nf = n.max(1) as f64;
    let ml = l.iter().sum::<f64>() / nf;
    let var = l.iter().map(|v| (v - ml) * (v - ml)).sum::<f64>() / nf;
    Stats {
        n,
        mean: sum.map(|s| s / nf),
        luma: ml,
        luma_sd: var.sqrt(),
        distinct: colours.len(),
    }
}

/// Mean absolute RGB difference (0..255) of two images over `r`.
pub fn mean_abs_diff(a: &RgbaImage, b: &RgbaImage, r: &Region) -> f64 {
    let (mut acc, mut n) = (0.0f64, 0usize);
    for (x, y) in r.pixels() {
        let (p, q) = (a.pixel(x, y), b.pixel(x, y));
        for k in 0..3 {
            acc += f64::from(p[k].abs_diff(q[k]));
        }
        n += 3;
    }
    acc / n.max(1) as f64
}

/// Number of pixels of `r` whose RGB differs between `a` and `b`.
pub fn changed_pixels(a: &RgbaImage, b: &RgbaImage, r: &Region) -> usize {
    r.pixels()
        .filter(|&(x, y)| a.pixel(x, y)[..3] != b.pixel(x, y)[..3])
        .count()
}

/// The whole image as a region.
pub fn whole(w: u32, h: u32) -> Region {
    Region::rect(w, h, 0, 0, i64::from(w), i64::from(h))
}
