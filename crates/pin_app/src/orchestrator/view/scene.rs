//! The table scene: the GPU-free [`TableVisuals`] of a validated table,
//! the room it stands in (floor and back wall) and
//! the [`TableRenderer`] that draws both through the table → room transform.

use super::Mat4;
use super::camera::{
    DEFAULT_PITCH_DEG, default_room_camera, overlay_camera, pitch_deg_is_valid, room_from_plan,
    sanitize_pitch_deg, table_frame_camera, transform_dir,
};
pub use super::displays::{
    BACKBOX_DISPLAY_EMISSIVE_SCALE, BACKBOX_DISPLAY_NODE, BACKBOX_TEXTURE_LONG_SIDE,
    BACKBOX_TRANSLITE_NODE,
};
use super::displays::{
    BackboxDisplays, DisplayAssets, backbox_display_material, compositor_matches, decode_image,
    layer_format_allowed, load_display_fonts, load_scene_images, offscreen_layer_target,
    persist_key_names,
};
use super::materials::{
    LAMP_INSERT_LIFT_M, LampLighting, ROOM_CLEAR, ROOM_ENVIRONMENT, TableMaterials, ball_material,
    key_lights, lamp_default_color, lamp_parse_color, lamp_position_is_valid, lamp_radius_is_valid,
    override_factors, room_key_light, room_material,
};
use super::mechs::{
    BALL_MARK_COLOR, BackboxDraw, PartDraws, PartMotion, SlotMotion, TableParts, ball_marks,
    ball_model, slot_pose, transform,
};
use super::{FLIPPER_LINE_COLOR, default_ball_radius};
use crate::orchestrator::hud::HudOverlay;
use crate::orchestrator::table::{
    DisplayCommand, FlipperOutline, ValidatedTable, load_cabinet, table_lines,
};
use cabinet::{CabinetMotion, CabinetPart, LIT_BUTTON_EMISSIVE, translated};
use pin_assets::{IdKind, ImageData};
use pin_core::LampId;
use pin_core::input::CabinetInput;
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::schema::table::{LampDef, LampKind, LampResponse};
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::debug::{Camera, DebugLine, DebugLines, DebugRenderer, snapshot_lines};
use pin_render::displays::{
    BackglassDesc, BackglassRenderer, DisplayContent, DisplayRoute, DisplaySet, RgbaImage,
    SceneLibrary, ScoreDisplayConfig, ScoreDisplayModel, ScoreRenderer,
};
#[cfg(doc)]
use pin_render::gpu::LayerTarget;
use pin_render::gpu::{GpuContext, GpuError, LayerCompositor, wgpu};
use pin_render::pbr::math::{IDENTITY, mul, transform_point};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, KeyLight, MAX_SHADOW_SPHERES, MaterialKind, MaterialParams,
    MaterialTexturesId, MeshGeometry, MeshId, PbrCamera, PbrRenderer, PointLight, ShadowSettings,
    ShadowSphere, TextureImage, TextureWrap,
};
use pin_render::post::{MotionBall, PostChain, PostConfig, PostFrame, RenderQuality};
use pin_render::reflections::{
    EnvironmentReflections, OctahedralProbes, ProbeConfig, ProbeStats, ReflectionSource,
    ReflectiveBall,
};
use pin_render::topology::SurfaceRole;
use pin_render::trails::{
    SAMPLE_INTERVAL_TICKS, TrailHistory, TrailParams, TrailRenderer, TrailSample,
};

mod apertures;
mod cabinet;
mod dressing;
mod finishes;
mod front;
mod legs;
mod room;
mod trail_slots;
use trail_slots::TrailSlots;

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
    /// `TEXCOORD_0` per vertex (glTF convention: `(0, 0)` is the image's
    /// top-left corner); empty without UVs ([`TableVisuals::of`] keeps a
    /// playfield mesh's UVs only when it is textured). Only a mesh with UVs
    /// can be textured (#114 KP-033).
    pub uvs: Vec<[f32; 2]>,
    /// Base-colour image (index into [`TableVisuals::images`]): its linear
    /// RGB multiplies [`material`](Self::material)'s base colour. Ignored
    /// without [`uvs`](Self::uvs).
    pub base_color_image: Option<usize>,
    /// Emissive image (index into [`TableVisuals::images`]), added to the
    /// material's emission. Ignored without [`uvs`](Self::uvs).
    pub emissive_image: Option<usize>,
}

impl VisualMesh {
    /// Whether the mesh is drawn with textures: it has a base-colour or
    /// emissive image and one UV per position.
    pub fn is_textured(&self) -> bool {
        (self.base_color_image.is_some() || self.emissive_image.is_some())
            && !self.uvs.is_empty()
            && self.uvs.len() == self.positions.len()
    }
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
    /// renderer's table → room transform uses. A value that
    /// is not finite or outside `-45..=45` is replaced by 6.5 (the
    /// `meta.pitch_deg` default) by [`TableVisuals::of`], with a warning,
    /// and clamped the same way by [`TableRenderer`].
    pub pitch_deg: f32,
    /// The table's lamps that light the scene, in lamp-index
    /// order: one per `[[lamps]]` entry with an explicit `position` or with
    /// lamp-tagged meshes (see [`LampSource`]).
    pub lamp_sources: Vec<LampSource>,
    /// The table's resolved cabinet geometry (#114 KP-033): its `cabinet.toml` resolved against
    /// its preset, or the
    /// `classic_standard` preset without one; `None` when it does not
    /// resolve (then no cabinet is drawn and a warning says why). The
    /// camera presets' [`MachineFrame`](super::MachineFrame) should be
    /// built from it.
    pub cabinet_geometry: Option<CabinetGeometry>,
    /// The cabinet model's meshes in the **cabinet** frame
    /// (metres, `x` across from the body centreline,
    /// `y` from the body's front face toward the rear, `z` the height above
    /// the floor; `model` = the node's world transform), in `cabinet.glb`
    /// node order, every node with a mesh. From the bundle's `cabinet.glb`
    /// when it has one, else generated from
    /// [`cabinet_geometry`](Self::cabinet_geometry). Empty when there is no
    /// cabinet. [`room_from_cabinet`](Self::room_from_cabinet) places them.
    pub cabinet_meshes: Vec<VisualMesh>,
    /// Decoded images (RGBA8, sRGB-encoded, top row first) referenced by
    /// the meshes' [`base_color_image`](VisualMesh::base_color_image) and
    /// [`emissive_image`](VisualMesh::emissive_image): glTF material images
    /// and the cabinet art.
    pub images: Vec<ImageData>,
    /// The cabinet flipper button that drives each flipper (`FlipperId`
    /// order): [`CabinetInput::LeftFlipper`], [`CabinetInput::RightFlipper`]
    /// or `None` (from the flipper's `staging`).
    pub flipper_buttons: Vec<Option<CabinetInput>>,
    /// The plunger mech's dynamic-mesh slot (the index of the table's
    /// first `kind = "plunger"` `[[mechs]]` entry) and its unit launch
    /// direction in the table frame; `None` without a plunger
    /// (the rod then rests).
    pub plunger_slot: Option<(usize, [f32; 3])>,
    /// The table's moving and hidden parts (#108 KP-027): which [`meshes`](Self::meshes) follow a
    /// mech's dynamic-mesh slot or a flipper's state, which are not drawn
    /// because another node draws the same surface, bats generated for
    /// flippers without a bat node, the holes that hide held balls, and the
    /// `[backbox]` scene. Empty ([`Default`]): every mesh is static.
    pub parts: TableParts,
}

/// A table lamp that casts light into the scene:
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

/// The [`LampSource`]s of `defs`, in lamp-index order:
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

/// A lamp can illuminate several groups, including stationary pieces.
/// Cache each moving mesh's share of the vertex centroid at load time.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MountedLamp {
    lamp: usize,
    rest: [f32; 3],
    pieces: Vec<LampPiece>,
}

#[derive(Clone, Debug, PartialEq)]
struct LampPiece {
    slot: usize,
    centre: [f32; 3],
    weight: f32,
}

impl MountedLamp {
    /// Keep authored point lights fixed even when a moving lens also
    /// responds to the same lamp circuit.
    fn inferred(
        defs: &[LampDef],
        index: impl Fn(&str) -> Option<usize>,
        sources: &[LampSource],
        meshes: &[VisualMesh],
        parts: &TableParts,
    ) -> Vec<Self> {
        if !parts.bindings.iter().any(|b| {
            matches!(
                b.motion,
                PartMotion::Mech {
                    motion: SlotMotion::Mounted,
                    ..
                }
            ) && meshes.get(b.mesh).is_some_and(|m| m.lamp.is_some())
        }) {
            return Vec::new();
        }
        defs.iter()
            .filter(|def| def.position.is_none())
            .filter_map(|def| {
                let id = index(&def.id)?;
                let source = sources.iter().find(|s| s.lamp == id)?;
                Self::of(source, meshes, parts)
            })
            .collect()
    }

    fn of(source: &LampSource, meshes: &[VisualMesh], parts: &TableParts) -> Option<Self> {
        let mut pieces = Vec::new();
        let mut total = 0;
        for (i, m) in meshes
            .iter()
            .enumerate()
            .filter(|(_, m)| m.lamp == Some(source.lamp))
        {
            total += m.positions.len();
            if let Some(PartMotion::Mech {
                slot,
                motion: SlotMotion::Mounted,
            }) = parts.binding(i)
                && let Some(centre) = lamp_centroid(source.lamp, std::slice::from_ref(m))
            {
                pieces.push(LampPiece {
                    slot,
                    centre,
                    weight: m.positions.len() as f32,
                });
            }
        }
        if pieces.is_empty() {
            return None;
        }
        for p in &mut pieces {
            p.weight /= total as f32;
        }
        Some(Self {
            lamp: source.lamp,
            rest: source.position,
            pieces,
        })
    }

    fn position(&self, snap: &FrameStateSnapshot) -> [f32; 3] {
        let mut out = self.rest;
        for piece in &self.pieces {
            let pose = slot_pose(SlotMotion::Mounted, piece.slot, snap.dynamic_meshes());
            let at = transform(&pose, piece.centre);
            for ((value, new), old) in out.iter_mut().zip(at).zip(piece.centre) {
                *value += piece.weight * (new - old);
            }
        }
        out
    }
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
    /// Actual apron prints, left (score) then right (instructions).
    /// Both readers follow the table's selected image, including overrides.
    #[must_use]
    pub fn apron_cards(&self) -> [Option<&ImageData>; 2] {
        ["img_apron_score", "img_apron_instructions"].map(|name| {
            let mesh = self.meshes.iter().find(|mesh| mesh.name == name)?;
            self.images.get(mesh.base_color_image?)
        })
    }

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
        let mut images = Vec::new();
        let mut image_map = Vec::new();
        let library = TableMaterials::new(&table.manifest);
        let mut hardware = Vec::new();
        let period = finishes::period::Era::of(
            &table.manifest.meta.id,
            table
                .manifest
                .theme
                .as_ref()
                .and_then(|t| t.motif.as_deref()),
        );
        let mut finishes = table
            .manifest
            .theme
            .as_ref()
            .map(|_| finishes::Finishes::new(&table.manifest.effective_theme().palette));
        // Mount ownership refers to primitive indices in the unfiltered scene.
        let mut visual_indices = vec![None; scene.meshes.len()];
        for (source, m) in scene.meshes.iter().enumerate() {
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
            let (name, tint) = mat.map_or(("", None), |g| finish_name(&g.name));
            let (kind, authored) = match mat {
                Some(_) => library.resolve(name, m.extras.lamp.is_some()),
                None => (MaterialKind::PlayfieldWood, None),
            };
            let mut material = match (mat, authored) {
                (_, Some(def)) => override_factors(def),
                (Some(g), None) => MaterialParams::from_gltf_factors(
                    kind,
                    g.base_color,
                    Some(g.metallic),
                    Some(g.roughness),
                    g.emissive,
                ),
                (None, None) => kind.params(),
            };
            // A material that carries an image is drawn with
            // it (only a mesh with UVs can be textured).
            let uvs = if m.uvs.len() == m.positions.len() {
                m.uvs.clone()
            } else {
                Vec::new()
            };
            let (mut base_color_image, mut emissive_image) = (None, None);
            if !uvs.is_empty()
                && let Some(g) = mat
            {
                base_color_image =
                    cabinet::scene_image(scene, g.base_color_image, &mut images, &mut image_map);
                emissive_image =
                    cabinet::scene_image(scene, g.emissive_image, &mut images, &mut image_map);
            }
            if emissive_image.is_some() {
                material.emissive = [0.0; 3];
            }
            let textured = base_color_image.is_some() || emissive_image.is_some();
            let uvs = if textured { uvs } else { Vec::new() };
            let normals = if m.normals.len() == m.positions.len() {
                m.normals.clone()
            } else {
                vertex_normals(&m.positions, &m.indices)
            };
            // Generated GI bulbs and flasher domes carry the visual owner
            // in their node name. An explicit glTF lamp binding wins.
            let bulb = m.name.strip_prefix("visual:lamp:");
            let lamp = m
                .extras
                .lamp
                .as_deref()
                .or(bulb)
                .and_then(lamp_of)
                .map(|&(_, i)| usize::from(i));
            if authored.is_none()
                && m.extras.lamp.is_none()
                && let Some(id) = bulb
                && let Some(def) = table.manifest.lamps.iter().find(|def| def.id == id)
            {
                let color = def
                    .color
                    .as_deref()
                    .and_then(lamp_parse_color)
                    .unwrap_or_else(|| lamp_default_color(def.kind));
                material.base_color[..3].copy_from_slice(&color);
                material.lamp_emissive = 5.0;
            }
            // Imported model finishes have absolute linear glTF factors.
            // Avoid multiplying their colours by the default wood shader.
            let model = m.name.starts_with("model:");
            if model
                && authored.is_none()
                && let Some(g) = mat
            {
                material.base_color = g.base_color;
            }
            let double_sided = mat.is_some_and(|g| g.double_sided);
            let mut visual = VisualMesh {
                name: m.name.clone(),
                positions: m.positions.clone(),
                normals,
                indices: m.indices.clone(),
                model: m.transform,
                material,
                transparent: kind.is_transparent() || (model && material.base_color[3] < 1.0),
                lamp,
                double_sided,
                uvs,
                base_color_image,
                emissive_image,
            };
            if authored.is_none() && m.uvs.is_empty() {
                dressing::bats::mould(&mut visual);
                if !m.extras.collider
                    && m.extras.collision_layer == Some(0)
                    && m.extras.switch.is_none()
                    && m.extras.material.is_none()
                    && double_sided
                {
                    dressing::bats::relieve(&mut visual, &table.manifest, period.is_some());
                }
            }
            if let (Some(finish), Some(g), None) = (&mut finishes, mat, authored) {
                if period.is_some()
                    && matches!(g.name.as_str(), "wood" | "rubber" | "steel")
                    && m.uvs.is_empty()
                    && !m.extras.collider
                    && m.extras.collision_layer == Some(0)
                    && m.extras.switch.is_none()
                    && m.extras.material.is_none()
                {
                    hardware.push((meshes.len(), g));
                }
                if !(g.name == "wood_painted"
                    && g.normal_image.is_none()
                    && g.metallic_roughness_image.is_none()
                    && g.base_color == [0.024157632, 0.026241222, 0.054480277, 1.]
                    && g.metallic == 0.
                    && g.roughness == 0.5
                    && g.emissive == [0.; 3]
                    && g.base_color_image.is_none()
                    && g.emissive_image.is_none()
                    && double_sided
                    && m.uvs.is_empty()
                    && !m.extras.collider
                    && m.extras.collision_layer == Some(0)
                    && m.extras.lamp.is_none()
                    && m.extras.switch.is_none()
                    && m.extras.material.is_none()
                    && finish.guard(&mut visual, &table.manifest, &mut images))
                {
                    finish.apply(&mut visual, name, &mut images);
                }
            }
            // Preserve the themed print and clear coat while applying the
            // more specific instance colour over the base finish.
            if let Some(rgb) = tint {
                visual.material.base_color[..3].copy_from_slice(&rgb);
            }
            visual_indices[source] = Some(meshes.len());
            meshes.push(visual);
        }
        dressing::append(&table.manifest, &mut meshes, |id| {
            lamp_of(id).map(|&(_, index)| usize::from(index))
        });
        dressing::contact_shade(&table.manifest, &meshes, &mut images);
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
                let mut scenes = match SceneLibrary::load(&table.manifest.scenes, |f| {
                    snap.read(f).map_err(|e| e.to_string())
                }) {
                    Ok(l) => l,
                    Err(e) => {
                        warnings.push(format!("display scenes: {e}"));
                        SceneLibrary::new()
                    }
                };
                scenes.load_videos(
                    |file, remaining| {
                        let size = snap.vfs().file_size(file).map_err(|e| e.to_string())?;
                        if size > remaining as u64 {
                            return Err(format!(
                                "{size} bytes exceeds remaining video budget {remaining}"
                            ));
                        }
                        snap.read(file).map_err(|e| e.to_string())
                    },
                    &mut warnings,
                );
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
                    fonts: load_display_fonts(
                        |f| snap.read(f).map_err(|e| e.to_string()),
                        &mut warnings,
                    ),
                    persist_names: persist_key_names(&table.manifest),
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
        // The cabinet (#114 KP-033): the bundle's model or the generated
        // one, with its art read from the same snapshot.
        let source = load_cabinet(checked.snapshot.vfs(), &mut warnings);
        let mut cabinet_meshes = match (&source.geometry, &source.scene) {
            (Some(g), Some(s)) => cabinet::cabinet_meshes(
                s,
                g,
                &|f: &str| checked.snapshot.read(f).map_err(|e| e.to_string()),
                &mut images,
                &mut warnings,
            ),
            _ => Vec::new(),
        };
        // The kit's exterior has a dark painted shell. Inside, the
        // unprinted base board is matte birch ply, visible through open
        // mechanisms. Keep the authored materials of a bundled model.
        if !checked
            .snapshot
            .vfs()
            .exists(pin_tablegen::cabinet::CABINET_GLB_FILE)
            && let Some(base) = cabinet_meshes
                .iter_mut()
                .find(|m| m.name == "cabinet.body.bottom" && !m.is_textured())
        {
            base.material.base_color = [0.34, 0.22, 0.13, 1.0];
            base.material.roughness = 0.85;
        }
        dressing::apron::mount(
            checked,
            source.geometry.as_ref(),
            (min, max),
            &mut meshes,
            &mut images,
            &mut warnings,
        );
        // Fit the apron first. Guides tucked under its cards are no
        // longer upright ribbons and must retain the fitted profile.
        if let (Some(era), Some(finish)) = (period, &mut finishes) {
            for (i, g) in hardware {
                era.finish(finish, &mut meshes[i], g, &mut images);
            }
        }
        let flippers = FlipperOutline::of(table);
        let mut parts = TableParts::of(checked, &meshes, &flippers, pitch_deg, &mut warnings);
        if parts.generated_cabinet
            && let Some(geometry) = source.geometry.as_ref()
            && let Some(kind) = dressing::period::style(displays.as_ref())
        {
            dressing::period::fit(kind, geometry, &mut cabinet_meshes, &mut images);
        }
        cabinet::configure_action(
            parts.generated_cabinet,
            &mut cabinet_meshes,
            checked.action,
            &mut warnings,
        );
        let openings = super::mechs::holes_of(&table.manifest.mechs, false);
        dressing::well::install(checked, &mut meshes, &openings, &mut warnings);
        let first_motor = table.manifest.mechs.len();
        match pin_assets::validate::load_motors(checked.snapshot.vfs(), table) {
            Ok(motors) => {
                let mut first_spring = first_motor;
                if let Some(motors) = motors {
                    first_spring += motors.discs.len() + motors.indexed_targets.len();
                    dressing::motors::attach(&motors, first_motor, &mut parts, &mut meshes);
                }
                parts.bind_springs(scene, &visual_indices, first_spring, &mut warnings);
                parts.mounted_lamps = MountedLamp::inferred(
                    &table.manifest.lamps,
                    |name| lamp_of(name).map(|&(_, i)| usize::from(i)),
                    &lamp_sources,
                    &meshes,
                    &parts,
                );
            }
            Err(error) => warnings.push(format!("motors: {error}")),
        }
        TableVisuals {
            parts,
            cabinet_geometry: source.geometry,
            cabinet_meshes,
            images,
            flipper_buttons: table
                .flippers
                .iter()
                .map(|f| cabinet::flipper_button(&f.staging))
                .collect(),
            plunger_slot: cabinet::plunger_slot(&table.manifest.mechs),
            lamp_sources,
            meshes,
            flippers,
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

    /// The rigid cabinet-frame → room transform of the cabinet
    /// of [`cabinet_geometry`](Self::cabinet_geometry)): a translation that puts the cabinet's playfield
    /// front-edge centre where the renderer puts the playfield's
    /// (`(0, 0, 0.80)`), as [`MachineFrame::from_table`](super::MachineFrame::from_table)
    /// places the cabinet. `None` without a geometry.
    pub fn room_from_cabinet(&self) -> Option<Mat4> {
        self.cabinet_geometry
            .as_ref()
            .map(cabinet::room_from_cabinet)
    }
}

/// Options of a [`TableRenderer`] (default: post defaults, overlay off,
/// HUD off, displays on the backbox).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TableRenderOptions {
    /// 5.2 post settings (MSAA, bloom, tone map).
    pub post: PostConfig,
    /// Room key light and contact shadows. The app enables these unless
    /// config.toml opts out. The bare renderer keeps its unlit-key baseline.
    pub shadows: ShadowSettings,
    /// App preset. None preserves manually configured offscreen options.
    pub quality: Option<RenderQuality>,
    /// Draw the 1.4 debug lines (collider outlines, balls, flippers) over
    /// the PBR image. Default off.
    pub debug_overlay: bool,
    /// Draw the profiler HUD ([`HudOverlay`]) over the playfield, with the
    /// lines given to [`TableRenderer::set_hud_lines`] (`pin_app
    /// --profiler-hud`). Default off: no HUD is built and frames are
    /// unchanged.
    pub profiler_hud: bool,
    /// Draw the backglass and the score display on the 3D backbox when
    /// possible (#115 KP-034): the table has displays, a
    /// cabinet is drawn and its `cabinet.glb` has the
    /// [`BACKBOX_TRANSLITE_NODE`] / [`BACKBOX_DISPLAY_NODE`] quads. Default
    /// on; the app turns it off in multi-monitor cabinet mode, whose
    /// backglass and score display have their own windows.
    /// Off, frames are exactly those of a renderer without backbox
    /// displays.
    pub backbox_displays: bool,
}

impl Default for TableRenderOptions {
    fn default() -> Self {
        TableRenderOptions {
            post: PostConfig::default(),
            shadows: ShadowSettings::OFF,
            quality: None,
            debug_overlay: false,
            profiler_hud: false,
            backbox_displays: true,
        }
    }
}

/// Lower supersampling in scale steps when the scene would exceed the
/// device's texture limit. Leave manually configured offscreen sizes alone.
fn scene_size(
    quality: Option<RenderQuality>,
    width: u32,
    height: u32,
    max_side: u32,
) -> (u32, u32) {
    match quality {
        Some(q) => pin_render::post::scene_size_within(
            (width, height),
            q.settings().render_scale,
            max_side,
        ),
        None => (width, height),
    }
}

/// Edge length of the square room floor (m), centred under the table.
pub const ROOM_FLOOR_SIZE_M: f32 = 12.0;

/// Distance of the back wall behind the playfield's back edge (room y, m).
pub const ROOM_WALL_GAP_M: f32 = 1.5;

/// Height of the back wall (m); it is as wide as the floor.
pub const ROOM_WALL_HEIGHT_M: f32 = 4.0;

/// Linear RGB albedo of the floor under a drawn cabinet (#114 KP-033): a third of
/// [`ROOM_ALBEDO`](super::ROOM_ALBEDO) (a dark,
/// slightly warm floor), so the lit machine, its legs and levelers stand
/// out against it. A table without a cabinet keeps the room's albedo.
pub const CABINET_FLOOR_ALBEDO: [f32; 3] = [0.10, 0.097, 0.09];

/// The room's ambient light while a cabinet is drawn (#114 KP-033): the room's `ROOM_ENVIRONMENT`
/// with the ground
/// term (what faces below the horizon see and reflect: the legs, the
/// cabinet sides, the levelers) raised from 0.02 to 0.15, the radiance of
/// the room's floor and walls under the ambient alone (albedo 0.30 ×
/// the upper hemisphere's irradiance (0.90 + 0.12) / 2 ≈ 0.15). Faces
/// pointing up (the playfield) weight the ground by at most
/// `(1 − n_z) / 2` (under 0.4 % at a 10° pitch), so the lit playfield is
/// unchanged within the existing tests' tolerances.
pub const CABINET_ROOM_ENVIRONMENT: Environment = Environment {
    sky: ROOM_ENVIRONMENT.sky,
    horizon: ROOM_ENVIRONMENT.horizon,
    ground: [0.15, 0.15, 0.15],
};

/// The static meshes of the room (room frame).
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
/// `room_from_table`: the floor centred under the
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

/// One cabinet node as the renderer draws it.
struct CabinetDraw {
    /// Node name.
    name: String,
    /// The draw at rest (room frame).
    draw: DrawItem,
    /// Its material textures.
    texture: Option<MaterialTexturesId>,
    /// What moves it.
    part: CabinetPart,
    /// Commanded lamp level for a rule-controlled action lens.
    lamp: Option<usize>,
    /// Unit travel axis (room frame).
    axis: [f32; 3],
    /// Whether its mesh has the UV vertex layout (#115 KP-034: only such a
    /// quad can show a backbox display texture).
    uv: bool,
}

/// Material textures created so far, by `(base colour, emissive)` image
/// pair (`None`: creation failed).
type TextureCache = Vec<((Option<usize>, Option<usize>), Option<MaterialTexturesId>)>;

/// Bound GPU memory at upload time, without modifying the decoded
/// bundle. The next quality change can reuse its full resolution.
fn capped_images(images: &[ImageData], cap: u32) -> std::borrow::Cow<'_, [ImageData]> {
    if images.iter().all(|img| img.width.max(img.height) <= cap) {
        return std::borrow::Cow::Borrowed(images);
    }
    std::borrow::Cow::Owned(
        images
            .iter()
            .map(|img| {
                let long = img.width.max(img.height);
                if long <= cap {
                    return img.clone();
                }
                let Some(rgba) = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                    img.width,
                    img.height,
                    img.rgba8.as_slice(),
                ) else {
                    return img.clone();
                };
                let side = |n| (u64::from(n) * u64::from(cap) / u64::from(long)).max(1) as u32;
                let small = image::imageops::resize(
                    &rgba,
                    side(img.width),
                    side(img.height),
                    image::imageops::FilterType::Triangle,
                );
                ImageData {
                    width: small.width(),
                    height: small.height(),
                    rgba8: small.into_raw(),
                }
            })
            .collect(),
    )
}

/// The material textures of `m` (created once per distinct image pair in
/// `cache`); `None` for an untextured mesh or when they cannot be created
/// (one stderr line: the mesh is drawn untextured).
fn mesh_textures(
    pbr: &mut PbrRenderer,
    m: &VisualMesh,
    images: &[ImageData],
    cache: &mut TextureCache,
) -> Option<MaterialTexturesId> {
    if !m.is_textured() {
        return None;
    }
    let key = (m.base_color_image, m.emissive_image);
    if let Some((_, id)) = cache.iter().find(|(k, _)| *k == key) {
        return *id;
    }
    let tex = |i: Option<usize>| {
        i.and_then(|i| images.get(i)).map(|img| TextureImage {
            width: img.width,
            height: img.height,
            rgba8: &img.rgba8,
            wrap: TextureWrap::Clamp,
        })
    };
    let id = match pbr.create_material_textures(tex(key.0), tex(key.1), 1.0) {
        Ok(id) => Some(id),
        Err(e) => {
            eprintln!("pin_app: textures of {}: {e}; drawn untextured", m.name);
            None
        }
    };
    cache.push((key, id));
    id
}

/// Uploads `m` (with UVs when it is textured or `uv` asks for them and it
/// has one UV per position): the mesh and whether it has the UV vertex.
fn upload_visual_mesh(
    pbr: &mut PbrRenderer,
    m: &VisualMesh,
    uv: bool,
) -> Result<(MeshId, bool), GpuError> {
    let has_uvs = !m.uvs.is_empty() && m.uvs.len() == m.positions.len();
    if has_uvs
        && (uv || m.is_textured())
        && let Ok(id) = pbr.upload_mesh_data_uv(&m.positions, &m.normals, &m.uvs, &m.indices)
    {
        return Ok((id, true));
    }
    Ok((
        pbr.upload_mesh_data(&m.positions, &m.normals, &m.indices)?,
        false,
    ))
}

/// Uploads the cabinet meshes of `visuals` (UV meshes where they have
/// UVs) placed by `room_from_cabinet`, with their textures (#114 KP-033). A mesh that cannot be
/// uploaded
/// is left out (one stderr line); a draw always has a mesh.
fn cabinet_draws(
    pbr: &mut PbrRenderer,
    visuals: &TableVisuals,
    room_from_cabinet: &Mat4,
    images: &[ImageData],
    cache: &mut TextureCache,
    studio: bool,
) -> Vec<CabinetDraw> {
    let mount = cabinet::action_mount(
        visuals.parts.generated_cabinet,
        &visuals.cabinet_meshes,
        visuals.cabinet_geometry.as_ref(),
    );
    let mut out = Vec::with_capacity(visuals.cabinet_meshes.len());
    for m in &visuals.cabinet_meshes {
        // At upload only. Keep the authored mesh and replay data intact.
        let mut detail = visuals
            .cabinet_geometry
            .as_ref()
            .filter(|_| studio)
            .and_then(|g| legs::finish(m, g).or_else(|| front::finish(m, g, visuals)));
        if let Some(mount) = &mount
            && matches!(
                m.name.as_str(),
                "cabinet.lockdown_bar" | "cabinet.backbox.grilles"
            )
        {
            cabinet::action_socket(detail.get_or_insert_with(|| m.clone()), mount);
        }
        if mount.is_some() && m.name == "cabinet.button.action" {
            cabinet::action_lens(detail.get_or_insert_with(|| m.clone()));
        }
        let m = detail.as_ref().unwrap_or(m);
        let (mesh, uv) = match upload_visual_mesh(pbr, m, true) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("pin_app: cabinet node {}: {e}; not drawn", m.name);
                continue;
            }
        };
        let texture = if uv {
            mesh_textures(pbr, m, images, cache)
        } else {
            None
        };
        let (model, part, axis) = cabinet::node_mount(m, mount.as_ref());
        let mut material = m.material;
        // The stock stainless hand rest is polished brighter than the
        // side channels. Preserve custom tints, wood and authored GLBs.
        if m.name == "cabinet.lockdown_bar"
            && visuals.parts.generated_cabinet
            && m.base_color_image.is_none()
            && material.metallic > 0.75
            && visuals
                .cabinet_geometry
                .as_ref()
                .is_some_and(|g| g.trim.rail_colour == "#c0c0c0")
            && !dressing::period::active(&visuals.cabinet_meshes)
        {
            material.base_color[..3].copy_from_slice(&[0.76, 0.82, 0.89]);
        }
        if part == CabinetPart::StartButton {
            material.lamp_emissive = LIT_BUTTON_EMISSIVE;
        }
        out.push(CabinetDraw {
            name: m.name.clone(),
            draw: DrawItem {
                mesh,
                model: mul(room_from_cabinet, model),
                material,
                transparent: m.transparent,
                emission: 0.0,
                double_sided: m.double_sided,
            },
            texture,
            part,
            lamp: m.lamp,
            axis: transform_dir(room_from_cabinet, axis),
            uv,
        });
    }
    out
}

/// Draws a table frame into any colour target.
pub struct TableRenderer {
    format: wgpu::TextureFormat,
    layer_format: wgpu::TextureFormat,
    size: (u32, u32),
    pbr: PbrRenderer,
    max_texture_side: u32,
    quality: Option<RenderQuality>,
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
    /// The table's lamps as lights with their warm-up; its
    /// light list (the key lights then the lit lamps) is the frame's.
    lamps: LampLighting,
    mounted_lamps: Vec<MountedLamp>,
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
    probe_error_logged: bool,
    /// Room-frame table draws (`model` already composed with
    /// `room_from_table`).
    table_draws: Vec<(DrawItem, Option<usize>)>,
    /// The material textures of each table draw (`None`: untextured).
    table_textures: Vec<Option<MaterialTexturesId>>,
    /// The cabinet's draws (room frame, at rest), their textures, parts and
    /// room-frame travel axes (#114 KP-033).
    cabinet_draws: Vec<CabinetDraw>,
    /// The cabinet button of each flipper (`FlipperId` order).
    flipper_buttons: Vec<Option<CabinetInput>>,
    /// The plunger's dynamic-mesh slot and launch direction (table frame).
    plunger_slot: Option<(usize, [f32; 3])>,
    /// Start and action buttons pressed ([`set_cabinet_buttons`](Self::set_cabinet_buttons)).
    cabinet_buttons: (bool, bool),
    /// The cabinet motion of the last built frame.
    cabinet_motion: CabinetMotion,
    /// The material textures of each draw of the frame (reused buffer).
    frame_textures: Vec<Option<MaterialTexturesId>>,
    /// The frame's ambient environment ([`CABINET_ROOM_ENVIRONMENT`] with a
    /// cabinet, the room's otherwise).
    ambient: Environment,
    /// The floor and back wall (room frame).
    room_draws: Vec<DrawItem>,
    room_textures: [Option<MaterialTexturesId>; 2],
    ball_mesh: MeshId,
    /// The balls' marks (rotation shows).
    mark_mesh: MeshId,
    /// The moving parts (mech nodes, bats) and the held-ball rule (#108).
    parts: PartDraws,
    /// The `[backbox]` scene composited into the backglass (Subphase 5.5).
    backbox: Option<BackboxDraw>,
    flippers: Vec<FlipperOutline>,
    draws: Vec<DrawItem>,
    motion: Vec<MotionBall>,
    displays: DisplaySet,
    score: Option<ScoreDisplayModel>,
    /// The displays on the 3D backbox (#115 KP-034; empty when not shown).
    backbox_displays: BackboxDisplays,
    /// The score content shown instead of the composed one
    /// ([`set_display_content_override`](Self::set_display_content_override)).
    content_override: Option<DisplayContent>,
    /// The tick and lamps the backbox textures were last brought up to date
    /// for (`None` after a display command or an override change): a
    /// second update for the same snapshot composes nothing.
    backbox_key: Option<(u64, u32, [f32; pin_core::snapshot::MAX_LAMPS])>,
    overlay: Option<(DebugRenderer, DebugLines, Vec<DebugLine>, Camera)>,
    hud: Option<HudOverlay>,
    display_commands: u64,
    /// Ball trails (#534 KP-237): settings, history, renderer.
    trails: Trails,
}

/// The ball-trail state of a [`TableRenderer`] (#534 KP-237): presentation
/// only, fed from the published snapshot and the held-ball rule.
struct Trails {
    device: wgpu::Device,
    params: TrailParams,
    history: TrailHistory,
    /// Created on the first frame with trails on (and again if the main
    /// pass's sample count changes).
    renderer: Option<TrailRenderer>,
    /// Which ball each history slot follows.
    slots: TrailSlots,
    /// This frame's samples by history slot (reused buffer).
    samples: [Option<TrailSample>; pin_core::snapshot::MAX_BALLS],
    /// Tick of the last recorded frame.
    last_tick: Option<u64>,
    /// Radius and trail tint of each built-in ball profile (by id), then
    /// the fallback for unknown ids, computed once (the profile lookups
    /// allocate; the per-frame hook must not).
    looks: Vec<(f32, [f32; 3])>,
}

impl Trails {
    fn new(device: &wgpu::Device) -> Trails {
        let count = pin_core::profiles::builtin_profiles().count();
        let looks = (0..=count)
            .map(|i| {
                let id = pin_core::ProfileId(u16::try_from(i).unwrap_or(u16::MAX));
                (default_ball_radius(id), trail_tint(id))
            })
            .collect();
        Trails {
            looks,
            device: device.clone(),
            params: TrailParams::default(),
            history: TrailHistory::new(),
            renderer: None,
            slots: TrailSlots::default(),
            samples: [None; pin_core::snapshot::MAX_BALLS],
            last_tick: None,
        }
    }
}

/// Linear RGB tint of a ball profile's trail: its material's base colour
/// scaled so the brightest channel is 0.9 (a dark fluorescent core gives
/// its hue at a visible level).
fn trail_tint(profile: pin_core::ProfileId) -> [f32; 3] {
    let c = ball_material(profile).params().base_color;
    let max = c[0].max(c[1]).max(c[2]);
    if max > 1e-6 && max.is_finite() {
        [c[0], c[1], c[2]].map(|v| (v / max * 0.9).clamp(0.0, 1.0))
    } else {
        [0.9; 3]
    }
}

/// The trail samples of one frame: entry `i` is ball `i` where it is drawn
/// (`ball_at[i]`, table frame, moved to the room frame by `room_from_table`)
/// with the radius and tint `looks` gives for its profile (index = profile
/// id, the last entry for any other id), or `None` when it is absent,
/// hidden in a mechanism (`ball_at[i] == None`) or drawn in the backbox
/// (`in_backbox`). Never allocates.
fn trail_samples(
    balls: &[pin_core::snapshot::BallState],
    ball_at: &[Option<[f32; 3]>],
    in_backbox: &dyn Fn(&pin_core::snapshot::BallState) -> bool,
    room_from_table: &Mat4,
    looks: &[(f32, [f32; 3])],
    out: &mut [Option<TrailSample>],
) {
    for (i, o) in out.iter_mut().enumerate() {
        *o = match (balls.get(i), ball_at.get(i).copied().flatten()) {
            (Some(b), Some(at)) if !in_backbox(b) => {
                let (radius, tint) = looks
                    .get(b.profile.index())
                    .or(looks.last())
                    .copied()
                    .unwrap_or((0.0135, [0.9; 3]));
                Some(TrailSample {
                    position: transform_point(room_from_table, at),
                    radius,
                    tint,
                    layer: b.layer,
                })
            }
            _ => None,
        };
    }
}

impl TableRenderer {
    /// Live balls for the camera, excluding inactive slots and stored balls.
    pub fn camera_balls<'a>(
        &self,
        snapshot: &'a FrameStateSnapshot,
    ) -> &'a [pin_core::snapshot::BallState] {
        self.parts.camera_feed.live(snapshot)
    }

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
        let mut opts = opts;
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut quality = opts.quality.map(RenderQuality::settings);
        let max_texture_side = ctx.device().limits().max_texture_dimension_2d;
        let (rw, rh) = scene_size(opts.quality, width, height, max_texture_side);
        let mut pbr = PbrRenderer::new(ctx, rw, rh)?;
        // #532 KP-235: an anti-aliasing mode the adapter lacks (MSAA 8x on
        // a device with 1 and 4 only) falls back to the next lower one, with
        // one log line giving the reason. The browser presets fit the WebGL2
        // capabilities, so its build leaves this out (download size budget).
        #[cfg(not(target_arch = "wasm32"))]
        if let (Some(q), Some(preset)) = (&mut quality, opts.quality) {
            let resolved = q.resolved(pbr.aa_capabilities());
            if let Some(reason) = &resolved.aa.reason {
                eprintln!("pin_app: {} render quality: {reason}", preset.label());
            }
            *q = resolved.settings;
        }
        if let Some(q) = quality {
            opts.post = PostConfig {
                exposure: opts.post.exposure,
                tone_map: opts.post.tone_map,
                ..q.post
            };
            if opts.shadows.enabled {
                opts.shadows = q.shadows;
            }
        }
        pbr.set_msaa_samples(opts.post.aa.samples())?;
        let mut post = PostChain::new(ctx, rw, rh, format)?;
        post.set_config(opts.post);
        // The preset's upscaler and anisotropic filtering (both apply live).
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(q) = quality {
            post.set_upscale(q.upscale);
            pbr.set_anisotropy(q.anisotropy);
        }
        let images = capped_images(
            &visuals.images,
            quality.map_or(u32::MAX, |q| q.texture_cap.min(max_texture_side)),
        );
        let plan = visuals.plan_bounds();
        let room_from_table = room_from_plan(sanitize_pitch_deg(visuals.pitch_deg), plan);
        let has_cabinet =
            visuals.room_from_cabinet().is_some() && !visuals.cabinet_meshes.is_empty();
        let studio = has_cabinet && opts.shadows.enabled;
        if opts.shadows.enabled {
            // Keep the original shoulder light for bare playfields. Centre
            // the shadow footprint in room space, including floor and legs.
            use super::materials::{STUDIO_COLOR, STUDIO_DIRECTION, STUDIO_IRRADIANCE};
            let (direction, color, irradiance) = if studio {
                (STUDIO_DIRECTION, STUDIO_COLOR, STUDIO_IRRADIANCE)
            } else {
                ([0.55, 0.35, -1.0], [1.0, 0.94, 0.86], 2.65)
            };
            let (min, max) = plan;
            let center = transform_point(
                &room_from_table,
                [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5, 0.0],
            );
            pbr.set_key_light(Some(KeyLight {
                direction,
                color,
                irradiance,
                center,
                radius: (max[1] - min[1]).max(max[0] - min[0]).max(1.5),
            }));
            pbr.set_shadow_settings(opts.shadows);
        }
        let mut table_draws = Vec::with_capacity(visuals.meshes.len());
        let mut table_textures = Vec::with_capacity(visuals.meshes.len());
        let mut texture_cache = Vec::new();
        // Moving parts follow their slot or flipper each frame; hidden ones
        // are drawn by another node (#108 KP-027).
        let mut parts = PartDraws::default();
        for (i, m) in visuals.meshes.iter().enumerate() {
            let motion = visuals.parts.binding(i);
            if motion == Some(super::mechs::PartMotion::Hidden) {
                continue;
            }
            let (id, uv) = upload_visual_mesh(&mut pbr, m, false)?;
            let texture = if uv {
                mesh_textures(&mut pbr, m, &images, &mut texture_cache)
            } else {
                None
            };
            let draw = DrawItem {
                mesh: id,
                model: mul(&room_from_table, &m.model),
                material: m.material,
                transparent: m.transparent,
                emission: 0.0,
                double_sided: m.double_sided,
            };
            match motion {
                Some(motion) => parts.add(draw, m, texture, motion),
                None => {
                    table_textures.push(texture);
                    table_draws.push((draw, m.lamp));
                }
            }
        }
        let ball_mesh = pbr.upload_ball_sphere(&MeshGeometry::uv_sphere(1.0, 24, 12))?;
        let mark_mesh = pbr.upload_mesh(&ball_marks())?;
        let room = room_geometry(&room_from_table, visuals.bounds);
        let mut room_draws = Vec::with_capacity(2);
        // With a cabinet the floor is darker (tuned for the
        // machine, #114 KP-033); without one the room is as before.
        let mut room_textures = [None; 2];
        for (i, g) in [&room.floor, &room.wall].into_iter().enumerate() {
            let mut material = room_material();
            if has_cabinet && i == 0 {
                material.base_color = [
                    CABINET_FLOOR_ALBEDO[0],
                    CABINET_FLOOR_ALBEDO[1],
                    CABINET_FLOOR_ALBEDO[2],
                    1.0,
                ];
            }
            let mesh = if studio {
                let (mesh, texture, finish) = room::finish(&mut pbr, visuals, &room, i == 0)?;
                material = finish;
                room_textures[i] = Some(texture);
                mesh
            } else {
                pbr.upload_mesh(g)?
            };
            room_draws.push(DrawItem {
                mesh,
                model: IDENTITY,
                material,
                transparent: false,
                emission: 0.0,
                double_sided: true,
            });
        }
        // The cabinet is uploaded last: every earlier mesh keeps its id.
        let mut cabinet_draws = match visuals.room_from_cabinet() {
            Some(room_from_cabinet) => cabinet_draws(
                &mut pbr,
                visuals,
                &room_from_cabinet,
                &images,
                &mut texture_cache,
                studio && visuals.parts.generated_cabinet,
            ),
            None => Vec::new(),
        };
        // Bats generated for flippers without a bat node, after the
        // cabinet (every earlier mesh keeps its id).
        for g in &visuals.parts.generated {
            let id = match pbr.upload_mesh_data(&g.mesh.positions, &g.mesh.normals, &g.mesh.indices)
            {
                Ok(id) => id,
                Err(e) => {
                    eprintln!("pin_app: bat {}: {e}; not drawn", g.mesh.name);
                    continue;
                }
            };
            let draw = DrawItem {
                mesh: id,
                model: mul(&room_from_table, &g.mesh.model),
                material: g.mesh.material,
                transparent: g.mesh.transparent,
                emission: 0.0,
                double_sided: g.mesh.double_sided,
            };
            parts.add(
                draw,
                &g.mesh,
                None,
                super::mechs::PartMotion::Flipper {
                    flipper: g.flipper,
                    body: g.body,
                },
            );
        }
        parts.camera_feed = visuals.parts.camera_feed.clone();
        parts.finish(&visuals.parts.holes);
        // The displays on the backbox quads (#115 KP-034):
        // their materials are created after every other one, so earlier
        // ids are unchanged; without them nothing here changes the frame.
        let period =
            visuals.parts.generated_cabinet && dressing::period::active(&visuals.cabinet_meshes);
        let backbox_displays = match (&visuals.displays, &visuals.cabinet_geometry) {
            (Some(assets), Some(geometry))
                if opts.backbox_displays && !cabinet_draws.is_empty() =>
            {
                // A 16:9 meter fills the period fascia in place of
                // the standard 4:1 score slot. Cabinet metadata is unchanged.
                let meter;
                let geometry = if period {
                    meter = dressing::period::meter_geometry(geometry);
                    &meter
                } else {
                    geometry
                };
                let mut b = BackboxDisplays::new(
                    ctx,
                    &mut pbr,
                    assets,
                    geometry,
                    quality.map_or(u32::MAX, |q| q.display_cap),
                    |name| {
                        cabinet_draws
                            .iter()
                            .position(|c| c.name == name)
                            .map(|i| (i, cabinet_draws[i].uv))
                    },
                );
                if b.translite.is_some()
                    && let Some(scene) = &visuals.parts.backbox
                {
                    b.bind_scene(BackboxDraw::new(
                        ctx,
                        pin_render::displays::DISPLAY_TEXTURE_FORMAT,
                        scene,
                    ));
                }
                let bound = [
                    b.translite.as_ref().map(|q| (q.draw, q.material)),
                    b.score.as_ref().map(|q| (q.draw, q.material)),
                ];
                for (draw, material) in bound.into_iter().flatten() {
                    let c = &mut cabinet_draws[draw];
                    c.draw.material = backbox_display_material();
                    c.draw.transparent = false;
                    c.draw.emission = 0.0;
                    c.texture = Some(material);
                }
                b
            }
            _ => BackboxDisplays::default(),
        };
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
        if studio {
            // The old four centreline lights reflected as a row of white
            // discs down the glass. Move the fill outside the side rails,
            // using the warm directional key for the central playfield.
            let center = transform_point(
                &room_from_table,
                [
                    (plan.0[0] + plan.1[0]) * 0.5,
                    (plan.0[1] + plan.1[1]) * 0.5,
                    0.0,
                ],
            );
            super::materials::place_studio_fills(&mut lights, center);
        } else {
            if has_cabinet {
                // The unshadowed path still has a glass cover. Keep
                // the four neutral fills just outside the cabinet so
                // their specular images leave the central shots clear.
                for (i, light) in lights.iter_mut().enumerate() {
                    light.position[0] += if i % 2 == 0 { -0.70 } else { 0.70 };
                }
            }
            lights.push(room_key_light());
        }
        if studio {
            room::furnish(&mut pbr, &room.wall, &mut room_draws, &mut lights)?;
        }
        let mut lamps = LampLighting::new(&visuals.lamp_sources, &room_from_table);
        if studio {
            pbr.set_cabinet_lighting(true);
            if period {
                lamps.incandescent_rails(plan, &room_from_table);
            } else {
                room::rail_fixtures(&mut pbr, &mut room_draws, &mut lamps, plan, room_from_table)?;
            }
        }
        let probes = if quality.is_some_and(|q| !q.probe_captures) {
            None
        } else {
            match OctahedralProbes::new(ctx, &pbr, ProbeConfig::default()) {
                Ok(p) => Some(p),
                Err(e) => {
                    eprintln!(
                        "pin_app: ball reflection probes unavailable ({e}); balls reflect the environment only"
                    );
                    None
                }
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
            model.set_fonts(d.fonts.clone());
            model.set_persist_names(&d.persist_names);
            if let Some(ScoreRenderer::Lcd(lcd)) = &mut displays.score {
                lcd.set_fonts(ctx, &d.fonts);
            }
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
        // The backbox scene is drawn only into a backglass (Subphase 5.5).
        let backbox = match (&visuals.parts.backbox, &displays.backglass) {
            (Some(assets), Some(_)) => BackboxDraw::new(ctx, layer_format, assets),
            _ => None,
        };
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
        // Flush the pending buffer/texture uploads queued above: wgpu keeps them
        // (with their staging memory) until the next submit, so a renderer
        // dropped before its first frame would never release them (#438).
        ctx.queue().submit([]);
        Ok(TableRenderer {
            format,
            layer_format,
            size: (width, height),
            camera: table_frame_camera(&room_camera, &room_from_table),
            room_camera,
            camera_set: false,
            room_from_table,
            pbr,
            max_texture_side,
            quality: opts.quality,
            post,
            plan,
            lights,
            lamps,
            mounted_lamps: visuals.parts.mounted_lamps.clone(),
            probes,
            environment,
            balls: Vec::with_capacity(pin_core::snapshot::MAX_BALLS),
            prepared: None,
            probe_error_logged: false,
            table_draws,
            table_textures,
            cabinet_draws,
            flipper_buttons: visuals.flipper_buttons.clone(),
            plunger_slot: visuals.plunger_slot,
            cabinet_buttons: (false, false),
            cabinet_motion: CabinetMotion::default(),
            frame_textures: Vec::new(),
            ambient: if studio {
                super::materials::STUDIO_AMBIENT
            } else if has_cabinet {
                CABINET_ROOM_ENVIRONMENT
            } else {
                ROOM_ENVIRONMENT
            },
            room_draws,
            room_textures,
            ball_mesh,
            mark_mesh,
            parts,
            backbox,
            flippers: visuals.flippers.clone(),
            draws: Vec::new(),
            motion: Vec::new(),
            displays,
            score,
            backbox_displays,
            content_override: None,
            backbox_key: None,
            overlay,
            hud,
            display_commands: 0,
            trails: Trails::new(ctx.device()),
        })
    }

    /// Sets the ball trail settings (#534 KP-237; applied from the next
    /// frame). Turning trails off forgets their history.
    /// A quality preset caps the length at its
    /// [`trail_max_length_ms`](pin_render::post::QualitySettings::trail_max_length_ms)
    /// (#532 KP-235).
    pub fn set_trails(&mut self, params: TrailParams) {
        let mut params = params.sanitized();
        if let Some(q) = self.quality {
            params.length_ms = params.length_ms.min(q.settings().trail_max_length_ms);
        }
        if !params.enabled {
            self.trails.history.clear();
            self.trails.slots = TrailSlots::default();
            self.trails.last_tick = None;
        }
        self.trails.params = params;
        self.pbr.set_keep_msaa_color(params.enabled);
    }

    /// The ball trail settings in effect ([`set_trails`](Self::set_trails)).
    pub fn trails(&self) -> TrailParams {
        self.trails.params
    }

    /// The ball trail history (room frame), as recorded by the playfield
    /// frames drawn with trails on.
    pub fn trail_history(&self) -> &TrailHistory {
        &self.trails.history
    }

    /// Vertices of the ball trails drawn in the last playfield frame (0:
    /// none drawn).
    pub fn trail_vertex_count(&self) -> usize {
        self.trails
            .renderer
            .as_ref()
            .map_or(0, TrailRenderer::last_vertex_count)
    }

    /// Records `snap`'s drawn balls into the trail history (every playfield
    /// frame does this after building the frame; a no-op with trails off).
    /// A ball held in a mechanism or drawn in the backbox records nothing,
    /// which breaks its trail. The snapshot's ball list is dense, so a ball
    /// keeps its history slot by its motion, not its index. Frames less than
    /// [`SAMPLE_INTERVAL_TICKS`] apart after the last recorded one are
    /// skipped (a tick going backwards always records, which clears the
    /// history). Never allocates.
    pub fn update_trails(&mut self, snap: &FrameStateSnapshot) {
        let t = &mut self.trails;
        if !t.params.enabled {
            return;
        }
        if t.last_tick
            .is_some_and(|last| snap.tick >= last && snap.tick - last < SAMPLE_INTERVAL_TICKS)
        {
            return;
        }
        let backbox = self.backbox.as_ref();
        let mut by_ball = [None; pin_core::snapshot::MAX_BALLS];
        trail_samples(
            snap.balls(),
            &self.parts.ball_at,
            &|b| backbox.is_some_and(|bb| bb.owns(b)),
            &self.room_from_table,
            &t.looks,
            &mut by_ball,
        );
        let elapsed = t.last_tick.and_then(|last| snap.tick.checked_sub(last));
        t.samples = [None; pin_core::snapshot::MAX_BALLS];
        let assigned = t.slots.assign(elapsed, snap.balls());
        for (sample, a) in by_ball.into_iter().zip(assigned) {
            let Some(a) = a else { continue };
            if a.joined {
                t.history.clear_slot(a.slot);
            }
            t.samples[a.slot] = sample;
        }
        t.history.record(snap.tick, &t.samples);
        t.last_tick = Some(snap.tick);
    }

    /// Draws the ball trails over the main pass's HDR image, depth-tested
    /// against its depth, before the post chain (#534 KP-237). Nothing is
    /// recorded with trails off.
    fn encode_trails(&mut self, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder) {
        let t = &mut self.trails;
        if !t.params.enabled {
            return;
        }
        let ms = self.pbr.msaa_color_view();
        let samples = if ms.is_some() {
            self.pbr.msaa_samples()
        } else {
            1
        };
        if t.renderer.as_ref().map(TrailRenderer::sample_count) != Some(samples) {
            t.renderer = Some(TrailRenderer::with_samples(
                &t.device,
                pin_render::pbr::HDR_FORMAT,
                Some(pin_render::pbr::DEPTH_FORMAT),
                samples,
            ));
        }
        let Some(r) = t.renderer.as_mut() else {
            return;
        };
        let view_proj = self.room_camera.view_proj();
        let (color, resolve) = match ms {
            Some(ms) => (ms, Some(self.pbr.hdr_view())),
            None => (self.pbr.hdr_view(), None),
        };
        r.draw_resolved(
            encoder,
            queue,
            color,
            resolve,
            Some(self.pbr.depth_view()),
            &view_proj,
            &t.history,
            &t.params,
        );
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
    /// with its eye, target and up mapped into the room.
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
    /// A direct replacement is a cut. The live rig advances continuous
    /// motion with the previous view retained between adjacent frames.
    pub fn set_camera(&mut self, camera: PbrCamera) {
        self.post.reset_camera_history();
        self.advance_camera(camera);
    }

    /// Update a continuous camera path, retaining the previous presented
    /// view for motion blur. Use [`Self::set_camera`] on a cut.
    pub fn advance_camera(&mut self, camera: PbrCamera) {
        self.camera_set = true;
        self.room_camera = camera;
        self.update_cameras();
    }

    /// The rigid table → room transform (column-major `m[col][row]`): a
    /// rotation about +x by the table's pitch (`meta.pitch_deg`,
    /// sanitised), then the translation that puts the centre of the
    /// playfield's front edge at `(0, 0, 0.80)` m.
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
        let (rw, rh) = scene_size(self.quality, width, height, self.max_texture_side);
        self.pbr.resize(rw, rh)?;
        self.post.resize(rw, rh)?;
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
        self.backbox_key = None;
        let Some(model) = &mut self.score else {
            return;
        };
        match cmd {
            DisplayCommand::Scene(id) => model.scenes_mut().show(id, now_ms),
            DisplayCommand::SceneAt { id, tick } => model.scenes_mut().show(id, tick),
            DisplayCommand::Persist { key, value } => {
                model.persist_mut().set(key.0, value);
            }
            DisplayCommand::Score { player, score } => model.set_score_at(player, score, now_ms),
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

    /// Shows `content` on the score display instead of the content the
    /// score model composes for each frame, while it is `Some` (#115
    /// KP-034): on the backbox's score display quad and in the
    /// score display's PiP or window alike. `None` returns to the composed
    /// content. A diagnostic and test seam (for example an all-lit or
    /// all-off DMD frame); content of the other display mode than the
    /// table's is ignored by the display, as any content is.
    pub fn set_display_content_override(&mut self, content: Option<DisplayContent>) {
        self.content_override = content;
        self.backbox_key = None;
    }

    /// `(translite on the backbox, score display on the backbox)` (#115
    /// KP-034): `true` only when that quad's display texture
    /// is bound and drawn, i.e. [`TableRenderOptions::backbox_displays`] is
    /// on, the table has that display, a cabinet is drawn whose
    /// `cabinet.glb` has the quad ([`BACKBOX_TRANSLITE_NODE`],
    /// [`BACKBOX_DISPLAY_NODE`]) with UVs, and its texture was created.
    /// The app drops the PiP of a display shown here unless `show_pip` is
    /// on ([`filter_pip_routes`](super::filter_pip_routes)).
    pub fn backbox_shows_displays(&self) -> (bool, bool) {
        self.backbox_displays.shown()
    }

    /// Brings the backbox display textures up to date for `snap` (#115
    /// KP-034): the score display with the composed content
    /// of `snap.tick` (or the override,
    /// [`set_display_content_override`](Self::set_display_content_override)),
    /// the translite with `snap.lamps`. Each texture redraws, in one submit
    /// on the queue it was created with, only when its content changed;
    /// returns which redrew `(translite, score display)`. A second call for
    /// a snapshot of the same tick and lamps, with no display command or
    /// override change in between, does nothing. Every playfield
    /// frame calls it before it encodes the scene (the redraw is submitted
    /// before the frame that samples it); a caller that serialises queue
    /// submissions (the app's presenter threads) calls it first under its
    /// lock, which leaves the frame's own call nothing to do.
    pub fn update_backbox_displays(&mut self, snap: &FrameStateSnapshot) -> (bool, bool) {
        let revision = self.score.as_ref().map_or(0, |m| m.video_revision());
        if self.backbox_displays.shown() == (false, false)
            || self.backbox_key.as_ref().is_some_and(|(tick, rev, lamps)| {
                *tick == snap.tick && *rev == revision && *lamps == snap.lamps
            })
        {
            return (false, false);
        }
        self.backbox_key = Some((snap.tick, revision, snap.lamps));
        let composed;
        let content = match (&self.content_override, &self.score) {
            (Some(c), _) => Some(c),
            (None, Some(model)) if self.backbox_displays.score.is_some() => {
                composed = model.compose(snap.tick);
                Some(&composed)
            }
            _ => None,
        };
        self.backbox_displays.update(content, snap)
    }

    /// Redraws of the backbox display textures since construction
    /// `(translite, score display)` (0 for a quad not shown): evidence that
    /// they redraw only on change (#115 KP-034 tests).
    #[doc(hidden)]
    pub fn backbox_redraw_counts(&self) -> (u64, u64) {
        self.backbox_displays.redraw_counts()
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
    /// If the target formats of `layers` differ from this renderer's formats.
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
    /// lamps), the draws (table draws with their lamp-tagged
    /// emission at the warmed-up level, the room, balls, flippers), the
    /// motion-blur balls and the reflective balls (room frame).
    fn build_frame(&mut self, snap: &FrameStateSnapshot) {
        self.lamps.update(snap);
        for lamp in &self.mounted_lamps {
            self.lamps.move_source(
                lamp.lamp,
                transform_point(&self.room_from_table, lamp.position(snap)),
            );
        }
        self.lamps.build(&self.lights, snap.gi);
        self.draws.clear();
        self.frame_textures.clear();
        for ((d, lamp), t) in self.table_draws.iter().zip(&self.table_textures) {
            let mut d = *d;
            if let Some(l) = lamp {
                self.lamps.illuminate(*l, snap.gi, &mut d);
            }
            self.draws.push(d);
            self.frame_textures.push(*t);
        }
        self.draws.extend_from_slice(&self.room_draws);
        self.frame_textures.extend_from_slice(&self.room_textures);
        self.frame_textures.resize(self.draws.len(), None);
        // The cabinet (#114 KP-033): its moving nodes from this snapshot,
        // computed in the same call as the bats below.
        let (start, action) = self.cabinet_buttons;
        let motion = CabinetMotion::of(
            snap,
            &self.flipper_buttons,
            self.plunger_slot,
            start,
            action,
        );
        self.cabinet_motion = motion;
        for c in &self.cabinet_draws {
            let mut d = c.draw;
            let off = motion.offset_m(c.part);
            if off != 0.0 {
                d.model = translated(&d.model, c.axis, off);
            }
            d.emission = if c.part == CabinetPart::ActionButton {
                cabinet::action_emission(&mut d.material, c.lamp, snap, motion.action)
            } else {
                motion.emission(c.part)
            };
            self.draws.push(d);
            self.frame_textures.push(c.texture);
        }
        // The moving mech nodes, posed from their slots.
        let m = self.room_from_table;
        self.parts.push_mechs(
            snap,
            &self.lamps,
            &m,
            &self.flippers,
            &mut self.draws,
            &mut self.frame_textures,
        );
        // Balls: held ones sink and hide; backbox balls are
        // drawn in the backbox; each ball turns with its orientation.
        self.parts
            .update_balls(snap, &|b: &pin_core::snapshot::BallState| {
                default_ball_radius(b.profile)
            });
        self.motion.clear();
        self.balls.clear();
        for (i, b) in snap.balls().iter().enumerate() {
            let Some(at) = self.parts.ball_at.get(i).copied().flatten() else {
                continue;
            };
            if self.backbox.as_ref().is_some_and(|bb| bb.owns(b)) {
                continue;
            }
            let r = default_ball_radius(b.profile);
            let model = mul(&m, &ball_model(at, r, b.orientation));
            self.balls.push(ReflectiveBall {
                position: transform_point(&m, at),
                radius: r,
                draw: self.draws.len(),
            });
            let kind = ball_material(b.profile);
            let mut ball = DrawItem::new(self.ball_mesh, model, kind);
            if kind == MaterialKind::UvEmissive {
                // The polished resin shell reflects the live table lights
                // independently of the GI-driven fluorescent core.
                ball.material.roughness = 0.22;
                ball.material.clearcoat = 1.0;
                ball.material.clearcoat_roughness = 0.12;
            }
            self.draws.push(ball);
            self.frame_textures.push(None);
            let mut mark = DrawItem::new(self.mark_mesh, model, MaterialKind::Rubber);
            mark.material.base_color = BALL_MARK_COLOR;
            self.draws.push(mark);
            self.frame_textures.push(None);
            // Motion blur projects through the room camera: room position
            // and velocity.
            let mut mb = MotionBall::from_state(b, r);
            mb.position = transform_point(&m, at);
            mb.velocity = transform_dir(&m, mb.velocity);
            self.motion.push(mb);
        }
        if self.pbr.shadow_settings().enabled {
            // Exactly the visible balls (including the sink animation)
            // in the same room frame and with the same profile radii.
            const _: () = assert!(pin_core::snapshot::MAX_BALLS <= MAX_SHADOW_SPHERES);
            let mut spheres = [ShadowSphere {
                center: [0.0; 3],
                radius: 0.0,
            }; MAX_SHADOW_SPHERES];
            for (sphere, ball) in spheres.iter_mut().zip(&self.balls) {
                *sphere = ShadowSphere {
                    center: ball.position,
                    radius: ball.radius,
                };
            }
            self.pbr.set_contact_spheres(&spheres[..self.balls.len()]);
        }
        // The bats last: details, then one body per flipper (`FlipperId`
        // order), each at its published angle and zipper offset.
        self.parts.push_bats(
            snap,
            &self.lamps,
            &m,
            &self.flippers,
            &mut self.draws,
            &mut self.frame_textures,
        );
    }

    /// Brings the balls' reflection probes up to date for `snap` (the ball reflects the room, the
    /// lit inserts and the key lights):
    /// builds the frame, updates the backbox textures before sampling
    /// them in reflections and captures up to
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
        self.prepare_with_submit(ctx, snap, &mut |cb| {
            ctx.queue().submit([cb]);
        })
    }

    /// Bracket each probe submission separately for diagnostic GPU timestamps.
    #[cfg(feature = "gpu-tests")]
    pub fn benchmark_reflections(
        &mut self,
        ctx: &GpuContext,
        snap: &FrameStateSnapshot,
        submit: &mut dyn FnMut(wgpu::CommandBuffer),
    ) -> Result<(), GpuError> {
        self.prepare_with_submit(ctx, snap, submit)
    }

    fn prepare_with_submit(
        &mut self,
        ctx: &GpuContext,
        snap: &FrameStateSnapshot,
        submit: &mut dyn FnMut(wgpu::CommandBuffer),
    ) -> Result<(), GpuError> {
        self.prepared = None;
        self.build_frame(snap);
        // A textured probe is the first consumer of the in-world displays.
        // Waiting for the main pass reflects blank textures on frame one
        // and the preceding score or lamp state on later changes. The
        // per-snapshot cache keeps the main pass from submitting twice.
        if self.probes.is_some() && !self.balls.is_empty() {
            self.update_backbox_displays(snap);
        }
        let Some(probes) = &mut self.probes else {
            return Ok(());
        };
        let frame = scene_frame(
            &self.room_camera,
            self.lamps.lights(),
            &self.draws,
            snap.gi,
            self.ambient,
        );
        let materials = (!self.balls.is_empty() && self.frame_textures.iter().any(Option::is_some))
            .then_some(self.frame_textures.as_slice());
        probes.prepare_cube_with_submit(
            ctx,
            &mut self.pbr,
            &frame,
            materials,
            &self.balls,
            submit,
        )?;
        self.prepared = Some((snap.tick, self.balls.len()));
        Ok(())
    }

    /// An error invalidates the prepared binding before encoding. Retry
    /// on the next frame, reporting only the first failure per renderer.
    pub(in crate::orchestrator) fn prepare_frame_reflections(
        &mut self,
        ctx: &GpuContext,
        snap: &FrameStateSnapshot,
        submit: &mut dyn FnMut(wgpu::CommandBuffer),
    ) {
        self.prepare_live(
            |r| r.prepare_with_submit(ctx, snap, submit),
            |e| eprintln!("pin_app: ball reflection probes: {e}; using room environment"),
        );
    }

    fn prepare_live(
        &mut self,
        capture: impl FnOnce(&mut Self) -> Result<(), GpuError>,
        warn: impl FnOnce(GpuError),
    ) {
        if let Err(error) = capture(self) {
            // Even a partially completed capture must not be sampled.
            self.prepared = None;
            if !std::mem::replace(&mut self.probe_error_logged, true) {
                warn(error);
            }
        }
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
    /// the table's lit lamps at their warmed-up level.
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

    /// Sets whether the cabinet's start and action buttons are held: from the next frame a held
    /// button is pressed in by
    /// 4 mm and lit. Start presses along +y, the generated lockdown bar
    /// action switch along -z. Both are released by default.
    pub fn set_cabinet_buttons(&mut self, start: bool, action: bool) {
        self.cabinet_buttons = (start, action);
    }

    /// The start and action buttons as last given to
    /// [`set_cabinet_buttons`](Self::set_cabinet_buttons).
    pub fn cabinet_buttons(&self) -> (bool, bool) {
        self.cabinet_buttons
    }

    /// Number of cabinet nodes drawn (0 when the table has no cabinet:
    /// its frames are drawn exactly as without one).
    pub fn cabinet_node_count(&self) -> usize {
        self.cabinet_draws.len()
    }

    /// The room-frame model matrix cabinet node `name` was drawn with in
    /// the last built frame (at rest before any frame), or `None` for a
    /// node that is not drawn (the buttons and the plunger
    /// rod move along their travel axes).
    pub fn cabinet_node_model(&self, name: &str) -> Option<Mat4> {
        let c = self.cabinet_draws.iter().find(|c| c.name == name)?;
        let off = self.cabinet_motion.offset_m(c.part);
        Some(if off != 0.0 {
            translated(&c.draw.model, c.axis, off)
        } else {
            c.draw.model
        })
    }

    /// The draws of the last built frame (room frame): the static table
    /// meshes, the floor and back wall, the cabinet nodes, the moving mech
    /// nodes posed from their slots, each drawn ball followed by its marks,
    /// the bats' rubbers and shafts, then the bat bodies last (one per
    /// flipper with a bat, `FlipperId` order; #108 KP-027).
    pub fn frame_draws(&self) -> &[DrawItem] {
        &self.draws
    }

    /// How many draws of the last built frame are textured.
    pub fn frame_textured_draws(&self) -> usize {
        self.frame_textures.iter().filter(|t| t.is_some()).count()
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
        self.update_trails(snap);
        // The backbox display textures redraw (and submit) before this
        // frame, which samples them, is submitted (#115 KP-034).
        self.update_backbox_displays(snap);
        let frame = scene_frame(
            &self.room_camera,
            self.lamps.lights(),
            &self.draws,
            snap.gi,
            self.ambient,
        );
        // Each ball and its orientation mark share one motion sample.
        self.post.set_motion_draws(
            &mut self.pbr,
            self.balls
                .iter()
                .enumerate()
                .flat_map(|(i, ball)| [(ball.draw, i), (ball.draw + 1, i)]),
        );
        let binding = match &self.probes {
            Some(p) if prepared == Some((snap.tick, self.balls.len())) => p.binding(),
            _ => self.environment.binding(),
        };
        // A textured playfield, cabinet or backbox must not disconnect
        // the balls from their reflection atlas.
        let textured = self.frame_textures.iter().any(Option::is_some)
            && match self.pbr.encode_textured_reflected(
                encoder,
                &frame,
                &self.frame_textures,
                Some(&binding),
            ) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("pin_app: textured frame: {e}; drawn untextured");
                    false
                }
            };
        if !textured {
            self.pbr.encode_reflected(encoder, &frame, Some(&binding));
        }
        self.encode_trails(queue, encoder);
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
        if let Some(sr) = &mut self.displays.score {
            match (&self.content_override, &self.score) {
                (Some(content), _) => {
                    sr.update(queue, content);
                }
                (None, Some(model)) => {
                    let content = model.compose(snap.tick);
                    sr.update(queue, &content);
                }
                (None, None) => {}
            }
        }
        let backglass_here = routes
            .iter()
            .any(|r| r.window == window && r.role == SurfaceRole::Backglass);
        let composite =
            backglass_here && self.backbox.is_some() && self.displays.backglass.is_some();
        if !composite {
            return self.displays.encode_window(
                window,
                routes,
                encoder,
                layer_view,
                self.size,
                &snap.lamps,
            );
        }
        // The backglass with its backbox scene composited between the
        // translite layers (Subphase 5.5), then the other displays.
        let mut drawn = 0;
        if let (Some(bb), Some(bg)) = (&mut self.backbox, &mut self.displays.backglass) {
            bb.update(snap);
            for r in routes
                .iter()
                .filter(|r| r.window == window && r.role == SurfaceRole::Backglass)
            {
                if let Err(e) = pin_render::backbox::encode_backglass_with_backbox(
                    encoder,
                    layer_view,
                    self.size,
                    r.viewport,
                    &snap.lamps,
                    bg,
                    bb.behind,
                    &mut bb.renderer,
                ) {
                    eprintln!("pin_app: backbox: {e}; the backglass is drawn without it");
                    bg.encode(encoder, layer_view, self.size, r.viewport, &snap.lamps);
                }
                drawn += 1;
            }
        }
        let backglass = self.displays.backglass.take();
        drawn += self.displays.encode_window(
            window,
            routes,
            encoder,
            layer_view,
            self.size,
            &snap.lamps,
        );
        self.displays.backglass = backglass;
        drawn
    }

    /// Whether the table's `[backbox]` scene is drawn into the backglass
    /// (Subphase 5.5): it loaded, and the table has a backglass.
    pub fn has_backbox(&self) -> bool {
        self.backbox.is_some()
    }

    /// Number of moving part draws (mech nodes, bat bodies and details) the
    /// renderer poses each frame (#108 KP-027).
    pub fn moving_part_count(&self) -> usize {
        self.parts.mechs.len() + self.parts.bat_details.len() + self.parts.bat_bodies.len()
    }

    /// Renders one frame of `snap` offscreen (playfield + the displays of
    /// `routes` on window 0) and reads it back: RGBA8 (the stored bytes),
    /// row 0 at the top. [`encode_composited`](Self::encode_composited) draws
    /// displays into a twin-format scratch texture ([`LayerTarget::Intermediate`])
    /// when the layer format differs from the target format.
    ///
    /// # Errors
    /// Readback failures.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_to_image(
        &mut self,
        ctx: &GpuContext,
        routes: &[DisplayRoute],
        snap: &FrameStateSnapshot,
    ) -> Result<RgbaImage, GpuError> {
        let tex = self.render_to_texture(ctx, routes, snap);
        read_rgba8(ctx, &tex, self.format)
    }

    /// Browser counterpart of the native readback. Mapping yields to the event loop.
    #[cfg(target_arch = "wasm32")]
    pub async fn render_to_image_async(
        &mut self,
        ctx: &GpuContext,
        routes: &[DisplayRoute],
        snap: &FrameStateSnapshot,
    ) -> Result<RgbaImage, GpuError> {
        let tex = self.render_to_texture(ctx, routes, snap);
        let (buffer, padded) = copy_for_readback(ctx, &tex);
        let bytes = pin_render::gpu::read_buffer_async(ctx.device(), &buffer).await?;
        unpack_rgba8(&tex, self.format, padded, &bytes)
    }

    /// Comparison frame. Identical, unscripted state on all
    /// backends, rendered by the regular camera and scene paths. This never
    /// executes player scripts and does not depend on the frame clock.
    pub fn comparison_frame(
        ctx: &GpuContext,
        checked: &ValidatedTable,
    ) -> Result<(Self, FrameStateSnapshot), GpuError> {
        let visuals = TableVisuals::of(checked);
        let mut opts = TableRenderOptions::default();
        opts.post.aa = pin_render::post::AaMode::Off;
        let mut renderer = Self::new(
            ctx,
            wgpu::TextureFormat::Rgba8Unorm,
            (640, 360),
            &visuals,
            opts,
        )?;
        let plan = visuals.plan_bounds();
        let cabinet = visuals
            .cabinet_geometry
            .as_ref()
            .ok_or_else(|| GpuError::InvalidArgument("missing cabinet".into()))?;
        let frame = super::MachineFrame::from_table(plan, visuals.pitch_deg, cabinet);
        renderer.set_camera(super::CameraRig::static_camera(
            &frame,
            super::CameraPreset::Standard,
            640. / 360.,
        ));
        let mut snap = FrameStateSnapshot {
            tick: 1000,
            ball_count: 1,
            ..Default::default()
        };
        snap.balls[0].position_m = [
            (plan.0[0] + plan.1[0]) * 0.5,
            plan.0[1] + (plan.1[1] - plan.0[1]) * 0.28,
            0.0135,
        ];
        for (i, lamp) in snap.lamps.iter_mut().enumerate() {
            *lamp = if i % 3 == 0 { 0.6 } else { 0.0 }
        }
        Ok((renderer, snap))
    }

    fn render_to_texture(
        &mut self,
        ctx: &GpuContext,
        routes: &[DisplayRoute],
        snap: &FrameStateSnapshot,
    ) -> wgpu::Texture {
        let (w, h) = self.size;
        let layers = offscreen_layer_target(self.format, self.layer_format);
        let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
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
        self.prepare_frame_reflections(ctx, snap, &mut |cb| {
            ctx.queue().submit([cb]);
        });
        let mut comp = LayerCompositor::new(layers);
        // An isolated still has no preceding camera. Do not let this
        // readback become a previous view for a later frame either.
        self.post.reset_camera_history();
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
        self.post.reset_camera_history();
        ctx.queue().submit([enc.finish()]);
        tex
    }
}

/// The PBR frame of the room scene: `camera`, `lights`, `draws`, the
/// ambient `environment`, the room's background, the snapshot's GI tint.
fn scene_frame<'a>(
    camera: &'a PbrCamera,
    lights: &'a [PointLight],
    draws: &'a [DrawItem],
    gi: [f32; 4],
    environment: Environment,
) -> FrameDesc<'a> {
    let mut frame = FrameDesc::new(camera, lights, draws);
    frame.environment = environment;
    frame.clear = ROOM_CLEAR;
    frame.gi = gi;
    frame
}

/// Submit the same copy on every backend, then map on its own schedule.
fn copy_for_readback(ctx: &GpuContext, tex: &wgpu::Texture) -> (wgpu::Buffer, usize) {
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
    (buffer, padded)
}

#[cfg(not(target_arch = "wasm32"))]
/// Reads an 8-bit RGBA / BGRA texture back as RGBA (bounded wait).
fn read_rgba8(
    ctx: &GpuContext,
    tex: &wgpu::Texture,
    format: wgpu::TextureFormat,
) -> Result<RgbaImage, GpuError> {
    let device = ctx.device();
    let (buffer, padded) = copy_for_readback(ctx, tex);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    pin_render::gpu::wait_for_device(device, pin_render::gpu::READBACK_WAIT_TIMEOUT)
        .map_err(|e| GpuError::Readback(format!("poll: {e}")))?;
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| GpuError::Readback(format!("map: {e}")))?
        .map_err(|e| GpuError::Readback(format!("map: {e:?}")))?;
    let image = {
        let mapped = buffer
            .get_mapped_range(..)
            .map_err(|e| GpuError::Readback(format!("get_mapped_range: {e:?}")))?;
        unpack_rgba8(tex, format, padded, &mapped)
    };
    buffer.unmap();
    image
}

fn unpack_rgba8(
    tex: &wgpu::Texture,
    format: wgpu::TextureFormat,
    padded: usize,
    mapped: &[u8],
) -> Result<RgbaImage, GpuError> {
    let (w, h) = (tex.width(), tex.height());
    let row = w as usize * 4;
    let bgra = matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let mut out = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        for p in mapped[y * padded..y * padded + row].chunks_exact(4) {
            if bgra {
                out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            } else {
                out.extend_from_slice(p);
            }
        }
    }
    RgbaImage::from_rgba(w, h, out).ok_or_else(|| GpuError::Readback("image size".into()))
}

/// A generated finish may carry an instance sRGB colour after the
/// library id. Ordinary glTF names (including "insert #rrggbb") are opaque.
fn finish_name(name: &str) -> (&str, Option<[f32; 3]>) {
    if let Some(i) = name.find('#')
        && pin_core::schema::parts::is_valid_id(&name[..i])
        && let Some(rgb) = lamp_parse_color(&name[i..])
    {
        return (&name[..i], Some(rgb));
    }
    (name, None)
}

#[cfg(test)]
mod tests {
    #[test]
    fn part_finish_keeps_library_identity_and_linear_tint() {
        let (id, tint) = super::finish_name("rubber_white#ff0080");
        assert_eq!(id, "rubber_white");
        let [r, g, b] = tint.unwrap();
        assert_eq!([r, g], [1., 0.]);
        assert!((b - 0.21586).abs() < 1.0e-5);
        for plain in ["insert #ff0080", "chrome", "#123456", "chrome#äabcd"] {
            assert_eq!(super::finish_name(plain), (plain, None));
        }
    }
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

    /// The floor is at least 8 m × 8 m at z = 0, centred
    /// under the playfield; the back wall is at least 3 m high, as wide as
    /// the floor and 1.5 m behind the back edge; both face into the room
    /// (winding and normals agree); neither intersects the pitched
    /// playfield.
    #[test]
    fn room_floor_and_wall_clear_the_playfield() {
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
            uvs: Vec::new(),
            base_color_image: None,
            emissive_image: None,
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

    /// An explicit `position` (mm) becomes metres; a lamp with
    /// tagged meshes gets their centroid raised by the lift; a lamp with
    /// neither gets no source; sources come in lamp-index order.
    #[test]
    fn lamp_sources_positions() {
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

    #[test]
    fn spring_draw_only_moves_the_inferred_share_of_a_lamp() {
        use crate::orchestrator::view::PartBinding;
        let mut def = lamp_def("b", LampKind::Insert);
        let meshes = [
            tagged_mesh(Some(1), [0.3, 0.5, 0.01]),
            tagged_mesh(Some(1), [0.32, 0.5, 0.01]),
        ];
        let mut parts = TableParts::default();
        parts.bindings.push(PartBinding {
            mesh: 1,
            motion: PartMotion::Mech {
                slot: 0,
                motion: SlotMotion::Mounted,
            },
        });
        let inferred = |def: LampDef| {
            let defs = [def];
            let sources = lamp_sources(&defs, index_of, &meshes, &mut Vec::new());
            MountedLamp::inferred(&defs, index_of, &sources, &meshes, &parts)
        };
        let lamps = inferred(def.clone());
        let mut snap = FrameStateSnapshot::default();
        snap.push_dynamic_mesh(Default::default());
        let rest = lamps[0].position(&snap);
        snap.dynamic_meshes[0].position_m[1] = 0.01;
        assert!((lamps[0].position(&snap)[1] - rest[1] - 0.005).abs() < 1e-7);
        def.position = Some([320., 520., 10.]);
        assert!(inferred(def).is_empty());
    }

    /// Colour (sRGB `#rrggbb` to linear, defaults per kind, a
    /// malformed colour warns and uses the default), flasher radius (mm to
    /// m; unusable values warn and fall back; other kinds ignore it) and
    /// the response.
    #[test]
    fn lamp_sources_colour_radius_response() {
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

    /// R11: an unusable explicit position warns and falls back
    /// to the meshes' centroid, or gives no source.
    #[test]
    fn lamp_sources_bad_positions() {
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
    fn renderer_pitch_is_clamped() {
        let plan = ([0.0, 0.0], [0.52, 1.07]);
        for bad in [f32::NAN, f32::INFINITY, 90.0, -90.0] {
            assert_eq!(
                room_from_plan(sanitize_pitch_deg(bad), plan),
                room_from_plan(6.5, plan)
            );
        }
    }

    proptest::proptest! {
        #[test]
        fn preset_scale_rounds_up(w in 1u32..=u32::MAX,h in 1u32..=u32::MAX) {
            // #532 KP-235: every preset shades `ceil(side · percent / 100)`.
            for (q, percent) in [
                (RenderQuality::Minimum, 70u64),
                (RenderQuality::Low, 85),
                (RenderQuality::Ultra, 125),
            ] {
                let side = |s: u32| (u64::from(s) * percent).div_ceil(100).min(u64::from(u32::MAX)) as u32;
                proptest::prop_assert_eq!(scene_size(Some(q),w,h,u32::MAX),(side(w),side(h)));
            }
            proptest::prop_assert_eq!(scene_size(Some(RenderQuality::High),w,h,u32::MAX),(w,h));
            proptest::prop_assert_eq!(scene_size(Some(RenderQuality::Medium),w,h,u32::MAX),(w,h));
            proptest::prop_assert_eq!(scene_size(None,w,h,u32::MAX),(w,h));
        }
    }

    #[test]
    fn supersampling_fits_the_device_on_an_8k_display() {
        let mut custom = RenderQuality::Ultra.settings();
        custom.render_scale = 2.0;
        for preset in [RenderQuality::Ultra, RenderQuality::Custom(custom)] {
            assert_eq!(scene_size(Some(preset), 7680, 4320, 8192), (8064, 4536));
        }
    }

    #[test]
    fn texture_cap_preserves_aspect() {
        let images = [ImageData {
            width: 8,
            height: 2,
            rgba8: vec![255; 64],
        }];
        assert!(matches!(
            capped_images(&images, 8),
            std::borrow::Cow::Borrowed(_)
        ));
        let capped = capped_images(&images, 4);
        assert_eq!((capped[0].width, capped[0].height), (4, 1));
        assert_eq!(capped[0].rgba8, vec![255; 16]);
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
                    uvs: Vec::new(),
                    base_color_image: None,
                    emissive_image: None,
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
                cabinet_geometry: None,
                cabinet_meshes: Vec::new(),
                images: Vec::new(),
                flipper_buttons: Vec::new(),
                plunger_slot: None,
                parts: TableParts::default(),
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

        /// `set_camera` then `room_camera()` / `camera()`
        /// round trip, the overlay view-projection is `view_proj(room) ·
        /// room_from_table`, and `resize` keeps a set camera while it
        /// recomputes the default one.
        #[test]
        fn set_camera_round_trip_and_overlay_camera() {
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

        /// Inspect the actual contact list, then the receiver
        /// just beyond the silhouette and a patch of floor in the projected
        /// shadow of the playfield. Both views use the same key direction.
        #[test]
        fn room_key_and_visible_ball_contacts() {
            use pin_core::snapshot::BallState;
            let Some(ctx) = ctx() else { return };
            let v = visuals(false);
            let mut r = TableRenderer::new(
                ctx,
                wgpu::TextureFormat::Rgba8Unorm,
                (W, H),
                &v,
                TableRenderOptions {
                    shadows: ShadowSettings {
                        enabled: true,
                        ..ShadowSettings::OFF
                    },
                    post: PostConfig::neutral(),
                    ..TableRenderOptions::default()
                },
            )
            .unwrap();
            let m = r.room_from_table();
            let light = r.pbr.key_light().unwrap();
            assert!(r.pbr.shadow_settings().enabled);
            let mut snap = FrameStateSnapshot::default();
            let radius = default_ball_radius(pin_core::ProfileId(0));
            let ball = [0.26, 0.535, radius];
            snap.push_ball(BallState {
                position_m: ball,
                ..BallState::default()
            });
            snap.push_ball(BallState {
                position_m: [0.2, 0.3, 0.04],
                profile: pin_core::ProfileId(2),
                ..BallState::default()
            });
            r.build_frame(&snap);
            for (sphere, b) in r.pbr.contact_spheres().iter().zip(snap.balls()) {
                assert_eq!(sphere.center, transform_point(&m, b.position_m));
                assert_eq!(sphere.radius, default_ball_radius(b.profile));
            }
            assert_eq!(r.pbr.contact_spheres().len(), 2);
            snap.ball_count = 1;
            let top = |center: [f32; 3]| {
                PbrCamera::look_at(
                    [center[0], center[1], center[2] + 0.2],
                    center,
                    [0., 1., 0.],
                    25f32.to_radians(),
                    W as f32 / H as f32,
                    0.01,
                    40.,
                )
            };
            let at = transform_point(&m, ball);
            r.set_camera(top(at));
            let on = r.render_to_image(ctx, &[], &snap).unwrap();
            assert_eq!(r.pbr.contact_spheres().len(), 1);
            let settings = r.pbr.shadow_settings();
            r.pbr.set_shadow_settings(ShadowSettings::OFF);
            r.pbr.set_key_light(None);
            let off = r.render_to_image(ctx, &[], &snap).unwrap();
            let mean = |img: &RgbaImage, x: u32, y: u32| {
                let mut sum = 0.;
                for j in y - 2..=y + 2 {
                    for i in x - 2..=x + 2 {
                        sum += luma(pixel(img, i, j));
                    }
                }
                sum / 25.
            };
            // Radius ~19.5 pixels, key travels to image right and up.
            let patch = |img| mean(img, W / 2 + 19, H / 2 - 12);
            assert!(
                patch(&on) < patch(&off),
                "contact {} vs {}",
                patch(&on),
                patch(&off)
            );
            let mut baseline = renderer(ctx, &v, false);
            assert_eq!(baseline.pbr.key_light(), None);
            assert_eq!(baseline.pbr.shadow_settings(), ShadowSettings::OFF);
            baseline.build_frame(&snap);
            assert!(baseline.pbr.contact_spheres().is_empty());
            r.pbr.set_key_light(Some(light));
            let floor = [
                light.center[0] + 0.55 * light.center[2],
                light.center[1] + 0.35 * light.center[2],
                0.,
            ];
            r.set_camera(top(floor));
            let bare = render(&mut r, ctx);
            r.pbr.set_shadow_settings(settings);
            let shaded = render(&mut r, ctx);
            assert!(r.pbr.contact_spheres().is_empty());
            assert!(mean(&shaded, W / 2, H / 2) < mean(&bare, W / 2, H / 2));
        }

        /// The shared scene draws for shading, shadows and ball reflections
        /// retain the same material, texture and lamp at every offset.
        #[test]
        fn spring_draw_keeps_texture_and_emission_at_the_published_pose() {
            use crate::orchestrator::view::{PartBinding, PartMotion, SlotMotion};
            let Some(ctx) = ctx() else { return };
            let mut v = visuals(false);
            let panel = &mut v.meshes[0];
            panel.material = MaterialKind::LightInsert.params();
            panel.lamp = Some(0);
            panel.model[3] = [0.01, 0.02, 0.03, 1.];
            panel.uvs = vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
            panel.base_color_image = Some(0);
            v.images.push(ImageData {
                width: 1,
                height: 1,
                rgba8: vec![255; 4],
            });
            v.parts.bindings.push(PartBinding {
                mesh: 0,
                motion: PartMotion::Mech {
                    slot: 0,
                    motion: SlotMotion::Mounted,
                },
            });
            v.lamp_sources = lamp_sources(
                &[lamp_def("panel", LampKind::Insert)],
                |_| Some(0),
                &v.meshes,
                &mut v.warnings,
            );
            let source = MountedLamp::of(&v.lamp_sources[0], &v.meshes, &v.parts).unwrap();
            v.parts.mounted_lamps.push(source);
            let [x, y, z] = v.lamp_sources[0].position;
            assert!((x - 0.27).abs() < 1e-7);
            assert!((y - 0.555).abs() < 1e-7);
            assert!((z - 0.03 - LAMP_INSERT_LIFT_M).abs() < 1e-7);
            let mut r = renderer(ctx, &v, false);
            let mut snap = FrameStateSnapshot::default();
            snap.push_dynamic_mesh(Default::default());
            r.build_frame(&snap);
            let i = r.room_draws.len();
            let rest = r.draws[i];
            assert_eq!(rest.model, mul(&r.room_from_table(), &v.meshes[0].model));
            assert_eq!(rest.emission, 0.);
            let texture = r.frame_textures[i].expect("uploaded panel texture");
            snap.lamps[0] = 1.;
            snap.tick = 1000;
            // Quarter turn about X at the panel's origin plus 6 mm along
            // Y and 8 mm along Z. The slot translation includes p − R p.
            let h = std::f32::consts::FRAC_1_SQRT_2;
            snap.dynamic_meshes[0].orientation = [h, 0., 0., h];
            snap.dynamic_meshes[0].position_m = [0., 0.056, 0.018];
            r.build_frame(&snap);
            let mut moved = v.meshes[0].model;
            moved[1] = [0., 0., 1., 0.];
            moved[2] = [0., -1., 0., 0.];
            moved[3] = [0.01, 0.026, 0.038, 1.];
            assert!(close(
                &r.draws[i].model,
                &mul(&r.room_from_table(), &moved),
                1e-7
            ));
            let expected_light = transform_point(&r.room_from_table(), [x, 0.056 - z, 0.018 + y]);
            let light = r.lamps.lamp_lights()[0].position;
            assert!(
                light
                    .into_iter()
                    .zip(expected_light)
                    .all(|(a, b)| (a - b).abs() < 1e-6)
            );
            assert_eq!(r.draws[i].material, rest.material);
            assert_eq!(r.frame_textures[i], Some(texture));
            assert_eq!(r.draws[i].emission, r.lamp_level(0));
            assert!(r.draws[i].emission > 0.99);
            snap.dynamic_meshes[0] = Default::default();
            snap.tick += 1;
            r.build_frame(&snap);
            assert_eq!(r.draws[i].model, rest.model);
            assert_eq!(
                r.lamps.lamp_lights()[0].position,
                transform_point(&r.room_from_table(), [x, y, z])
            );
        }

        /// Pan by exactly one shutter's worth of
        /// travel. A tracked ball stays sharp, while cutting to the same view
        /// keeps the ball's full untracked streak.
        #[test]
        fn tracking_preserves_shutter_history_until_a_cut() {
            let Some(ctx) = ctx() else { return };
            let mut r = renderer(ctx, &visuals(false), false);
            let m = r.room_from_table();
            let camera = |x| {
                PbrCamera::look_at(
                    transform_point(&m, [x, 0.535, 0.3135]),
                    transform_point(&m, [x, 0.535, 0.0135]),
                    transform_dir(&m, [0., 1., 0.]),
                    40f32.to_radians(),
                    W as f32 / H as f32,
                    0.01,
                    10.,
                )
            };
            let dx = 0.02;
            let velocity = dx / r.post.config().motion_blur.shutter_s;
            let mut snap = FrameStateSnapshot::default();
            snap.push_ball(pin_core::snapshot::BallState {
                position_m: [0.26, 0.535, 0.0135],
                velocity_m_s: [velocity, 0., 0.],
                ..Default::default()
            });
            let draw = |r: &mut TableRenderer| {
                let view = r.post.output_view().clone();
                let mut encoder = ctx.device().create_command_encoder(&Default::default());
                r.encode_playfield(ctx.queue(), &mut encoder, &view, &snap);
                ctx.queue().submit([encoder.finish()]);
                r.post.stats().max_blur_px
            };
            r.set_camera(camera(0.26 - dx));
            let untracked = draw(&mut r);
            assert!(untracked > 5.);
            r.advance_camera(camera(0.26));
            assert_eq!(draw(&mut r), 0.);
            r.set_camera(camera(0.26 + dx));
            assert!((draw(&mut r) - untracked).abs() < 0.01);
            r.resize(W + 30, H + 20).unwrap();
            r.advance_camera(camera(0.26 + 2. * dx));
            assert!(draw(&mut r) > 5.);
        }

        /// Matched geometry, camera, lights and chrome. Only
        /// the albedo or emissive texture changes between each exposure.
        #[test]
        fn chrome_reflects_art_and_emissive_panels() {
            let Some(ctx) = ctx() else { return };
            let mut v = visuals(false);
            let floor = &mut v.meshes[0];
            floor.uvs = vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
            floor.material.base_color = [1.; 4];
            floor.base_color_image = Some(0);
            let mut panel = floor.clone();
            panel.name = "display".into();
            panel.positions = vec![
                [0.20, 0.57, 0.],
                [0.32, 0.57, 0.],
                [0.32, 0.57, 0.09],
                [0.20, 0.57, 0.09],
            ];
            panel.normals = vec![[0., -1., 0.]; 4];
            panel.material.base_color = [0., 0., 0., 1.];
            panel.base_color_image = None;
            panel.emissive_image = Some(1);
            // Leave a hole in the bindings and change the submission order.
            let mut spacer = panel.clone();
            spacer.emissive_image = None;
            spacer.transparent = true;
            spacer.model[3][0] = 1.;
            v.meshes.extend([spacer, panel]);
            for rgba8 in [vec![255, 0, 0, 255], vec![0, 255, 0, 255]] {
                v.images.push(ImageData {
                    width: 1,
                    height: 1,
                    rgba8,
                });
            }
            let mut r = renderer(ctx, &v, false);
            let m = r.room_from_table();
            let at = [0.26, 0.535, 0.0135];
            r.set_camera(PbrCamera::look_at(
                transform_point(&m, [0.17, 0.465, 0.1135]),
                transform_point(&m, at),
                [0., 0., 1.],
                30f32.to_radians(),
                W as f32 / H as f32,
                0.01,
                10.,
            ));
            let mut snap = FrameStateSnapshot::default();
            snap.push_ball(pin_core::snapshot::BallState {
                position_m: at,
                ..Default::default()
            });
            let art = r.table_textures[0].take().unwrap();
            let light = r.table_textures[2].take().unwrap();
            let mut paint = |r: &mut TableRenderer, floor, panel| {
                r.table_textures[0] = floor;
                r.table_textures[2] = panel;
                snap.tick += 100;
                let start = std::time::Instant::now();
                let image = r.render_to_image(ctx, &[], &snap).unwrap();
                eprintln!("chrome frame + readback {:?}", start.elapsed());
                image
            };
            // Count chroma shifts well inside the ~21 px ball radius.
            let shifted = |a: &RgbaImage, b: &RgbaImage, channel: usize| {
                let mut n = 0;
                for j in -16_i32..=16 {
                    for i in -16_i32..=16 {
                        if i * i + j * j > 16 * 16 {
                            continue;
                        }
                        let chroma = |image| {
                            let p =
                                pixel(image, (W as i32 / 2 + i) as u32, (H as i32 / 2 + j) as u32);
                            i32::from(p[channel]) - i32::from(p[1 - channel])
                        };
                        n += usize::from(chroma(b) - chroma(a) > 35);
                    }
                }
                n
            };
            let plain = paint(&mut r, None, None);
            let printed = paint(&mut r, Some(art), None);
            let lit = paint(&mut r, Some(art), Some(light));
            assert_eq!(r.frame_textured_draws(), 2);
            assert_eq!(r.reflection_stats().total_updates, 3);
            assert_eq!(r.probe_slot(0), Some(0));
            let red = shifted(&plain, &printed, 0);
            let green = shifted(&printed, &lit, 1);
            r.probes = None;
            let bare = paint(&mut r, None, None);
            let env = paint(&mut r, Some(art), Some(light));
            let no_red = shifted(&bare, &env, 0);
            let no_green = shifted(&bare, &env, 1);
            eprintln!("floor {red} vs {no_red}, panel {green} vs {no_green}");
            assert!(red > no_red + 10 && green > no_green + 10);
        }

        /// A texture anywhere in the scene used to drop the
        /// probe binding. The ball should still mirror the red insert.
        #[test]
        fn textured_scene_binds_prepared_probes() {
            let Some(ctx) = ctx() else { return };
            let mut v = visuals(false);
            let wood = &mut v.meshes[0];
            let mut insert = wood.clone();
            wood.uvs = vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
            wood.base_color_image = Some(0);
            v.images.push(ImageData {
                width: 1,
                height: 1,
                rgba8: vec![255; 4],
            });
            insert.positions = vec![
                [0.21, 0.52, 0.001],
                [0.24, 0.52, 0.001],
                [0.24, 0.55, 0.001],
                [0.21, 0.55, 0.001],
            ];
            insert.material = MaterialKind::LightInsert.params();
            insert.material.base_color = [0.15, 0., 0., 1.];
            insert.lamp = Some(0);
            v.meshes.push(insert);
            v.lamp_sources.push(LampSource {
                lamp: 0,
                kind: LampKind::Insert,
                position: [0.225, 0.535, 0.004],
                color: [1., 0., 0.],
                radius_m: None,
                incandescent: false,
            });
            let mut r = renderer(ctx, &v, false);
            let m = r.room_from_table();
            let at = [0.26, 0.535, 0.0135];
            r.set_camera(PbrCamera::look_at(
                transform_point(&m, [0.17, 0.465, 0.1135]),
                transform_point(&m, at),
                [0., 0., 1.],
                30f32.to_radians(),
                W as f32 / H as f32,
                0.01,
                10.,
            ));
            let mut snap = FrameStateSnapshot::default();
            snap.push_ball(pin_core::snapshot::BallState {
                position_m: at,
                ..Default::default()
            });
            snap.lamps[0] = 1.;
            let mut paint = |r: &mut TableRenderer| {
                snap.tick += 100;
                r.render_to_image(ctx, &[], &snap).unwrap()
            };
            let _ = paint(&mut r);
            let lit = paint(&mut r);
            assert_eq!(r.reflection_stats().frames, 2);
            assert_eq!(r.probe_slot(0), Some(0));
            assert!(r.prepared.is_none());
            assert_eq!(r.frame_textured_draws(), 1);
            // A failed live capture retries each frame but never reuses
            // stale probe data, even when the simulation tick is unchanged.
            let (mut attempts, mut warnings) = (0, 0);
            for _ in 0..2 {
                r.prepared = Some((100, 1));
                r.prepare_live(
                    |_| {
                        attempts += 1;
                        Err(GpuError::InvalidArgument("capture failed".into()))
                    },
                    |_| warnings += 1,
                );
                assert!(r.prepared.is_none());
            }
            assert_eq!((attempts, warnings), (2, 1));
            r.probes = None;
            let env = paint(&mut r);
            let red = |img: &RgbaImage| {
                let mut n = 0;
                // Ball radius ~21 pixels. Stay inside the silhouette.
                for j in -19_i32..=19 {
                    for i in -19_i32..=19 {
                        if i * i + j * j > 19 * 19 {
                            continue;
                        }
                        let p = pixel(img, (W as i32 / 2 + i) as u32, (H as i32 / 2 + j) as u32);
                        n += usize::from(p[0].saturating_sub(p[1].max(p[2])) > 60);
                    }
                }
                n
            };
            assert!(
                red(&lit) > red(&env) + 4,
                "probe {} environment {}",
                red(&lit),
                red(&env)
            );
        }

        /// Scene resolution can differ from the window. The
        /// floor and both horizontal edges must survive the final upscale.
        #[test]
        fn every_preset_renders_and_resizes() {
            let Some(ctx) = ctx() else { return };
            let v = visuals(false);
            for quality in RenderQuality::ALL {
                let caps = pin_render::post::AaCapabilities::query(ctx);
                let settings = quality.resolved(&caps).settings;
                let mut r = TableRenderer::new(
                    ctx,
                    wgpu::TextureFormat::Rgba8Unorm,
                    (W, H),
                    &v,
                    TableRenderOptions {
                        quality: Some(quality),
                        shadows: settings.shadows,
                        ..TableRenderOptions::default()
                    },
                )
                .unwrap();
                assert_eq!(r.post.config(), &settings.post);
                assert_eq!(r.pbr.shadow_settings(), settings.shadows);
                assert_eq!(r.probes.is_some(), settings.probe_captures);
                assert_eq!(r.pbr.msaa_samples(), settings.post.aa.samples());
                assert_eq!(r.post.upscale(), &settings.upscale);
                assert_eq!(u32::from(r.pbr.anisotropy()), settings.anisotropy);
                for (w, h) in [(W, H), (H + 1, W + 1)] {
                    r.resize(w, h).unwrap();
                    let size = scene_size(Some(quality), w, h, r.max_texture_side);
                    assert_eq!(r.post.size(), size);
                    assert_eq!(r.pbr.size(), size);
                    let img = render(&mut r, ctx);
                    assert_eq!((img.width, img.height), (w, h));
                    for x in [0, w - 1] {
                        for y in [0, h - 1] {
                            assert!(luma(pixel(&img, x, y)) >= 16.);
                        }
                    }
                    if settings.render_scale < 1.0 {
                        // Sampling the small source with full-size pixel
                        // coordinates would clamp the lower right quarter.
                        let mut values = std::collections::BTreeSet::new();
                        for y in h / 2..h {
                            for x in w / 2..w {
                                values.insert(pixel(&img, x, y)[0]);
                            }
                        }
                        assert!(values.len() > 4, "upscaled quadrant is flat");
                    }
                }
            }
        }

        /// #532 KP-235 item 4: Ultra (MSAA 8x) builds on the test adapter and
        /// runs the resolved mode: 8x where the adapter has it, otherwise the
        /// next lower supported count (4x on a 1-and-4 adapter), never
        /// failing; Custom settings apply their upscaler and anisotropy.
        #[test]
        fn ultra_builds_on_the_resolved_msaa() {
            use pin_render::post::{AaCapabilities, AaMode, Upscaler};
            let Some(ctx) = ctx() else { return };
            let v = visuals(false);
            let caps = AaCapabilities::query(ctx);
            let resolved = RenderQuality::Ultra.resolved(&caps);
            let want = if caps.supports_samples(8) {
                assert!(resolved.aa.reason.is_none());
                AaMode::Msaa8
            } else {
                let reason = resolved.aa.reason.clone().expect("a reason");
                assert!(reason.contains("MSAA 8x"), "{reason}");
                resolved.aa.mode
            };
            assert_ne!(want, AaMode::PostAa);
            let mut custom = RenderQuality::Minimum.settings();
            custom.upscale.upscaler = Upscaler::Bilinear;
            custom.anisotropy = 8;
            for (quality, aa) in [
                (RenderQuality::Ultra, want),
                (RenderQuality::Custom(custom), AaMode::Off),
            ] {
                let mut r = TableRenderer::new(
                    ctx,
                    wgpu::TextureFormat::Rgba8Unorm,
                    (W, H),
                    &v,
                    TableRenderOptions {
                        quality: Some(quality),
                        shadows: quality.settings().shadows,
                        ..TableRenderOptions::default()
                    },
                )
                .unwrap();
                assert_eq!(r.post.config().aa, aa, "{quality:?}");
                assert_eq!(r.pbr.msaa_samples(), aa.samples());
                assert_eq!(r.post.upscale(), &quality.settings().upscale);
                assert_eq!(u32::from(r.pbr.anisotropy()), quality.settings().anisotropy);
                assert_eq!(
                    r.post.size(),
                    scene_size(Some(quality), W, H, r.max_texture_side)
                );
                let img = render(&mut r, ctx);
                assert_eq!((img.width, img.height), (W, H));
            }
        }

        /// #532 KP-235 item 2: a preset caps the player's trail length at
        /// its `trail_max_length_ms`; no preset, no cap.
        #[test]
        fn trail_length_is_capped_by_the_preset() {
            let Some(ctx) = ctx() else { return };
            let v = visuals(false);
            let long = TrailParams {
                enabled: true,
                length_ms: 1000,
                ..TrailParams::default()
            };
            for quality in RenderQuality::ALL.map(Some).into_iter().chain([None]) {
                let mut r = TableRenderer::new(
                    ctx,
                    wgpu::TextureFormat::Rgba8Unorm,
                    (W, H),
                    &v,
                    TableRenderOptions {
                        quality,
                        ..TableRenderOptions::default()
                    },
                )
                .unwrap();
                let cap = quality.map_or(1000, |q| q.settings().trail_max_length_ms);
                r.set_trails(long);
                assert_eq!(r.trails().length_ms, cap.min(1000), "{quality:?}");
                r.set_trails(TrailParams {
                    length_ms: 100,
                    ..long
                });
                assert_eq!(r.trails().length_ms, 100, "{quality:?}");
            }
            assert_eq!(
                RenderQuality::Minimum.settings().trail_max_length_ms,
                250,
                "Minimum caps trails below the maximum"
            );
        }

        /// With nothing but the room in view (an oblique
        /// player view and a high far view), every pixel shows lit floor,
        /// wall or the room background: luma at least 16, never black.
        #[test]
        fn room_only_views_have_no_black_pixels() {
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
            let frame = scene_frame(&r.room_camera, &r.lights, &r.draws, snap.gi, r.ambient);
            let (w, h) = r.size;
            let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
                texture_binding_view_dimension: None,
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

        /// #102: a table without lamp sources and balls, and
        /// one whose lamps are all off, render pixel-identically to the
        /// pre-change lights-only path (key lights, no reflection source).
        #[test]
        fn unlit_table_matches_the_lights_only_path() {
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

        /// `visuals(false)` with the generated `classic_standard` cabinet,
        /// two flippers (left and right buttons) and a plunger in slot 0.
        fn with_cabinet() -> TableVisuals {
            use pin_core::schema::cabinet::CabinetGeometry;
            let mut v = visuals(false);
            let g = CabinetGeometry::default_preset().unwrap();
            let glb = pin_tablegen::cabinet::generate_cabinet(&g).unwrap().glb;
            let scene = crate::orchestrator::table::load_glb_bytes("cabinet.glb", &glb).unwrap();
            v.cabinet_meshes = cabinet::cabinet_meshes(
                &scene,
                &g,
                &|f: &str| Err(f.to_owned()),
                &mut v.images,
                &mut Vec::new(),
            );
            v.cabinet_geometry = Some(g);
            v.flippers = vec![
                FlipperOutline {
                    base_m: [0.18, 0.12, 0.0],
                    length_m: 0.07,
                    rest_rad: -0.5,
                    normal: [0.0, 0.0, 1.0],
                    slide_axis: [0.0; 3],
                },
                FlipperOutline {
                    base_m: [0.34, 0.12, 0.0],
                    length_m: 0.07,
                    rest_rad: std::f32::consts::PI + 0.5,
                    normal: [0.0, 0.0, 1.0],
                    slide_axis: [0.0; 3],
                },
            ];
            // A bat body per flipper (#108: the true bat replaces the box).
            v.parts.generated = (0..2)
                .map(|flipper| crate::orchestrator::view::mechs::GeneratedPart {
                    mesh: VisualMesh {
                        name: format!("visual:flipper:f{flipper}"),
                        ..v.meshes[0].clone()
                    },
                    flipper,
                    body: true,
                })
                .collect();
            v.flipper_buttons = vec![
                Some(CabinetInput::LeftFlipper),
                Some(CabinetInput::RightFlipper),
            ];
            v.plunger_slot = Some((0, [0.0, 1.0, 0.0]));
            v
        }

        fn flipper_snap(left_on: bool, angle: f32) -> FrameStateSnapshot {
            let mut s = FrameStateSnapshot::default();
            for (id, on, a) in [(0u16, left_on, angle), (1, false, 0.0)] {
                s.push_flipper(pin_core::snapshot::FlipperState {
                    id: pin_core::FlipperId(id),
                    angle_rad: a,
                    angular_velocity_rad_s: 0.0,
                    zipper_offset_m: 0.0,
                    coil_energised: on,
                });
            }
            s.push_dynamic_mesh(pin_core::snapshot::MeshTransform::default());
            s
        }

        /// Model level: for one snapshot the draw list's
        /// left button node moved 4 mm along its axis (+x) and the left bat
        /// model equals `room_from_table · bat_pose(.., angle)` (#108: the
        /// bat node's pose replaces the box bat's model), both
        /// built in the same call; the right button rests; start / action
        /// press 4 mm along +y and light; the rod follows the plunger slot.
        #[test]
        fn draw_list_button_and_bat_same_snapshot() {
            let Some(ctx) = ctx() else { return };
            let v = with_cabinet();
            let mut r = renderer(ctx, &v, false);
            assert_eq!(r.cabinet_node_count(), v.cabinet_meshes.len());
            let rest_left = r.cabinet_node_model("cabinet.button.left_flipper").unwrap();
            let rest_right = r
                .cabinet_node_model("cabinet.button.right_flipper")
                .unwrap();
            let rest_start = r.cabinet_node_model("cabinet.button.start").unwrap();
            let rest_rod = r.cabinet_node_model("cabinet.plunger.rod").unwrap();
            let mut s = flipper_snap(true, 0.8);
            s.dynamic_meshes[0].position_m = [0.0, -0.03, 0.0];
            r.set_cabinet_buttons(true, false);
            r.build_frame(&s);
            let left = r.cabinet_node_model("cabinet.button.left_flipper").unwrap();
            assert!((left[3][0] - rest_left[3][0] - 0.004).abs() < 1e-7);
            assert_eq!((left[3][1], left[3][2]), (rest_left[3][1], rest_left[3][2]));
            assert_eq!(
                r.cabinet_node_model("cabinet.button.right_flipper")
                    .unwrap(),
                rest_right
            );
            let start = r.cabinet_node_model("cabinet.button.start").unwrap();
            assert!((start[3][1] - rest_start[3][1] - 0.004).abs() < 1e-7);
            let rod = r.cabinet_node_model("cabinet.plunger.rod").unwrap();
            assert!((rod[3][1] - rest_rod[3][1] + 0.03).abs() < 1e-6);
            // The draw list holds exactly these models; the bats are last.
            let n = r.draws.len();
            let m = r.room_from_table;
            assert_eq!(
                r.draws[n - 2].model,
                mul(
                    &m,
                    &crate::orchestrator::view::mechs::bat_pose(&v.flippers[0], 0.8, 0.0)
                )
            );
            assert_eq!(
                r.draws[n - 1].model,
                mul(
                    &m,
                    &crate::orchestrator::view::mechs::bat_pose(&v.flippers[1], 0.0, 0.0)
                )
            );
            let base = r.table_draws.len() + r.room_draws.len();
            let k = r
                .cabinet_draws
                .iter()
                .position(|c| c.name == "cabinet.button.left_flipper")
                .unwrap();
            assert_eq!(r.draws[base + k].model, left);
            let ks = r
                .cabinet_draws
                .iter()
                .position(|c| c.name == "cabinet.button.start")
                .unwrap();
            assert_eq!(r.draws[base + ks].emission, 1.0);
            assert_eq!(r.draws.len(), r.frame_textures.len());
            // Released: everything back at rest in the next snapshot.
            r.set_cabinet_buttons(false, false);
            r.build_frame(&flipper_snap(false, 0.8));
            assert_eq!(
                r.cabinet_node_model("cabinet.button.left_flipper").unwrap(),
                rest_left
            );
            assert_eq!(r.draws[base + ks].emission, 0.0);
            assert_eq!(r.cabinet_buttons(), (false, false));
        }

        /// A table without a cabinet draws exactly the
        /// pre-#114 draw list (table, room, balls, bats; no texture), so
        /// its frame is the pre-change frame; with a cabinet the nodes come
        /// after the room and before the balls.
        #[test]
        fn no_cabinet_keeps_the_draw_list() {
            let Some(ctx) = ctx() else { return };
            let v = visuals(false);
            let mut r = renderer(ctx, &v, false);
            assert_eq!(r.cabinet_node_count(), 0);
            r.build_frame(&FrameStateSnapshot::default());
            assert_eq!(r.draws.len(), r.table_draws.len() + r.room_draws.len());
            assert_eq!(r.frame_textured_draws(), 0);
            let mut w = with_cabinet();
            w.flippers.clear();
            let mut c = renderer(ctx, &w, false);
            c.build_frame(&FrameStateSnapshot::default());
            assert_eq!(
                c.draws.len(),
                c.table_draws.len() + c.room_draws.len() + w.cabinet_meshes.len()
            );
            // Same table and room draws; only the floor's albedo is tuned
            // for the cabinet (`CABINET_FLOOR_ALBEDO`).
            let n = r.table_draws.len();
            assert_eq!(c.draws[..n], r.draws[..n]);
            let (cf, rf) = (c.draws[n], r.draws[n]);
            assert_eq!((cf.mesh, cf.model), (rf.mesh, rf.model));
            assert_eq!(&cf.material.base_color[..3], &CABINET_FLOOR_ALBEDO[..]);
            assert_eq!(c.draws[n + 1], r.draws[n + 1]);
            assert_eq!(
                (c.ambient, r.ambient),
                (CABINET_ROOM_ENVIRONMENT, ROOM_ENVIRONMENT)
            );
            let img = c
                .render_to_image(ctx, &[], &FrameStateSnapshot::default())
                .unwrap();
            assert!(img.pixels.chunks_exact(4).all(|p| p[3] == 255));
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

        /// Under an oblique player camera the overlay lines
        /// land on the projected playfield outline (perspective included):
        /// near the projection of each edge's midpoint the overlay image
        /// has a green pixel the plain image does not.
        #[test]
        fn overlay_follows_the_perspective_camera() {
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

/// #534 KP-237: the scene's trail hook (GPU-free part).
#[cfg(test)]
mod kp237_trail_tests {
    use super::*;
    use pin_core::snapshot::{BallState, MAX_BALLS};

    fn balls(n: usize) -> Vec<BallState> {
        (0..n)
            .map(|i| BallState {
                position_m: [0.1 * i as f32, 0.5, 0.0135],
                layer: (i % 2) as u8,
                ..BallState::default()
            })
            .collect()
    }

    /// Requirement "never drawn while the ball is hidden in a mechanism"
    /// and the backbox rule: a held ball (`ball_at == None`) and a
    /// backbox-owned ball get no sample; a drawn ball gets its room-frame
    /// position, radius, tint and layer; missing balls are `None`.
    #[test]
    fn kp237_held_and_backbox_balls_get_no_sample() {
        let b = balls(4);
        let mut at = [None; MAX_BALLS];
        at[0] = Some([0.0, 0.5, 0.0135]);
        at[2] = Some([0.2, 0.5, 0.0135]);
        at[3] = Some([0.3, 0.5, 0.0135]);
        // Ball 1 is held (at[1] == None); ball 3 is on the backbox layer.
        let mut m = IDENTITY;
        m[3] = [1.0, 2.0, 3.0, 1.0];
        let mut out = [Some(TrailSample::default()); MAX_BALLS];
        let looks = [(default_ball_radius(b[0].profile), trail_tint(b[0].profile))];
        trail_samples(
            &b,
            &at,
            &|x: &BallState| x.layer == 1 && x.position_m[0] > 0.25,
            &m,
            &looks,
            &mut out,
        );
        let s0 = out[0].expect("drawn ball");
        assert_eq!(s0.position, [1.0, 2.5, 3.0135]);
        assert_eq!(s0.radius, default_ball_radius(b[0].profile));
        assert_eq!(s0.tint, trail_tint(b[0].profile));
        assert!(out[1].is_none(), "held in a mechanism");
        assert_eq!(out[2].map(|s| s.layer), Some(0));
        assert!(out[3].is_none(), "drawn in the backbox");
        assert!(out[4..].iter().all(Option::is_none), "absent balls");
    }

    /// The trail tint of every built-in profile is a visible colour in 0..=1.
    #[test]
    fn kp237_trail_tint_visible_for_every_profile() {
        for id in 0..8u16 {
            let t = trail_tint(pin_core::ProfileId(id));
            assert!(t.iter().all(|v| (0.0..=0.9 + 1e-6).contains(v)), "{t:?}");
            assert!(t.iter().copied().fold(0.0, f32::max) > 0.89, "{t:?}");
        }
    }
}
