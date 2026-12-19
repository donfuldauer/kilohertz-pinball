//! The moving parts of the table view (#108 KP-027, SPEC §7.4 REQ-VIS-001,
//! REQ-VIS-002, REQ-VIS-007; SPEC Appendix A.5 "Dynamic mesh slot
//! convention"): which glTF part nodes move and how, the table-frame poses
//! of mechs, flipper bats and balls from a `FrameStateSnapshot`, the rule
//! that sinks and hides a ball held in a hole, and the backbox scene of
//! `backglass.toml` (Subphase 5.5). Everything here is GPU-free; the
//! renderer composes the poses with the table → room transform each frame.
//!
//! # Part nodes ([`TableParts::of`])
//!
//! The bundle's `playfield.glb` carries the generated parts
//! (`pin_tablegen::parts`): static `visual:<owner>` nodes, the flipper bats
//! at rest `visual:flipper:<id>` (with `#rubber`, `#shaft`) and the moving
//! mech nodes `mech:<id>.<part>`, all authored in world space at rest.
//! Every node stays exactly one [`VisualMesh`] of
//! [`TableVisuals::meshes`](super::TableVisuals::meshes); a
//! [`PartBinding`] says which of them move ([`PartMotion::Mech`],
//! [`PartMotion::Flipper`]) and which are not drawn because another node
//! draws the same surface ([`PartMotion::Hidden`]: a collider that has its
//! own `visual:<name>` node, or a collider a gate or diverter binds, whose
//! moving node draws it). A playfield flipper whose bat has no node in the
//! glTF gets a bat generated from its parameters
//! ([`TableParts::generated`]), so every playfield flipper is drawn as its
//! true shape exactly once.
//!
//! # Poses
//!
//! * Mech nodes ([`slot_pose`]): `slot ∘ rest⁻¹` with the per-kind meaning
//!   of Appendix A.5 ([`SlotMotion`]); a mech whose index is not below
//!   `dynamic_mesh_count` is drawn at rest.
//! * Bats ([`bat_pose`]): a rotation by the published angle about the
//!   flipper's mounting-plane normal through its pivot, then the zipper
//!   offset along the unit slide axis.
//! * Balls ([`ball_model`]): the published orientation (normalised; the
//!   identity for a zero or non-finite quaternion) times the radius, with
//!   two dark marks in the ball shader so the rotation shows.
//! * Held balls ([`HoleTracker`]): a ball held by a `vuk` mech (scoop,
//!   saucer, VUK) is drawn sinking into the hole and is hidden once below
//!   the playfield, until it leaves the hole.

mod camera_feed;
use camera_feed::CameraFeed;

use super::Mat4;
use super::materials::{LampLighting, TableMaterials, override_factors};
use super::scene::{VisualMesh, vertex_normals};
use crate::orchestrator::table::{FlipperOutline, ValidatedTable, unit3};
use pin_assets::{GltfScene, IdKind, LoadedTable};
use pin_core::schema::physics::MechDefaults;
use pin_core::schema::table::{MechDef, MechKind};
use pin_core::snapshot::FrameStateSnapshot;
use pin_core::snapshot::{BallState, MAX_BALLS, MAX_DYNAMIC_MESHES, MAX_FLIPPERS, MeshTransform};
use pin_render::backbox::{
    BackboxBall, BackboxFinish, BackboxLighting, BackboxMesh, BackboxRenderer, BackboxScene,
    BackboxView, DEFAULT_PLANE_DEPTH,
};
use pin_render::gpu::{GpuContext, wgpu};
use pin_render::pbr::math::{IDENTITY, mul};
use pin_render::pbr::{DrawItem, MaterialTexturesId, MeshGeometry};

/// Name prefix of a flipper bat node (`visual:flipper:<id>`, details
/// `visual:flipper:<id>#<detail>`).
pub const FLIPPER_NODE_PREFIX: &str = "visual:flipper:";
/// Name prefix of a moving mech node (`mech:<id>.<part>`).
pub const MECH_NODE_PREFIX: &str = "mech:";
/// Name prefix of a static visual node.
pub const VISUAL_NODE_PREFIX: &str = "visual:";
/// Id prefix of the generated backbox's `table.toml` entries (its flippers
/// belong to the backbox scene, not to the playfield).
pub const BACKBOX_ID_PREFIX: &str = "tablegen:backbox.";
/// Name prefix of a backbox bat node in the backbox scene
/// (`backbox.flippers[i]` for flipper `tablegen:backbox.flippers[i]`).
pub const BACKBOX_NODE_PREFIX: &str = "backbox.";

/// How fast a held ball is drawn sinking into its hole (m/s): a standard
/// ball is hidden about 50 ms after its capture.
pub const SINK_SPEED_M_S: f32 = 0.6;
/// Clearance under the hole floor (m) a sunk ball's top must reach before
/// it is hidden.
pub const HIDE_CLEARANCE_M: f32 = 1.0e-3;
/// Speed (m/s) below which a ball in a hole's capture zone counts as held.
pub const HELD_SPEED_M_S: f32 = 0.01;
/// Height (m) above its rest height on the hole floor a ball may be and
/// still count as in the hole (the solver's 3 mm capture band plus 0.5 mm).
pub const HOLE_BAND_M: f32 = 3.5e-3;
/// Hysteresis (m): a held ball stays held until it leaves the capture zone
/// grown by this much, or moves more than this between two frames.
pub const HOLE_HYSTERESIS_M: f32 = 2.0e-3;
/// Largest ordinary mechanism translation (m); a larger or non-finite one is
/// drawn at rest.
pub const MAX_SLOT_TRANSLATION_M: f32 = 10.0;
/// A suspension publishes p + displacement − R p. With pivot components
/// up to 10 m and three 250 mm travel axes, 2 |p| + |displacement| < 36 m.
const MAX_MOUNT_TRANSLATION_M: f32 = 36.0;
/// View-only extra sink (m) of a fully dropped drop-target face (#108
/// KP-027 fix 1, REQ-VIS-002): the generated face's top is coplanar with
/// the deck when it is lowered by its published depth, so it is drawn this
/// much lower near full depth (see [`drop_depth_bias_m`]) to keep it from
/// depth-fighting the deck. Mid-travel poses are exact. 0.1 mm: ten times
/// the smallest bias measured to show the deck over the whole footprint
/// (10 µm), a fifth of the 0.5 mm visual / collision tolerance.
pub const DROP_DEPTH_BIAS_M: f32 = 1.0e-4;

/// How a moving mech node follows its dynamic-mesh slot (SPEC Appendix A.5;
/// DECISIONS "#163 gate round 8 — dynamic mesh slot meaning"): the per-kind
/// rule says whether the slot's translation is an absolute pivot or an
/// offset from rest.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum SlotMotion {
    /// `drop_target`: translation along the playfield normal by the slot's
    /// `z` (0 up, negative dropped); orientation ignored.
    Drop,
    /// `sling`, `kickback`, `plunger`: translation from home along the
    /// unit `axis` (the mech's `angle_deg`) by the slot translation's
    /// component along it.
    Slide {
        /// Unit kick / launch axis (table frame).
        axis: [f32; 3],
    },
    /// Bumper ring translated by the slot's offset
    /// (table frame, metres, zero at rest).
    Offset,
    /// Mounted body, including all material groups. The solver has already
    /// folded its pivot into the translation. Apply R x + t in table space.
    Mounted,
    /// `spinner`, `gate`, `diverter`: rotation by the slot's orientation
    /// about the slot's translation (the pivot or hinge, absolute).
    Hinge,
    /// `newton_ball` and toys: the full transform `slot ∘ rest⁻¹`, the
    /// rest pose being a translation to `rest_m` (absolute).
    Full {
        /// Translation of the slot at rest (the mech's position), m.
        rest_m: [f32; 3],
    },
    /// `vuk`, `standup_target`: never moves (the slot is the identity).
    Fixed,
}

impl SlotMotion {
    /// The motion of a mech of `def`'s kind (directions from `angle_deg`,
    /// default 90°, as the solver; positions mm → m).
    pub fn of(def: &MechDef) -> SlotMotion {
        match def.kind {
            MechKind::DropTarget => SlotMotion::Drop,
            MechKind::Sling | MechKind::Kickback | MechKind::Plunger => {
                let deg = def.angle_deg.filter(|a| a.is_finite()).unwrap_or(90.0);
                let a = f64::from(deg).to_radians();
                SlotMotion::Slide {
                    axis: [a.cos() as f32, a.sin() as f32, 0.0],
                }
            }
            MechKind::Bumper => SlotMotion::Offset,
            MechKind::Spinner | MechKind::Gate | MechKind::Diverter => SlotMotion::Hinge,
            MechKind::NewtonBall => SlotMotion::Full {
                rest_m: finite3(def.position.unwrap_or([0.0; 3]).map(|v| v * 1.0e-3)),
            },
            MechKind::Vuk | MechKind::StandupTarget => SlotMotion::Fixed,
        }
    }
}

/// What moves (or hides) one table mesh.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum PartMotion {
    /// Not drawn: another node draws the same surface (a collider with its
    /// own `visual:<name>` node, or a collider a gate or diverter binds).
    Hidden,
    /// A moving mechanism, motor or spring-mounted part.
    Mech {
        /// Snapshot slot: mechs, discs, indexed targets, then springs.
        slot: usize,
        /// The per-kind meaning of the slot.
        motion: SlotMotion,
    },
    /// A flipper bat node `visual:flipper:<id>` (`body`) or one of its
    /// details (`#rubber`, `#shaft`), posed by flipper `flipper`'s state.
    Flipper {
        /// `FlipperId` index (into
        /// [`TableVisuals::flippers`](super::TableVisuals::flippers)).
        flipper: usize,
        /// The bat body (`true`) or a detail.
        body: bool,
    },
}

impl PartMotion {
    /// The dynamic-mesh slot of a mechanism, motor or spring-mounted part.
    pub fn slot(self) -> Option<usize> {
        match self {
            PartMotion::Mech { slot, .. } => Some(slot),
            _ => None,
        }
    }

    /// The flipper of a bat node.
    pub fn flipper(self) -> Option<usize> {
        match self {
            PartMotion::Flipper { flipper, .. } => Some(flipper),
            _ => None,
        }
    }

    /// Whether this is a bat body.
    pub fn is_bat_body(self) -> bool {
        matches!(self, PartMotion::Flipper { body: true, .. })
    }

    /// Whether the mesh is not drawn.
    pub fn is_hidden(self) -> bool {
        self == PartMotion::Hidden
    }

    /// The pose the renderer draws a node moved by `self` with, its rest
    /// height (the node's table-frame `z` extent, [`rest_height_m`]) being
    /// `rest_height_m`: [`PartMotion::pose`], except that a drop-target node
    /// whose lowered top is within [`DROP_DEPTH_BIAS_M`] of its base plane
    /// is sunk by [`drop_depth_bias_m`] more, so a fully dropped face never
    /// depth-fights the deck (REQ-VIS-002). Continuous in the slot's `z`;
    /// the exact published pose for every other part and pose.
    pub fn drawn_pose(
        self,
        snap: &FrameStateSnapshot,
        flippers: &[FlipperOutline],
        rest_height_m: f32,
    ) -> Option<Mat4> {
        let mut m = self.pose(snap, flippers)?;
        if let PartMotion::Mech {
            motion: SlotMotion::Drop,
            ..
        } = self
        {
            m[3][2] -= drop_depth_bias_m(rest_height_m, m[3][2]);
        }
        Some(m)
    }

    /// The table-frame pose of a node moved by `self` in `snap`, for the
    /// flipper outlines `flippers`: [`slot_pose`] for a mech node,
    /// [`bat_pose`] at the flipper's published angle and zipper offset for
    /// a bat node (at rest when the snapshot has no state for it); `None`
    /// when it is not drawn (hidden, or an unknown flipper).
    pub fn pose(self, snap: &FrameStateSnapshot, flippers: &[FlipperOutline]) -> Option<Mat4> {
        match self {
            PartMotion::Hidden => None,
            PartMotion::Mech { slot, motion } => {
                Some(slot_pose(motion, slot, snap.dynamic_meshes()))
            }
            PartMotion::Flipper { flipper, .. } => {
                let f = flippers.get(flipper)?;
                let st = snap
                    .flippers()
                    .iter()
                    .find(|s| usize::from(s.id.0) == flipper);
                Some(st.map_or(IDENTITY, |s| bat_pose(f, s.angle_rad, s.zipper_offset_m)))
            }
        }
    }
}

/// One table mesh that moves or is hidden.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PartBinding {
    /// Index into [`TableVisuals::meshes`](super::TableVisuals::meshes).
    pub mesh: usize,
    /// How it moves.
    pub motion: PartMotion,
}

/// A flipper bat mesh generated from the flipper's parameters (its node is
/// missing from the glTF), in the table frame at rest.
#[derive(Clone, Debug, PartialEq)]
pub struct GeneratedPart {
    /// The mesh (`model` = identity: world space at rest).
    pub mesh: VisualMesh,
    /// `FlipperId` index.
    pub flipper: usize,
    /// The bat body (`true`) or a detail.
    pub body: bool,
}

/// A hole that holds balls: a `vuk` mech (scoop, saucer, VUK; REQ-VIS-007).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Hole {
    /// The hole floor's centre (the mech's `position`), table frame, m.
    pub floor_m: [f32; 3],
    /// Capture radius, m.
    pub radius_m: f32,
    /// Capture layer.
    pub layer: u8,
}

/// A bat of the backbox scene (Subphase 5.5) and the flipper that moves it.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BackboxBat {
    /// Index into the backbox scene's meshes.
    pub mesh: usize,
    /// `FlipperId` index.
    pub flipper: usize,
    /// The bat's mounting in the backbox frame: pivot, unit plane normal
    /// (towards the glass), rest angle; no zipper.
    pub outline: FlipperOutline,
}

/// The backbox frame placed in the table frame: `table = origin +
/// rotation · backbox`, the rotation being `−pitch` about `x`
/// (DECISIONS.md "5.5 — Backbox vertical-plane convention").
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BackboxPlacement {
    /// Table-frame position of the backbox origin, m.
    pub origin_m: [f32; 3],
    /// Pitch (rad) of the playfield.
    pub pitch_rad: f32,
}

impl BackboxPlacement {
    /// A table-frame point in the backbox frame.
    pub fn backbox_point(&self, p: [f32; 3]) -> [f32; 3] {
        let d = [0, 1, 2].map(|k| f64::from(p[k]) - f64::from(self.origin_m[k]));
        let (s, c) = f64::from(self.pitch_rad).sin_cos();
        // Inverse of the rotation by −pitch about x: +pitch about x.
        [
            d[0] as f32,
            (c * d[1] - s * d[2]) as f32,
            (s * d[1] + c * d[2]) as f32,
        ]
    }

    /// A table-frame direction in the backbox frame.
    pub fn backbox_dir(&self, v: [f32; 3]) -> [f32; 3] {
        let (s, c) = f64::from(self.pitch_rad).sin_cos();
        let d = v.map(f64::from);
        [
            d[0] as f32,
            (c * d[1] - s * d[2]) as f32,
            (s * d[1] + c * d[2]) as f32,
        ]
    }

    /// The placement that maps the backbox-frame point `backbox` onto the
    /// table-frame point `table`.
    pub fn through(backbox: [f32; 3], table: [f32; 3], pitch_rad: f32) -> BackboxPlacement {
        let (s, c) = f64::from(pitch_rad).sin_cos();
        let b = backbox.map(f64::from);
        let r = [b[0], c * b[1] + s * b[2], -s * b[1] + c * b[2]];
        BackboxPlacement {
            origin_m: [0, 1, 2].map(|k| (f64::from(table[k]) - r[k]) as f32),
            pitch_rad,
        }
    }
}

/// The `[backbox]` scene of `backglass.toml`, loaded from the bundle
/// (Subphase 5.5): what [`TableRenderer`](super::TableRenderer) composites
/// into the backglass.
#[derive(Clone, Debug, PartialEq)]
pub struct BackboxAssets {
    /// The scene (meshes the backbox renderer would refuse are dropped).
    pub scene: BackboxScene,
    /// Its camera.
    pub view: BackboxView,
    /// Translite layers drawn behind it (at the default plane depth).
    pub behind: usize,
    /// Its collision layer (balls on it are drawn in the backbox).
    pub layer: u8,
    /// Its bats.
    pub bats: Vec<BackboxBat>,
    /// Where the backbox stands in the table frame (from its first bat);
    /// `None` without a bat (then no ball is drawn in it).
    pub placement: Option<BackboxPlacement>,
}

/// The moving and hidden parts of a table (GPU-free; see the module docs).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableParts {
    /// Stock cabinet geometry can receive studio trim on upload.
    /// User-supplied cabinet.glb meshes always keep their authored form.
    pub generated_cabinet: bool,
    /// Distinguish live and captive balls for camera tracking.
    pub camera_feed: CameraFeed,
    /// Table meshes that move or are hidden (every other mesh is static),
    /// in mesh order.
    pub bindings: Vec<PartBinding>,
    /// Inferred point lights with moving, lamp-tagged geometry.
    pub(super) mounted_lamps: Vec<super::scene::MountedLamp>,
    /// Bats generated for playfield flippers without a bat node.
    pub generated: Vec<GeneratedPart>,
    /// Concealed holes that need sink/hide animation (REQ-VIS-007), `[[mechs]]` order.
    pub holes: Vec<Hole>,
    /// The backbox scene, when the table has a usable one.
    pub backbox: Option<BackboxAssets>,
}

impl TableParts {
    /// The parts of `checked` whose table meshes are `meshes` (in glTF
    /// order), with the flipper outlines `flippers` and the playfield pitch
    /// `pitch_deg`. Problems (an unusable backbox scene, a bat that cannot
    /// be generated) push one warning each; never panics (R11).
    pub fn of(
        checked: &ValidatedTable,
        meshes: &[VisualMesh],
        flippers: &[FlipperOutline],
        pitch_deg: f32,
        warnings: &mut Vec<String>,
    ) -> TableParts {
        let table = &checked.table;
        let backbox = table.backglass.backbox.as_ref().and_then(|bb| {
            let scene =
                pin_assets::load_gltf(checked.snapshot.vfs(), &bb.scene).map_err(|e| e.to_string());
            backbox_assets(scene, bb, table, flippers, pitch_deg, warnings)
        });
        TableParts {
            generated_cabinet: !checked
                .snapshot
                .vfs()
                .exists(pin_tablegen::cabinet::CABINET_GLB_FILE),
            camera_feed: CameraFeed::new(&table.manifest.mechs),
            bindings: part_bindings(table, meshes),
            mounted_lamps: Vec::new(),
            generated: generated_bats(table, meshes, warnings),
            holes: holes_of(&table.manifest.mechs, true),
            backbox,
        }
    }

    /// The solver publishes one table-frame transform per mount, after all
    /// mechs, discs and indexed targets. Material groups and part details
    /// share that slot. Keep redundant colliders hidden.
    pub(super) fn bind_springs(
        &mut self,
        scene: &GltfScene,
        visual_indices: &[Option<usize>],
        first: usize,
        warnings: &mut Vec<String>,
    ) {
        let mounts = match pin_assets::validate::spring_mounts(scene) {
            Ok(mounts) if mounts.is_empty() => return,
            Ok(mounts) => mounts,
            Err(error) => {
                warnings.push(format!("spring mounts: {error}"));
                return;
            }
        };
        let mut moving = Vec::new();
        for (i, mount) in mounts.iter().enumerate() {
            let motion = PartMotion::Mech {
                slot: first + i,
                motion: SlotMotion::Mounted,
            };
            for &source in &mount.mesh_indices {
                if let Some(&Some(mesh)) = visual_indices.get(source)
                    && self.binding(mesh).is_none()
                {
                    moving.push(PartBinding { mesh, motion });
                }
            }
        }
        self.bindings.extend(moving);
        self.bindings.sort_unstable_by_key(|b| b.mesh);
    }

    /// The table-frame pose (applied before the mesh's own `model`) of
    /// table mesh `mesh` in `snap`, with the flipper outlines `flippers`:
    /// the identity for a static mesh, [`PartMotion::pose`] for a bound
    /// one, `None` for a hidden one (REQ-VIS-002).
    pub fn pose(
        &self,
        mesh: usize,
        snap: &FrameStateSnapshot,
        flippers: &[FlipperOutline],
    ) -> Option<Mat4> {
        match self.binding(mesh) {
            None => Some(IDENTITY),
            Some(m) => m.pose(snap, flippers),
        }
    }

    /// The binding of table mesh `mesh`, if it moves or is hidden.
    pub fn binding(&self, mesh: usize) -> Option<PartMotion> {
        self.bindings
            .binary_search_by_key(&mesh, |b| b.mesh)
            .ok()
            .map(|i| self.bindings[i].motion)
    }
}

/// `v` with every non-finite component replaced by 0.
fn finite3(v: [f32; 3]) -> [f32; 3] {
    v.map(|c| if c.is_finite() { c } else { 0.0 })
}

/// The id of a flipper bat node and whether it is the body.
fn flipper_node(name: &str) -> Option<(&str, bool)> {
    let rest = name.strip_prefix(FLIPPER_NODE_PREFIX)?;
    Some(match rest.split_once('#') {
        Some((id, _)) => (id, false),
        None => (rest, true),
    })
}

/// The mech id of a moving node `mech:<id>.<part>` (the part is the text
/// after the last `.`, so ids may contain dots).
fn mech_node(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(MECH_NODE_PREFIX)?;
    rest.rsplit_once('.').map(|(id, _)| id)
}

/// The [`PartBinding`]s of `meshes` (see the module docs), mesh order.
fn part_bindings(table: &LoadedTable, meshes: &[VisualMesh]) -> Vec<PartBinding> {
    let flipper_index = |id: &str| {
        table
            .ids
            .entries(IdKind::Flipper)
            .iter()
            .find(|(n, _)| n == id)
            .map(|&(_, i)| usize::from(i))
    };
    let mechs = &table.manifest.mechs;
    // Names with their own visual node: that node draws the collider.
    let mut visual_of: Vec<&str> = meshes
        .iter()
        .filter_map(|m| m.name.strip_prefix(VISUAL_NODE_PREFIX))
        .filter(|n| !n.contains('#'))
        .collect();
    visual_of.sort_unstable();
    let mut out = Vec::new();
    for (i, m) in meshes.iter().enumerate() {
        let motion = if let Some((id, body)) = flipper_node(&m.name) {
            flipper_index(id).map(|flipper| PartMotion::Flipper { flipper, body })
        } else if let Some(id) = mech_node(&m.name) {
            mechs
                .iter()
                .position(|d| d.id == id)
                .map(|slot| PartMotion::Mech {
                    slot,
                    motion: SlotMotion::of(&mechs[slot]),
                })
        } else if !m.name.starts_with(VISUAL_NODE_PREFIX)
            && (visual_of.binary_search(&m.name.as_str()).is_ok()
                || pin_tablegen::parts::is_mech_bound(mechs, &m.name))
        {
            Some(PartMotion::Hidden)
        } else {
            None
        };
        if let Some(motion) = motion {
            out.push(PartBinding { mesh: i, motion });
        }
    }
    out
}

/// Bats (body, rubber, shaft) generated by
/// `pin_tablegen::parts::flipper_visual` at rest for every playfield
/// flipper (not `tablegen:backbox.*`) whose bat node is missing from
/// `meshes`.
fn generated_bats(
    table: &LoadedTable,
    meshes: &[VisualMesh],
    warnings: &mut Vec<String>,
) -> Vec<GeneratedPart> {
    let mut out = Vec::new();
    let library = TableMaterials::new(&table.manifest);
    for (name, idx) in table.ids.entries(IdKind::Flipper) {
        if name.starts_with(BACKBOX_ID_PREFIX)
            || meshes
                .iter()
                .any(|m| flipper_node(&m.name) == Some((name.as_str(), true)))
        {
            continue;
        }
        let flipper = usize::from(*idx);
        let Some(cfg) = table.flippers.get(flipper) else {
            continue;
        };
        let v = match pin_tablegen::parts::flipper_visual(cfg, cfg.rest_angle_deg, 0.0) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!(
                    "flipper {name}: its bat cannot be drawn ({e}); it is not drawn"
                ));
                continue;
            }
        };
        for (part, body, suffix) in [
            (v.bat, true, ""),
            (v.rubber, false, "#rubber"),
            (v.shaft, false, "#shaft"),
        ] {
            if part.positions.is_empty() || part.indices.len() < 3 {
                continue;
            }
            let (kind, authored) = library.resolve(&part.material, false);
            let normals = if part.normals.len() == part.positions.len() {
                part.normals
            } else {
                vertex_normals(&part.positions, &part.indices)
            };
            out.push(GeneratedPart {
                mesh: VisualMesh {
                    name: format!("{FLIPPER_NODE_PREFIX}{name}{suffix}"),
                    positions: part.positions,
                    normals,
                    indices: part.indices,
                    model: IDENTITY,
                    material: authored.map_or_else(|| kind.params(), override_factors),
                    transparent: kind.is_transparent(),
                    lamp: None,
                    double_sided: true,
                    uvs: Vec::new(),
                    base_color_image: None,
                    emissive_image: None,
                },
                flipper,
                body,
            });
        }
    }
    out
}

/// The holes of `mechs`: every `vuk` entry (the backbox's VUK holds its
/// balls on the playfield too), its capture radius resolved as the solver
/// resolves it; an entry the solver would refuse is skipped.
/// The well needs every opening. The sink/hide tracker handles only
/// concealed scoops because a through-floor lift publishes its motion.
pub(super) fn holes_of(mechs: &[MechDef], concealed_only: bool) -> Vec<Hole> {
    use pin_tablegen::parts::{MechDims, resolve_mech};
    let defaults = MechDefaults::default();
    mechs
        .iter()
        .filter(|d| d.kind == MechKind::Vuk)
        .filter_map(|d| {
            let r = resolve_mech(d, &defaults).ok()?;
            let MechDims::Vuk { radius } = r.dims else {
                return None;
            };
            let floor = r.position_m.map(|v| v as f32);
            if concealed_only
                && pin_core::schema::physics::through_playfield_lift(
                    r.layer,
                    d.position.unwrap_or_default()[2] * 0.001,
                    d.radius.map_or(defaults.vuk.radius, |x| x * 0.001),
                    d.exit_layer.unwrap_or(defaults.vuk.exit_layer),
                    d.exit_offset
                        .map_or(defaults.vuk.exit_offset, |o| o.map(|x| x * 0.001)),
                    d.eject_speed_m_s.unwrap_or(defaults.vuk.eject_speed),
                )
            {
                return None;
            }
            (radius > 0.0 && radius.is_finite() && floor.iter().all(|v| v.is_finite())).then_some(
                Hole {
                    floor_m: floor,
                    radius_m: radius as f32,
                    layer: r.layer,
                },
            )
        })
        .collect()
}

/// [`BackboxScene::from_gltf`] keeping only meshes the backbox renderer
/// accepts: a non-empty triangle list whose indices are in range, finite
/// positions and transform, and one normal per position (normals are
/// computed when the count differs).
pub fn sanitize_backbox(scene: &GltfScene) -> BackboxScene {
    let mut s = BackboxScene::from_gltf(scene);
    s.meshes.retain_mut(|m| {
        let g = &mut m.geometry;
        let n = g.positions.len();
        if n == 0
            || g.indices.len() < 3
            || g.indices.len() % 3 != 0
            || g.indices.iter().any(|&i| i as usize >= n)
            || !m.transform.iter().flatten().all(|v| v.is_finite())
            || !g.positions.iter().flatten().all(|v| v.is_finite())
        {
            return false;
        }
        if g.normals.len() != n {
            g.normals = vertex_normals(&g.positions, &g.indices);
        }
        true
    });
    s
}

/// The pivot of a backbox bat mesh in the backbox frame, from the bat's
/// shape: a generated backbox bat is a tapered capsule standing out of the
/// back panel, symmetric about its axis (direction `(cos a, 0, sin a)` for
/// the rest angle `a` in the backbox's `(x, z)` plane), its base circle of
/// radius `base_radius_m` centred on the pivot. So the pivot lies on the
/// axis through the vertices' mean, `base_radius_m` in front of the
/// rearmost vertex along the axis; its `y` is the back panel's (the
/// largest `y`). `None` without a finite vertex.
pub fn backbox_bat_pivot(
    mesh: &BackboxMesh,
    rest_rad: f32,
    base_radius_m: f32,
) -> Option<[f32; 3]> {
    let (s, c) = f64::from(rest_rad).sin_cos();
    let (mut sum_perp, mut n) = (0.0f64, 0usize);
    let (mut min_along, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    for &p in &mesh.geometry.positions {
        let w = transform(&mesh.transform, p).map(f64::from);
        if !w.iter().all(|v| v.is_finite()) {
            continue;
        }
        sum_perp += -w[0] * s + w[2] * c;
        min_along = min_along.min(w[0] * c + w[2] * s);
        max_y = max_y.max(w[1]);
        n += 1;
    }
    if n == 0 {
        return None;
    }
    let perp = sum_perp / n as f64;
    let along = min_along + f64::from(base_radius_m);
    let p = [
        (along * c - perp * s) as f32,
        max_y as f32,
        (along * s + perp * c) as f32,
    ];
    p.iter().all(|v| v.is_finite()).then_some(p)
}

/// The backbox of `[backbox]` `bb` with its loaded `scene` (an error is a
/// warning and gives `None`): its bats bound to the `tablegen:backbox.*`
/// flippers and its placement in the table frame.
fn backbox_assets(
    scene: Result<GltfScene, String>,
    bb: &pin_core::schema::backglass::Backbox,
    table: &LoadedTable,
    flippers: &[FlipperOutline],
    pitch_deg: f32,
    warnings: &mut Vec<String>,
) -> Option<BackboxAssets> {
    let mut scene = match scene {
        Ok(s) => sanitize_backbox(&s),
        Err(e) => {
            warnings.push(format!(
                "backbox: scene {} cannot be loaded ({e}); it is not drawn",
                bb.scene
            ));
            return None;
        }
    };
    // The kit's luminous trim sits in front of the illustrated
    // translite. A white core in the edge diffuser keeps the moving
    // hardware distinct from the painted graphics behind it.
    for mesh in &mut scene.meshes {
        if mesh.name == "backbox.trim.edge" {
            mesh.color = [0.58, 1.0, 0.98, 1.0];
        }
    }
    if scene.meshes.is_empty() {
        warnings.push(format!(
            "backbox: scene {} has no drawable mesh; it is not drawn",
            bb.scene
        ));
        return None;
    }
    let pitch_rad = f64::from(pitch_deg).to_radians() as f32;
    let mut bats = Vec::new();
    let mut placement = None;
    for (name, idx) in table.ids.entries(IdKind::Flipper) {
        let Some(node) = name.strip_prefix(BACKBOX_ID_PREFIX) else {
            continue;
        };
        let flipper = usize::from(*idx);
        let (Some(f), Some(cfg)) = (flippers.get(flipper), table.flippers.get(flipper)) else {
            continue;
        };
        let node = format!("{BACKBOX_NODE_PREFIX}{node}");
        let base_radius_m = match cfg.shape {
            pin_core::flipper::FlipperShape::StraightCapsule { base_radius_mm, .. } => {
                base_radius_mm * 1.0e-3
            }
            pin_core::flipper::FlipperShape::CurvedBanana { tube_radius_mm, .. } => {
                tube_radius_mm * 1.0e-3
            }
        };
        for (mesh, m) in scene.meshes.iter().enumerate() {
            if m.name != node {
                continue;
            }
            let Some(pivot) = backbox_bat_pivot(m, f.rest_rad, base_radius_m) else {
                continue;
            };
            let frame = BackboxPlacement::through(pivot, f.base_m, pitch_rad);
            let normal = unit3(frame.backbox_dir(f.normal)).unwrap_or([0.0, -1.0, 0.0]);
            placement.get_or_insert(frame);
            bats.push(BackboxBat {
                mesh,
                flipper,
                outline: FlipperOutline {
                    base_m: pivot,
                    length_m: f.length_m,
                    rest_rad: f.rest_rad,
                    normal,
                    slide_axis: [0.0; 3],
                },
            });
        }
    }
    Some(BackboxAssets {
        view: BackboxView::from_camera(&bb.camera),
        behind: pin_render::backbox::manifest_layers_behind(&table.backglass, DEFAULT_PLANE_DEPTH),
        layer: bb.collision_layer,
        scene,
        bats,
        placement,
    })
}

/// `m · [p, 1]` (affine).
pub(super) fn transform(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    let mut o = [0.0f32; 3];
    for (r, v) in o.iter_mut().enumerate() {
        *v = m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    }
    o
}

/// The rotation (column-major 3 × 3, `r[column][row]`) of quaternion `q`
/// `[x, y, z, w]`, normalised first; the identity for a zero, tiny or
/// non-finite quaternion (never NaN).
pub fn quat_rotation(q: [f32; 4]) -> [[f32; 3]; 3] {
    let q = q.map(f64::from);
    let l2 = q.iter().map(|v| v * v).sum::<f64>();
    if !l2.is_finite() || l2 < 1.0e-12 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let l = l2.sqrt();
    let [x, y, z, w] = q.map(|v| v / l);
    [
        [
            (1.0 - 2.0 * (y * y + z * z)) as f32,
            (2.0 * (x * y + w * z)) as f32,
            (2.0 * (x * z - w * y)) as f32,
        ],
        [
            (2.0 * (x * y - w * z)) as f32,
            (1.0 - 2.0 * (x * x + z * z)) as f32,
            (2.0 * (y * z + w * x)) as f32,
        ],
        [
            (2.0 * (x * z + w * y)) as f32,
            (2.0 * (y * z - w * x)) as f32,
            (1.0 - 2.0 * (x * x + y * y)) as f32,
        ],
    ]
}

/// The rotation by `angle_rad` about `axis` (right-handed, normalised);
/// the identity for a non-finite angle or an unusable axis.
pub fn axis_rotation(axis: [f32; 3], angle_rad: f32) -> [[f32; 3]; 3] {
    let (Some(a), true) = (unit3(axis), angle_rad.is_finite()) else {
        return quat_rotation([0.0, 0.0, 0.0, 1.0]);
    };
    let (s, c) = (0.5 * f64::from(angle_rad)).sin_cos();
    quat_rotation([
        (f64::from(a[0]) * s) as f32,
        (f64::from(a[1]) * s) as f32,
        (f64::from(a[2]) * s) as f32,
        c as f32,
    ])
}

/// `T(to) · R · T(−from)`: rotate by `r` about `from`, then move `from` to
/// `to`.
fn rotate_about(r: &[[f32; 3]; 3], from: [f32; 3], to: [f32; 3]) -> Mat4 {
    let mut m = IDENTITY;
    for c in 0..3 {
        m[c] = [r[c][0], r[c][1], r[c][2], 0.0];
    }
    for k in 0..3 {
        let rf = r[0][k] * from[0] + r[1][k] * from[1] + r[2][k] * from[2];
        m[3][k] = to[k] - rf;
    }
    m
}

/// A translation by `t`.
fn translation(t: [f32; 3]) -> Mat4 {
    let mut m = IDENTITY;
    m[3] = [t[0], t[1], t[2], 1.0];
    m
}

/// The table-frame pose (`slot ∘ rest⁻¹`, applied to a node authored at
/// rest in world space) of the moving part of mech `slot` with `motion`,
/// from the snapshot's published slots `slots` (`dynamic_meshes()`):
/// SPEC Appendix A.5, REQ-VIS-002. A slot index past `slots` (not
/// published: `>= dynamic_mesh_count`, or `>=`
/// [`MAX_DYNAMIC_MESHES`]) gives the rest pose (the identity); a
/// non-finite or oversized translation is drawn at rest; an unusable
/// quaternion is the identity rotation. Never NaN.
pub fn slot_pose(motion: SlotMotion, slot: usize, slots: &[MeshTransform]) -> Mat4 {
    if slot >= MAX_DYNAMIC_MESHES {
        return IDENTITY;
    }
    let Some(s) = slots.get(slot) else {
        return IDENTITY;
    };
    let t = s.position_m;
    let limit = if motion == SlotMotion::Mounted {
        MAX_MOUNT_TRANSLATION_M
    } else {
        MAX_SLOT_TRANSLATION_M
    };
    if !t.iter().all(|v| v.is_finite() && v.abs() <= limit) {
        return IDENTITY;
    }
    match motion {
        SlotMotion::Fixed => IDENTITY,
        SlotMotion::Drop => translation([0.0, 0.0, t[2]]),
        SlotMotion::Slide { axis } => {
            let Some(u) = unit3(axis) else {
                return IDENTITY;
            };
            let along = t[0] * u[0] + t[1] * u[1] + t[2] * u[2];
            translation(u.map(|c| c * along))
        }
        SlotMotion::Offset => translation(t),
        SlotMotion::Mounted => rotate_about(&quat_rotation(s.orientation), [0.0; 3], t),
        SlotMotion::Hinge => rotate_about(&quat_rotation(s.orientation), t, t),
        SlotMotion::Full { rest_m } => {
            rotate_about(&quat_rotation(s.orientation), finite3(rest_m), t)
        }
    }
}

/// The extra depth (m) a drop-target face is drawn sunk by, below its
/// published pose (#108 KP-027 fix 1, REQ-VIS-002): with the face's rest
/// height above its base plane `rest_height_m` and the slot's `z`
/// translation `slot_z_m`, the lowered top is `rest_height_m + slot_z_m`
/// above the base plane, and the extra is
/// `clamp(DROP_DEPTH_BIAS_M − (rest_height_m + slot_z_m), 0, DROP_DEPTH_BIAS_M)`:
/// zero while the top is at least [`DROP_DEPTH_BIAS_M`] above the base
/// plane (raised and mid-travel), the full bias at (or past) full depth,
/// continuous in between. Non-finite inputs give 0.
pub fn drop_depth_bias_m(rest_height_m: f32, slot_z_m: f32) -> f32 {
    let top = rest_height_m + slot_z_m;
    if !top.is_finite() {
        return 0.0;
    }
    (DROP_DEPTH_BIAS_M - top).clamp(0.0, DROP_DEPTH_BIAS_M)
}

/// The table-frame `z` extent (max − min, m) of `mesh` at rest (its
/// positions through its `model`): a drop-target face's height above its
/// base plane. 0 for an empty mesh; non-finite positions are skipped.
pub fn rest_height_m(mesh: &VisualMesh) -> f32 {
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    for p in &mesh.positions {
        let z = transform(&mesh.model, *p)[2];
        if z.is_finite() {
            lo = lo.min(z);
            hi = hi.max(z);
        }
    }
    if hi >= lo { hi - lo } else { 0.0 }
}

/// Copies a turning bat is drawn as: one per sample of the 4× MSAA pass.
pub const BAT_SWEEP_COPIES: usize = 4;

/// Smallest turn over the exposure (rad) drawn swept: below it the tip of
/// a 10 cm bat moves less than 0.1 mm, and the bat is drawn once, exactly
/// as at rest.
pub const MIN_BAT_SWEEP_RAD: f32 = 1.0e-3;

/// Largest turn drawn over one exposure (rad): the copies of a bat at its
/// fastest (about 135 rad/s) over the 2 ms exposure of the quality
/// presets. Four copies spread over it are under 5 mm apart at the tip of
/// a 70 mm bat, so they blend into one streak; a longer exposure is
/// shortened to it rather than drawn as separate ghosts.
pub const MAX_BAT_SWEEP_RAD: f32 = 0.3;

/// The angles a bat published at `angle_rad`, turning at `omega_rad_s`
/// (the snapshot's angle and angular velocity of the same tick), is drawn
/// at over an exposure of `shutter_s` that ends at the published pose:
/// copy `k` at the instant `(k + ½)/BAT_SWEEP_COPIES` of the exposure back
/// from its end, `angle − Δ·(k + ½)/4` with the turn `Δ = ω·shutter`
/// (at most [`MAX_BAT_SWEEP_RAD`] either way), so copy 0 is nearest the
/// published pose. Each angle is kept between rest (0) and `reach_rad`
/// (the farthest angle the bat has been published at, the end of its
/// travel) and the published angle, so a bat bouncing off its stop is
/// never drawn past it. `None` (draw the bat once, at `angle_rad`) when
/// the turn `|ω·shutter|` is below [`MIN_BAT_SWEEP_RAD`] (a bat at rest)
/// or an input is not finite.
pub fn bat_sweep(
    angle_rad: f32,
    omega_rad_s: f32,
    shutter_s: f32,
    reach_rad: f32,
) -> Option<[f32; BAT_SWEEP_COPIES]> {
    let sweep = omega_rad_s * shutter_s;
    if !(angle_rad.is_finite() && sweep.is_finite() && reach_rad.is_finite())
        || sweep.abs() < MIN_BAT_SWEEP_RAD
    {
        return None;
    }
    let lo = reach_rad.min(0.0).min(angle_rad);
    let hi = reach_rad.max(0.0).max(angle_rad);
    let sweep = sweep.clamp(-MAX_BAT_SWEEP_RAD, MAX_BAT_SWEEP_RAD);
    Some(core::array::from_fn(|k| {
        let t = (k as f32 + 0.5) / BAT_SWEEP_COPIES as f32;
        (angle_rad - sweep * t).clamp(lo, hi)
    }))
}

/// The table-frame pose of a bat node of flipper `f` authored at rest (in
/// world space, zipper not slid): a rotation by `angle_rad` (the published
/// angle from rest, `FlipperState::angle_rad`, counter-clockwise about the
/// mounting normal) about the pivot `f.base_m` and the normal `f.normal`,
/// then a translation by `zipper_offset_m` along the unit `f.slide_axis`
/// (none when the flipper has no zipper axis). Non-finite inputs count as
/// 0. REQ-VIS-002.
pub fn bat_pose(f: &FlipperOutline, angle_rad: f32, zipper_offset_m: f32) -> Mat4 {
    let angle = if angle_rad.is_finite() {
        angle_rad
    } else {
        0.0
    };
    let off = if zipper_offset_m.is_finite() {
        zipper_offset_m
    } else {
        0.0
    };
    let u = unit3(f.slide_axis).unwrap_or([0.0; 3]);
    let base = finite3(f.base_m);
    let to = [0, 1, 2].map(|k| base[k] + u[k] * off);
    rotate_about(&axis_rotation(f.normal, angle), base, to)
}

/// The table-frame model of a ball of radius `r` at `p` with orientation
/// `q` (`[x, y, z, w]`; normalised, the identity for a zero or non-finite
/// quaternion): REQ-VIS-002.
pub fn ball_model(p: [f32; 3], r: f32, q: [f32; 4]) -> Mat4 {
    let rot = quat_rotation(q);
    let mut m = IDENTITY;
    for c in 0..3 {
        m[c] = [rot[c][0] * r, rot[c][1] * r, rot[c][2] * r, 0.0];
    }
    m[3] = [p[0], p[1], p[2], 1.0];
    m
}

/// The two local Y poles carry the spin marks in the surface shader.
/// Sharing this mesh keeps the markings flush, including at the silhouette.
pub(super) fn ball_sphere() -> MeshGeometry {
    MeshGeometry::uv_sphere(1.0, 48, 24)
}

/// Per-hole state of the [`HoleTracker`].
#[derive(Copy, Clone, Debug, Default, PartialEq)]
struct HoleState {
    /// Position of the held ball last frame.
    held: Option<([f32; 3], pin_core::ProfileId)>,
    /// Centre-to-lip vector at the point of entry, only for a witnessed capture.
    lip: Option<[f32; 2]>,
    /// Travel at the nominal sink rate, m.
    sink_m: f32,
}

/// Intersect the last incoming ray with this cup. The solver pins a ball
/// instantly at the centre. Only use a recent, unambiguous approach to that
/// exact pin, never extrapolate a distant ball or interpolate an eject.
fn entry_lip(
    h: &Hole,
    held: &BallState,
    previous: &[BallState],
    dt: f32,
    radius: f32,
) -> Option<[f32; 2]> {
    let [cx, cy, cz] = h.floor_m;
    if dt <= 0.
        || dt > 0.05
        || held.position_m[..2] != [cx, cy]
        || (held.position_m[2] - cz - radius).abs() > 1e-5
        || held.velocity_m_s != [0.; 3]
    {
        return None;
    }
    let mut incoming = previous.iter().filter_map(|b| {
        let [x, y, z] = b.position_m;
        let [vx, vy, _] = b.velocity_m_s;
        let (x, y) = (x - cx, y - cy);
        let speed = vx.hypot(vy);
        if b.profile != held.profile
            || b.layer != h.layer
            || !(speed > 0. && speed.is_finite())
            || !z.is_finite()
            || (z - cz - radius).abs() > HOLE_BAND_M
            || x.hypot(y) < h.radius_m
        {
            return None;
        }
        let (ux, uy) = (vx / speed, vy / speed);
        let sideways = x * uy - y * ux;
        let travel = -(x * ux + y * uy) - (h.radius_m * h.radius_m - sideways * sideways).sqrt();
        (travel >= -1e-6 && travel <= speed * dt + HOLE_HYSTERESIS_M)
            .then_some([x + travel * ux, y + travel * uy])
    });
    let lip = incoming.next()?;
    incoming.next().is_none().then_some(lip)
}

impl HoleState {
    /// Roll around the rim through a quarter turn, then descend vertically.
    /// At angle a the ball has entered by at least r sin(a) on a mouth
    /// wide enough for it, so its equator clears the rim before it sinks.
    fn pose(&self, [x, y, z]: [f32; 3], radius: f32) -> [f32; 3] {
        if let Some([dx, dy]) = self.lip {
            let turn = core::f32::consts::FRAC_PI_2 * radius;
            if self.sink_m < turn {
                let (s, c) = (self.sink_m / radius).sin_cos();
                return [x + dx * (1. - s), y + dy * (1. - s), z - radius * (1. - c)];
            }
            return [x, y, z - radius - (self.sink_m - turn)];
        }
        [x, y, z - self.sink_m]
    }
}

/// The ball-in-hole rule of REQ-VIS-007 (DECISIONS "#108 KP-027 — Hidden
/// ball rule"), from snapshot data only: a ball on a [`Hole`]'s layer whose
/// centre is within the capture radius (horizontally) of the hole floor,
/// not below the floor, no higher than [`HOLE_BAND_M`] above its rest
/// height there, and slower than [`HELD_SPEED_M_S`] is **held** (the solver
/// pins a captured ball at rest on the floor). A held ball stays held,
/// whatever its speed, until it leaves the zone grown by
/// [`HOLE_HYSTERESIS_M`] or moves more than that between two frames (an
/// eject moves it to the exit at once). While held it is drawn lowered by
/// a nominal travel growing at [`SINK_SPEED_M_S`] from 0, and hidden once its top is
/// [`HIDE_CLEARANCE_M`] below the hole floor; when released it is drawn
/// where the snapshot has it, at once. Only a witnessed capture rolls from the
/// mouth to the axis of the cup. No allocation per frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HoleTracker {
    states: Vec<HoleState>,
    previous: Vec<BallState>,
    last_tick: Option<u64>,
}

impl HoleTracker {
    /// A tracker for `holes` holes (nothing held).
    pub fn new(holes: usize) -> HoleTracker {
        HoleTracker {
            states: vec![HoleState::default(); holes],
            previous: Vec::with_capacity(MAX_BALLS),
            last_tick: None,
        }
    }

    /// Updates the rule for the snapshot at `tick` with `balls` (radius by
    /// `radius_of`) and writes where each ball is drawn into `out[i]`
    /// (`None`: hidden, or no ball `i`). A tick that goes backwards (a
    /// reload or replay restart) releases every ball.
    pub fn update(
        &mut self,
        holes: &[Hole],
        tick: u64,
        balls: &[BallState],
        radius_of: &dyn Fn(&BallState) -> f32,
        out: &mut [Option<[f32; 3]>; MAX_BALLS],
    ) {
        let dt = match self.last_tick {
            Some(t) if tick >= t => (tick - t).min(1000) as f32 * 1.0e-3,
            _ => {
                for s in &mut self.states {
                    *s = HoleState::default();
                }
                0.0
            }
        };
        self.last_tick = Some(tick);
        for (i, o) in out.iter_mut().enumerate() {
            *o = balls.get(i).map(|b| b.position_m);
        }
        for (h, s) in holes.iter().zip(&mut self.states) {
            let in_zone = |b: &BallState, grow: f32| {
                let r = radius_of(b);
                let p = b.position_m;
                let (dx, dy) = (p[0] - h.floor_m[0], p[1] - h.floor_m[1]);
                b.layer == h.layer
                    && p.iter().all(|v| v.is_finite())
                    && (dx * dx + dy * dy).sqrt() <= h.radius_m + grow
                    && p[2] <= h.floor_m[2] + r + HOLE_BAND_M + grow
                    && p[2] >= h.floor_m[2] - grow
            };
            let speed = |b: &BallState| {
                let v = b.velocity_m_s;
                (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
            };
            let kept = s.held.and_then(|(prev, profile)| {
                balls.iter().position(|b| {
                    let p = b.position_m;
                    let d = (0..3).map(|k| (p[k] - prev[k]).powi(2)).sum::<f32>().sqrt();
                    b.profile == profile && d <= HOLE_HYSTERESIS_M && in_zone(b, HOLE_HYSTERESIS_M)
                })
            });
            let held = if kept.is_some() {
                s.sink_m += SINK_SPEED_M_S * dt;
                kept
            } else {
                s.sink_m = 0.0;
                let found = balls
                    .iter()
                    .position(|b| in_zone(b, 0.0) && speed(b) <= HELD_SPEED_M_S);
                s.lip = found.and_then(|i| {
                    entry_lip(h, &balls[i], &self.previous, dt, radius_of(&balls[i]))
                });
                found
            };
            s.held = held.map(|i| (balls[i].position_m, balls[i].profile));
            if let Some(i) = held {
                let p = balls[i].position_m;
                let r = radius_of(&balls[i]);
                // Hidden once the ball's top is below the hole floor.
                let at = s.pose(p, r);
                out[i] = (at[2] + r > h.floor_m[2] - HIDE_CLEARANCE_M).then_some(at);
            }
        }
        if !holes.is_empty() {
            self.previous.clear();
            self.previous
                .extend_from_slice(&balls[..balls.len().min(MAX_BALLS)]);
        }
    }
}

/// One uploaded moving part as the renderer draws it (room frame at rest
/// in `draw.model`; `table_model` is the node's table-frame transform).
#[derive(Copy, Clone, Debug)]
pub(super) struct PartDraw {
    /// The draw at rest (room frame).
    pub draw: DrawItem,
    /// The node's own transform (table frame).
    pub table_model: Mat4,
    /// Its material textures.
    pub texture: Option<MaterialTexturesId>,
    /// Optional lamp index, as on a static mesh.
    pub lamp: Option<usize>,
    /// What moves it.
    pub motion: PartMotion,
    /// Its table-frame `z` extent at rest ([`rest_height_m`]).
    pub rest_height_m: f32,
}

/// The renderer's moving parts (#108 KP-027): the mech nodes, then the bat
/// details, then the bat bodies (`FlipperId` order), and the held-ball
/// rule's state. Built once per [`TableRenderer`](super::TableRenderer);
/// [`PartDraws::push_frame`] appends the posed draws of one snapshot
/// without allocating.
#[derive(Clone, Debug, Default)]
pub(super) struct PartDraws {
    pub camera_feed: CameraFeed,
    /// Moving mech nodes.
    pub mechs: Vec<PartDraw>,
    /// Bat rubbers and shafts.
    pub bat_details: Vec<PartDraw>,
    /// Bat bodies, sorted by flipper.
    pub bat_bodies: Vec<PartDraw>,
    /// The holes that hold balls.
    pub holes: Vec<Hole>,
    /// The held-ball rule.
    pub tracker: HoleTracker,
    /// Where each ball is drawn this frame (`None`: hidden).
    pub ball_at: [Option<[f32; 3]>; MAX_BALLS],
    /// The farthest published angle of each flipper so far (rad, signed),
    /// the end of its travel once it has made one stroke: a swept bat is
    /// never drawn past it ([`bat_sweep`]).
    pub bat_reach: [f32; MAX_FLIPPERS],
}

impl PartDraws {
    /// Adds the part `motion` drawn by `draw` (room frame at rest).
    pub fn add(
        &mut self,
        draw: DrawItem,
        mesh: &VisualMesh,
        texture: Option<MaterialTexturesId>,
        motion: PartMotion,
    ) {
        let d = PartDraw {
            draw,
            table_model: mesh.model,
            texture,
            lamp: mesh.lamp,
            motion,
            rest_height_m: rest_height_m(mesh),
        };
        match motion {
            PartMotion::Hidden => {}
            PartMotion::Mech { .. } => self.mechs.push(d),
            PartMotion::Flipper { body: false, .. } => self.bat_details.push(d),
            PartMotion::Flipper { body: true, .. } => self.bat_bodies.push(d),
        }
    }

    /// Sorts the bats by flipper (stable: node order within one flipper).
    pub fn finish(&mut self, holes: &[Hole]) {
        let key = |d: &PartDraw| match d.motion {
            PartMotion::Flipper { flipper, .. } => flipper,
            _ => usize::MAX,
        };
        self.bat_details.sort_by_key(key);
        self.bat_bodies.sort_by_key(key);
        self.holes = holes.to_vec();
        self.tracker = HoleTracker::new(holes.len());
    }

    /// Appends the mech draws of `snap` to `draws` / `textures` (room
    /// frame through `room_from_table`).
    pub fn push_mechs(
        &self,
        snap: &FrameStateSnapshot,
        lamps: &LampLighting,
        room_from_table: &Mat4,
        flippers: &[FlipperOutline],
        draws: &mut Vec<DrawItem>,
        textures: &mut Vec<Option<MaterialTexturesId>>,
    ) {
        Self::push(
            &self.mechs,
            snap,
            lamps,
            room_from_table,
            flippers,
            draws,
            textures,
        );
    }

    /// Appends the bat draws of `snap` (details, then the bodies last, one
    /// per flipper in `FlipperId` order). With `shutter_s` > 0, a bat
    /// turning during that exposure is drawn as [`BAT_SWEEP_COPIES`] copies
    /// at the angles of [`bat_sweep`], copy `k` on MSAA sample `k`: each
    /// pushes `(draw index, 1 << k)` to `masks`. A bat at rest (or turning
    /// by less than [`MIN_BAT_SWEEP_RAD`]) is drawn once, as without the
    /// shutter.
    #[allow(clippy::too_many_arguments)]
    pub fn push_bats(
        &mut self,
        snap: &FrameStateSnapshot,
        lamps: &LampLighting,
        room_from_table: &Mat4,
        flippers: &[FlipperOutline],
        shutter_s: f32,
        draws: &mut Vec<DrawItem>,
        textures: &mut Vec<Option<MaterialTexturesId>>,
        masks: &mut Vec<(usize, u32)>,
    ) {
        for st in snap.flippers() {
            if let Some(r) = self.bat_reach.get_mut(usize::from(st.id.0))
                && st.angle_rad.is_finite()
                && st.angle_rad.abs() > r.abs()
            {
                *r = st.angle_rad;
            }
        }
        for list in [&self.bat_details, &self.bat_bodies] {
            for p in list {
                let PartMotion::Flipper { flipper, .. } = p.motion else {
                    continue;
                };
                let (Some(f), Some(st)) = (
                    flippers.get(flipper),
                    snap.flippers()
                        .iter()
                        .find(|s| usize::from(s.id.0) == flipper),
                ) else {
                    Self::push(
                        core::slice::from_ref(p),
                        snap,
                        lamps,
                        room_from_table,
                        flippers,
                        draws,
                        textures,
                    );
                    continue;
                };
                let reach = self.bat_reach.get(flipper).copied().unwrap_or(0.0);
                let Some(angles) =
                    bat_sweep(st.angle_rad, st.angular_velocity_rad_s, shutter_s, reach)
                else {
                    Self::push(
                        core::slice::from_ref(p),
                        snap,
                        lamps,
                        room_from_table,
                        flippers,
                        draws,
                        textures,
                    );
                    continue;
                };
                let mut d = p.draw;
                if let Some(lamp) = p.lamp {
                    lamps.illuminate(lamp, snap.gi, &mut d);
                }
                for (k, a) in angles.into_iter().enumerate() {
                    let pose = bat_pose(f, a, st.zipper_offset_m);
                    d.model = mul(room_from_table, &mul(&pose, &p.table_model));
                    masks.push((draws.len(), 1 << k));
                    draws.push(d);
                    textures.push(p.texture);
                }
            }
        }
    }

    fn push(
        list: &[PartDraw],
        snap: &FrameStateSnapshot,
        lamps: &LampLighting,
        room_from_table: &Mat4,
        flippers: &[FlipperOutline],
        draws: &mut Vec<DrawItem>,
        textures: &mut Vec<Option<MaterialTexturesId>>,
    ) {
        for p in list {
            let Some(pose) = p.motion.drawn_pose(snap, flippers, p.rest_height_m) else {
                continue;
            };
            let mut d = p.draw;
            if let Some(lamp) = p.lamp {
                lamps.illuminate(lamp, snap.gi, &mut d);
            }
            d.model = mul(room_from_table, &mul(&pose, &p.table_model));
            draws.push(d);
            textures.push(p.texture);
        }
    }

    /// Runs the held-ball rule for `snap` ([`HoleTracker`]); afterwards
    /// [`ball_at`](Self::ball_at) says where each ball is drawn.
    pub fn update_balls(
        &mut self,
        snap: &FrameStateSnapshot,
        radius_of: &dyn Fn(&BallState) -> f32,
    ) {
        self.tracker.update(
            &self.holes,
            snap.tick,
            snap.balls(),
            radius_of,
            &mut self.ball_at,
        );
    }
}

/// The backbox scene as the renderer draws it (Subphase 5.5): its renderer,
/// where it sits among the translite layers, its bats and its placement.
pub(super) struct BackboxDraw {
    /// The scene renderer (display layer format).
    pub renderer: BackboxRenderer,
    /// Translite layers drawn behind it.
    pub behind: usize,
    /// Its collision layer.
    pub layer: u8,
    /// Its bats.
    pub bats: Vec<BackboxBat>,
    /// Its placement in the table frame.
    pub placement: Option<BackboxPlacement>,
    /// The frame's balls in the backbox frame (reused buffer).
    pub balls: Vec<BackboxBall>,
}

impl BackboxDraw {
    /// Builds the renderer of `assets` for `format` targets; `None` (one
    /// stderr line) when the GPU refuses it.
    pub fn new(
        ctx: &GpuContext,
        format: wgpu::TextureFormat,
        assets: &BackboxAssets,
    ) -> Option<BackboxDraw> {
        match BackboxRenderer::new(ctx, format, &assets.scene, assets.view) {
            Ok(mut renderer) => {
                if assets
                    .scene
                    .indices_of("backbox.trim.edge")
                    .next()
                    .is_some()
                {
                    // A frontal strip inside the trim illuminates the
                    // flipper without flattening the side walls.
                    renderer.set_lighting(BackboxLighting {
                        key_dir: [-0.18, -1.0, 0.51],
                        ambient: 0.45,
                    });
                }
                Some(BackboxDraw {
                    renderer,
                    behind: assets.behind,
                    layer: assets.layer,
                    bats: assets.bats.clone(),
                    placement: assets.placement,
                    balls: Vec::with_capacity(MAX_BALLS),
                })
            }
            Err(e) => {
                eprintln!("pin_app: backbox scene: {e}; it is not drawn");
                None
            }
        }
    }

    /// Poses the backbox bats and places its balls for `snap` (the same
    /// bat pose as the playfield, on the backbox's 90° plane).
    pub fn update(&mut self, snap: &FrameStateSnapshot) {
        for b in &self.bats {
            let st = snap
                .flippers()
                .iter()
                .find(|s| usize::from(s.id.0) == b.flipper);
            let m = st.map_or(IDENTITY, |s| bat_pose(&b.outline, s.angle_rad, 0.0));
            self.renderer.set_dynamic(b.mesh, m);
        }
        self.balls.clear();
        if let Some(p) = self.placement {
            for b in snap.balls().iter().filter(|b| b.layer == self.layer) {
                let finish = match super::materials::ball_material(b.profile) {
                    pin_render::pbr::MaterialKind::UvEmissive => {
                        BackboxFinish::Fluorescent(snap.gi)
                    }
                    pin_render::pbr::MaterialKind::CeramicPearl => BackboxFinish::Pearl,
                    _ => BackboxFinish::Chrome,
                };
                self.balls.push(BackboxBall {
                    center: p.backbox_point(b.position_m),
                    radius_m: super::default_ball_radius(b.profile),
                    finish,
                });
            }
        }
        self.renderer.set_profiled_balls(&self.balls);
    }

    /// Whether a ball is drawn in the backbox instead of the playfield.
    pub fn owns(&self, b: &BallState) -> bool {
        self.placement.is_some() && b.layer == self.layer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    impl HoleTracker {
        /// Whether hole `h` holds a ball.
        fn is_holding(&self, h: usize) -> bool {
            self.states.get(h).is_some_and(|s| s.held.is_some())
        }
    }

    /// The backbox scene of glTF bytes as `TableParts::of` builds it.
    fn backbox_scene_from_glb(bytes: &[u8]) -> Result<BackboxScene, String> {
        crate::orchestrator::table::load_glb_bytes("backbox.glb", bytes)
            .map(|s| sanitize_backbox(&s))
    }

    fn close(a: [f32; 3], b: [f32; 3], tol: f32) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
    }

    fn slot(p: [f32; 3], q: [f32; 4]) -> MeshTransform {
        MeshTransform {
            position_m: p,
            orientation: q,
        }
    }

    fn axis_quat(axis: [f32; 3], a: f32) -> [f32; 4] {
        let u = unit3(axis).unwrap();
        let (s, c) = (0.5 * a).sin_cos();
        [u[0] * s, u[1] * s, u[2] * s, c]
    }

    /// A bat at rest, or turning by less than the threshold over the
    /// exposure, is drawn once; so is one with no shutter or a non-finite
    /// input.
    #[test]
    fn a_resting_bat_is_not_swept() {
        assert_eq!(bat_sweep(0.0, 0.0, 0.002, 0.9), None);
        assert_eq!(bat_sweep(0.9, 0.0, 0.002, 0.9), None);
        assert_eq!(bat_sweep(0.4, 0.49, 0.002, 0.9), None);
        assert_eq!(bat_sweep(0.4, 100.0, 0.0, 0.9), None);
        assert_eq!(bat_sweep(f32::NAN, 100.0, 0.002, 0.9), None);
        assert_eq!(bat_sweep(0.4, f32::INFINITY, 0.002, 0.9), None);
        assert_eq!(bat_sweep(0.4, 100.0, 0.002, f32::NAN), None);
        assert!(bat_sweep(0.4, 0.5, 0.002, 0.9).is_some());
    }

    /// A rising bat (ω = 100 rad/s, 2 ms exposure, Δ = 0.2 rad) is drawn at
    /// the instants (k + ½)/4 of the exposure back from the published
    /// angle: 0.475, 0.425, 0.375, 0.325 rad; a falling bat mirrors it.
    #[test]
    fn a_turning_bat_is_drawn_along_its_arc() {
        let a = bat_sweep(0.5, 100.0, 0.002, 0.9).unwrap();
        for (k, want) in [0.475f32, 0.425, 0.375, 0.325].into_iter().enumerate() {
            assert!((a[k] - want).abs() < 1e-6, "{a:?}");
        }
        let b = bat_sweep(0.5, -100.0, 0.002, 0.9).unwrap();
        for (k, want) in [0.525f32, 0.575, 0.625, 0.675].into_iter().enumerate() {
            assert!((b[k] - want).abs() < 1e-6, "{b:?}");
        }
    }

    /// A long exposure is shortened to the largest drawn turn.
    #[test]
    fn a_long_exposure_is_shortened() {
        let a = bat_sweep(0.8, 135.0, 1.0 / 60.0, 0.9).unwrap();
        let spread = a[0] - a[3];
        assert!((spread - 0.75 * MAX_BAT_SWEEP_RAD).abs() < 1e-6, "{a:?}");
    }

    /// The copies never leave the travel: a bat just off rest is not drawn
    /// below rest, a bat bouncing back off its stop is not drawn past the
    /// stop (the farthest angle published), and a right-hand bat (negative
    /// angles) mirrors both.
    #[test]
    fn swept_copies_stay_within_the_travel() {
        let a = bat_sweep(0.05, 100.0, 0.002, 0.0).unwrap();
        assert!(a.iter().all(|&x| (0.0..=0.05).contains(&x)), "{a:?}");
        assert_eq!(a[3], 0.0);
        let b = bat_sweep(0.86, -20.0, 0.002, 0.873).unwrap();
        assert!(b.iter().all(|&x| (0.86..=0.873).contains(&x)), "{b:?}");
        let c = bat_sweep(-0.86, 20.0, 0.002, -0.873).unwrap();
        assert!(c.iter().all(|&x| (-0.873..=-0.86).contains(&x)), "{c:?}");
        let d = bat_sweep(-0.05, -100.0, 0.002, 0.0).unwrap();
        assert!(d.iter().all(|&x| (-0.05..=0.0).contains(&x)), "{d:?}");
    }

    proptest! {
        /// Every copy lies between the published angle and where the bat
        /// was `ω·shutter` earlier, within the travel, in order from the
        /// published pose back.
        #[test]
        fn swept_copies_are_ordered_along_the_arc(
            angle in -1.2f32..1.2,
            omega in -200.0f32..200.0,
            reach in -1.2f32..1.2,
        ) {
            let shutter = 0.002;
            if let Some(a) = bat_sweep(angle, omega, shutter, reach) {
                let lo = reach.min(0.0).min(angle);
                let hi = reach.max(0.0).max(angle);
                let back = angle - (omega * shutter).clamp(-MAX_BAT_SWEEP_RAD, MAX_BAT_SWEEP_RAD);
                for w in a.windows(2) {
                    prop_assert!((w[1] - w[0]) * omega <= 1e-6);
                }
                for &x in &a {
                    prop_assert!(x >= lo && x <= hi);
                    prop_assert!(x >= angle.min(back) - 1e-6 && x <= angle.max(back) + 1e-6);
                }
            } else {
                prop_assert!((omega * shutter).abs() < MIN_BAT_SWEEP_RAD);
            }
        }
    }

    fn outline(base: [f32; 3], normal: [f32; 3], rest: f32) -> FlipperOutline {
        FlipperOutline {
            base_m: base,
            length_m: 0.07,
            rest_rad: rest,
            normal: unit3(normal).unwrap(),
            slide_axis: [0.0; 3],
        }
    }

    fn mech(kind: &str) -> MechDef {
        toml::from_str(&format!("id = \"m\"\nkind = \"{kind}\"\n")).unwrap()
    }

    #[test]
    fn req_vis_007_clear_lift_keeps_its_opening_without_hiding_the_ball() {
        let mut d = mech("vuk");
        d.position = Some([246., 790., -132.4]);
        d.radius = Some(23.);
        d.layer = Some(1);
        d.exit_layer = Some(0);
        d.exit_offset = Some([0., 0., 150.]);
        d.eject_speed_m_s = Some(1.2);
        let list = [d, mech("vuk")];
        let all = holes_of(&list, false);
        let hidden = holes_of(&list, true);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].layer, 1);
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].layer, 0);
    }

    /// REQ-VIS-002 / Appendix A.5: the kind → slot meaning table.
    #[test]
    fn req_vis_002_slot_motion_per_kind() {
        assert_eq!(SlotMotion::of(&mech("drop_target")), SlotMotion::Drop);
        assert_eq!(SlotMotion::of(&mech("bumper")), SlotMotion::Offset);
        for k in ["spinner", "gate", "diverter"] {
            assert_eq!(SlotMotion::of(&mech(k)), SlotMotion::Hinge);
        }
        for k in ["vuk", "standup_target"] {
            assert_eq!(SlotMotion::of(&mech(k)), SlotMotion::Fixed);
        }
        for k in ["sling", "kickback", "plunger"] {
            let mut d = mech(k);
            d.angle_deg = Some(0.0);
            assert_eq!(
                SlotMotion::of(&d),
                SlotMotion::Slide {
                    axis: [1.0, 0.0, 0.0]
                }
            );
            let SlotMotion::Slide { axis } = SlotMotion::of(&mech(k)) else {
                panic!("{k}")
            };
            assert!(close(axis, [0.0, 1.0, 0.0], 1e-7), "{axis:?}");
        }
        let mut n = mech("newton_ball");
        n.position = Some([100.0, 200.0, 5.0]);
        let SlotMotion::Full { rest_m } = SlotMotion::of(&n) else {
            panic!()
        };
        assert!(close(rest_m, [0.1, 0.2, 0.005], 1e-7));
    }

    /// REQ-VIS-002 (A.5 drop_target): a target lowered by its depth lowers
    /// every face vertex by exactly that depth; `x`, `y` are ignored.
    #[test]
    fn req_vis_002_drop_target_lowers_the_face_by_its_depth() {
        let face = [[0.25, 0.42, 0.0], [0.27, 0.43, 0.032], [0.26, 0.41, 0.016]];
        for depth in [0.0f32, 0.01, 0.032] {
            let m = slot_pose(
                SlotMotion::Drop,
                0,
                &[slot([0.0, 0.0, -depth], [0.0, 0.0, 0.0, 1.0])],
            );
            for p in face {
                assert_eq!(transform(&m, p), [p[0], p[1], p[2] - depth], "{depth}");
            }
        }
        let m = slot_pose(SlotMotion::Drop, 0, &[slot([0.5, 0.5, -0.01], [0.0; 4])]);
        assert_eq!(transform(&m, [0.0; 3]), [0.0, 0.0, -0.01]);
    }

    // REQ-VIS-002 (#108 fix 1): the drawn drop-target pose is the exact
    // published pose except for the depth-fight bias near full depth.
    fn drop_snap(z: f32) -> FrameStateSnapshot {
        let mut s = FrameStateSnapshot::default();
        assert!(s.push_dynamic_mesh(slot([0.0, 0.0, z], [0.0, 0.0, 0.0, 1.0])));
        s
    }

    /// REQ-VIS-002: raised and mid-travel drop targets are drawn at their
    /// exact published pose (zero extra), equal to `slot_pose`.
    #[test]
    fn req_vis_002_drop_bias_is_zero_raised_and_mid_travel() {
        let h = 0.032f32;
        let drop = PartMotion::Mech {
            slot: 0,
            motion: SlotMotion::Drop,
        };
        for z in [0.0f32, -0.004, -0.016, -0.024, -(h - DROP_DEPTH_BIAS_M)] {
            assert_eq!(drop_depth_bias_m(h, z), 0.0, "{z}");
            let snap = drop_snap(z);
            let exact = slot_pose(SlotMotion::Drop, 0, snap.dynamic_meshes());
            assert_eq!(drop.drawn_pose(&snap, &[], h), Some(exact), "{z}");
            assert_eq!(drop.pose(&snap, &[]), Some(exact), "{z}");
        }
    }

    /// REQ-VIS-002: at (and past) full depth the face is drawn sunk by the
    /// full bias, below the deck plane; `slot_pose` itself stays exact.
    #[test]
    fn req_vis_002_drop_bias_reaches_the_bias_at_full_depth() {
        let h = 0.032f32;
        const { assert!(DROP_DEPTH_BIAS_M > 0.0 && DROP_DEPTH_BIAS_M <= 1.0e-3) };
        assert_eq!(drop_depth_bias_m(h, -h), DROP_DEPTH_BIAS_M);
        assert_eq!(drop_depth_bias_m(h, -h - 0.002), DROP_DEPTH_BIAS_M);
        let snap = drop_snap(-h);
        let drop = PartMotion::Mech {
            slot: 0,
            motion: SlotMotion::Drop,
        };
        let drawn = drop.drawn_pose(&snap, &[], h).expect("drawn");
        let exact = slot_pose(SlotMotion::Drop, 0, snap.dynamic_meshes());
        assert_eq!(transform(&exact, [0.1, 0.2, h]), [0.1, 0.2, 0.0]);
        let top = transform(&drawn, [0.1, 0.2, h]);
        assert_eq!(&top[..2], &[0.1, 0.2]);
        assert!((top[2] + DROP_DEPTH_BIAS_M).abs() < 1e-7, "{top:?}");
        // Other kinds and non-finite inputs never get the bias.
        let hinge = PartMotion::Mech {
            slot: 0,
            motion: SlotMotion::Offset,
        };
        assert_eq!(hinge.drawn_pose(&snap, &[], h), hinge.pose(&snap, &[]));
        assert_eq!(drop_depth_bias_m(f32::NAN, -h), 0.0);
        assert_eq!(drop_depth_bias_m(h, f32::INFINITY), 0.0);
        assert_eq!(PartMotion::Hidden.drawn_pose(&snap, &[], h), None);
    }

    /// REQ-VIS-002: the rest height is the mesh's table-frame `z` extent.
    #[test]
    fn req_vis_002_rest_height_is_the_z_extent() {
        let mut m = VisualMesh {
            name: "mech:d.face".into(),
            positions: vec![[0.0, 0.0, 0.0], [0.01, 0.0, 0.032], [0.0, 0.01, f32::NAN]],
            normals: Vec::new(),
            indices: Vec::new(),
            model: translation([0.0, 0.0, 0.05]),
            material: Default::default(),
            transparent: false,
            lamp: None,
            double_sided: false,
            uvs: Vec::new(),
            base_color_image: None,
            emissive_image: None,
        };
        assert!((rest_height_m(&m) - 0.032).abs() < 1e-7);
        m.positions.clear();
        assert_eq!(rest_height_m(&m), 0.0);
    }

    /// REQ-VIS-002 (A.5 sling / kickback): the arm moves along its
    /// `angle_deg` axis by the slot's offset along it.
    #[test]
    fn req_vis_002_slider_moves_along_its_axis() {
        let a = 30f32.to_radians();
        let axis = [a.cos(), a.sin(), 0.0];
        for x in [-0.05f32, 0.0, 0.004, 0.012] {
            let t = axis.map(|c| c * x);
            let slots = [slot(t, [0.0, 0.0, 0.0, 1.0]); 3];
            let m = slot_pose(SlotMotion::Slide { axis }, 2, &slots);
            let p = [0.1, 0.2, 0.01];
            let q = transform(&m, p);
            assert!(
                close(q, [p[0] + t[0], p[1] + t[1], p[2]], 1e-6),
                "{x}: {q:?}"
            );
        }
        // A component across the axis is not applied.
        let m = slot_pose(
            SlotMotion::Slide {
                axis: [1.0, 0.0, 0.0],
            },
            0,
            &[slot([0.01, 0.3, 0.2], [0.0; 4])],
        );
        assert!(close(transform(&m, [0.0; 3]), [0.01, 0.0, 0.0], 1e-7));
    }

    /// REQ-VIS-002 (A.5 plunger): a pull (negative) moves the rod back
    /// along the launch axis.
    #[test]
    fn req_vis_002_plunger_pulls_back_along_the_launch_axis() {
        let m = slot_pose(
            SlotMotion::Slide {
                axis: [0.0, 1.0, 0.0],
            },
            0,
            &[slot([0.0, -0.03, 0.0], [0.0; 4])],
        );
        assert!(close(
            transform(&m, [0.5, 0.1, 0.0]),
            [0.5, 0.07, 0.0],
            1e-7
        ));
    }

    /// REQ-VIS-002 (A.5 bumper): the ring is offset by the translation.
    #[test]
    fn req_vis_002_bumper_ring_offset() {
        let m = slot_pose(
            SlotMotion::Offset,
            0,
            &[slot([0.002, -0.001, 0.0], [0.0; 4])],
        );
        assert!(close(
            transform(&m, [0.3, 0.6, 0.02]),
            [0.302, 0.599, 0.02],
            1e-7
        ));
        assert_eq!(
            slot_pose(SlotMotion::Offset, 0, &[MeshTransform::default()]),
            IDENTITY
        );
    }

    /// REQ-VIS-002 (A.5 spinner): the flap turns about its pivot; the pivot
    /// stays; the angle round-trips from the quaternion within 1e-5.
    #[test]
    fn req_vis_002_spinner_turns_about_its_pivot() {
        let pivot = [0.2, 0.7, 0.025];
        let axis = [1.0, 0.0, 0.0];
        for a in [0.0f32, 0.3, 1.2, -2.0, 3.0] {
            let m = slot_pose(SlotMotion::Hinge, 0, &[slot(pivot, axis_quat(axis, a))]);
            assert!(close(transform(&m, pivot), pivot, 1e-6));
            // A flap point hanging 20 mm below the pivot.
            let q = transform(&m, [pivot[0], pivot[1], pivot[2] - 0.02]);
            let d = [q[1] - pivot[1], q[2] - pivot[2]];
            // Rotation about +x by a takes −z to (sin a)·y − (cos a)·z.
            let got = d[0].atan2(-d[1]);
            let want = a.sin().atan2(a.cos());
            assert!((got - want).abs() < 1e-5, "{a}: {got} vs {want}");
            assert!((q[0] - pivot[0]).abs() < 1e-7);
        }
    }

    /// REQ-VIS-002 (A.5 gate / diverter): rotation about the hinge.
    #[test]
    fn req_vis_002_gate_and_diverter_turn_about_the_hinge() {
        let hinge = [0.4, 0.9, 0.0];
        let m = slot_pose(
            SlotMotion::Hinge,
            0,
            &[slot(
                hinge,
                axis_quat([0.0, -1.0, 0.0], core::f32::consts::FRAC_PI_2),
            )],
        );
        // A point 10 mm along +x from the hinge swings onto +z.
        let q = transform(&m, [0.41, 0.9, 0.0]);
        assert!(close(q, [0.4, 0.9, 0.01], 1e-6), "{q:?}");
        assert!(close(transform(&m, hinge), hinge, 1e-7));
    }

    /// REQ-VIS-002 (A.5 newton_ball, toys): the cradle takes the full
    /// transform about its rest position; a toy whose slot moved also
    /// translates.
    #[test]
    fn req_vis_002_newton_cradle_and_toy_full_transform() {
        let rest = [0.3, 0.5, 0.0];
        let a = 0.7f32;
        let q = axis_quat([0.0, 1.0, 0.0], a);
        let m = slot_pose(SlotMotion::Full { rest_m: rest }, 0, &[slot(rest, q)]);
        assert!(close(transform(&m, rest), rest, 1e-7));
        let p = transform(&m, [0.3, 0.5, 0.01]);
        assert!(
            close(p, [0.3 + 0.01 * a.sin(), 0.5, 0.01 * a.cos()], 1e-6),
            "{p:?}"
        );
        let m = slot_pose(
            SlotMotion::Full { rest_m: rest },
            0,
            &[slot([0.35, 0.5, 0.0], q)],
        );
        assert!(close(transform(&m, rest), [0.35, 0.5, 0.0], 1e-7));
    }

    /// REQ-VIS-002: an identity slot is the rest pose; an unpublished
    /// index (`>= dynamic_mesh_count`, `>= 64`) is the rest pose.
    #[test]
    fn req_vis_002_identity_and_unpublished_slots_are_at_rest() {
        for m in [
            SlotMotion::Drop,
            SlotMotion::Slide {
                axis: [0.0, 1.0, 0.0],
            },
            SlotMotion::Offset,
            SlotMotion::Mounted,
            SlotMotion::Fixed,
        ] {
            assert_eq!(slot_pose(m, 0, &[MeshTransform::default()]), IDENTITY);
        }
        let p = [0.1, 0.2, 0.3];
        for m in [SlotMotion::Hinge, SlotMotion::Full { rest_m: p }] {
            let h = slot_pose(m, 0, &[slot(p, [0.0, 0.0, 0.0, 1.0])]);
            assert!(close(transform(&h, [0.5, 0.5, 0.5]), [0.5, 0.5, 0.5], 1e-7));
        }
        let moved = [slot([0.0, 0.0, -0.02], [0.0, 0.0, 0.0, 1.0]); 64];
        assert_eq!(slot_pose(SlotMotion::Drop, 3, &moved[..3]), IDENTITY);
        assert_eq!(slot_pose(SlotMotion::Drop, 64, &moved), IDENTITY);
        assert_eq!(slot_pose(SlotMotion::Drop, 200, &moved), IDENTITY);
        assert_ne!(slot_pose(SlotMotion::Drop, 2, &moved[..3]), IDENTITY);
    }

    /// REQ-VIS-002: non-finite or non-unit quaternions and translations
    /// give a defined pose, never NaN.
    #[test]
    fn req_vis_002_bad_slots_never_give_nan() {
        for q in [
            [0.0; 4],
            [f32::NAN, 0.0, 0.0, 1.0],
            [f32::INFINITY, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 7.0],
            [1e-30, 0.0, 0.0, 0.0],
        ] {
            for m in [
                SlotMotion::Hinge,
                SlotMotion::Mounted,
                SlotMotion::Full { rest_m: [0.1; 3] },
            ] {
                let p = slot_pose(m, 0, &[slot([0.1; 3], q)]);
                assert!(p.iter().flatten().all(|v| v.is_finite()), "{q:?}");
            }
        }
        // A scaled quaternion is normalised.
        let m = slot_pose(
            SlotMotion::Hinge,
            0,
            &[slot([0.0; 3], [0.0, 0.0, 0.0, 7.0])],
        );
        assert!(close(transform(&m, [1.0, 2.0, 3.0]), [1.0, 2.0, 3.0], 1e-6));
        for t in [
            [f32::NAN, 0.0, 0.0],
            [0.0, f32::INFINITY, 0.0],
            [0.0, 0.0, 1e9],
        ] {
            for m in [SlotMotion::Drop, SlotMotion::Offset, SlotMotion::Hinge] {
                assert_eq!(slot_pose(m, 0, &[slot(t, [0.0, 0.0, 0.0, 1.0])]), IDENTITY);
            }
        }
        assert!(
            quat_rotation([f32::NAN; 4])
                .iter()
                .flatten()
                .all(|v| v.is_finite())
        );
    }

    /// REQ-VIS-002: the bat tip at the published angle is
    /// `base + length·d(rest + angle)` in the mounting plane, horizontal,
    /// pitched and on a 90° (backbox) plane.
    #[test]
    fn req_vis_002_bat_tip_follows_the_published_angle() {
        let p = 6.5f32.to_radians();
        for n in [[0.0, 0.0, 1.0], [0.0, -p.cos(), p.sin()], [0.0, -1.0, 0.0]] {
            for rest in [-0.5f32, 0.4, 3.6] {
                let f = outline([0.15, 0.15, 0.0], n, rest);
                let d0 = f.direction(0.0);
                let tip0 = [0, 1, 2].map(|k| f.base_m[k] + f.length_m * d0[k]);
                for angle in [0.0f32, 0.3, 0.9, -0.9] {
                    let m = bat_pose(&f, angle, 0.0);
                    let d = f.direction(angle);
                    let want = [0, 1, 2].map(|k| f.base_m[k] + f.length_m * d[k]);
                    let got = transform(&m, tip0);
                    assert!(
                        close(got, want, 2e-6),
                        "n {n:?} rest {rest} a {angle}: {got:?} {want:?}"
                    );
                    assert!(close(transform(&m, f.base_m), f.base_m, 1e-7));
                    let off = [0, 1, 2].map(|k| got[k] - f.base_m[k]);
                    let dot: f32 = (0..3).map(|k| off[k] * f.normal[k]).sum();
                    assert!(dot.abs() < 1e-6, "out of the mounting plane");
                }
            }
        }
        // Horizontal plane: the direction is (cos, sin, 0) of rest + angle.
        let f = outline([0.1, 0.2, 0.0], [0.0, 0.0, 1.0], 0.0);
        let l = f.line(core::f32::consts::FRAC_PI_2, [1.0; 4]);
        assert!(close(l.b, [0.1, 0.27, 0.0], 1e-6), "{:?}", l.b);
    }

    /// REQ-VIS-002: the zipper offset translates along the unit slide
    /// axis; no axis gives no offset.
    #[test]
    fn req_vis_002_zipper_offset_slides_along_the_unit_axis() {
        let mut f = outline([0.1, 0.1, 0.0], [0.0, 0.0, 1.0], 0.0);
        f.slide_axis = unit3([3.0, 4.0, 0.0]).unwrap();
        let m = bat_pose(&f, 0.0, 0.01);
        assert!(close(transform(&m, f.base_m), [0.106, 0.108, 0.0], 1e-7));
        f.slide_axis = [0.0; 3];
        assert_eq!(transform(&bat_pose(&f, 0.0, 0.01), f.base_m), f.base_m);
        assert!(
            bat_pose(&f, f32::NAN, f32::NAN)
                .iter()
                .flatten()
                .all(|v| v.is_finite())
        );
    }

    /// REQ-VIS-002: a ball's model with a unit quaternion is orthonormal
    /// times the radius, and a marker on `+x` maps as the rotation says.
    #[test]
    fn req_vis_002_ball_model_rotates_and_scales() {
        let q = axis_quat([0.0, 0.0, 1.0], core::f32::consts::FRAC_PI_2);
        let m = ball_model([0.1, 0.2, 0.3], 0.5, q);
        for i in 0..3 {
            for j in 0..3 {
                let d: f32 = (0..3).map(|k| m[i][k] * m[j][k]).sum();
                let want = if i == j { 0.25 } else { 0.0 };
                assert!((d - want).abs() < 1e-6);
            }
        }
        assert!(close(transform(&m, [1.0, 0.0, 0.0]), [0.1, 0.7, 0.3], 1e-6));
        assert_eq!(
            transform(&ball_model([0.1, 0.2, 0.3], 0.5, [0.0; 4]), [1.0, 0.0, 0.0]),
            [0.6, 0.2, 0.3]
        );
        // Both marked poles are on the actual ball. Check the radius
        // and winding across the whole surface, including the marked caps.
        let g = ball_sphere();
        for sign in [1.0, -1.0] {
            let pole = [0.0, sign, 0.0];
            assert!(g.positions.iter().any(|&p| close(p, pole, 1e-5)));
            assert!(g.positions.iter().filter(|p| p[1] * sign > 0.98).count() > 4);
        }
        assert_eq!(g.positions, g.normals);
        assert_eq!(g.positions.len(), g.normals.len());
        assert!(g.indices.iter().all(|&i| (i as usize) < g.positions.len()));
        assert!(g.positions.iter().all(|p| {
            let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            (r - 1.0).abs() < 1e-5
        }));
        // Outward winding: every face normal points away from the centre.
        for t in g.indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|k| g.positions[t[k] as usize]);
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            assert!(n[0] * a[0] + n[1] * a[1] + n[2] * a[2] > 0.0);
        }
    }

    fn ball(p: [f32; 3], v: [f32; 3]) -> BallState {
        BallState {
            position_m: p,
            velocity_m_s: v,
            ..BallState::default()
        }
    }

    const R: f32 = 0.0135;
    const HOLE: Hole = Hole {
        floor_m: [0.257, 0.6, 0.0],
        radius_m: 0.014,
        layer: 0,
    };
    const HOLD: [f32; 3] = [0.257, 0.6, R];

    fn drawn(t: &mut HoleTracker, tick: u64, balls: &[BallState]) -> [Option<[f32; 3]>; MAX_BALLS] {
        let mut out = [None; MAX_BALLS];
        t.update(&[HOLE], tick, balls, &|_| R, &mut out);
        out
    }

    #[test]
    fn req_vis_007_witnessed_capture_rolls_around_lip_then_hides() {
        let mut t = HoleTracker::new(1);
        let approach = ball([0.2428, 0.6, R], [0.25, 0., 0.]);
        let pin = ball(HOLD, [0.; 3]);
        assert_eq!(
            drawn(&mut t, 100, &[approach])[0],
            Some(approach.position_m)
        );
        let mut last = approach.position_m;
        for tick in 101..=165 {
            let Some([x, y, z]) = drawn(&mut t, tick, &[pin])[0] else {
                assert!(tick > 150 && last[2] < -R);
                return;
            };
            // A 14mm one-tick jump would put the centre on the axis immediately.
            assert!((x - last[0]).hypot(z - last[2]) < 0.0007);
            assert!(x >= last[0] && x <= HOLD[0] && y == HOLD[1] && z <= last[2]);
            let wall_gap = x - (HOLD[0] - HOLE.radius_m);
            assert!(wall_gap.hypot(z.max(0.)) + 1e-6 >= R);
            last = [x, y, z];
        }
        panic!("capture did not finish sinking");
    }

    #[test]
    fn req_vis_007_no_lip_history_on_missing_or_ambiguous_ball() {
        let mut t = HoleTracker::new(1);
        let approach = ball([0.234, 0.6, R], [1., 0., 0.]);
        let pin = ball(HOLD, [0.; 3]);
        let exit = ball([0.35, 0.8, R], [0.2, 0.6, 0.]);
        drawn(&mut t, 100, &[approach]);
        let first = drawn(&mut t, 116, &[pin])[0].unwrap();
        assert!((first[0] - 0.243).abs() < 1e-6);
        assert_eq!(drawn(&mut t, 117, &[exit])[0], Some(exit.position_m));
        drawn(&mut t, 200, &[approach]);
        drawn(&mut t, 205, &[]);
        assert_eq!(drawn(&mut t, 216, &[pin])[0], Some(HOLD));
        drawn(&mut t, 300, &[approach]);
        assert_eq!(drawn(&mut t, 10, &[pin])[0], Some(HOLD));
        drawn(&mut t, 20, &[approach, approach]);
        assert_eq!(drawn(&mut t, 36, &[pin])[0], Some(HOLD));
        drawn(&mut t, 40, &[approach]);
        let mut replacement = pin;
        replacement.profile = pin_core::ProfileId(1);
        assert_eq!(drawn(&mut t, 56, &[replacement])[0], Some(HOLD));
        drawn(&mut t, 60, &[approach]);
        assert_eq!(drawn(&mut t, 120, &[pin])[0], Some(HOLD));
    }

    /// REQ-VIS-007: a held ball sinks, is hidden below the playfield while
    /// held, and is drawn at the exit at once on eject; a ball rolling
    /// over the hole is drawn where it is.
    #[test]
    fn req_vis_007_held_ball_sinks_hides_and_reappears_on_eject() {
        let mut t = HoleTracker::new(1);
        let o = drawn(&mut t, 0, &[ball(HOLD, [0.4, 0.0, 0.0])]);
        assert_eq!(o[0], Some(HOLD));
        assert!(!t.is_holding(0));
        let o = drawn(&mut t, 10, &[ball(HOLD, [0.0; 3])]);
        assert_eq!(o[0], Some(HOLD), "the first held frame is not lowered yet");
        let o = drawn(&mut t, 26, &[ball(HOLD, [0.0; 3])]);
        let z = o[0].unwrap()[2];
        assert!(z < R && z > -R, "{z}");
        assert_eq!(drawn(&mut t, 200, &[ball(HOLD, [0.0; 3])])[0], None);
        // One tick of noise (a speed) does not release it.
        assert_eq!(drawn(&mut t, 201, &[ball(HOLD, [0.2, 0.0, 0.0])])[0], None);
        assert!(t.is_holding(0));
        // Eject: at the exit at once.
        let exit = [0.227, 0.63, 0.015 + R];
        assert_eq!(
            drawn(&mut t, 202, &[ball(exit, [0.0, 0.0, 0.3])])[0],
            Some(exit)
        );
        assert!(!t.is_holding(0));
        // Another layer is never held.
        let mut b = ball(HOLD, [0.0; 3]);
        b.layer = 2;
        assert_eq!(drawn(&mut t, 400, &[b])[0], Some(HOLD));
        assert_eq!(drawn(&mut t, 600, &[b])[0], Some(HOLD));
        // A tick going backwards releases.
        let _ = drawn(&mut t, 700, &[ball(HOLD, [0.0; 3])]);
        assert_eq!(drawn(&mut t, 900, &[ball(HOLD, [0.0; 3])])[0], None);
        assert_eq!(drawn(&mut t, 5, &[ball(HOLD, [0.0; 3])])[0], Some(HOLD));
        // No ball: nothing drawn.
        assert!(drawn(&mut t, 6, &[]).iter().all(Option::is_none));
    }

    /// REQ-VIS-007: the held ball is followed by position, so another
    /// ball's index shift does not re-sink it.
    #[test]
    fn req_vis_007_held_ball_survives_an_index_shift() {
        let mut t = HoleTracker::new(1);
        let other = ball([0.1, 0.1, R], [0.5, 0.0, 0.0]);
        let _ = drawn(&mut t, 0, &[other, ball(HOLD, [0.0; 3])]);
        assert_eq!(drawn(&mut t, 500, &[other, ball(HOLD, [0.0; 3])])[1], None);
        let o = drawn(&mut t, 501, &[ball(HOLD, [0.0; 3])]);
        assert_eq!((o[0], o[1]), (None, None));
    }

    proptest! {
        /// REQ-VIS-002: bat poses over sweeps of angle, offset, slide axis
        /// and normal are rigid, keep the pivot (plus the offset) and the
        /// component along the normal.
        #[test]
        fn req_vis_002_bat_pose_is_rigid(
            angle in -4.0f32..4.0,
            off in -0.05f32..0.05,
            n in prop::array::uniform3(-1.0f32..1.0),
            s in prop::array::uniform3(-1.0f32..1.0),
            p in prop::array::uniform3(-0.2f32..0.2),
        ) {
            prop_assume!((n[0] * n[0] + n[1] * n[1] + n[2] * n[2]) > 1e-4);
            let mut f = outline([0.2, 0.3, 0.01], n, 0.3);
            f.slide_axis = unit3(s).unwrap_or([0.0; 3]);
            let m = bat_pose(&f, angle, off);
            let o = transform(&m, f.base_m);
            let want = [0, 1, 2].map(|k| f.base_m[k] + f.slide_axis[k] * off);
            prop_assert!(close(o, want, 1e-6));
            let q = transform(&m, [0, 1, 2].map(|k| f.base_m[k] + p[k]));
            let d = [0, 1, 2].map(|k| q[k] - o[k]);
            let len = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            prop_assert!((len(p) - len(d)).abs() < 1e-5);
            let dn = |v: [f32; 3]| (0..3).map(|k| v[k] * f.normal[k]).sum::<f32>();
            prop_assert!((dn(p) - dn(d)).abs() < 1e-5);
        }

        /// REQ-VIS-002 (#108 fix 1): the drop-target bias is within
        /// `[0, DROP_DEPTH_BIAS_M]`, zero while the lowered top is at least
        /// the bias above the base plane, the full bias at full depth or
        /// deeper, non-increasing in slot `z` and 1-Lipschitz (continuous).
        #[test]
        fn req_vis_002_drop_bias_is_bounded_and_continuous(
            h in 0.0f32..0.08,
            z in -0.1f32..0.01,
            dz in 0.0f32..0.005,
        ) {
            let b = drop_depth_bias_m(h, z);
            prop_assert!((0.0..=DROP_DEPTH_BIAS_M).contains(&b));
            if h + z >= DROP_DEPTH_BIAS_M {
                prop_assert_eq!(b, 0.0);
            }
            if h + z <= 0.0 {
                prop_assert_eq!(b, DROP_DEPTH_BIAS_M);
            }
            let b2 = drop_depth_bias_m(h, z + dz);
            prop_assert!(b2 <= b);
            prop_assert!(b - b2 <= dz + 1e-6);
            // The drawn top never rises as the slot lowers.
            prop_assert!(z + dz - b2 >= z - b - 1e-6);
        }

        /// REQ-VIS-002: any quaternion gives a finite rotation, orthonormal.
        #[test]
        fn req_vis_002_quat_rotation_is_finite_and_orthonormal(
            q in prop::array::uniform4(-2.0f32..2.0),
        ) {
            let r = quat_rotation(q);
            prop_assert!(r.iter().flatten().all(|v| v.is_finite()));
            for i in 0..3 {
                for j in 0..3 {
                    let d: f32 = (0..3).map(|k| r[i][k] * r[j][k]).sum();
                    let want = if i == j { 1.0 } else { 0.0 };
                    prop_assert!((d - want).abs() < 1e-5);
                }
            }
        }

        /// REQ-VIS-002: every slot motion gives a finite rigid pose for any
        /// slot data; an unpublished index is the rest pose.
        #[test]
        fn req_vis_002_slot_poses_are_finite(
            t in prop::array::uniform3(-1.0f32..1.0),
            q in prop::array::uniform4(-1.0f32..1.0),
            kind in 0usize..6,
            idx in 0usize..80,
            count in 0usize..65,
        ) {
            let motion = [
                SlotMotion::Drop,
                SlotMotion::Slide { axis: [0.6, 0.8, 0.0] },
                SlotMotion::Offset,
                SlotMotion::Hinge,
                SlotMotion::Full { rest_m: [0.1, 0.2, 0.0] },
                SlotMotion::Fixed,
            ][kind];
            let slots = vec![slot(t, q); count];
            let m = slot_pose(motion, idx, &slots);
            prop_assert!(m.iter().flatten().all(|v| v.is_finite()));
            if idx >= count {
                prop_assert_eq!(m, IDENTITY);
            }
            for col in m.iter().take(3) {
                let l: f32 = (0..3).map(|k| col[k] * col[k]).sum();
                prop_assert!((l - 1.0).abs() < 1e-5);
            }
        }

        /// REQ-VIS-007: over random capture / eject sequences without
        /// an inward crossing of the mouth a ball is
        /// drawn at its published `x`, `y` always; lowered or hidden only
        /// while held; at its published position at once otherwise; and its
        /// drawn height never rises while it stays held.
        #[test]
        fn req_vis_007_hidden_ball_rule_over_random_sequences(
            steps in prop::collection::vec((0u8..4, 1u64..40, -0.01f32..0.01), 1..60),
        ) {
            let mut t = HoleTracker::new(1);
            let mut tick = 0u64;
            let mut prev: Option<f32> = None;
            for (what, dt, jitter) in steps {
                tick += dt;
                let b = match what {
                    0 | 1 => ball(HOLD, [0.0; 3]),
                    // Rolling over the hole: it moves (3 mm or more from
                    // the hold point between frames), as a real ball does.
                    2 => ball([0.26 + jitter.abs(), 0.6, R], [0.5, 0.0, 0.0]),
                    _ => ball([0.1 + jitter, 0.9, R], [0.0, -1.0, 0.0]),
                };
                let o = drawn(&mut t, tick, &[b]);
                let held = t.is_holding(0);
                match o[0] {
                    Some(p) => {
                        prop_assert_eq!([p[0], p[1]], [b.position_m[0], b.position_m[1]]);
                        if held {
                            prop_assert!(p[2] <= b.position_m[2]);
                            if let Some(z) = prev {
                                prop_assert!(p[2] <= z);
                            }
                            prev = Some(p[2]);
                        } else {
                            prop_assert_eq!(p, b.position_m);
                            prev = None;
                        }
                    }
                    None => {
                        prop_assert!(held, "hidden only while held");
                        prop_assert!(what < 2);
                        prev = Some(f32::NEG_INFINITY);
                    }
                }
            }
        }

        /// R11: the backbox scene loader survives bounded random bytes
        /// (raw, and behind a valid GLB header).
        #[test]
        fn r11_backbox_loader_survives_random_bytes(
            bytes in prop::collection::vec(any::<u8>(), 0..512),
        ) {
            let _ = backbox_scene_from_glb(&bytes);
            let mut glb = b"glTF\x02\x00\x00\x00".to_vec();
            glb.extend_from_slice(&((bytes.len() + 12) as u32).to_le_bytes());
            glb.extend_from_slice(&bytes);
            let _ = backbox_scene_from_glb(&glb);
        }
    }

    /// Node-name parsing of the binding rule.
    #[test]
    fn node_names() {
        assert_eq!(flipper_node("visual:flipper:left"), Some(("left", true)));
        assert_eq!(
            flipper_node("visual:flipper:left#rubber"),
            Some(("left", false))
        );
        assert_eq!(flipper_node("visual:walls[0]"), None);
        assert_eq!(mech_node("mech:drop_1.face"), Some("drop_1"));
        assert_eq!(mech_node("mech:a.b.arm"), Some("a.b"));
        assert_eq!(mech_node("visual:mech:drop_1#base"), None);
        assert_eq!(mech_node("mech:nopart"), None);
    }

    /// Subphase 5.5: the backbox frame round trip and the bat pivot
    /// recovered from a capsule outline like the generator's.
    #[test]
    fn backbox_placement_and_pivot() {
        let pitch = 6.5f32.to_radians();
        let p = BackboxPlacement {
            origin_m: [0.257, 0.9, 0.11],
            pitch_rad: pitch,
        };
        // Backbox +y (into the box) is table (0, cos p, −sin p).
        let d = p.backbox_dir([0.0, pitch.cos(), -pitch.sin()]);
        assert!(close(d, [0.0, 1.0, 0.0], 1e-6), "{d:?}");
        assert!(close(p.backbox_point(p.origin_m), [0.0; 3], 1e-7));
        let q = BackboxPlacement::through([0.01, 0.035, 0.12], [0.3, 0.95, 0.24], pitch);
        assert!(close(
            q.backbox_point([0.3, 0.95, 0.24]),
            [0.01, 0.035, 0.12],
            1e-6
        ));
        let (pivot, a, rb, rt, len) = (
            [0.05f32, 0.035, 0.12],
            -std::f32::consts::FRAC_PI_6,
            0.008f32,
            0.005f32,
            0.06f32,
        );
        let (s, c) = a.sin_cos();
        let alpha = ((rb - rt) / len).acos();
        let mut uv = Vec::new();
        for k in 0..=8 {
            let t = -alpha + 2.0 * alpha * k as f32 / 8.0;
            uv.push((len + rt * t.cos(), rt * t.sin()));
        }
        for k in 0..=8 {
            let t = alpha + (core::f32::consts::TAU - 2.0 * alpha) * k as f32 / 8.0;
            uv.push((rb * t.cos(), rb * t.sin()));
        }
        let mut positions = Vec::new();
        for (x, y) in uv {
            let (u, v) = (pivot[0] + c * x - s * y, pivot[2] + s * x + c * y);
            positions.push([u, pivot[1], v]);
            positions.push([u, pivot[1] - 0.02, v]);
        }
        let n = positions.len();
        let mesh = BackboxMesh {
            name: "backbox.flippers[0]".into(),
            geometry: MeshGeometry {
                normals: vec![[0.0, -1.0, 0.0]; n],
                positions,
                indices: vec![0, 1, 2],
            },
            color: [1.0; 4],
            transform: IDENTITY,
        };
        let got = backbox_bat_pivot(&mesh, a, rb).unwrap();
        assert!(close(got, pivot, 1e-5), "{got:?}");
    }

    /// R11: sanitising drops meshes the backbox renderer would refuse.
    #[test]
    fn r11_sanitize_drops_bad_meshes() {
        let good = pin_assets::MeshData {
            name: "ok".into(),
            positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: Vec::new(),
            indices: vec![0, 1, 2],
            transform: IDENTITY,
            ..Default::default()
        };
        let mut bad = good.clone();
        bad.indices = vec![0, 1, 7];
        let mut short = good.clone();
        short.indices = vec![0, 1];
        let s = sanitize_backbox(&GltfScene {
            meshes: vec![good, bad, short],
            ..Default::default()
        });
        assert_eq!(s.meshes.len(), 1);
        assert_eq!(s.meshes[0].geometry.normals.len(), 3);
    }
}
