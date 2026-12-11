//! The table scene: the GPU-free [`TableVisuals`] of a validated table,
//! the room it stands in (floor and back wall, SPEC §7.1 REQ-VIEW-004) and
//! the [`TableRenderer`] that draws both through the table → room transform
//! (REQ-VIEW-001).

use super::Mat4;
use super::camera::{
    DEFAULT_PITCH_DEG, default_room_camera, overlay_camera, pitch_deg_is_valid, room_from_plan,
    sanitize_pitch_deg, table_frame_camera, transform_dir,
};
use super::displays::{
    DisplayAssets, compositor_matches, decode_image, layer_format_allowed, load_scene_images,
    offscreen_layer_target,
};
use super::materials::{
    LAMP_INSERT_LIFT_M, LampLighting, ROOM_CLEAR, ROOM_ENVIRONMENT, ball_material, key_lights,
    lamp_default_color, lamp_parse_color, lamp_position_is_valid, lamp_radius_is_valid,
    render_kind, room_key_light, room_material,
};
use super::mechs::{ball_model, flipper_model, transform, unit_box};
use crate::orchestrator::hud::HudOverlay;
use crate::orchestrator::table::{DisplayCommand, FlipperOutline, ValidatedTable, table_lines};
use crate::orchestrator::threads::{FLIPPER_LINE_COLOR, default_ball_radius};
use pin_assets::IdKind;
use pin_core::LampId;
use pin_core::schema::table::{LampDef, LampKind, LampResponse};
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::debug::{Camera, DebugLine, DebugLines, DebugRenderer, snapshot_lines};
use pin_render::displays::{
    BackglassDesc, BackglassRenderer, DisplayRoute, DisplaySet, RgbaImage, SceneLibrary,
    ScoreDisplayConfig, ScoreDisplayModel, ScoreRenderer,
};
#[cfg(doc)]
use pin_render::gpu::LayerTarget;
use pin_render::gpu::{GpuContext, GpuError, LayerCompositor, wgpu};
use pin_render::pbr::math::{IDENTITY, mul, transform_point};
use pin_render::pbr::{
    DrawItem, FrameDesc, MaterialKind, MaterialParams, MeshGeometry, MeshId, PbrCamera,
    PbrRenderer, PointLight,
};
use pin_render::post::{MotionBall, PostChain, PostConfig, PostFrame};
use pin_render::reflections::{
    EnvironmentReflections, OctahedralProbes, ProbeConfig, ProbeStats, ReflectionSource,
    ReflectiveBall,
};

/// One mesh of the table.
#[derive(Clone, Debug, PartialEq)]
pub struct VisualMesh {
    /// Node name.
    pub name: String,
    /// Object-space positions.
    pub positions: Vec<[f32; 3]>,
    /// Object-space unit normals (computed from the faces when the glTF
    /// has none).
    pub normals: Vec<[f32; 3]>,
    /// Triangle list.
    pub indices: Vec<u32>,
    /// Object → table frame.
    pub model: Mat4,
    /// Surface parameters.
    pub material: MaterialParams,
    /// Drawn in the blended pass.
    pub transparent: bool,
    /// Lamp (`LampId` index) whose level drives the mesh's emission
    /// (glTF extras `lamp`).
    pub lamp: Option<usize>,
    /// Whether opaque draws render both front and back faces
    /// (glTF material `doubleSided`).
    pub double_sided: bool,
}

/// Everything the render thread draws of a table (GPU-free).
#[derive(Clone, Debug)]
pub struct TableVisuals {
    /// Table meshes.
    pub meshes: Vec<VisualMesh>,
    /// Flipper outlines (`FlipperId` order).
    pub flippers: Vec<FlipperOutline>,
    /// Table bounds (min, max), m.
    pub bounds: ([f32; 3], [f32; 3]),
    /// Displays; `None` when `[score_display]` is invalid.
    pub displays: Option<DisplayAssets>,
    /// Collider outlines for the optional debug overlay.
    pub debug_lines: Vec<DebugLine>,
    /// Non-fatal problems (missing images, invalid display settings, an
    /// unusable `meta.pitch_deg`).
    pub warnings: Vec<String>,
    /// The table's `meta.pitch_deg` (degrees): the playfield pitch the
    /// renderer's table → room transform uses (REQ-VIEW-001). A value that
    /// is not finite or outside `-45..=45` is replaced by 6.5 (the
    /// `meta.pitch_deg` default) by [`TableVisuals::of`], with a warning,
    /// and clamped the same way by [`TableRenderer`].
    pub pitch_deg: f32,
    /// The table's lamps that light the scene (REQ-VIS-004), in lamp-index
    /// order: one per `[[lamps]]` entry with an explicit `position` or with
    /// lamp-tagged meshes (see [`LampSource`]).
    pub lamp_sources: Vec<LampSource>,
}

/// A table lamp that casts light into the scene (SPEC §7.4 REQ-VIS-004):
/// where it is and what it looks like at full level. Table frame, SI; the
/// [`TableRenderer`] turns it into a room-frame point light whose level
/// follows the lamp's warm-up.
#[derive(Clone, Debug, PartialEq)]
pub struct LampSource {
    /// The lamp (`LampId` index into `FrameStateSnapshot::lamps`).
    pub lamp: usize,
    /// Insert, GI string or flasher (sets the light's intensity and reach).
    pub kind: LampKind,
    /// Position (table frame, m): the lamp's `[[lamps]] position` (mm,
    /// playfield coordinates) in metres, or the centroid of its lamp-tagged
    /// meshes raised by
    /// [`LAMP_INSERT_LIFT_M`](super::LAMP_INSERT_LIFT_M).
    pub position: [f32; 3],
    /// Colour (linear RGB) from the lamp's `color` (`#rrggbb`, sRGB);
    /// white for inserts and GI, a cool white for flashers by default.
    pub color: [f32; 3],
    /// A flasher's light reach (m) from its `radius`; `None` for other
    /// kinds or without a usable radius (the default reach applies).
    pub radius_m: Option<f32>,
    /// A filament bulb with warm-up (`response = "incandescent"`); `false`
    /// is an LED.
    pub incandescent: bool,
}

/// The [`LampSource`]s of `defs` (REQ-VIS-004), in lamp-index order:
/// `index` maps a lamp id to its `LampId` index; `meshes` are the table
/// meshes (their `lamp` tags and `model`s). Problems (a malformed colour,
/// an unusable position or radius) push one warning each onto `warnings`
/// and fall back to the default; never panics.
fn lamp_sources(
    defs: &[LampDef],
    index: impl Fn(&str) -> Option<usize>,
    meshes: &[VisualMesh],
    warnings: &mut Vec<String>,
) -> Vec<LampSource> {
    let mut out = Vec::new();
    for def in defs {
        let Some(lamp) = index(&def.id) else {
            continue;
        };
        let explicit = def.position.map(pin_core::units::mm3_to_m).and_then(|p| {
            if lamp_position_is_valid(p) {
                Some(p)
            } else {
                warnings.push(format!(
                    "lamp {}: position {:?} mm is not a finite playfield position; \
                     it is not used",
                    def.id,
                    def.position.unwrap_or_default()
                ));
                None
            }
        });
        let Some(position) = explicit.or_else(|| lamp_centroid(lamp, meshes)) else {
            continue;
        };
        let color = match def.color.as_deref() {
            None => lamp_default_color(def.kind),
            Some(text) => lamp_parse_color(text).unwrap_or_else(|| {
                warnings.push(format!(
                    "lamp {}: color {text:?} is not #rrggbb; the default colour is used",
                    def.id
                ));
                lamp_default_color(def.kind)
            }),
        };
        let radius_m = match (def.kind, def.radius) {
            (LampKind::Flasher, Some(mm)) => {
                let r = pin_core::units::mm_to_m(mm);
                if lamp_radius_is_valid(r) {
                    Some(r)
                } else {
                    warnings.push(format!(
                        "lamp {}: radius {mm} mm is not a usable flasher reach; \
                         the default reach is used",
                        def.id
                    ));
                    None
                }
            }
            _ => None,
        };
        out.push(LampSource {
            lamp,
            kind: def.kind,
            position,
            color,
            radius_m,
            incandescent: def.response == LampResponse::Incandescent,
        });
    }
    out.sort_by_key(|s| s.lamp);
    out
}

/// The centroid (table frame, m) of every finite vertex of the meshes
/// tagged with `lamp`, raised by [`LAMP_INSERT_LIFT_M`]; `None` without
/// such a vertex or when the result is not a usable position.
fn lamp_centroid(lamp: usize, meshes: &[VisualMesh]) -> Option<[f32; 3]> {
    let mut sum = [0.0f64; 3];
    let mut n = 0u64;
    for m in meshes.iter().filter(|m| m.lamp == Some(lamp)) {
        for &p in &m.positions {
            let w = transform(&m.model, p);
            if w.iter().all(|c| c.is_finite()) {
                for k in 0..3 {
                    sum[k] += f64::from(w[k]);
                }
                n += 1;
            }
        }
    }
    if n == 0 {
        return None;
    }
    let c = sum.map(|v| (v / n as f64) as f32);
    let p = [c[0], c[1], c[2] + LAMP_INSERT_LIFT_M];
    lamp_position_is_valid(p).then_some(p)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-12 && l.is_finite() {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Area-weighted vertex normals of a triangle list (`+z` for vertices of
/// degenerate triangles only).
pub fn vertex_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut acc = vec![[0.0f32; 3]; positions.len()];
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| i as usize);
        if a >= positions.len() || b >= positions.len() || c >= positions.len() {
            continue;
        }
        let n = cross(
            sub(positions[b], positions[a]),
            sub(positions[c], positions[a]),
        );
        for i in [a, b, c] {
            for k in 0..3 {
                acc[i][k] += n[k];
            }
        }
    }
    acc.into_iter().map(normalize).collect()
}

/// Most collider outline lines kept for the debug overlay.
pub const MAX_OVERLAY_TABLE_LINES: usize = 8192;

impl TableVisuals {
    /// Builds the visuals of `checked` (meshes from its glTF, displays from
    /// its snapshot).
    pub fn of(checked: &ValidatedTable) -> TableVisuals {
        let scene = &checked.scene;
        let table = &checked.table;
        let mut warnings = Vec::new();
        let lamp_of = |name: &str| {
            table
                .ids
                .entries(IdKind::Lamp)
                .iter()
                .find(|(n, _)| n == name)
        };
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        let mut meshes = Vec::new();
        for m in &scene.meshes {
            if m.positions.is_empty() || m.indices.len() < 3 {
                continue;
            }
            for &p in &m.positions {
                let w = transform(&m.transform, p);
                for k in 0..3 {
                    if w[k].is_finite() {
                        min[k] = min[k].min(w[k]);
                        max[k] = max[k].max(w[k]);
                    }
                }
            }
            let mat = m.material.and_then(|i| scene.materials.get(i));
            let kind = match mat {
                Some(g) => render_kind(&g.name, m.extras.lamp.is_some()),
                None => MaterialKind::PlayfieldWood,
            };
            let material = match mat {
                Some(g) => MaterialParams::from_gltf_factors(
                    kind,
                    g.base_color,
                    Some(g.metallic),
                    Some(g.roughness),
                    g.emissive,
                ),
                None => kind.params(),
            };
            let normals = if m.normals.len() == m.positions.len() {
                m.normals.clone()
            } else {
                vertex_normals(&m.positions, &m.indices)
            };
            let lamp = m
                .extras
                .lamp
                .as_deref()
                .and_then(lamp_of)
                .map(|&(_, i)| usize::from(i));
            let double_sided = mat.is_some_and(|g| g.double_sided);
            meshes.push(VisualMesh {
                name: m.name.clone(),
                positions: m.positions.clone(),
                normals,
                indices: m.indices.clone(),
                model: m.transform,
                material,
                transparent: kind.is_transparent(),
                lamp,
                double_sided,
            });
        }
        for f in &table.flippers {
            let p = f.base_position_mm.map(|v| v * 1.0e-3);
            for k in 0..3 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
        if min[0] > max[0] {
            min = [0.0; 3];
            max = [0.52, 1.07, 0.0];
        }
        let raw_pitch = table.manifest.meta.pitch_deg;
        let pitch_deg = if pitch_deg_is_valid(raw_pitch) {
            raw_pitch
        } else {
            warnings.push(format!(
                "meta.pitch_deg {raw_pitch} is not a finite angle in -45..=45 degrees; \
                 the renderer uses {DEFAULT_PITCH_DEG}"
            ));
            DEFAULT_PITCH_DEG
        };
        let displays = match ScoreDisplayConfig::from_manifest(&table.backglass.score_display) {
            Ok(score) => {
                let snap = &checked.snapshot;
                let scenes = match SceneLibrary::load(&table.manifest.scenes, |f| {
                    snap.read(f).map_err(|e| e.to_string())
                }) {
                    Ok(l) => l,
                    Err(e) => {
                        warnings.push(format!("display scenes: {e}"));
                        SceneLibrary::new()
                    }
                };
                let scene_images = load_scene_images(
                    &scenes,
                    table.manifest.scenes.len(),
                    |f| snap.read(f).map_err(|e| e.to_string()),
                    &mut warnings,
                );
                let backglass = BackglassDesc::from_manifest(
                    &table.backglass,
                    |name| {
                        let id = lamp_of(name)?.1;
                        let kind = table
                            .manifest
                            .lamps
                            .iter()
                            .find(|l| l.id == name)
                            .map_or(LampKind::Insert, |l| l.kind);
                        Some((LampId(id), kind))
                    },
                    |f| {
                        snap.read(f)
                            .map_err(|e| e.to_string())
                            .and_then(|b| decode_image(&b))
                    },
                );
                let backglass = match backglass {
                    Ok(b) => Some(b),
                    Err(e) => {
                        warnings.push(format!("backglass: {e}"));
                        None
                    }
                };
                Some(DisplayAssets {
                    score,
                    scenes,
                    scene_images,
                    backglass,
                })
            }
            Err(e) => {
                warnings.push(format!("score display: {e}"));
                None
            }
        };
        let lamp_sources = lamp_sources(
            &table.manifest.lamps,
            |name| lamp_of(name).map(|&(_, i)| usize::from(i)),
            &meshes,
            &mut warnings,
        );
        TableVisuals {
            lamp_sources,
            meshes,
            flippers: FlipperOutline::of(table),
            bounds: (min, max),
            displays,
            debug_lines: table_lines(scene, MAX_OVERLAY_TABLE_LINES),
            warnings,
            pitch_deg,
        }
    }

    /// The playfield rectangle `(min_xy, max_xy)` in plan view.
    pub fn plan_bounds(&self) -> ([f32; 2], [f32; 2]) {
        let (a, b) = self.bounds;
        ([a[0], a[1]], [b[0], b[1]])
    }
}

/// Options of a [`TableRenderer`] (default: post defaults, overlay off).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct TableRenderOptions {
    /// 5.2 post settings (MSAA, bloom, tone map).
    pub post: PostConfig,
    /// Draw the 1.4 debug lines (collider outlines, balls, flippers) over
    /// the PBR image. Default off.
    pub debug_overlay: bool,
    /// Draw the profiler HUD ([`HudOverlay`]) over the playfield, with the
    /// lines given to [`TableRenderer::set_hud_lines`] (`pin_app
    /// --profiler-hud`). Default off: no HUD is built and frames are
    /// unchanged.
    pub profiler_hud: bool,
}

/// Edge length of the square room floor (m), centred under the table.
pub const ROOM_FLOOR_SIZE_M: f32 = 12.0;

/// Distance of the back wall behind the playfield's back edge (room y, m).
pub const ROOM_WALL_GAP_M: f32 = 1.5;

/// Height of the back wall (m); it is as wide as the floor.
pub const ROOM_WALL_HEIGHT_M: f32 = 4.0;

/// The static meshes of the room (room frame, REQ-VIEW-004).
#[derive(Clone, Debug, PartialEq)]
pub struct RoomGeometry {
    /// The floor: a [`ROOM_FLOOR_SIZE_M`] square at z = 0 centred under
    /// the playfield, normal +z.
    pub floor: MeshGeometry,
    /// The back wall: a vertical quad [`ROOM_WALL_GAP_M`] behind the
    /// playfield's back edge, from the floor up to [`ROOM_WALL_HEIGHT_M`],
    /// as wide as the floor, normal −y (toward the player).
    pub wall: MeshGeometry,
}

/// A quad `c[0..4]` (counter-clockwise seen from the side `normal` points
/// to) as two triangles.
fn quad(c: [[f32; 3]; 4], normal: [f32; 3]) -> MeshGeometry {
    MeshGeometry {
        positions: c.to_vec(),
        normals: vec![normal; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
    }
}

/// The room around a playfield of table-frame `bounds` placed by
/// `room_from_table` (REQ-VIEW-004): the floor centred under the
/// playfield's centre and the back wall behind its back edge.
pub fn room_geometry(room_from_table: &Mat4, bounds: ([f32; 3], [f32; 3])) -> RoomGeometry {
    let (min, max) = bounds;
    let cx = 0.5 * (min[0] + max[0]);
    let centre = transform_point(room_from_table, [cx, 0.5 * (min[1] + max[1]), 0.0]);
    let back = transform_point(room_from_table, [cx, max[1], 0.0]);
    let h = 0.5 * ROOM_FLOOR_SIZE_M;
    let (x0, x1) = (centre[0] - h, centre[0] + h);
    let (y0, y1) = (centre[1] - h, centre[1] + h);
    let floor = quad(
        [[x0, y0, 0.0], [x1, y0, 0.0], [x1, y1, 0.0], [x0, y1, 0.0]],
        [0.0, 0.0, 1.0],
    );
    let yw = back[1] + ROOM_WALL_GAP_M;
    let zt = ROOM_WALL_HEIGHT_M;
    let wall = quad(
        [[x0, yw, 0.0], [x1, yw, 0.0], [x1, yw, zt], [x0, yw, zt]],
        [0.0, -1.0, 0.0],
    );
    RoomGeometry { floor, wall }
}

/// Draws a table frame into any colour target (see the [module
/// docs](super)).
pub struct TableRenderer {
    format: wgpu::TextureFormat,
    layer_format: wgpu::TextureFormat,
    size: (u32, u32),
    pbr: PbrRenderer,
    post: PostChain,
    /// The camera as set (room frame).
    room_camera: PbrCamera,
    /// `room_camera` expressed in the table frame.
    camera: PbrCamera,
    /// Whether [`set_camera`](Self::set_camera) replaced the default.
    camera_set: bool,
    room_from_table: Mat4,
    plan: ([f32; 2], [f32; 2]),
    /// Room-frame lights: the table's key lights and the room's key light.
    lights: Vec<PointLight>,
    /// The table's lamps as lights with their warm-up (REQ-VIS-004); its
    /// light list (the key lights then the lit lamps) is the frame's.
    lamps: LampLighting,
    /// The balls' reflection probes (`None` if they could not be created:
    /// then `environment` only).
    probes: Option<OctahedralProbes>,
    /// The probe-less reflection source (frames without prepared probes).
    environment: EnvironmentReflections,
    /// The frame's reflective balls (room frame; reused buffer).
    balls: Vec<ReflectiveBall>,
    /// `(tick, ball count)` of the snapshot the probes were last prepared
    /// for by [`prepare_reflections`](Self::prepare_reflections), until the
    /// next playfield frame consumes it.
    prepared: Option<(u64, usize)>,
    /// Room-frame table draws (`model` already composed with
    /// `room_from_table`).
    table_draws: Vec<(DrawItem, Option<usize>)>,
    /// The floor and back wall (room frame).
    room_draws: Vec<DrawItem>,
    ball_mesh: MeshId,
    bat_mesh: MeshId,
    flippers: Vec<FlipperOutline>,
    draws: Vec<DrawItem>,
    motion: Vec<MotionBall>,
    displays: DisplaySet,
    score: Option<ScoreDisplayModel>,
    overlay: Option<(DebugRenderer, DebugLines, Vec<DebugLine>, Camera)>,
    hud: Option<HudOverlay>,
    display_commands: u64,
}

impl TableRenderer {
    /// Uploads `visuals` for `width`×`height` targets of `format` (8-bit
    /// RGBA / BGRA, sRGB or not); the displays are drawn in `format` too.
    ///
    /// # Errors
    /// Invalid sizes, formats or meshes ([`GpuError`]).
    pub fn new(
        ctx: &GpuContext,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        visuals: &TableVisuals,
        opts: TableRenderOptions,
    ) -> Result<TableRenderer, GpuError> {
        TableRenderer::with_layer_format(ctx, format, format, size, visuals, opts)
    }

    /// Like [`new`](Self::new), but the display renderers (score display,
    /// backglass) are built for `layer_format`
    /// ([`LayerTarget::layer_format`]: the non-sRGB twin of an `*Srgb`
    /// target, issue #10) while the post chain and the debug overlay stay
    /// on `format`. Draw such a renderer with
    /// [`encode_composited`](Self::encode_composited).
    ///
    /// # Errors
    /// Invalid sizes, formats or meshes ([`GpuError`]); a `layer_format`
    /// that is neither `format` nor (for an `*Srgb` `format`) its non-sRGB
    /// twin (an `*Srgb` layer on a non-sRGB target would blend in linear
    /// space and copy the bytes back unchanged).
    pub fn with_layer_format(
        ctx: &GpuContext,
        format: wgpu::TextureFormat,
        layer_format: wgpu::TextureFormat,
        (width, height): (u32, u32),
        visuals: &TableVisuals,
        opts: TableRenderOptions,
    ) -> Result<TableRenderer, GpuError> {
        if !layer_format_allowed(format, layer_format) {
            return Err(GpuError::InvalidArgument(format!(
                "display layer format {layer_format:?} is not allowed for target {format:?} \
                 (equal formats, or an *Srgb target with its non-sRGB twin)"
            )));
        }
        let mut pbr = PbrRenderer::new(ctx, width, height)?;
        pbr.set_msaa_samples(opts.post.aa.samples())?;
        let mut post = PostChain::new(ctx, width, height, format)?;
        post.set_config(opts.post);
        let plan = visuals.plan_bounds();
        let room_from_table = room_from_plan(sanitize_pitch_deg(visuals.pitch_deg), plan);
        let mut table_draws = Vec::with_capacity(visuals.meshes.len());
        for m in &visuals.meshes {
            let id = pbr.upload_mesh_data(&m.positions, &m.normals, &m.indices)?;
            table_draws.push((
                DrawItem {
                    mesh: id,
                    model: mul(&room_from_table, &m.model),
                    material: m.material,
                    transparent: m.transparent,
                    emission: 0.0,
                    double_sided: m.double_sided,
                },
                m.lamp,
            ));
        }
        let ball_mesh = pbr.upload_mesh(&MeshGeometry::uv_sphere(1.0, 24, 12))?;
        let bat_mesh = pbr.upload_mesh(&unit_box())?;
        let room = room_geometry(&room_from_table, visuals.bounds);
        let mut room_draws = Vec::with_capacity(2);
        for g in [&room.floor, &room.wall] {
            room_draws.push(DrawItem {
                mesh: pbr.upload_mesh(g)?,
                model: IDENTITY,
                material: room_material(),
                transparent: false,
                emission: 0.0,
                double_sided: true,
            });
        }
        let room_camera = default_room_camera(
            plan.0,
            plan.1,
            width as f32 / height.max(1) as f32,
            &room_from_table,
        );
        let mut lights: Vec<PointLight> = key_lights(visuals.bounds.0, visuals.bounds.1)
            .into_iter()
            .map(|mut l| {
                l.position = transform_point(&room_from_table, l.position);
                l
            })
            .collect();
        lights.push(room_key_light());
        let lamps = LampLighting::new(&visuals.lamp_sources, &room_from_table);
        let probes = match OctahedralProbes::new(ctx, &pbr, ProbeConfig::default()) {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!(
                    "pin_app: ball reflection probes unavailable ({e}); balls reflect the environment only"
                );
                None
            }
        };
        let environment = EnvironmentReflections::new(ctx, &pbr);
        let mut displays = DisplaySet::default();
        let mut score = None;
        if let Some(d) = &visuals.displays {
            displays.score = Some(ScoreRenderer::new(ctx, layer_format, d.score));
            if let Some(b) = &d.backglass {
                displays.backglass = Some(BackglassRenderer::new(ctx, layer_format, b)?);
            }
            let mut model = ScoreDisplayModel::new(d.score, d.scenes.clone());
            for (file, img) in &d.scene_images {
                model.images_mut().insert(file, img.clone());
                if let Some(ScoreRenderer::Lcd(lcd)) = &mut displays.score
                    && let Err(e) = lcd.set_image(ctx, file, img)
                {
                    eprintln!("pin_app: LCD scene image {file}: {e}");
                }
            }
            score = Some(model);
        }
        let overlay = opts.debug_overlay.then(|| {
            (
                DebugRenderer::new(ctx.device(), format),
                DebugLines::new(4096 + visuals.debug_lines.len() + visuals.flippers.len()),
                visuals.debug_lines.clone(),
                overlay_camera(&room_camera, &room_from_table),
            )
        });
        let hud = opts
            .profiler_hud
            .then(|| HudOverlay::new(ctx.device(), format));
        Ok(TableRenderer {
            format,
            layer_format,
            size: (width, height),
            camera: table_frame_camera(&room_camera, &room_from_table),
            room_camera,
            camera_set: false,
            room_from_table,
            pbr,
            post,
            plan,
            lights,
            lamps,
            probes,
            environment,
            balls: Vec::with_capacity(pin_core::snapshot::MAX_BALLS),
            prepared: None,
            table_draws,
            room_draws,
            ball_mesh,
            bat_mesh,
            flippers: visuals.flippers.clone(),
            draws: Vec::new(),
            motion: Vec::new(),
            displays,
            score,
            overlay,
            hud,
            display_commands: 0,
        })
    }

    /// Target format (post chain, debug overlay).
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// The format the display renderers are built for (equal to
    /// [`format`](Self::format) unless built by
    /// [`with_layer_format`](Self::with_layer_format)).
    pub fn layer_format(&self) -> wgpu::TextureFormat {
        self.layer_format
    }

    /// Target size.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The camera of the playfield view expressed in the **table** frame:
    /// [`room_camera`](Self::room_camera) with `view = room_camera.view ·
    /// room_from_table`, the eye mapped back into the table frame, every
    /// other field equal. Project a table-frame point (a snapshot position)
    /// through it to find its pixel. With the default camera this is
    /// [`table_camera`](super::table_camera) for the target's aspect
    /// (within float rounding).
    pub fn camera(&self) -> &PbrCamera {
        &self.camera
    }

    /// The camera of the playfield view in the **room** frame (the PBR
    /// world), as given to [`set_camera`](Self::set_camera); before any
    /// `set_camera`, the default: [`table_camera`](super::table_camera)
    /// with its eye, target and up mapped into the room (REQ-VIEW-001).
    pub fn room_camera(&self) -> &PbrCamera {
        &self.room_camera
    }

    /// Replaces the playfield camera with `camera`, a **room**-frame camera
    /// (x to the player's right, y toward the back wall, z up, floor at
    /// z = 0; see [`room_from_table`](Self::room_from_table)). It takes
    /// effect on the next frame and also drives the debug overlay;
    /// [`camera`](Self::camera) returns it in the table frame. From now on
    /// [`resize`](Self::resize) keeps it as set (re-set it for a new
    /// aspect).
    pub fn set_camera(&mut self, camera: PbrCamera) {
        self.camera_set = true;
        self.room_camera = camera;
        self.update_cameras();
    }

    /// The rigid table → room transform (column-major `m[col][row]`): a
    /// rotation about +x by the table's pitch (`meta.pitch_deg`,
    /// sanitised), then the translation that puts the centre of the
    /// playfield's front edge at `(0, 0, 0.80)` m (REQ-VIEW-001).
    pub fn room_from_table(&self) -> [[f32; 4]; 4] {
        self.room_from_table
    }

    /// Recomputes the table-frame camera and the overlay camera from
    /// `room_camera`.
    fn update_cameras(&mut self) {
        self.camera = table_frame_camera(&self.room_camera, &self.room_from_table);
        if let Some((_, _, _, cam)) = &mut self.overlay {
            *cam = overlay_camera(&self.room_camera, &self.room_from_table);
        }
    }

    /// Resizes the targets (no-op when unchanged). The default camera is
    /// recomputed for the new aspect; a camera given to
    /// [`set_camera`](Self::set_camera) is kept as set (the caller re-sets
    /// it for the new aspect).
    ///
    /// # Errors
    /// A zero or oversized size.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), GpuError> {
        if (width, height) == self.size {
            return Ok(());
        }
        self.pbr.resize(width, height)?;
        self.post.resize(width, height)?;
        self.size = (width, height);
        if !self.camera_set {
            self.room_camera = default_room_camera(
                self.plan.0,
                self.plan.1,
                width as f32 / height.max(1) as f32,
                &self.room_from_table,
            );
            self.update_cameras();
        }
        if let Some(s) = &mut self.displays.score {
            s.mark_dirty();
        }
        if let Some(b) = &mut self.displays.backglass {
            b.mark_dirty();
        }
        Ok(())
    }

    /// Applies one display command from the sim (`now_ms`: the simulated
    /// time of the frame, the snapshot tick).
    pub fn apply_display_command(&mut self, cmd: DisplayCommand, now_ms: u64) {
        self.display_commands += 1;
        let Some(model) = &mut self.score else {
            return;
        };
        match cmd {
            DisplayCommand::Scene(id) => model.scenes_mut().show(id, now_ms),
            DisplayCommand::Score { player, score } => {
                let p = usize::from(player);
                let s = model.scores_mut();
                if p < s.scores.len() {
                    s.scores[p] = score;
                    s.players = s.players.max(player + 1);
                }
            }
        }
    }

    /// Shows `lines` in the profiler HUD from the next playfield frame
    /// (ignored without [`TableRenderOptions::profiler_hud`]).
    pub fn set_hud_lines(&mut self, lines: &[String]) {
        if let Some(h) = &mut self.hud {
            h.set_lines(lines);
        }
    }

    /// The profiler HUD (`Some` with [`TableRenderOptions::profiler_hud`]).
    pub fn hud(&self) -> Option<&HudOverlay> {
        self.hud.as_ref()
    }

    /// Paints the profiler HUD over a playfield frame (`view`, this
    /// renderer's format), last, over the displays.
    fn encode_hud(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        playfield: bool,
    ) {
        if playfield && let Some(h) = &mut self.hud {
            h.paint(queue, encoder, view, self.size);
        }
    }

    /// Display commands applied so far.
    pub fn display_commands(&self) -> u64 {
        self.display_commands
    }

    /// The score display model (scores, the active scene).
    pub fn score_model(&self) -> Option<&ScoreDisplayModel> {
        self.score.as_ref()
    }

    /// Whether the table has a backglass / score display renderer.
    pub fn has_displays(&self) -> (bool, bool) {
        (
            self.displays.backglass.is_some(),
            self.displays.score.is_some(),
        )
    }

    /// Records one frame of `snap` into `view` (this renderer's format,
    /// [`size`](Self::size) pixels): if `playfield`, the PBR table through
    /// the post chain over the whole target (and the debug overlay when
    /// enabled), then every display of `routes` on `window` into its pixel
    /// viewport, then (if `playfield`) the profiler HUD when enabled.
    /// Returns the displays drawn. The displays are drawn through
    /// `view` too, so this is for a renderer whose
    /// [`layer_format`](Self::layer_format) equals its
    /// [`format`](Self::format); otherwise use
    /// [`encode_composited`](Self::encode_composited).
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        playfield: bool,
        window: usize,
        routes: &[DisplayRoute],
        snap: &FrameStateSnapshot,
    ) -> usize {
        if playfield {
            self.encode_playfield(queue, encoder, view, snap);
        }
        let drawn = self.encode_displays(queue, encoder, view, window, routes, snap);
        self.encode_hud(queue, encoder, view, playfield);
        drawn
    }

    /// Records one frame of `snap` into `frame` (a texture of this
    /// renderer's [`format`](Self::format) whose default view is `view`,
    /// created with `layers`' target's view formats and extra usages): if
    /// `playfield`, the PBR table through the post chain and the debug
    /// overlay into `view`; then every display of `routes` on `window`
    /// into the view [`LayerCompositor::begin`] returns (`view` itself
    /// when it returns `None`, the [`LayerTarget::Direct`] path), and
    /// [`LayerCompositor::end`]. With [`LayerTarget::TwinView`] or
    /// [`LayerTarget::Intermediate`] the display layers blend in
    /// display-encoded space, on an `*Srgb` target too (issue #10). With
    /// [`LayerTarget::Direct`] on a non-sRGB target they blend in
    /// display-encoded space likewise; on an `*Srgb` target (the last
    /// resort when neither a twin view nor copy usages are available) the
    /// display shaders encode their output and fixed-function blending
    /// happens in linear space. Last, if `playfield`, the profiler HUD
    /// when enabled ([`TableRenderOptions::profiler_hud`]) into `view`. On
    /// the direct path this is exactly [`encode`](Self::encode). Returns
    /// the displays drawn.
    ///
    /// # Panics
    /// If `layers`' target formats are not this renderer's
    /// ([`compositor_matches`]): a wiring error, never a runtime condition.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_composited(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::Texture,
        view: &wgpu::TextureView,
        layers: &mut LayerCompositor,
        playfield: bool,
        window: usize,
        routes: &[DisplayRoute],
        snap: &FrameStateSnapshot,
    ) -> usize {
        assert!(
            compositor_matches(self.format, self.layer_format, layers.target()),
            "encode_composited: compositor {:?} does not match the renderer (target {:?}, \
             display layer format {:?})",
            layers.target(),
            self.format,
            self.layer_format
        );
        if playfield {
            self.encode_playfield(queue, encoder, view, snap);
        }
        // No display on this window: nothing to composite (an intermediate
        // target would otherwise copy the frame out and back for nothing).
        if !routes.iter().any(|r| r.window == window) {
            let drawn = self.encode_displays(queue, encoder, view, window, routes, snap);
            self.encode_hud(queue, encoder, view, playfield);
            return drawn;
        }
        let layer_view = layers.begin(device, encoder, frame);
        let drawn = self.encode_displays(
            queue,
            encoder,
            layer_view.as_ref().unwrap_or(view),
            window,
            routes,
            snap,
        );
        layers.end(encoder, frame);
        self.encode_hud(queue, encoder, view, playfield);
        drawn
    }

    /// Builds the frame of `snap` into the renderer's buffers: advances the
    /// lamp warm-up, rebuilds the light list (key lights, then the lit
    /// lamps, REQ-VIS-004), the draws (table draws with their lamp-tagged
    /// emission at the warmed-up level, the room, balls, flippers), the
    /// motion-blur balls and the reflective balls (room frame).
    fn build_frame(&mut self, snap: &FrameStateSnapshot) {
        self.lamps.update(snap);
        self.lamps.build(&self.lights, snap.gi);
        self.draws.clear();
        for (d, lamp) in &self.table_draws {
            let mut d = *d;
            if let Some(l) = lamp {
                d.emission = self.lamps.level(*l);
            }
            self.draws.push(d);
        }
        self.draws.extend_from_slice(&self.room_draws);
        self.motion.clear();
        self.balls.clear();
        let m = self.room_from_table;
        for b in snap.balls() {
            let r = default_ball_radius(b.profile);
            self.balls.push(ReflectiveBall {
                position: transform_point(&m, b.position_m),
                radius: r,
                draw: self.draws.len(),
            });
            self.draws.push(DrawItem::new(
                self.ball_mesh,
                mul(&m, &ball_model(b.position_m, r)),
                ball_material(b.profile),
            ));
            // Motion blur projects through the room camera: room position
            // and velocity.
            let mut mb = MotionBall::from_state(b, r);
            mb.position = transform_point(&m, mb.position);
            mb.velocity = transform_dir(&m, mb.velocity);
            self.motion.push(mb);
        }
        for st in snap.flippers() {
            if let Some(f) = self.flippers.get(usize::from(st.id.0)) {
                self.draws.push(DrawItem::new(
                    self.bat_mesh,
                    mul(&m, &flipper_model(f, st.angle_rad)),
                    MaterialKind::CeramicPearl,
                ));
            }
        }
    }

    /// Brings the balls' reflection probes up to date for `snap` (REQ-VIS-004:
    /// the ball reflects the room, the lit inserts and the key lights):
    /// builds the frame and captures up to
    /// [`PROBE_BUDGET`](pin_render::reflections::PROBE_BUDGET) probes,
    /// submitting that GPU work on `ctx`'s queue. The next playfield frame
    /// of the same snapshot ([`encode`](Self::encode),
    /// [`encode_composited`](Self::encode_composited)) then binds the
    /// probes; a playfield frame without it binds the environment only.
    /// [`render_to_image`](Self::render_to_image) calls it itself. Without
    /// probes (they could not be created) this only builds the frame.
    ///
    /// # Errors
    /// A probe capture failure ([`GpuError`]); the next frame then binds
    /// the environment only.
    pub fn prepare_reflections(
        &mut self,
        ctx: &GpuContext,
        snap: &FrameStateSnapshot,
    ) -> Result<(), GpuError> {
        self.prepared = None;
        self.build_frame(snap);
        let Some(probes) = &mut self.probes else {
            return Ok(());
        };
        let frame = scene_frame(&self.room_camera, self.lamps.lights(), &self.draws, snap.gi);
        probes.prepare(ctx, &mut self.pbr, &frame, &self.balls)?;
        self.prepared = Some((snap.tick, self.balls.len()));
        Ok(())
    }

    /// The name of the reflection source the next prepared frame binds:
    /// `"octahedral-probes"`, or `"environment"` when the probes could not
    /// be created.
    pub fn reflection_source(&self) -> &'static str {
        match &self.probes {
            Some(p) => p.name(),
            None => self.environment.name(),
        }
    }

    /// Budget counters of the reflection source (the probes, else the
    /// environment).
    pub fn reflection_stats(&self) -> ProbeStats {
        match &self.probes {
            Some(p) => p.stats(),
            None => self.environment.stats(),
        }
    }

    /// The probe slot ball `ball` (index into the snapshot's balls) samples
    /// after the last [`prepare_reflections`](Self::prepare_reflections):
    /// its own or the nearest captured one; `None` without probes or before
    /// any capture.
    pub fn probe_slot(&self, ball: usize) -> Option<usize> {
        self.probes
            .as_ref()
            .and_then(|p| p.scheduler().probe_for_ball(ball))
    }

    /// The room-frame lights of the last built frame: the key lights, then
    /// the table's lit lamps at their warmed-up level (REQ-VIS-004).
    pub fn frame_lights(&self) -> &[PointLight] {
        self.lamps.lights()
    }

    /// Lights of the last built frame dropped past
    /// [`MAX_LIGHTS`](pin_render::pbr::MAX_LIGHTS).
    pub fn frame_lights_rejected(&self) -> u64 {
        self.lamps.rejected()
    }

    /// The warmed-up level (`0..=1`) of lamp `lamp` as of the last built
    /// frame (what its lamp-tagged meshes emit and its light casts).
    pub fn lamp_level(&self, lamp: usize) -> f32 {
        self.lamps.level(lamp)
    }

    /// The playfield part of [`encode`](Self::encode): PBR table, post
    /// chain and the optional debug overlay into `view` (this renderer's
    /// [`format`](Self::format)). The balls sample their probes when
    /// [`prepare_reflections`](Self::prepare_reflections) ran for this
    /// snapshot, the environment otherwise.
    fn encode_playfield(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        snap: &FrameStateSnapshot,
    ) {
        let prepared = self.prepared.take();
        self.build_frame(snap);
        let frame = scene_frame(&self.room_camera, self.lamps.lights(), &self.draws, snap.gi);
        let binding = match &self.probes {
            Some(p) if prepared == Some((snap.tick, self.balls.len())) => p.binding(),
            _ => self.environment.binding(),
        };
        self.pbr.encode_reflected(encoder, &frame, Some(&binding));
        let pf = PostFrame {
            camera: &self.room_camera,
            balls: &self.motion,
        };
        self.post.encode(encoder, self.pbr.hdr_view(), &pf, view);
        if let Some((r, lines, table, cam)) = &mut self.overlay {
            lines.clear();
            for l in table.iter() {
                lines.push(*l);
            }
            for st in snap.flippers() {
                if let Some(f) = self.flippers.get(usize::from(st.id.0)) {
                    lines.push(f.line(st.angle_rad, FLIPPER_LINE_COLOR));
                }
            }
            snapshot_lines(snap, &default_ball_radius, lines);
            r.draw(encoder, queue, view, cam, lines);
        }
    }

    /// The display part of [`encode`](Self::encode): every display of
    /// `routes` on `window` into `layer_view` (a view of this renderer's
    /// [`layer_format`](Self::layer_format)). Returns the displays drawn.
    fn encode_displays(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        layer_view: &wgpu::TextureView,
        window: usize,
        routes: &[DisplayRoute],
        snap: &FrameStateSnapshot,
    ) -> usize {
        if let (Some(model), Some(sr)) = (&self.score, &mut self.displays.score) {
            let content = model.compose(snap.tick);
            sr.update(queue, &content);
        }
        self.displays
            .encode_window(window, routes, encoder, layer_view, self.size, &snap.lamps)
    }

    /// Renders one frame of `snap` offscreen (playfield + the displays of
    /// `routes` on window 0) and reads it back: RGBA8 (the stored bytes),
    /// row 0 at the top. The displays go through
    /// [`encode_composited`](Self::encode_composited) with
    /// [`offscreen_layer_target`]: when the layer format differs from the
    /// target format, a twin-format scratch texture
    /// ([`LayerTarget::Intermediate`]).
    ///
    /// # Errors
    /// Readback failures.
    pub fn render_to_image(
        &mut self,
        ctx: &GpuContext,
        routes: &[DisplayRoute],
        snap: &FrameStateSnapshot,
    ) -> Result<RgbaImage, GpuError> {
        let (w, h) = self.size;
        let layers = offscreen_layer_target(self.format, self.layer_format);
        let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("table frame"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | layers.extra_usages(),
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("table frame"),
            });
        if let Err(e) = self.prepare_reflections(ctx, snap) {
            eprintln!("pin_app: ball reflection probes: {e}");
        }
        let mut comp = LayerCompositor::new(layers);
        self.encode_composited(
            ctx.device(),
            ctx.queue(),
            &mut enc,
            &tex,
            &view,
            &mut comp,
            true,
            0,
            routes,
            snap,
        );
        ctx.queue().submit([enc.finish()]);
        read_rgba8(ctx, &tex, self.format)
    }
}

/// The PBR frame of the room scene: `camera`, `lights`, `draws`, the
/// room's environment and background, the snapshot's GI tint.
fn scene_frame<'a>(
    camera: &'a PbrCamera,
    lights: &'a [PointLight],
    draws: &'a [DrawItem],
    gi: [f32; 4],
) -> FrameDesc<'a> {
    let mut frame = FrameDesc::new(camera, lights, draws);
    frame.environment = ROOM_ENVIRONMENT;
    frame.clear = ROOM_CLEAR;
    frame.gi = gi;
    frame
}

/// Reads an 8-bit RGBA / BGRA texture back as RGBA (bounded wait).
fn read_rgba8(
    ctx: &GpuContext,
    tex: &wgpu::Texture,
    format: wgpu::TextureFormat,
) -> Result<RgbaImage, GpuError> {
    let device = ctx.device();
    let (w, h) = (tex.width(), tex.height());
    let row = w as usize * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    let padded = row.div_ceil(align) * align;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("table readback"),
        size: (padded * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("table readback"),
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    ctx.queue().submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    pin_render::gpu::wait_for_device(device, pin_render::gpu::READBACK_WAIT_TIMEOUT)
        .map_err(|e| GpuError::Readback(format!("poll: {e}")))?;
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| GpuError::Readback(format!("map: {e}")))?
        .map_err(|e| GpuError::Readback(format!("map: {e:?}")))?;
    let bgra = matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let mut out = Vec::with_capacity(row * h as usize);
    {
        let mapped = buffer
            .get_mapped_range(..)
            .map_err(|e| GpuError::Readback(format!("get_mapped_range: {e:?}")))?;
        for y in 0..h as usize {
            for p in mapped[y * padded..y * padded + row].chunks_exact(4) {
                if bgra {
                    out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
                } else {
                    out.extend_from_slice(p);
                }
            }
        }
    }
    buffer.unmap();
    RgbaImage::from_rgba(w, h, out).ok_or_else(|| GpuError::Readback("image size".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normals_of_a_flat_quad_point_up() {
        let p = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let n = vertex_normals(&p, &[0, 1, 2, 0, 2, 3]);
        assert!(n.iter().all(|v| (v[2] - 1.0).abs() < 1e-6), "{n:?}");
        assert_eq!(vertex_normals(&p, &[0, 0, 0]), vec![[0.0, 0.0, 1.0]; 4]);
    }

    fn face_normal(g: &MeshGeometry, t: usize) -> [f32; 3] {
        let [a, b, c] = [0, 1, 2].map(|k| g.positions[g.indices[3 * t + k] as usize]);
        let s = |p: [f32; 3], q: [f32; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
        let (u, v) = (s(b, a), s(c, a));
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    }

    /// REQ-VIEW-004: the floor is at least 8 m × 8 m at z = 0, centred
    /// under the playfield; the back wall is at least 3 m high, as wide as
    /// the floor and 1.5 m behind the back edge; both face into the room
    /// (winding and normals agree); neither intersects the pitched
    /// playfield.
    #[test]
    fn req_view_004_room_geometry() {
        for pitch in [0.0, 6.5, 10.0, -3.0] {
            let bounds = ([0.0, 0.0, -0.02], [0.52, 1.07, 0.12]);
            let m = room_from_plan(pitch, ([0.0, 0.0], [0.52, 1.07]));
            let RoomGeometry { floor, wall } = room_geometry(&m, bounds);
            let ext = |g: &MeshGeometry, k: usize| {
                let v = g.positions.iter().map(|p| p[k]);
                (
                    v.clone().fold(f32::INFINITY, f32::min),
                    v.fold(f32::NEG_INFINITY, f32::max),
                )
            };
            let (fx, fy, fz) = (ext(&floor, 0), ext(&floor, 1), ext(&floor, 2));
            assert!(fx.1 - fx.0 >= 8.0 && fy.1 - fy.0 >= 8.0);
            assert_eq!(fz, (0.0, 0.0));
            let centre = transform_point(&m, [0.26, 0.535, 0.0]);
            assert!((0.5 * (fx.0 + fx.1) - centre[0]).abs() < 1e-5);
            assert!((0.5 * (fy.0 + fy.1) - centre[1]).abs() < 1e-5);
            let (wx, wy, wz) = (ext(&wall, 0), ext(&wall, 1), ext(&wall, 2));
            assert!(wz.0 == 0.0 && wz.1 - wz.0 >= 3.0);
            assert_eq!(wx, fx);
            assert_eq!(wy.0, wy.1);
            let back = transform_point(&m, [0.26, 1.07, 0.0]);
            assert!((wy.0 - back[1] - 1.5).abs() < 1e-5);
            for t in 0..2 {
                let n = face_normal(&floor, t);
                assert!(n[2] > 0.0 && floor.normals.iter().all(|v| *v == [0.0, 0.0, 1.0]));
                let n = face_normal(&wall, t);
                assert!(n[1] < 0.0 && wall.normals.iter().all(|v| *v == [0.0, -1.0, 0.0]));
            }
            // Every corner of the table's bounding box is above the floor
            // and in front of the wall.
            for i in 0..8 {
                let c = [
                    if i & 1 == 0 { bounds.0[0] } else { bounds.1[0] },
                    if i & 2 == 0 { bounds.0[1] } else { bounds.1[1] },
                    if i & 4 == 0 { bounds.0[2] } else { bounds.1[2] },
                ];
                let r = transform_point(&m, c);
                assert!(r[2] > 0.1 && r[1] < wy.0 - 1.0, "{c:?} -> {r:?}");
            }
        }
    }

    fn lamp_def(id: &str, kind: LampKind) -> LampDef {
        LampDef {
            id: id.to_owned(),
            number: 0,
            kind,
            color: None,
            response: LampResponse::Led,
            position: None,
            radius: None,
        }
    }

    /// A unit square at z = 0 tagged with `lamp`, placed by translation `t`.
    fn tagged_mesh(lamp: Option<usize>, t: [f32; 3]) -> VisualMesh {
        let mut model = IDENTITY;
        model[3] = [t[0], t[1], t[2], 1.0];
        VisualMesh {
            name: "insert".into(),
            positions: vec![
                [0.0, 0.0, 0.0],
                [0.02, 0.0, 0.0],
                [0.02, 0.04, 0.0],
                [0.0, 0.04, 0.0],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
            model,
            material: MaterialKind::LightInsert.params(),
            transparent: false,
            lamp,
            double_sided: false,
        }
    }

    fn index_of(name: &str) -> Option<usize> {
        match name {
            "a" => Some(5),
            "b" => Some(1),
            "c" => Some(3),
            "d" => Some(0),
            _ => None,
        }
    }

    /// REQ-VIS-004: an explicit `position` (mm) becomes metres; a lamp with
    /// tagged meshes gets their centroid raised by the lift; a lamp with
    /// neither gets no source; sources come in lamp-index order.
    #[test]
    fn req_vis_004_lamp_sources_positions() {
        let mut a = lamp_def("a", LampKind::Insert);
        a.position = Some([100.0, 250.0, 30.0]);
        let b = lamp_def("b", LampKind::Insert);
        let c = lamp_def("c", LampKind::Gi);
        let unknown = lamp_def("zz", LampKind::Insert);
        let meshes = [
            tagged_mesh(Some(1), [0.3, 0.5, 0.01]),
            tagged_mesh(Some(1), [0.32, 0.5, 0.01]),
            tagged_mesh(None, [0.0; 3]),
        ];
        let mut w = Vec::new();
        let s = lamp_sources(&[a, b, c, unknown], index_of, &meshes, &mut w);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(s.iter().map(|x| x.lamp).collect::<Vec<_>>(), [1, 5]);
        let close = |p: [f32; 3], q: [f32; 3]| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-6);
        assert!(
            close(s[1].position, [0.1, 0.25, 0.03]),
            "{:?}",
            s[1].position
        );
        // Centroid of both squares: x 0.3..0.34, y 0.5..0.54, z 0.01.
        let want = [0.32, 0.52, 0.01 + LAMP_INSERT_LIFT_M];
        assert!(close(s[0].position, want), "{:?}", s[0].position);
        // An explicit position wins over the meshes.
        let mut b2 = lamp_def("b", LampKind::Insert);
        b2.position = Some([0.0, 0.0, 0.0]);
        let s = lamp_sources(&[b2], index_of, &meshes, &mut w);
        assert_eq!(s[0].position, [0.0; 3]);
    }

    /// REQ-VIS-004: colour (sRGB `#rrggbb` to linear, defaults per kind, a
    /// malformed colour warns and uses the default), flasher radius (mm to
    /// m; unusable values warn and fall back; other kinds ignore it) and
    /// the response.
    #[test]
    fn req_vis_004_lamp_sources_colour_radius_response() {
        let at = |mut d: LampDef| {
            d.position = Some([10.0, 20.0, 0.0]);
            d
        };
        let mut a = at(lamp_def("a", LampKind::Insert));
        a.color = Some("#ff0000".into());
        a.response = LampResponse::Incandescent;
        let mut b = at(lamp_def("b", LampKind::Flasher));
        b.radius = Some(150.0);
        let mut c = at(lamp_def("c", LampKind::Gi));
        c.color = Some("not a colour".into());
        c.radius = Some(f32::NAN);
        let d = at(lamp_def("d", LampKind::Insert));
        let mut w = Vec::new();
        let s = lamp_sources(&[a, b, c, d], index_of, &[], &mut w);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("lamp c") && w[0].contains("color"), "{w:?}");
        let by = |l: usize| s.iter().find(|x| x.lamp == l).unwrap();
        assert_eq!(by(5).color, [1.0, 0.0, 0.0]);
        assert!(by(5).incandescent && !by(1).incandescent);
        assert_eq!(by(1).color, super::super::materials::DEFAULT_FLASHER_COLOR);
        assert!((by(1).radius_m.unwrap() - 0.15).abs() < 1e-7);
        assert_eq!(by(3).color, super::super::materials::DEFAULT_LAMP_COLOR);
        assert_eq!(by(3).radius_m, None, "GI ignores the radius");
        assert_eq!(by(0).color, [1.0; 3]);
        assert_eq!(by(5).kind, LampKind::Insert);
        assert_eq!(by(3).kind, LampKind::Gi);
        for bad in [0.0, -10.0, f32::NAN, f32::INFINITY, 1e9] {
            let mut f = at(lamp_def("b", LampKind::Flasher));
            f.radius = Some(bad);
            let mut w = Vec::new();
            let s = lamp_sources(&[f], index_of, &[], &mut w);
            assert_eq!((s[0].radius_m, w.len()), (None, 1), "{bad}");
        }
    }

    /// REQ-VIS-004 / R11: an unusable explicit position warns and falls back
    /// to the meshes' centroid, or gives no source.
    #[test]
    fn req_vis_004_lamp_sources_bad_positions() {
        let meshes = [tagged_mesh(Some(3), [0.1, 0.1, 0.0])];
        for bad in [
            [f32::NAN, 0.0, 0.0],
            [0.0, f32::INFINITY, 0.0],
            [0.0, 0.0, 1e30],
        ] {
            let mut c = lamp_def("c", LampKind::Gi);
            c.position = Some(bad);
            let mut a = lamp_def("a", LampKind::Insert);
            a.position = Some(bad);
            let mut w = Vec::new();
            let s = lamp_sources(&[c, a], index_of, &meshes, &mut w);
            assert_eq!(w.len(), 2, "{w:?}");
            assert_eq!(s.len(), 1);
            assert_eq!(s[0].lamp, 3);
            assert!((s[0].position[0] - 0.11).abs() < 1e-6);
        }
        // Meshes with no finite vertex give no centroid.
        let mut m = tagged_mesh(Some(3), [0.0; 3]);
        m.positions = vec![[f32::NAN; 3]; 4];
        assert_eq!(lamp_centroid(3, &[m]), None);
        assert_eq!(lamp_centroid(3, &[]), None);
    }

    /// `TableVisuals::pitch_deg` is documented and reaches the transform
    /// sanitised.
    #[test]
    fn req_view_001_renderer_pitch_is_clamped() {
        let plan = ([0.0, 0.0], [0.52, 1.07]);
        for bad in [f32::NAN, f32::INFINITY, 90.0, -90.0] {
            assert_eq!(
                room_from_plan(sanitize_pitch_deg(bad), plan),
                room_from_plan(6.5, plan)
            );
        }
    }

    /// GPU tests of the room frame (feature `gpu-tests`).
    #[cfg(feature = "gpu-tests")]
    mod gpu {
        use super::*;
        use crate::orchestrator::view::table_camera;
        use pin_render::pbr::math::IDENTITY;
        use std::sync::OnceLock;

        const W: u32 = 192;
        const H: u32 = 128;
        const LINE: [f32; 4] = [0.0, 1.0, 0.0, 1.0];

        fn ctx() -> Option<&'static GpuContext> {
            static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
            CTX.get_or_init(|| pin_render::gpu::context_for_tests("view"))
                .as_ref()
        }

        /// A 0.52 m × 1.07 m wooden playfield quad with its outline as
        /// debug lines; or nothing but the room (`room_only`).
        fn visuals(room_only: bool) -> TableVisuals {
            let (w, l) = (0.52, 1.07);
            let corners = [[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, l, 0.0], [0.0, l, 0.0]];
            let meshes = if room_only {
                Vec::new()
            } else {
                vec![VisualMesh {
                    name: "playfield".into(),
                    positions: corners.to_vec(),
                    normals: vec![[0.0, 0.0, 1.0]; 4],
                    indices: vec![0, 1, 2, 0, 2, 3],
                    model: IDENTITY,
                    material: MaterialKind::PlayfieldWood.params(),
                    transparent: false,
                    lamp: None,
                    double_sided: false,
                }]
            };
            let debug_lines = (0..4)
                .map(|i| DebugLine::new(corners[i], corners[(i + 1) % 4], LINE))
                .collect();
            TableVisuals {
                meshes,
                flippers: Vec::new(),
                bounds: ([0.0; 3], [w, l, 0.0]),
                displays: None,
                debug_lines,
                warnings: Vec::new(),
                pitch_deg: 6.5,
                lamp_sources: Vec::new(),
            }
        }

        fn renderer(ctx: &GpuContext, v: &TableVisuals, overlay: bool) -> TableRenderer {
            TableRenderer::new(
                ctx,
                wgpu::TextureFormat::Rgba8Unorm,
                (W, H),
                v,
                TableRenderOptions {
                    debug_overlay: overlay,
                    ..TableRenderOptions::default()
                },
            )
            .expect("renderer")
        }

        /// The player's view: from in front of the table, above it, looking
        /// at the playfield's centre (room frame).
        fn player_camera(m: &Mat4) -> PbrCamera {
            let target = transform_point(m, [0.26, 0.535, 0.0]);
            PbrCamera::look_at(
                [0.0, -1.2, 1.5],
                target,
                [0.0, 0.0, 1.0],
                50f32.to_radians(),
                W as f32 / H as f32,
                0.05,
                30.0,
            )
        }

        fn luma(p: &[u8]) -> f32 {
            0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])
        }

        fn pixel(img: &RgbaImage, x: u32, y: u32) -> &[u8] {
            let i = 4 * (y * img.width + x) as usize;
            &img.pixels[i..i + 4]
        }

        fn close(a: &Mat4, b: &Mat4, tol: f32) -> bool {
            (0..4).all(|c| (0..4).all(|r| (a[c][r] - b[c][r]).abs() <= tol))
        }

        /// REQ-VIEW-001: `set_camera` then `room_camera()` / `camera()`
        /// round trip, the overlay view-projection is `view_proj(room) ·
        /// room_from_table`, and `resize` keeps a set camera while it
        /// recomputes the default one.
        #[test]
        fn req_view_001_set_camera_round_trip_and_overlay_camera() {
            let Some(ctx) = ctx() else { return };
            let v = visuals(false);
            let mut r = renderer(ctx, &v, true);
            let m = r.room_from_table();
            assert_eq!(m, room_from_plan(6.5, v.plan_bounds()));
            let top = table_camera([0.0, 0.0], [0.52, 1.07], W as f32 / H as f32);
            assert!(close(&r.camera().view, &top.view, 1e-5));
            assert_eq!(r.camera().proj, top.proj);
            let overlay = |r: &TableRenderer| r.overlay.as_ref().expect("overlay").3.view_proj;
            assert_eq!(overlay(&r), mul(&r.room_camera().view_proj(), &m));
            r.resize(W, 2 * H).unwrap();
            let tall = table_camera([0.0, 0.0], [0.52, 1.07], W as f32 / (2 * H) as f32);
            assert!(close(&r.camera().view, &tall.view, 1e-5));
            assert_eq!(r.camera().aspect, tall.aspect);
            assert_eq!(overlay(&r), mul(&r.room_camera().view_proj(), &m));

            let cam = player_camera(&m);
            r.set_camera(cam);
            assert_eq!(*r.room_camera(), cam);
            let t = r.camera();
            assert!(close(&t.view, &mul(&cam.view, &m), 0.0));
            assert_eq!(
                (t.proj, t.fov_y, t.aspect, t.near, t.far),
                (cam.proj, cam.fov_y, cam.aspect, cam.near, cam.far)
            );
            let eye_back = transform_point(&m, t.eye);
            assert!((0..3).all(|k| (eye_back[k] - cam.eye[k]).abs() < 1e-5));
            assert_eq!(overlay(&r), mul(&cam.view_proj(), &m));
            r.resize(W, H).unwrap();
            assert_eq!(*r.room_camera(), cam, "resize keeps a set camera");
        }

        fn render(r: &mut TableRenderer, ctx: &GpuContext) -> RgbaImage {
            r.render_to_image(ctx, &[], &FrameStateSnapshot::default())
                .expect("render")
        }

        /// REQ-VIEW-004: with nothing but the room in view (an oblique
        /// player view and a high far view), every pixel shows lit floor,
        /// wall or the room background: luma at least 16, never black.
        #[test]
        fn req_view_004_room_only_views_have_no_black_pixels() {
            let Some(ctx) = ctx() else { return };
            let v = visuals(true);
            let mut r = renderer(ctx, &v, false);
            let m = r.room_from_table();
            let far = PbrCamera::look_at(
                [3.0, -5.0, 4.0],
                [0.0, 1.0, 0.5],
                [0.0, 0.0, 1.0],
                70f32.to_radians(),
                W as f32 / H as f32,
                0.05,
                40.0,
            );
            for cam in [player_camera(&m), far] {
                r.set_camera(cam);
                let img = render(&mut r, ctx);
                let mut min = f32::MAX;
                for y in 0..H {
                    for x in 0..W {
                        let p = pixel(&img, x, y);
                        min = min.min(luma(p));
                        assert_ne!(&p[..3], &[0, 0, 0], "black pixel at ({x}, {y})");
                    }
                }
                assert!(min >= 16.0, "darkest room pixel luma {min}");
            }
        }

        /// The pre-#102 playfield frame of `snap`: the fixed key lights
        /// only, emission from the commanded levels, no reflection source
        /// (`PbrRenderer::encode`), through the same post chain; read back.
        fn render_legacy(
            r: &mut TableRenderer,
            ctx: &GpuContext,
            snap: &FrameStateSnapshot,
        ) -> RgbaImage {
            r.build_frame(snap);
            let n = r.table_draws.len();
            for (d, (t, lamp)) in r.draws[..n].iter_mut().zip(&r.table_draws) {
                if let Some(l) = lamp {
                    d.emission = snap.lamps.get(*l).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                } else {
                    d.emission = t.emission;
                }
            }
            let frame = scene_frame(&r.room_camera, &r.lights, &r.draws, snap.gi);
            let (w, h) = r.size;
            let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("legacy frame"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: r.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let mut enc = ctx
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            r.pbr.encode(&mut enc, &frame);
            let pf = PostFrame {
                camera: &r.room_camera,
                balls: &r.motion,
            };
            r.post.encode(&mut enc, r.pbr.hdr_view(), &pf, &view);
            ctx.queue().submit([enc.finish()]);
            read_rgba8(ctx, &tex, r.format).expect("readback")
        }

        /// REQ-VIS-004 (#102): a table without lamp sources and balls, and
        /// one whose lamps are all off, render pixel-identically to the
        /// pre-change lights-only path (key lights, no reflection source).
        #[test]
        fn req_vis_004_unlit_table_matches_the_lights_only_path() {
            let Some(ctx) = ctx() else { return };
            let mut v = visuals(false);
            let mut r = renderer(ctx, &v, false);
            let snap = FrameStateSnapshot::default();
            let new = r.render_to_image(ctx, &[], &snap).expect("render");
            let old = render_legacy(&mut r, ctx, &snap);
            assert!(
                new.pixels == old.pixels,
                "no-lamp frame differs from the lights-only path"
            );
            assert_eq!(r.frame_lights(), &r.lights[..]);
            assert_eq!(r.frame_lights_rejected(), 0);
            v.lamp_sources = vec![LampSource {
                lamp: 0,
                kind: LampKind::Gi,
                position: [0.26, 0.5, 0.05],
                color: [1.0; 3],
                radius_m: None,
                incandescent: true,
            }];
            let mut r = renderer(ctx, &v, false);
            for tick in [0, 10, 20] {
                let s = FrameStateSnapshot {
                    tick,
                    gi: [1.0; 4],
                    ..FrameStateSnapshot::default()
                };
                let new = r.render_to_image(ctx, &[], &s).expect("render");
                let old = render_legacy(&mut r, ctx, &s);
                assert!(
                    new.pixels == old.pixels,
                    "tick {tick}: dark lamp changed the frame"
                );
                assert_eq!(r.lamp_level(0), 0.0);
            }
            // And the lamp, once lit and warm, does light the playfield.
            let mut s = FrameStateSnapshot {
                tick: 200,
                gi: [1.0; 4],
                ..FrameStateSnapshot::default()
            };
            s.lamps[0] = 1.0;
            let lit = r.render_to_image(ctx, &[], &s).expect("render");
            assert!(r.lamp_level(0) > 0.99);
            assert_eq!(r.frame_lights().len(), r.lights.len() + 1);
            let old = render_legacy(&mut r, ctx, &s);
            assert!(lit.pixels != old.pixels, "a lit GI lamp changed nothing");
            assert_eq!(r.reflection_source(), "octahedral-probes");
        }

        /// The pixel of table point `p` through `camera()` (table frame).
        fn project(r: &TableRenderer, p: [f32; 3]) -> (u32, u32) {
            let vp = r.camera().view_proj();
            let c: [f32; 4] = core::array::from_fn(|row| {
                vp[0][row] * p[0] + vp[1][row] * p[1] + vp[2][row] * p[2] + vp[3][row]
            });
            let (nx, ny) = (c[0] / c[3], c[1] / c[3]);
            (
                ((nx * 0.5 + 0.5) * W as f32) as u32,
                ((0.5 - ny * 0.5) * H as f32) as u32,
            )
        }

        /// REQ-VIEW-001: under an oblique player camera the overlay lines
        /// land on the projected playfield outline (perspective included):
        /// near the projection of each edge's midpoint the overlay image
        /// has a green pixel the plain image does not.
        #[test]
        fn req_view_001_overlay_follows_the_perspective_camera() {
            let Some(ctx) = ctx() else { return };
            let v = visuals(false);
            let mut plain = renderer(ctx, &v, false);
            let mut lines = renderer(ctx, &v, true);
            let cam = player_camera(&plain.room_from_table());
            plain.set_camera(cam);
            lines.set_camera(cam);
            let (a, b) = (render(&mut plain, ctx), render(&mut lines, ctx));
            let corners = [
                [0.0, 0.0, 0.0],
                [0.52, 0.0, 0.0],
                [0.52, 1.07, 0.0],
                [0.0, 1.07, 0.0],
            ];
            for i in 0..4 {
                let (p, q) = (corners[i], corners[(i + 1) % 4]);
                let mid = [0.5 * (p[0] + q[0]), 0.5 * (p[1] + q[1]), 0.0];
                let (x, y) = project(&lines, mid);
                assert!(x < W && y < H, "edge {i} midpoint off screen: ({x}, {y})");
                let mut hit = false;
                for yy in y.saturating_sub(1)..=(y + 1).min(H - 1) {
                    for xx in x.saturating_sub(1)..=(x + 1).min(W - 1) {
                        let (o, n) = (pixel(&b, xx, yy), pixel(&a, xx, yy));
                        hit |= o[1] > 200 && o[0] < 60 && o[2] < 60 && o != n;
                    }
                }
                assert!(hit, "no overlay pixel near edge {i} midpoint ({x}, {y})");
            }
            // The playfield itself is pitched: in the player view its back
            // edge is higher on screen than its front edge.
            assert!(project(&lines, [0.26, 1.07, 0.0]).1 < project(&lines, [0.26, 0.0, 0.0]).1);
        }
    }
}
