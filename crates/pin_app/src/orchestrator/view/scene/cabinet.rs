//! The cabinet of the table view (#114 KP-033; SPEC §7.1 REQ-VIEW-001,
//! REQ-VIEW-005, §7.3 REQ-CAB-001, REQ-CAB-002): the `cabinet.glb` meshes
//! as [`VisualMesh`]es in the cabinet frame with their render materials and
//! art, the rigid cabinet-frame → room transform, and the GPU-free motion
//! of the moving nodes (flipper, start and action buttons, plunger rod).
//!
//! # Frames
//!
//! The cabinet frame is SPEC Appendix A.4's (metres): `x` across from the
//! body centreline, `y` from the body's front face toward the rear, `z` the
//! height above the floor. [`room_from_cabinet`] is a pure translation
//! (the generator already places every vertex at its height above the
//! floor, so the body's tilt on its legs is in the vertices): it puts the
//! playfield's front-edge centre of the cabinet (`(mount.offset_x,
//! mount.inset, floor_height(mount.offset_x, mount.inset, mount.height))`) on the room
//! point where the renderer puts the playfield's front-edge centre
//! (`(0, 0, 0.80)`), exactly as [`MachineFrame`](super::super::MachineFrame)
//! places the cabinet's front (docs/DECISIONS.md "#114 KP-033 — Cabinet
//! frame → room transform").
//!
//! # Moving nodes
//!
//! `pin_assets` does not expose the generator's `travel_axis` /
//! `travel_mm` extras, so the axes and travels are the documented node
//! contract of `pin_tablegen::cabinet` ([`MOVING_NODES`]).

use super::VisualMesh;
use super::vertex_normals;
use crate::orchestrator::view::Mat4;
use crate::orchestrator::view::camera::PLAYFIELD_FRONT_HEIGHT_M;
use pin_assets::{GltfScene, ImageData, PbrMaterial};
use pin_core::flipper::FlipperStagingMode;
use pin_core::input::{CabinetAxis, CabinetInput};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::schema::table::{MechDef, MechKind};
use pin_core::snapshot::{FrameStateSnapshot, MAX_DYNAMIC_MESHES};
use pin_render::pbr::math::IDENTITY;
use pin_render::pbr::{MaterialKind, MaterialParams};

/// Travel of a pressed cabinet button (m): the generator's `travel_mm = 4`.
pub(crate) const BUTTON_TRAVEL_M: f32 = 0.004;

/// Full pull of the plunger rod (m): the generator's `travel_mm = 80`.
pub(crate) const PLUNGER_TRAVEL_M: f32 = 0.080;

/// Lamp emission of a pressed start or action button (the draw's
/// `lamp_emissive` at emission level 1): it glows in its own colour.
pub(crate) const LIT_BUTTON_EMISSIVE: f32 = 2.0;

/// Largest side (pixels) of a cabinet art image; larger images are a
/// warning and an untextured surface (the glTF loader's default
/// `max_image_side`).
pub(crate) const MAX_ART_SIDE: u32 = 8192;

/// Most decoded art bytes per table (the glTF loader's default image
/// budget, 256 MiB); images past it are a warning and stay untextured.
pub(crate) const MAX_ART_BYTES: u64 = 256 * 1024 * 1024;

/// What a cabinet node does each frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum CabinetPart {
    /// Never moves.
    Static,
    /// Presses in with the left flipper button.
    LeftFlipperButton,
    /// Presses in with the right flipper button.
    RightFlipperButton,
    /// Presses in and lights with the start button.
    StartButton,
    /// Presses in and lights with the action button.
    ActionButton,
    /// Pulls back with the plunger.
    PlungerRod,
}

/// The moving nodes of `cabinet.glb` (pin_tablegen's documented node
/// contract): node name, part, unit travel axis in the cabinet frame and
/// full travel (m).
pub(crate) const MOVING_NODES: [(&str, CabinetPart, [f32; 3], f32); 5] = [
    (
        "cabinet.button.left_flipper",
        CabinetPart::LeftFlipperButton,
        [1.0, 0.0, 0.0],
        BUTTON_TRAVEL_M,
    ),
    (
        "cabinet.button.right_flipper",
        CabinetPart::RightFlipperButton,
        [-1.0, 0.0, 0.0],
        BUTTON_TRAVEL_M,
    ),
    (
        "cabinet.button.start",
        CabinetPart::StartButton,
        [0.0, 1.0, 0.0],
        BUTTON_TRAVEL_M,
    ),
    (
        "cabinet.button.action",
        CabinetPart::ActionButton,
        [0.0, 1.0, 0.0],
        BUTTON_TRAVEL_M,
    ),
    (
        "cabinet.plunger.rod",
        CabinetPart::PlungerRod,
        [0.0, -1.0, 0.0],
        PLUNGER_TRAVEL_M,
    ),
];

/// The part, travel axis and travel of node `name` ([`MOVING_NODES`];
/// any other name is static, with no travel).
pub(crate) fn part_of(name: &str) -> (CabinetPart, [f32; 3], f32) {
    MOVING_NODES
        .iter()
        .find(|(n, ..)| *n == name)
        .map_or((CabinetPart::Static, [0.0; 3], 0.0), |&(_, p, a, t)| {
            (p, a, t)
        })
}

/// The cabinet art mapping (docs/DECISIONS.md "#114 KP-033 — Cabinet
/// material → art mapping"): `cabinet.glb` material name, the kit's stable
/// asset ID (D32) and the kit's bundle path of that ID
/// (`pin_assetgen::art::CABINET_ART`).
pub(crate) const CABINET_ART_MAP: [(&str, &str, &str); 7] = [
    (
        "cabinet.side_left",
        "img_cabinet_side_left",
        "art/cabinet/side_left.png",
    ),
    (
        "cabinet.side_right",
        "img_cabinet_side_right",
        "art/cabinet/side_right.png",
    ),
    (
        "cabinet.front",
        "img_cabinet_front",
        "art/cabinet/front.png",
    ),
    (
        "cabinet.blade_left",
        "img_cabinet_blade_left",
        "art/cabinet/blade_left.png",
    ),
    (
        "cabinet.blade_right",
        "img_cabinet_blade_right",
        "art/cabinet/blade_right.png",
    ),
    (
        "cabinet.coin_door",
        "img_cabinet_coin_door",
        "art/cabinet/coin_door.png",
    ),
    (
        "cabinet.backbox.speaker_panel",
        "img_backbox_speaker_panel",
        "art/backbox/speaker_panel.png",
    ),
];

/// The bundle file of the art for cabinet material `material`, if it has
/// one: the resolved geometry's `[art]` entry for the material's asset ID,
/// else its `[art]` entry under the material name, else the kit's file of
/// the ID ([`CABINET_ART_MAP`]). The `bool` is `true` for an `[art]`
/// override (it wins over an image embedded in `cabinet.glb`).
pub(crate) fn art_file<'a>(
    material: &str,
    geometry: &'a CabinetGeometry,
) -> Option<(&'a str, bool)> {
    let &(_, id, kit) = CABINET_ART_MAP.iter().find(|(m, ..)| *m == material)?;
    geometry
        .art
        .get(id)
        .or_else(|| geometry.art.get(material))
        .map(|f| (f.as_str(), true))
        .or(Some((kit, false)))
}

/// The rigid cabinet-frame → room transform of `geometry` (see the module
/// docs): a translation by `(−mount.offset_x, −mount.inset,
/// 0.80 − floor_height(mount.offset_x, mount.inset, mount.height))` metres. Non-finite
/// values count as 0 (no input produces a NaN).
pub fn room_from_cabinet(geometry: &CabinetGeometry) -> Mat4 {
    let mm = 0.001f64;
    let fin = |v: f64| if v.is_finite() { v } else { 0.0 };
    let offset_x = fin(f64::from(geometry.mount.offset_x));
    let inset = fin(f64::from(geometry.mount.inset));
    let front =
        fin(geometry.floor_height_mm(offset_x, inset, fin(f64::from(geometry.mount.height))));
    let t = [
        -offset_x * mm,
        -inset * mm,
        f64::from(PLAYFIELD_FRONT_HEIGHT_M) - front * mm,
    ]
    .map(|v| if v.is_finite() { v as f32 } else { 0.0 });
    let mut m = IDENTITY;
    m[3] = [t[0], t[1], t[2], 1.0];
    m
}

/// Stretches the vertices of a leg node (shaft, bracket, leveler) along
/// `z` so that, placed by [`room_from_cabinet`] (which raises the cabinet
/// by `lift` metres), the floor contact stays on the floor while every
/// point at or above the body bottom moves rigidly with the body: a vertex
/// at height `z` (cabinet frame, m) moves to `z − lift · (1 − min(z / zb,
/// 1))`, `zb` the body bottom's height above the floor at the vertex's
/// `(x, y)`. Only meshes whose `model` has no rotation or scale are changed.
pub(crate) fn stretch_leg(m: &mut VisualMesh, geometry: &CabinetGeometry, lift: f32) {
    let linear_is_identity = (0..3).all(|c| (0..3).all(|r| m.model[c][r] == IDENTITY[c][r]));
    if !linear_is_identity || lift == 0.0 || !lift.is_finite() {
        return;
    }
    let t = m.model[3];
    for p in &mut m.positions {
        let (y, z) = (p[1] + t[1], p[2] + t[2]);
        let zb = (geometry
            .body_bottom_height_mm(f64::from(p[0] + t[0]) * 1000.0, f64::from(y) * 1000.0)
            * 1e-3) as f32;
        if !(zb.is_finite() && zb > 1e-3 && z.is_finite()) {
            continue;
        }
        let k = 1.0 - (z / zb).clamp(0.0, 1.0);
        p[2] -= lift * k;
    }
}

/// The render material of a `cabinet.glb` material (`None`: a plain white
/// dielectric) and whether it is drawn in the blended pass. Decided from
/// the glTF factors only, never from the name (the cabinet's material names
/// are not material-library ids): a base colour with alpha below 1 is
/// [`MaterialKind::Glass`] (blended) tinted by the factor's RGB; anything
/// else is a plain dielectric or metal ([`MaterialKind::PaintedWood`]'s
/// white, uncoated base) with the glTF base colour, metallic, roughness and
/// emissive factors.
pub(crate) fn cabinet_material(m: Option<&PbrMaterial>) -> (MaterialParams, bool) {
    let Some(g) = m else {
        return (MaterialKind::PaintedWood.params(), false);
    };
    let alpha = g.base_color[3];
    let blended = alpha.is_finite() && alpha < 1.0;
    let kind = if blended {
        MaterialKind::Glass
    } else {
        MaterialKind::PaintedWood
    };
    let rgb = [g.base_color[0], g.base_color[1], g.base_color[2], 1.0];
    let p = MaterialParams::from_gltf_factors(
        kind,
        rgb,
        Some(g.metallic),
        Some(g.roughness),
        g.emissive,
    );
    (p, blended)
}

/// Decodes a cabinet art image (PNG or JPEG) after checking its header:
/// each side `1..=`[`MAX_ART_SIDE`]. Never panics; errors name the cause.
pub(crate) fn decode_art(bytes: &[u8]) -> Result<ImageData, String> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if w == 0 || h == 0 || w > MAX_ART_SIDE || h > MAX_ART_SIDE {
        return Err(format!(
            "image is {w}x{h}; each side must be 1..={MAX_ART_SIDE} pixels"
        ));
    }
    let img = super::decode_image(bytes)?;
    if img.width != w || img.height != h {
        return Err("decoded size differs from the header".into());
    }
    Ok(ImageData {
        width: img.width,
        height: img.height,
        rgba8: img.pixels,
    })
}

/// Art images decoded once per file, shared by the meshes that use them.
pub(crate) struct ArtCache<'a> {
    images: &'a mut Vec<ImageData>,
    /// `(file, image index or None after a failure)`.
    files: Vec<(String, Option<usize>)>,
    bytes: u64,
}

impl<'a> ArtCache<'a> {
    /// A cache appending to `images`.
    pub(crate) fn new(images: &'a mut Vec<ImageData>) -> ArtCache<'a> {
        let bytes = images.iter().map(|i| i.rgba8.len() as u64).sum();
        ArtCache {
            images,
            files: Vec::new(),
            bytes,
        }
    }

    /// The image index of bundle file `file` (read through `read`, decoded
    /// with [`decode_art`]); `None` with one warning per file when it is
    /// missing, undecodable, oversize or over the [`MAX_ART_BYTES`] budget.
    pub(crate) fn get(
        &mut self,
        file: &str,
        read: &impl Fn(&str) -> Result<Vec<u8>, String>,
        warnings: &mut Vec<String>,
    ) -> Option<usize> {
        if let Some((_, i)) = self.files.iter().find(|(f, _)| f == file) {
            return *i;
        }
        let r = read(file).and_then(|b| decode_art(&b)).and_then(|img| {
            let n = img.rgba8.len() as u64;
            if self.bytes.saturating_add(n) > MAX_ART_BYTES {
                return Err(format!(
                    "the table's cabinet art exceeds {MAX_ART_BYTES} decoded bytes"
                ));
            }
            self.bytes += n;
            self.images.push(img);
            Ok(self.images.len() - 1)
        });
        let i = match r {
            Ok(i) => Some(i),
            Err(e) => {
                warnings.push(format!(
                    "cabinet art {file}: {e}; the surface is drawn without it"
                ));
                None
            }
        };
        self.files.push((file.to_owned(), i));
        i
    }
}

/// An image of `scene` (by index) as an image of the visuals: appended to
/// `images` once (`map` remembers the scene → visuals index); `None` for an
/// unknown index or an empty (undecoded) image.
pub(crate) fn scene_image(
    scene: &GltfScene,
    index: Option<usize>,
    images: &mut Vec<ImageData>,
    map: &mut Vec<(usize, usize)>,
) -> Option<usize> {
    let i = index?;
    if let Some(&(_, j)) = map.iter().find(|(s, _)| *s == i) {
        return Some(j);
    }
    let img = scene.images.get(i)?;
    if img.width == 0
        || img.height == 0
        || img.rgba8.len() != 4 * img.width as usize * img.height as usize
    {
        return None;
    }
    images.push(img.clone());
    map.push((i, images.len() - 1));
    Some(images.len() - 1)
}

/// The cabinet meshes of `scene` (cabinet frame, `model` = the node's world
/// transform) with their render materials, UVs and art: every node with a
/// mesh, in file order. Art: an `[art]` override of the geometry wins, then
/// an image embedded in the glTF material, then the kit's file of the
/// material's asset ID ([`art_file`]); a kit art image replaces the
/// material's base-colour RGB by white (the art is the albedo). Images are
/// read through `read` and appended to `images`; problems are warnings.
/// The leg nodes (`cabinet.leg.*`) are stretched ([`stretch_leg`]) so the
/// levelers stand on the floor under [`room_from_cabinet`].
pub(crate) fn cabinet_meshes(
    scene: &GltfScene,
    geometry: &CabinetGeometry,
    read: &impl Fn(&str) -> Result<Vec<u8>, String>,
    images: &mut Vec<ImageData>,
    warnings: &mut Vec<String>,
) -> Vec<VisualMesh> {
    let mut embedded = Vec::new();
    let mut out = Vec::new();
    let lift = room_from_cabinet(geometry)[3][2];
    // Embedded images first (they keep their glTF semantics), then the art.
    let mut pending: Vec<(usize, &str)> = Vec::new();
    for m in &scene.meshes {
        if m.positions.is_empty() || m.indices.len() < 3 {
            continue;
        }
        let mat = m.material.and_then(|i| scene.materials.get(i));
        let (mut material, transparent) = cabinet_material(mat);
        if m.name == "cabinet.button.action" {
            material.lamp_emissive = LIT_BUTTON_EMISSIVE;
        }
        let uvs = if m.uvs.len() == m.positions.len() {
            m.uvs.clone()
        } else {
            Vec::new()
        };
        let mut base_color_image = None;
        let mut emissive_image = None;
        if !uvs.is_empty()
            && let Some(g) = mat
        {
            base_color_image = scene_image(scene, g.base_color_image, images, &mut embedded);
            emissive_image = scene_image(scene, g.emissive_image, images, &mut embedded);
            if let Some((file, over)) = art_file(&g.name, geometry)
                && (over || base_color_image.is_none())
            {
                pending.push((out.len(), file));
            }
        }
        if emissive_image.is_some() {
            material.emissive = [0.0; 3];
        }
        let normals = if m.normals.len() == m.positions.len() {
            m.normals.clone()
        } else {
            vertex_normals(&m.positions, &m.indices)
        };
        let leg = m.name.starts_with("cabinet.leg.");
        out.push(VisualMesh {
            name: m.name.clone(),
            positions: m.positions.clone(),
            normals,
            indices: m.indices.clone(),
            model: m.transform,
            material,
            transparent,
            lamp: None,
            double_sided: mat.is_some_and(|g| g.double_sided),
            uvs,
            base_color_image,
            emissive_image,
        });
        if leg && let Some(v) = out.last_mut() {
            stretch_leg(v, geometry, lift);
        }
    }
    let mut cache = ArtCache::new(images);
    for (k, file) in pending {
        if let Some(i) = cache.get(file, read, warnings) {
            let m = &mut out[k];
            m.base_color_image = Some(i);
            m.material.base_color = [1.0, 1.0, 1.0, m.material.base_color[3]];
        }
    }
    out
}

/// The cabinet button of a flipper's staging (REQ-VIEW-005): its
/// `DedicatedButton` / `ParallelLinked` input, or the analog axis of a
/// `DualStageThreshold`, mapped to the nearest of the two flipper buttons
/// (upper-flipper inputs to their side's button); `None` for a flipper no
/// cabinet button drives (an automatic flip, another input).
pub(crate) fn flipper_button(staging: &FlipperStagingMode) -> Option<CabinetInput> {
    let side = |input: CabinetInput| match input {
        CabinetInput::LeftFlipper | CabinetInput::LeftUpper => Some(CabinetInput::LeftFlipper),
        CabinetInput::RightFlipper | CabinetInput::RightUpper => Some(CabinetInput::RightFlipper),
        _ => None,
    };
    match staging {
        FlipperStagingMode::DedicatedButton(i) | FlipperStagingMode::ParallelLinked(i) => side(*i),
        FlipperStagingMode::DualStageThreshold { axis, .. } => match axis {
            CabinetAxis::LeftFlipper => Some(CabinetInput::LeftFlipper),
            CabinetAxis::RightFlipper => Some(CabinetInput::RightFlipper),
            _ => None,
        },
        FlipperStagingMode::AutoSensorThingFlip { .. } => None,
    }
}

/// The dynamic-mesh slot of the table's first `kind = "plunger"` mech
/// (`[[mechs]]` order) and its unit launch direction in the table frame
/// (`angle_deg` from +x, default 90: up the playfield); `None` without one
/// (or past [`MAX_DYNAMIC_MESHES`]).
pub(crate) fn plunger_slot(mechs: &[MechDef]) -> Option<(usize, [f32; 3])> {
    let (i, m) = mechs
        .iter()
        .enumerate()
        .find(|(_, m)| m.kind == MechKind::Plunger)?;
    if i >= MAX_DYNAMIC_MESHES {
        return None;
    }
    let deg = m.angle_deg.filter(|a| a.is_finite()).unwrap_or(90.0);
    let a = f64::from(deg).to_radians();
    Some((i, [libm::cos(a) as f32, libm::sin(a) as f32, 0.0]))
}

/// How far a button is in (m): the full [`BUTTON_TRAVEL_M`] while pressed,
/// 0 otherwise (no easing: a press shows in its own frame).
pub(crate) fn button_offset_m(pressed: bool) -> f32 {
    if pressed { BUTTON_TRAVEL_M } else { 0.0 }
}

/// How far the rod is pulled back (m, `0..=`[`PLUNGER_TRAVEL_M`]): the
/// plunger slot's offset along the launch direction `dir`, negated
/// (negative offsets are pulls), clamped; 0 for any non-finite input.
pub(crate) fn plunger_pull_m(offset: [f32; 3], dir: [f32; 3]) -> f32 {
    let along = offset[0] * dir[0] + offset[1] * dir[1] + offset[2] * dir[2];
    let pull = -along;
    if pull.is_finite() {
        pull.clamp(0.0, PLUNGER_TRAVEL_M)
    } else {
        0.0
    }
}

/// `model` moved by `d` metres along the room-frame unit `axis` (its
/// translation column only).
pub(crate) fn translated(model: &Mat4, axis: [f32; 3], d: f32) -> Mat4 {
    let mut m = *model;
    for k in 0..3 {
        m[3][k] += axis[k] * d;
    }
    m
}

/// The state of the cabinet's moving parts in one frame.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub(crate) struct CabinetMotion {
    /// Left flipper button pressed.
    pub left: bool,
    /// Right flipper button pressed.
    pub right: bool,
    /// Start button pressed.
    pub start: bool,
    /// Action button pressed.
    pub action: bool,
    /// Plunger rod pull (m).
    pub pull_m: f32,
}

impl CabinetMotion {
    /// The motion of `snap`: a flipper button is in while any flipper it
    /// drives (`buttons`, by `FlipperId` index) has its coil energised in
    /// this snapshot; the rod follows the plunger slot (`plunger`);
    /// `start` / `action` as given.
    pub(crate) fn of(
        snap: &FrameStateSnapshot,
        buttons: &[Option<CabinetInput>],
        plunger: Option<(usize, [f32; 3])>,
        start: bool,
        action: bool,
    ) -> CabinetMotion {
        let mut m = CabinetMotion {
            start,
            action,
            ..CabinetMotion::default()
        };
        for st in snap.flippers() {
            if !st.coil_energised {
                continue;
            }
            match buttons.get(usize::from(st.id.0)).copied().flatten() {
                Some(CabinetInput::LeftFlipper) => m.left = true,
                Some(CabinetInput::RightFlipper) => m.right = true,
                _ => {}
            }
        }
        if let Some((slot, dir)) = plunger
            && let Some(t) = snap.dynamic_meshes().get(slot)
        {
            m.pull_m = plunger_pull_m(t.position_m, dir);
        }
        m
    }

    /// How far `part` is moved (m) along its axis.
    pub(crate) fn offset_m(&self, part: CabinetPart) -> f32 {
        match part {
            CabinetPart::Static => 0.0,
            CabinetPart::LeftFlipperButton => button_offset_m(self.left),
            CabinetPart::RightFlipperButton => button_offset_m(self.right),
            CabinetPart::StartButton => button_offset_m(self.start),
            CabinetPart::ActionButton => button_offset_m(self.action),
            CabinetPart::PlungerRod => self.pull_m,
        }
    }

    /// The emission level of `part` (1 for a pressed start or action
    /// button, else 0).
    pub(crate) fn emission(&self, part: CabinetPart) -> f32 {
        let lit = match part {
            CabinetPart::StartButton => self.start,
            CabinetPart::ActionButton => self.action,
            _ => false,
        };
        if lit { 1.0 } else { 0.0 }
    }
}

pub(super) mod fittings;

/// The interchange mesh points toward the player. Only the generated
/// lockdown-bar assembly is re-seated. Period fascias omit the switch,
/// and custom GLBs and author-positioned switches retain their axes.
pub(super) fn action_mount(
    generated: bool,
    meshes: &[VisualMesh],
    geometry: Option<&CabinetGeometry>,
) -> Option<Mat4> {
    if !generated || !meshes.iter().any(|m| m.name == "cabinet.button.action") {
        return None;
    }
    let g = geometry?;
    if !pin_core::schema::cabinet::preset_ids().iter().any(|id| {
        CabinetGeometry::preset(id).is_ok_and(|p| {
            p.controls.action_button == g.controls.action_button
                && p.body.lockdown_bar == g.body.lockdown_bar
        })
    }) {
        return None;
    }
    // Proper quarter turn about X maps the -Y cap normal to +Z and
    // the +Y travel to -Z. Preserve the local axes of the moving part.
    Some([
        [1., 0., 0., 0.],
        [0., 0., -1., 0.],
        [0., 1., 0., 0.],
        [
            g.controls.action_button[0] * 0.001,
            g.body.lockdown_bar.depth * 0.0005,
            g.lockdown_bar_top_height_mm() as f32 * 0.001,
            1.,
        ],
    ])
}

/// Rest pose and press direction in cabinet space, before the room transform.
pub(super) fn node_mount<'a>(
    m: &'a VisualMesh,
    mount: Option<&'a Mat4>,
) -> (&'a Mat4, CabinetPart, [f32; 3]) {
    let (part, axis, _) = part_of(&m.name);
    match (part, mount) {
        (CabinetPart::ActionButton, Some(mount)) => {
            (mount, part, super::transform_dir(mount, axis))
        }
        _ => (&m.model, part, axis),
    }
}

/// Reuse two fixed stock draws for the collar. The skirt follows the
/// rounded hand rest down on both sides. A 32 mm bore clears the 30 mm
/// cap over its entire 4 mm stroke. No dependency on shadows or quality.
pub(super) fn action_socket(m: &mut VisualMesh, mount: &Mat4) {
    let at = [mount[3][0], mount[3][1], mount[3][2]];
    let profile: &[(f32, f32)] = match m.name.as_str() {
        "cabinet.lockdown_bar" => &[
            (-0.011, 0.025),
            (0.002, 0.025),
            (0.004, 0.024),
            (0.005, 0.0228),
            (0.005, 0.0221),
            (0.0042, 0.0216),
            (0.0042, 0.0208),
        ],
        "cabinet.backbox.grilles" => &[
            (-0.003, 0.021),
            (0.005, 0.021),
            (0.0065, 0.0198),
            (0.0065, 0.0188),
            (0.0055, 0.0183),
            (0.0055, 0.0178),
            (0.007, 0.017),
            (0.007, 0.0165),
            (0.0065, 0.016),
            (0.001, 0.016),
        ],
        _ => return,
    };
    super::legs::spindle(m, at, 0., profile, 48);
    m.uvs.clear();
}

/// Bind the requested cap to the existing action draw after period controls
/// have been fitted. No new lamp, point light or draw slot is allocated.
pub(super) fn configure_action(
    generated: bool,
    meshes: &mut [VisualMesh],
    action: Option<crate::orchestrator::table::ActionCap>,
    warnings: &mut Vec<String>,
) {
    let Some(m) = meshes
        .iter_mut()
        .find(|m| m.name == "cabinet.button.action")
    else {
        if action.is_some() {
            warnings.push("action.toml: cabinet has no action button".to_owned());
        }
        return;
    };
    let Some(cap) = action else { return };
    if !generated {
        warnings.push("action.toml: keeping authored cabinet.glb button material".to_owned());
        return;
    }
    let linear = super::super::materials::lamp_srgb_to_linear;
    m.material.base_color[..3].copy_from_slice(&cap.color.map(linear));
    m.material.lamp_emissive = 0.;
    m.material.emissive = [0.; 3];
    if let Some(led) = cap.led {
        m.lamp = Some(led.lamp);
        m.material.emissive = led.color.map(|c| linear(c) * led.intensity);
    }
}

/// A configured LED reads the held snapshot directly, independent of cap
/// travel and lens pigment. Apply its level to a copy of the full-on
/// material each frame. Missing and non-finite levels fail dark.
pub(super) fn action_emission(
    material: &mut MaterialParams,
    lamp: Option<usize>,
    snap: &FrameStateSnapshot,
    pressed: bool,
) -> f32 {
    if let Some(i) = lamp {
        let level = snap
            .lamps
            .get(i)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(0.)
            .clamp(0., 1.);
        for c in &mut material.emissive {
            *c *= level;
        }
        level
    } else if pressed && material.lamp_emissive > 0. {
        1.
    } else {
        0.
    }
}

/// A turned 30 mm lens with a shallow crown, mould release groove
/// and rounded skirt. Share each ring's normals across segments so the
/// gloss moves smoothly as the camera passes over the button.
pub(super) fn action_lens(m: &mut VisualMesh) {
    const STEPS: u32 = 48;
    // Height and radius (mm), then the radial component of the unit normal.
    // After remount the outermost point is still 16 mm above the bar.
    const PROFILE: &[(f32, f32, f32)] = &[
        (0., 15., 1.),
        (11., 15., 1.),
        (12.6, 14.7, 0.91),
        (13.9, 13.7, 0.62),
        (14.4, 12.7, 0.2),
        (14.4, 12.2, -0.26),
        (14., 11.8, -0.45),
        (14.5, 11.3, 0.57),
        (15.2, 9., 0.2),
        (15.7, 6., 0.11),
        (16., 3., 0.),
    ];
    m.positions.clear();
    m.normals.clear();
    m.uvs.clear();
    m.indices.clear();
    m.material.roughness = 0.21;
    m.material.clearcoat = 0.8;
    m.material.clearcoat_roughness = 0.15;
    m.material.subsurface = 0.1;
    for (k, &(h, r, slope)) in PROFILE.iter().enumerate() {
        for j in 0..STEPS {
            let (s, c) = (std::f32::consts::TAU * j as f32 / STEPS as f32).sin_cos();
            m.positions.push([c * r * 0.001, -h * 0.001, s * r * 0.001]);
            m.normals
                .push([c * slope, -(1. - slope * slope).sqrt(), s * slope]);
            let i = k as u32 * STEPS + j;
            let next = k as u32 * STEPS + (j + 1) % STEPS;
            if k + 1 < PROFILE.len() {
                m.indices
                    .extend([i, next, next + STEPS, i, next + STEPS, i + STEPS]);
            } else if j > 0 && j + 1 < STEPS {
                m.indices.extend([i - j, i, next]);
            }
        }
    }
}

#[cfg(test)]
mod tests;
