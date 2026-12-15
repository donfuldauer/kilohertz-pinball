//! What a shipped bundle draws, read from its glTF (black-box: the
//! generated `playfield.glb` through `pin_assets::load_gltf`, the merged
//! `table.toml` and the validated runtime config), and the independent
//! pose maths of SPEC Appendix A.5 (REQ-VIS-002).
//!
//! **Drawn nodes** (the brief's definition, docs/DECISIONS.md "#108 KP-027
//! (tester) — What counts as drawn"): every non-collider node named
//! `visual:*` (static parts and details), `mech:<id>.<part>` (moving parts,
//! posed by slot `i` = the mech's `[[mechs]]` index), the flipper bat nodes
//! (`flipper:<id>` / `visual:flipper:<id>` with `#rubber` and `#shaft`,
//! posed by the flipper state), and the deck (`floor` and the `decks[*]`
//! surfaces). Imported `model:*` primitives are themselves drawn even
//! when also used for collision. Everything else (collider nodes such as `walls[i]`, and
//! un-prefixed drawings) does not count.

use super::Shipped;
use super::geom::*;
use pin_app::orchestrator::{ValidatedTable, validate_table};
use pin_assets::IdKind;
use pin_core::flipper::{FlipperConfig, FlipperShape};
use pin_core::schema::glass::GlassManifest;
use pin_core::schema::table::{MechKind, TableManifest};
use pin_core::snapshot::{FlipperState, FrameStateSnapshot, MeshTransform};
use std::sync::OnceLock;

/// Standard gravity used by the solver, m/s².
pub const G: f64 = 9.81;

/// One glTF node (one primitive), its triangles in the table frame.
#[derive(Clone, Debug)]
pub struct Node {
    /// Node name.
    pub name: String,
    /// World triangles, m.
    pub tris: Vec<Tri>,
    /// glTF extras `collider`.
    pub collider: bool,
    /// glTF extras `collision_layer`.
    pub layer: u8,
    /// The material's base colour alpha (1 when opaque or without one).
    pub alpha: f32,
}

/// How a node is drawn.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// A static drawn part (`visual:*`, not a bat).
    Static,
    /// The deck (`floor`, `decks[*]`).
    Deck,
    /// A moving part of mech `i` (`mech:<id>.<part>`).
    MechPart(usize),
    /// Drawn model or visual attached to a suspension.
    Mounted,
    /// A part of flipper bat `i` (index into [`TableGeom::bats`]).
    Bat(usize),
    /// Not a drawn node.
    NotDrawn,
}

/// How a slot moves a mech's parts (SPEC Appendix A.5; the per-kind rule
/// wins over the "world transform" header).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PoseRule {
    /// Translation = offset from the rest pose (drop target z, sling and
    /// kickback arm, plunger rod, bumper ring); orientation unused.
    Offset,
    /// Translation = the absolute pivot / hinge / frame position,
    /// orientation = rotation about it (spinner, gate, diverter,
    /// newton_ball): `p ↦ T + R(q)·(p − T)`.
    Pivot,
    /// Never moves (vuk, standup_target).
    Identity,
}

/// The pose rule of a mech kind.
pub fn pose_rule(kind: MechKind) -> PoseRule {
    match kind {
        MechKind::DropTarget
        | MechKind::Sling
        | MechKind::Kickback
        | MechKind::Plunger
        | MechKind::Bumper => PoseRule::Offset,
        MechKind::Spinner | MechKind::Gate | MechKind::Diverter | MechKind::NewtonBall => {
            PoseRule::Pivot
        }
        MechKind::Vuk | MechKind::StandupTarget => PoseRule::Identity,
    }
}

/// A rest-pose point `p` (world space, as authored) of a part of a mech
/// posed by `slot`, whose published rest slot is `rest` (independent maths
/// of the slot contract: the part is drawn by `slot ∘ rest⁻¹`). Offset
/// kinds move by the slot translation; pivot kinds map
/// `p ↦ T + R·R_rest⁻¹·(p − T_rest)` (with the pivot fixed, `T = T_rest`,
/// this is a rotation about the pivot).
pub fn pose_point(rule: PoseRule, slot: &MeshTransform, rest: &MeshTransform, p: V3) -> V3 {
    match rule {
        PoseRule::Offset => add(p, v(slot.position_m)),
        PoseRule::Pivot => {
            let t = v(slot.position_m);
            let t0 = v(rest.position_m);
            let r0 = rest.orientation;
            let inv = [-r0[0], -r0[1], -r0[2], r0[3]];
            add(
                t,
                quat_rotate(slot.orientation, quat_rotate(inv, sub(p, t0))),
            )
        }
        PoseRule::Identity => p,
    }
}

/// The slot of mech `i` in `snap`, or `None` when it is unpublished (drawn
/// at rest).
pub fn slot_of(snap: &FrameStateSnapshot, i: usize) -> Option<&MeshTransform> {
    snap.dynamic_meshes().get(i)
}

/// One `[[mechs]]` entry.
#[derive(Clone, Debug)]
pub struct Mech {
    /// `[[mechs]]` id.
    pub id: String,
    /// Kind.
    pub kind: MechKind,
    /// `position` in m (origin when omitted).
    pub position_m: V3,
    /// `layer`.
    pub layer: u8,
    /// Moving-part nodes (`mech:<id>.<part>`), indices into
    /// [`TableGeom::nodes`].
    pub parts: Vec<usize>,
    /// Bounding sphere of the parts at rest (centre, radius).
    pub sphere: (V3, f64),
    /// A vuk's capture radius (m): the `#cup` node's half-width, else the
    /// mech's `radius`, else the physics default 12 mm.
    pub capture_radius_m: f64,
    /// A bumper's physics ring radius (`radius`, else the 30 mm default), m.
    pub ring_radius_m: f64,
    /// A bumper's `kick_reach` (else the 8 mm default), m.
    pub kick_reach_m: f64,
}

/// One flipper and its drawn bat.
#[derive(Clone, Debug)]
pub struct Bat {
    /// `[[flippers]]` id.
    pub name: String,
    /// The validated runtime config.
    pub cfg: FlipperConfig,
    /// Bat nodes (`#rubber`, `#shaft` included).
    pub nodes: Vec<usize>,
    /// Pivot `base_position_mm` in m.
    pub pivot: V3,
    /// Unit `surface_normal`.
    pub normal: V3,
    /// Unit zipper slide axis (zero without one).
    pub zipper: V3,
    /// In-plane basis `(e1, e2)`: the bat direction at angle `a` is
    /// `cos a · e1 + sin a · e2`.
    pub basis: (V3, V3),
    /// Pivot-to-tip length, m.
    pub length_m: f64,
    /// The physics bat's largest half-width about its chord, m (capsule:
    /// the larger end radius; banana: tube radius + arc sagitta).
    pub half_width_m: f64,
}

impl Bat {
    /// A rest point `p` of the drawn bat posed by flipper state `st`:
    /// rotated about the pivot about `surface_normal` by `angle_rad`, then
    /// moved `zipper_offset_m` along the unit zipper axis.
    pub fn pose(&self, st: &FlipperState, p: V3) -> V3 {
        let r = rotate_axis(self.normal, f64::from(st.angle_rad), sub(p, self.pivot));
        add(
            add(self.pivot, r),
            scale(self.zipper, f64::from(st.zipper_offset_m)),
        )
    }

    /// The physics bat's unit direction at the state `st`.
    pub fn direction(&self, st: &FlipperState) -> V3 {
        let a = f64::from(self.cfg.rest_angle_deg).to_radians() + f64::from(st.angle_rad);
        add(scale(self.basis.0, a.cos()), scale(self.basis.1, a.sin()))
    }

    /// The physics pivot at the state `st` (moved along the zipper axis).
    pub fn pivot_at(&self, st: &FlipperState) -> V3 {
        add(
            self.pivot,
            scale(self.zipper, f64::from(st.zipper_offset_m)),
        )
    }

    /// Whether a ball of radius `r` centred at `c` lies within the bat's
    /// reach (docs/DECISIONS.md "#108 KP-027 (tester) — Flipper contact
    /// classification"): its centre at most the bat height + `r` above the
    /// bat's plane, within `length + half-width + r + margin` of the
    /// (zipper-moved) pivot, and inside the swept sector from the rest to
    /// the end angle widened on both sides by [`SECTOR_MARGIN_DEG`] (a
    /// curved bat's chord leaves the pivot off its tangent) plus the angle
    /// `half-width + r + margin` subtends from the pivot; or within
    /// `half-width + r + 2·margin` of the pivot at any angle (the back of
    /// the pivot end).
    pub fn in_reach(&self, st: &FlipperState, c: V3, r: f64, margin: f64) -> bool {
        let piv = self.pivot_at(st);
        let q = sub(c, piv);
        let h = dot(q, self.normal);
        if !(-0.003..=0.045 + r).contains(&h) {
            return false;
        }
        let qp = sub(q, scale(self.normal, h));
        let d = len(qp);
        let w = self.half_width_m + r + margin;
        if d > self.length_m + w {
            return false;
        }
        if d <= w + margin {
            return true;
        }
        let ang = dot(qp, self.basis.1)
            .atan2(dot(qp, self.basis.0))
            .to_degrees();
        let rest = f64::from(self.cfg.rest_angle_deg);
        let end = rest + f64::from(self.cfg.sweep_angle_deg);
        let pad = SECTOR_MARGIN_DEG + (w / d).min(1.0).asin().to_degrees();
        let (lo, hi) = (rest.min(end) - pad, rest.max(end) + pad);
        // Compare on the circle: shift `ang` by whole turns into [lo, lo + 360).
        let a = lo + (ang - lo).rem_euclid(360.0);
        a <= hi
    }
}

/// Widening of a bat's swept sector on each side for the reach test, deg.
pub const SECTOR_MARGIN_DEG: f64 = 25.0;

/// What a shipped bundle draws.
pub struct TableGeom {
    /// The table.
    pub table: Shipped,
    /// The merged `table.toml`.
    pub manifest: TableManifest,
    /// The validated bundle.
    pub checked: ValidatedTable,
    /// `playfield.glb` nodes.
    pub nodes: Vec<Node>,
    /// The role of each node.
    pub roles: Vec<Role>,
    /// Static drawn parts and the deck.
    pub grid: Grid,
    /// Published slot and rest-space drawings of each suspension.
    mounted: Vec<(usize, Grid)>,
    /// `[[mechs]]` in order.
    pub mechs: Vec<Mech>,
    /// Flippers with a drawn bat node (not `tablegen:backbox.*`).
    pub bats: Vec<Bat>,
    /// `[[magnets]]`: position (m) and range (m).
    pub magnets: Vec<(V3, f64)>,
    /// Glass underside above the playfield, m.
    pub glass_m: f64,
    /// Ball radius by `ProfileId` (the built-in profile order), m.
    pub radius_by_profile: Vec<f64>,
    /// Table gravity, m/s².
    pub gravity: V3,
    /// The backbox collision layer, if any.
    pub backbox_layer: Option<u8>,
    /// The slots the simulation publishes at load (the rest slots).
    pub rest_slots: Vec<MeshTransform>,
}

/// Query reach of [`TableGeom::grid`], m (more than the largest ball
/// radius plus the tolerance; distances above it are reported as
/// infinite).
pub const REACH_M: f64 = 0.03;

fn bat_of(name: &str) -> Option<&str> {
    let rest = name
        .strip_prefix("visual:flipper:")
        .or_else(|| name.strip_prefix("flipper:"))?;
    Some(rest.split('#').next().unwrap_or(rest))
}

impl TableGeom {
    /// Loads what `t` draws (once per test binary).
    pub fn of(t: Shipped) -> &'static TableGeom {
        static G4: [OnceLock<TableGeom>; 4] = [
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
            OnceLock::new(),
        ];
        let i = super::ALL.iter().position(|&x| x == t).unwrap();
        G4[i].get_or_init(|| {
            let dir = t.bundle().to_path_buf();
            super::on_big_stack(move || TableGeom::load(t, &dir))
        })
    }

    fn load(t: Shipped, dir: &std::path::Path) -> TableGeom {
        let checked = validate_table(dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        let manifest = checked.table.manifest.clone();
        let vfs = pin_assets::Vfs::open(dir).expect("open bundle");
        let scene = pin_assets::load_gltf(&vfs, "playfield.glb").expect("load playfield.glb");
        let nodes: Vec<Node> = scene
            .meshes
            .iter()
            .map(|m| {
                let w: Vec<V3> = m
                    .positions
                    .iter()
                    .map(|p| apply_point(&m.transform, v(*p)))
                    .collect();
                Node {
                    name: m.name.clone(),
                    tris: m
                        .indices
                        .chunks_exact(3)
                        .map(|k| [w[k[0] as usize], w[k[1] as usize], w[k[2] as usize]])
                        .collect(),
                    collider: m.extras.collider,
                    layer: m.extras.collision_layer.unwrap_or(0),
                    alpha: m
                        .material
                        .and_then(|i| scene.materials.get(i))
                        .map_or(1.0, |g| g.base_color[3]),
                }
            })
            .collect();
        // Flippers with a drawn bat (in validated order).
        let flipper_ids = checked.table.ids.entries(IdKind::Flipper).to_vec();
        let mut bats: Vec<Bat> = Vec::new();
        for cfg in &checked.table.flippers {
            let Some((name, _)) = flipper_ids.iter().find(|(_, i)| *i == cfg.id.0) else {
                continue;
            };
            if !nodes
                .iter()
                .any(|n| !n.collider && bat_of(&n.name) == Some(name.as_str()))
            {
                continue;
            }
            let normal = unit(v(cfg.surface_normal));
            let x = [1.0, 0.0, 0.0];
            let mut e1 = sub(x, scale(normal, dot(x, normal)));
            if len(e1) < 1e-6 {
                let y = [0.0, 1.0, 0.0];
                e1 = sub(y, scale(normal, dot(y, normal)));
            }
            let e1 = unit(e1);
            let e2 = cross(normal, e1);
            let (length_m, half_width_m) = match cfg.shape {
                FlipperShape::StraightCapsule {
                    length_mm,
                    base_radius_mm,
                    tip_radius_mm,
                } => (
                    f64::from(length_mm) * 1e-3,
                    f64::from(base_radius_mm.max(tip_radius_mm)) * 1e-3,
                ),
                FlipperShape::CurvedBanana {
                    length_mm,
                    arc_radius_mm,
                    arc_sweep_deg,
                    tube_radius_mm,
                } => {
                    let sag = f64::from(arc_radius_mm)
                        * (1.0 - (f64::from(arc_sweep_deg).to_radians() * 0.5).cos());
                    (
                        f64::from(length_mm) * 1e-3,
                        (f64::from(tube_radius_mm) + sag.abs()) * 1e-3,
                    )
                }
            };
            bats.push(Bat {
                name: name.clone(),
                cfg: cfg.clone(),
                nodes: Vec::new(),
                pivot: scale(v(cfg.base_position_mm), 1e-3),
                normal,
                zipper: cfg.zipper_slide_axis_mm.map_or([0.0; 3], |a| unit(v(a))),
                basis: (e1, e2),
                length_m,
                half_width_m,
            });
        }
        // Mechs.
        let mut mechs: Vec<Mech> = manifest
            .mechs
            .iter()
            .map(|m| Mech {
                id: m.id.clone(),
                kind: m.kind,
                position_m: scale(v(m.position.unwrap_or([0.0; 3])), 1e-3),
                layer: m.layer.unwrap_or(0),
                parts: Vec::new(),
                sphere: ([0.0; 3], 0.0),
                capture_radius_m: f64::from(m.radius.unwrap_or(12.0)) * 1e-3,
                ring_radius_m: f64::from(m.radius.unwrap_or(30.0)) * 1e-3,
                kick_reach_m: f64::from(m.kick_reach.unwrap_or(8.0)) * 1e-3,
            })
            .collect();
        // Roles.
        let mut roles: Vec<Role> = nodes
            .iter()
            .enumerate()
            .map(|(k, n)| {
                if n.name.starts_with("model:") && n.alpha > 0. {
                    return Role::Static;
                }
                if !n.collider {
                    if let Some(rest) = n.name.strip_prefix("mech:") {
                        // The longest mech id that prefixes `<id>.`.
                        let best = mechs
                            .iter()
                            .enumerate()
                            .filter(|(_, m)| {
                                rest.len() > m.id.len()
                                    && rest.starts_with(m.id.as_str())
                                    && rest.as_bytes()[m.id.len()] == b'.'
                            })
                            .max_by_key(|(_, m)| m.id.len())
                            .map(|(i, _)| i);
                        if let Some(i) = best {
                            mechs[i].parts.push(k);
                            return Role::MechPart(i);
                        }
                        return Role::NotDrawn;
                    }
                    if let Some(b) = bat_of(&n.name)
                        && let Some(i) = bats.iter().position(|x| x.name == b)
                    {
                        bats[i].nodes.push(k);
                        return Role::Bat(i);
                    }
                    if n.name.starts_with("visual:") {
                        return Role::Static;
                    }
                }
                if n.name == "floor" || n.name.starts_with("decks") {
                    return Role::Deck;
                }
                Role::NotDrawn
            })
            .collect();
        // The dynamic slots follow mechs, motor discs and indexed targets.
        // Remove mounted drawings from the static grid so a rest-pose
        // triangle cannot explain a bounce after its owner moves away.
        let motors = pin_assets::validate::load_motors(&vfs, &checked.table).unwrap();
        let first = mechs.len() + motors.map_or(0, |m| m.discs.len() + m.indexed_targets.len());
        let mut mounted = Vec::new();
        for (i, mount) in pin_assets::validate::spring_mounts(&scene)
            .unwrap()
            .into_iter()
            .enumerate()
        {
            let mut tris = Vec::new();
            for k in mount.mesh_indices {
                if roles[k] == Role::Static {
                    roles[k] = Role::Mounted;
                    tris.extend(nodes[k].tris.iter().map(|&t| (t, k as u32)));
                }
            }
            mounted.push((first + i, Grid::new(tris, 0.03, REACH_M)));
        }
        for m in &mut mechs {
            let pts: Vec<V3> = m
                .parts
                .iter()
                .flat_map(|&k| nodes[k].tris.iter().flat_map(|t| t.iter().copied()))
                .collect();
            if !pts.is_empty() {
                let mut lo = [f64::INFINITY; 3];
                let mut hi = [f64::NEG_INFINITY; 3];
                for p in &pts {
                    for k in 0..3 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
                let c = scale(add(lo, hi), 0.5);
                let r = pts.iter().map(|p| dist(*p, c)).fold(0.0, f64::max);
                m.sphere = (c, r);
            }
            let cup = format!("visual:mech:{}#cup", m.id);
            if let Some(n) = nodes.iter().find(|n| n.name == cup) {
                let mut lo = [f64::INFINITY; 2];
                let mut hi = [f64::NEG_INFINITY; 2];
                for p in n.tris.iter().flat_map(|t| t.iter()) {
                    for k in 0..2 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
                m.capture_radius_m = ((hi[0] - lo[0]).max(hi[1] - lo[1])) * 0.5;
            }
        }
        let tris: Vec<(Tri, u32)> = nodes
            .iter()
            .enumerate()
            .filter(|(k, _)| matches!(roles[*k], Role::Static | Role::Deck))
            .flat_map(|(k, n)| n.tris.iter().map(move |t| (*t, k as u32)))
            .collect();
        let grid = Grid::new(tris, 0.03, REACH_M);
        let magnets = manifest
            .magnets
            .iter()
            .map(|m| (scale(v(m.position), 1e-3), f64::from(m.range) * 1e-3))
            .collect();
        let glass_m = std::fs::read_to_string(dir.join("glass.toml"))
            .ok()
            .and_then(|s| GlassManifest::from_toml_str(&s).ok())
            .map_or(f64::INFINITY, |g| f64::from(g.height) * 1e-3);
        let radius_by_profile = pin_core::profiles::BUILTIN_PROFILE_NAMES
            .iter()
            .map(|n| {
                f64::from(
                    pin_core::profiles::builtin_profile(n)
                        .expect("built-in profile")
                        .radius_m(),
                )
            })
            .collect();
        let p = f64::from(checked.table.pitch_rad);
        let backbox_layer = checked.table.backbox.as_ref().map(|b| b.collision_layer);
        let mut sim = pin_app::orchestrator::load_checked(&checked, pin_sim::SimConfig::default())
            .unwrap_or_else(|e| panic!("load_checked: {e}"));
        if sim.snapshot().dynamic_mesh_count == 0 {
            sim.advance(1);
        }
        let rest_slots = sim.snapshot().dynamic_meshes().to_vec();
        TableGeom {
            table: t,
            manifest,
            checked,
            nodes,
            roles,
            grid,
            mounted,
            mechs,
            bats,
            magnets,
            glass_m,
            radius_by_profile,
            gravity: [0.0, -G * p.sin(), -G * p.cos()],
            backbox_layer,
            rest_slots,
        }
    }

    /// Radius of `profile`, m (the standard ball's for an unknown id).
    pub fn radius(&self, profile: pin_core::ProfileId) -> f64 {
        self.radius_by_profile
            .get(usize::from(profile.0))
            .copied()
            .unwrap_or(0.0135)
    }

    /// The nearest static drawn surface or deck within [`REACH_M`]:
    /// `(distance, node)`.
    pub fn static_nearest(&self, p: V3) -> (f64, u32) {
        self.grid.nearest(p)
    }

    /// The effective touch gap ([`Touch`], [`drawn_gap`]) of the static
    /// drawn parts and the deck to a ball of radius `r` at `c` pushed along
    /// `n`: `(gap, node)`, `(∞, u32::MAX)` when none faces it. Nodes whose name starts with
    /// `hide` (if any) are skipped.
    pub fn static_touch(&self, c: V3, r: f64, n: V3, hide: Option<&str>) -> (f64, u32) {
        let mut touch = Touch::default();
        self.grid.each_near(c, |t, node| {
            if hide.is_some_and(|h| self.nodes[node as usize].name.starts_with(h)) {
                return;
            }
            let cone = if self.roles[node as usize] == Role::Deck {
                DECK_CONE_COS
            } else {
                TOUCH_CONE_COS
            };
            if let Some(d) = cone_distance(c, n, t, cone) {
                touch.add(node, d);
            }
        });
        touch.best(r, drawn_gap)
    }

    /// A mounted slot publishes the full table-frame map p ↦ R·p + T.
    /// Query the rest geometry with its inverse, rotating the impulse too.
    pub fn mounted_touch(
        &self,
        c: V3,
        r: f64,
        n: V3,
        snap: &FrameStateSnapshot,
        hide: Option<&str>,
    ) -> (f64, u32) {
        let mut touch = Touch::default();
        for (i, grid) in &self.mounted {
            let slot = slot_of(snap, *i).expect("published suspension slot");
            let [x, y, z, w] = slot.orientation;
            let inv = [-x, -y, -z, w];
            let centre = quat_rotate(inv, sub(c, v(slot.position_m)));
            let normal = quat_rotate(inv, n);
            grid.each_near(centre, |t, node| {
                if hide.is_some_and(|h| self.node_name(node).starts_with(h)) {
                    return;
                }
                if let Some(d) = cone_distance(centre, normal, t, TOUCH_CONE_COS) {
                    touch.add(node, d);
                }
            });
        }
        touch.best(r, drawn_gap)
    }

    /// [`static_touch`](Self::static_touch) for the moving parts of every
    /// mech posed by the slots of any of `snaps` (the smallest gap).
    pub fn mech_touch(&self, c: V3, r: f64, n: V3, snaps: &[&FrameStateSnapshot]) -> (f64, u32) {
        let mut best = (f64::INFINITY, u32::MAX);
        for snap in snaps {
            let g = self.mech_touch_one(c, r, n, snap);
            if g.0 < best.0 {
                best = g;
            }
        }
        best
    }

    fn mech_touch_one(&self, c: V3, r: f64, n: V3, snap: &FrameStateSnapshot) -> (f64, u32) {
        let mut touch = Touch::default();
        for (i, m) in self.mechs.iter().enumerate() {
            if m.parts.is_empty() {
                continue;
            }
            let rule = pose_rule(m.kind);
            let slot = slot_of(snap, i);
            let rest = self.rest_slots.get(i).copied().unwrap_or_default();
            let pose = |q: V3| match slot {
                Some(s) => pose_point(rule, s, &rest, q),
                None => q,
            };
            if dist(pose(m.sphere.0), c) > m.sphere.1 + REACH_M {
                continue;
            }
            for &k in &m.parts {
                for t in &self.nodes[k].tris {
                    if let Some(d) = cone_distance(c, n, &t.map(pose), TOUCH_CONE_COS) {
                        touch.add(k as u32, d);
                    }
                }
            }
        }
        touch.best(r, drawn_gap)
    }

    /// [`static_touch`](Self::static_touch) for the drawn bat `b` posed by
    /// `st` (then moved by `shift`, m: zero except in the sensitivity
    /// check), as the size of the signed gap (no overlap allowance).
    pub fn bat_touch(&self, b: usize, st: &FlipperState, shift: V3, c: V3, r: f64, n: V3) -> f64 {
        let bat = &self.bats[b];
        let mut touch = Touch::default();
        for &k in &bat.nodes {
            for t in &self.nodes[k].tris {
                let tt = t.map(|q| add(bat.pose(st, q), shift));
                if let Some(d) = cone_distance(c, n, &tt, TOUCH_CONE_COS) {
                    touch.add(k as u32, d);
                }
            }
        }
        touch.best(r, f64::abs).0
    }

    /// The state of bat `b` in `snap`.
    pub fn bat_state<'s>(
        &self,
        b: usize,
        snap: &'s FrameStateSnapshot,
    ) -> Option<&'s FlipperState> {
        let id = self.bats[b].cfg.id;
        snap.flippers().iter().find(|f| f.id == id)
    }

    /// The name of node `k` (`"-"` for none).
    pub fn node_name(&self, k: u32) -> &str {
        self.nodes.get(k as usize).map_or("-", |n| n.name.as_str())
    }
}
