//! Parts kit II: a visual mesh for every mechanism of a table (`[[mechs]]`
//! of all eleven kinds and `[[magnets]]`), built from the same parameters
//! as its collider (SPEC §7.4, REQ-VIS-001, REQ-VIS-002, REQ-VIS-007).
//!
//! Owner: #106 (KP-025); the stand-up target kind: #282 (KP-131). The node names, the moving parts and the static
//! details per kind are listed in the [parts module docs](super).
//!
//! # Parameters
//!
//! [`resolve_mech`] mirrors the solver's own resolution of a `[[mechs]]`
//! entry (pin_physics `mech::spec::resolve`, crate-private): every omitted
//! field takes its `[mechs.<kind>]` default of [`MechDefaults`], a written
//! field (mm) overrides it, and the same values the solver refuses
//! (non-finite, not positive, above 0.5 m, a layer above 7) are refused
//! here with a [`PartsError::InvalidMech`] naming the field. A stand-up
//! target resolves `length`, `height` and `thickness` from the
//! `[mechs.drop_target]` defaults, as the solver does (CR-017). Gates,
//! diverters and Newton balls have no solver parameters; the drawing reads
//! `length` (gate / diverter flap width, default [`HINGED_WIDTH_MM`];
//! Newton ball path, default [`NEWTON_PATH_MM`], pin_sim's
//! `DEFAULT_NEWTON_PATH_MM`).
//!
//! # Collider footprint
//!
//! [`mech_collider`] is the one function both the generator and the
//! validator use for a mech's collider at rest, so the two cannot drift:
//! a bumper's upright cylinder; the rest box of a sling, kickback, plunger
//! tip, raised drop target or stand-up target; a spinner flap hanging from its pivot; the
//! glb colliders bound to a gate or diverter by name
//! ([`binds_collider`]); nothing for a VUK or a Newton ball. The drawn
//! flap or blade, and its validated footprint, are the subset pin_sim
//! enables at rest ([`rest_collider`]: a diverter's `<id>.off` only).
//!
//! # Frame of the moving nodes
//!
//! `crate::layout::glb` writes no node transforms, so every node, moving
//! or not, is authored in world space at rest with the identity transform.
//! The renderer binds `mech:<id>.<part>` to dynamic mesh slot `i` and
//! applies `slot ∘ rest⁻¹`, where `rest` is the slot's value at rest (the
//! pivot or hinge position for spinners, gates, diverters and Newton
//! balls; identity for the others, and always for a stand-up target's
//! `face`, which never moves) (DECISIONS.md "#106 — Moving nodes are
//! authored in world space").

pub(super) mod shapes;

#[cfg(test)]
mod tests;

use super::{BACKBOX_PREFIX, PartMesh, PartsError, VISUAL_PREFIX};
use crate::layout::mesh::Mesh;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::{PartKind, ResolvedPart, Shape};
use pin_core::schema::physics::{KickerDefaults, MechDefaults};
use pin_core::schema::table::{MagnetDef, MechDef, MechKind, TableManifest};
use shapes::{Frame, annulus, append, band, cuboid, detail_sides, disc, plate, rod, sides};

/// Owner prefix of a mech (`mech:<id>`), and name prefix of its moving
/// nodes (`mech:<id>.<part>`).
pub const MECH_PREFIX: &str = "mech:";
/// Owner prefix of a magnet (`magnet:<id>`).
pub const MAGNET_PREFIX: &str = "magnet:";
/// Agreement of a mech's contact nodes with its collider's bounds, mm
/// (#106 acceptance).
pub const MECH_FOOTPRINT_TOLERANCE_MM: f32 = 0.1;
/// Largest height above the mech's playfield of a flush piece (a decal,
/// a plate, a rim), mm (REQ-VIS-006).
pub const FLUSH_MM: f32 = 0.5;
/// Most vertices of one mech's (or magnet's) nodes together.
pub const MAX_MECH_VERTICES: usize = 3000;
/// Default flap (gate) or blade (diverter) width when `length` is not
/// given, mm.
pub const HINGED_WIDTH_MM: f32 = 40.0;
/// Default Newton ball path length, mm (pin_sim `DEFAULT_NEWTON_PATH_MM`).
pub const NEWTON_PATH_MM: f32 = 50.0;
/// Radius of the standard ball, mm (Newton ball cradle).
pub const STANDARD_BALL_RADIUS_MM: f32 = 13.5;
/// Smallest depth of a VUK's cup below the playfield, mm: more than one
/// standard ball diameter (27 mm), so a sinking ball is hidden
/// (REQ-VIS-007). A cup is at least twice its capture radius deep.
pub const VUK_CUP_DEPTH_MM: f32 = 30.0;
/// Radius of a magnet's flush cap, mm.
pub const MAGNET_CAP_RADIUS_MM: f32 = 12.5;
/// Largest mech dimension the solver accepts, m (pin_physics
/// `mech::spec::MAX_SIZE`).
pub const MAX_MECH_SIZE_M: f32 = 0.5;
/// Largest Newton ball path the drawing accepts, mm (a playfield's
/// largest extent, `crate::layout::MAX_COORD_MM`).
const MAX_PATH_MM: f32 = 5000.0;
/// Largest collision layer index.
const MAX_LAYER: u8 = 7;

/// Heights of the flush pieces above the mech's playfield, m (all below
/// [`FLUSH_MM`]; distinct so stacked decals do not fight).
const Z_BASE: f64 = 0.1e-3;
const Z_DECAL: f64 = 0.2e-3;
const Z_RIM: f64 = 0.3e-3;
const Z_TOP: f64 = 0.4e-3;
/// Height of a piece sitting on a collider's top, m (inside the 0.5 mm
/// expansion of REQ-VIS-006).
const PROUD: f64 = 0.3e-3;
/// Radius of a spinner's pivot rod, m (inside the flap's 0.5 mm
/// expansion at its top edge).
const PIVOT_ROD: f64 = 0.4e-3;
/// Margin of a flush plate around its piece, m.
const MARGIN: f64 = 3.0e-3;

/// The resolved geometry of a `[[mechs]]` entry (SI).
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedMech {
    /// Kind.
    pub kind: MechKind,
    /// `position`, m (the origin when omitted, as the solver does).
    pub position_m: [f64; 3],
    /// Unit in-plane direction from `angle_deg` (default 90°, `+y`).
    pub dir: [f64; 2],
    /// Collision layer.
    pub layer: u8,
    /// Kind-specific sizes.
    pub dims: MechDims,
}

/// Kind-specific sizes of a [`ResolvedMech`], m.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum MechDims {
    /// Pop bumper ring (`radius`, `height`).
    Bumper {
        /// Ring radius.
        radius: f64,
        /// Ring height above the playfield.
        height: f64,
    },
    /// Sling, kickback or plunger tip box (`thickness` along the kick
    /// direction, `length` across, `height`) and its `stroke`.
    Slider {
        /// Face width (across `u`).
        length: f64,
        /// Height above the playfield.
        height: f64,
        /// Depth along `u`.
        thickness: f64,
        /// Travel.
        stroke: f64,
    },
    /// Drop target box; also a stand-up target's (same parameters and
    /// defaults, CR-017).
    DropTarget {
        /// Face width.
        length: f64,
        /// Height above the playfield.
        height: f64,
        /// Depth along `u`.
        thickness: f64,
    },
    /// Spinner flap hanging from its pivot.
    Spinner {
        /// Flap width across `u` (`length`).
        width: f64,
        /// Pivot to free edge (`radius`).
        flap: f64,
        /// Pivot height above the playfield (`height`).
        pivot_height: f64,
        /// Flap thickness.
        thickness: f64,
    },
    /// VUK capture radius.
    Vuk {
        /// Capture radius (the hole's radius).
        radius: f64,
    },
    /// Gate flap or diverter blade drawn without bound colliders.
    Hinged {
        /// Width along the hinge.
        width: f64,
    },
    /// Newton ball path.
    NewtonBall {
        /// Path length along `u`.
        path: f64,
        /// Captive ball radius.
        ball_radius: f64,
    },
}

/// A mech's collider at rest ([`mech_collider`]), m.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum MechCollider {
    /// An upright solid cylinder (bumper).
    Cylinder {
        /// Centre of its base.
        base: [f64; 3],
        /// Radius.
        radius: f64,
        /// Height.
        height: f64,
    },
    /// An oriented solid box.
    Cuboid {
        /// Centre.
        center: [f64; 3],
        /// Orthonormal axes.
        axes: [[f64; 3]; 3],
        /// Half extents along the axes.
        half: [f64; 3],
    },
    /// The glb collider nodes bound to the mech by name ([`binds_collider`];
    /// gates and diverters).
    Bound,
    /// No collider (VUK, Newton ball).
    None,
}

impl MechCollider {
    /// Axis-aligned bounds `(lo, hi)` of an analytic collider.
    #[must_use]
    pub fn bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        match *self {
            MechCollider::Cylinder {
                base,
                radius,
                height,
            } => Some((
                [base[0] - radius, base[1] - radius, base[2]],
                [base[0] + radius, base[1] + radius, base[2] + height],
            )),
            MechCollider::Cuboid { center, axes, half } => {
                let mut e = [0.0; 3];
                for (k, ek) in e.iter_mut().enumerate() {
                    *ek = (0..3).map(|a| axes[a][k].abs() * half[a]).sum();
                }
                Some((
                    [center[0] - e[0], center[1] - e[1], center[2] - e[2]],
                    [center[0] + e[0], center[1] + e[1], center[2] + e[2]],
                ))
            }
            MechCollider::Bound | MechCollider::None => None,
        }
    }

    /// Distance (m) from `p` to an analytic collider's solid: 0 inside.
    #[must_use]
    pub fn outside_distance(&self, p: [f64; 3]) -> Option<f64> {
        match *self {
            MechCollider::Cylinder {
                base,
                radius,
                height,
            } => {
                let rho = libm::hypot(p[0] - base[0], p[1] - base[1]);
                let dr = max_f64(rho - radius, 0.0);
                let z = p[2] - base[2];
                let dz = if z < 0.0 {
                    -z
                } else {
                    max_f64(z - height, 0.0)
                };
                Some(libm::hypot(dr, dz))
            }
            MechCollider::Cuboid { center, axes, half } => {
                let d = [p[0] - center[0], p[1] - center[1], p[2] - center[2]];
                let mut sum = 0.0;
                for a in 0..3 {
                    let l = d[0] * axes[a][0] + d[1] * axes[a][1] + d[2] * axes[a][2];
                    let out = max_f64(l.abs() - half[a], 0.0);
                    sum += out * out;
                }
                Some(libm::sqrt(sum))
            }
            MechCollider::Bound | MechCollider::None => None,
        }
    }
}

/// The moving parts of a mech of `kind` (`mech:<id>.<part>`), in the order
/// the generator emits them (REQ-VIS-002).
#[must_use]
pub fn moving_parts(kind: MechKind) -> &'static [&'static str] {
    match kind {
        MechKind::Bumper => &["ring", "skirt"],
        MechKind::Sling | MechKind::Kickback => &["rubber", "arm"],
        MechKind::DropTarget | MechKind::StandupTarget => &["face"],
        MechKind::Spinner | MechKind::Gate => &["flap"],
        MechKind::Plunger => &["rod", "tip"],
        MechKind::Diverter => &["blade"],
        MechKind::NewtonBall => &["cradle"],
        MechKind::Vuk => &[],
    }
}

/// The static details of a mech of `kind` (`visual:mech:<id>#<detail>`),
/// in the order the generator emits them.
#[must_use]
pub fn static_details(kind: MechKind) -> &'static [&'static str] {
    match kind {
        MechKind::Bumper => &["base", "body", "cap"],
        MechKind::Sling => &["cover", "base"],
        MechKind::Kickback => &["base"],
        MechKind::DropTarget => &["base", "frame"],
        MechKind::Spinner => &["bracket", "pivot"],
        MechKind::Plunger => &["housing", "spring"],
        MechKind::Gate => &["bracket"],
        MechKind::Diverter => &["hinge", "base"],
        MechKind::NewtonBall => &["rail", "post"],
        MechKind::Vuk => &["rim", "cup"],
        MechKind::StandupTarget => &["base"],
    }
}

/// The moving parts whose union at rest is the collider's footprint
/// (empty for kinds without a collider; gates and diverters only when
/// rest-set colliders ([`rest_collider`]) are bound to them).
#[must_use]
pub fn contact_parts(kind: MechKind) -> &'static [&'static str] {
    match kind {
        MechKind::Bumper => &["ring", "skirt"],
        MechKind::Sling | MechKind::Kickback => &["rubber", "arm"],
        MechKind::DropTarget | MechKind::StandupTarget => &["face"],
        MechKind::Spinner | MechKind::Gate => &["flap"],
        MechKind::Plunger => &["tip", "rod"],
        MechKind::Diverter => &["blade"],
        MechKind::NewtonBall | MechKind::Vuk => &[],
    }
}

/// Whether the glb collider node `name` is bound to the mech `id` of
/// `kind`: pin_sim binds `<id>` and `<id>.on` to a gate, and those plus
/// `<id>.off` to a diverter (DECISIONS.md "#106 — Gate and diverter
/// contact surfaces").
#[must_use]
pub fn binds_collider(kind: MechKind, id: &str, name: &str) -> bool {
    let Some(rest) = name.strip_prefix(id) else {
        return false;
    };
    match kind {
        MechKind::Gate => rest.is_empty() || rest == ".on",
        MechKind::Diverter => rest.is_empty() || rest == ".on" || rest == ".off",
        _ => false,
    }
}

/// Whether the glb collider node `name` is bound to the mech `id` of
/// `kind` **and** enabled by pin_sim at rest, so the mech's moving node
/// draws it at rest (#281; DECISIONS.md "#281 — Gate- and diverter-bound
/// walls are drawn once"): a gate's `<id>` and `<id>.on` (solid until the
/// coil opens it, the same set as [`binds_collider`]); a diverter's
/// `<id>.off` only (pin_sim disables `<id>` and `<id>.on` at load and
/// enables them only while the diverter is on). Always a subset of
/// [`binds_collider`].
#[must_use]
pub fn rest_collider(kind: MechKind, id: &str, name: &str) -> bool {
    let Some(rest) = name.strip_prefix(id) else {
        return false;
    };
    match kind {
        MechKind::Gate => rest.is_empty() || rest == ".on",
        MechKind::Diverter => rest == ".off",
        _ => false,
    }
}

/// The `[[mechs]]` entries (index, entry) that bind the glb collider
/// `name` ([`binds_collider`]: gates and diverters), in manifest order,
/// skipping the backbox's (`tablegen:backbox.*`, never drawn by this kit).
/// A collider bound this way is drawn by the mech's moving node, not by a
/// static `visual:<name>` node (#281).
pub fn binding_mechs<'a>(
    mechs: &'a [MechDef],
    name: &'a str,
) -> impl Iterator<Item = (usize, &'a MechDef)> + 'a {
    mechs.iter().enumerate().filter(move |(_, m)| {
        !m.id.starts_with(BACKBOX_PREFIX) && binds_collider(m.kind, &m.id, name)
    })
}

/// Whether any of `mechs` binds the glb collider `name`
/// ([`binding_mechs`]): such a collider gets no static `visual:` node; its
/// gate's or diverter's moving node draws it (#281, REQ-VIS-002).
#[must_use]
pub fn is_mech_bound(mechs: &[MechDef], name: &str) -> bool {
    binding_mechs(mechs, name).next().is_some()
}

struct Check<'a> {
    id: &'a str,
}

impl Check<'_> {
    fn bad(&self, field: &str, message: String) -> PartsError {
        PartsError::InvalidMech {
            id: self.id.to_owned(),
            field: field.to_owned(),
            message,
        }
    }

    /// `o` (mm, scaled to m in `f32` as the solver does) or the default
    /// `d` (m): finite, positive, at most `max` (m).
    fn size(&self, field: &str, o: Option<f32>, d: f32, max: f32) -> Result<f64, PartsError> {
        let v = o.map_or(d, |v| v * 1.0e-3);
        if v.is_finite() && v > 0.0 && v <= max {
            Ok(f64::from(v))
        } else {
            Err(self.bad(
                field,
                format!(
                    "is {} m; it must be finite, positive and at most {max} m",
                    v
                ),
            ))
        }
    }

    fn slider(&self, def: &MechDef, k: &KickerDefaults) -> Result<MechDims, PartsError> {
        Ok(MechDims::Slider {
            length: self.size("length", def.length, k.length, MAX_MECH_SIZE_M)?,
            height: self.size("height", def.height, k.height, MAX_MECH_SIZE_M)?,
            thickness: self.size("thickness", def.thickness, k.thickness, MAX_MECH_SIZE_M)?,
            stroke: self.size("stroke", def.stroke, k.stroke, MAX_MECH_SIZE_M)?,
        })
    }
}

/// Resolves `def` against `defaults` exactly as the solver does (see the
/// module docs).
///
/// # Errors
/// [`PartsError::InvalidMech`] naming the field the solver would refuse.
pub fn resolve_mech(def: &MechDef, defaults: &MechDefaults) -> Result<ResolvedMech, PartsError> {
    let c = Check { id: &def.id };
    let p = def.position.unwrap_or([0.0; 3]);
    if !p.iter().all(|v| v.is_finite()) {
        return Err(c.bad("position", "is not finite".into()));
    }
    let deg = def.angle_deg.unwrap_or(90.0);
    if !deg.is_finite() {
        return Err(c.bad("angle_deg", "is not finite".into()));
    }
    let layer = def.layer.unwrap_or(0);
    if layer > MAX_LAYER {
        return Err(c.bad("layer", format!("is {layer}; at most {MAX_LAYER}")));
    }
    let a = f64::from(deg.to_radians());
    let dims = match def.kind {
        MechKind::Bumper => {
            let b = &defaults.bumper;
            MechDims::Bumper {
                radius: c.size("radius", def.radius, b.radius, MAX_MECH_SIZE_M)?,
                height: c.size("height", def.height, b.height, MAX_MECH_SIZE_M)?,
            }
        }
        MechKind::Sling => c.slider(def, &defaults.sling)?,
        MechKind::Kickback => c.slider(def, &defaults.kickback)?,
        MechKind::Plunger => {
            let k = &defaults.plunger;
            MechDims::Slider {
                length: c.size("length", def.length, k.length, MAX_MECH_SIZE_M)?,
                height: c.size("height", def.height, k.height, MAX_MECH_SIZE_M)?,
                thickness: c.size("thickness", def.thickness, k.thickness, MAX_MECH_SIZE_M)?,
                stroke: c.size("stroke", def.stroke, k.stroke, MAX_MECH_SIZE_M)?,
            }
        }
        MechKind::DropTarget | MechKind::StandupTarget => {
            let t = &defaults.drop_target;
            MechDims::DropTarget {
                length: c.size("length", def.length, t.length, MAX_MECH_SIZE_M)?,
                height: c.size("height", def.height, t.height, MAX_MECH_SIZE_M)?,
                thickness: c.size("thickness", def.thickness, t.thickness, MAX_MECH_SIZE_M)?,
            }
        }
        MechKind::Spinner => {
            let s = &defaults.spinner;
            MechDims::Spinner {
                width: c.size("length", def.length, s.length, MAX_MECH_SIZE_M)?,
                flap: c.size("radius", def.radius, s.radius, MAX_MECH_SIZE_M)?,
                pivot_height: c.size("height", def.height, s.height, MAX_MECH_SIZE_M)?,
                thickness: c.size("thickness", def.thickness, s.thickness, MAX_MECH_SIZE_M)?,
            }
        }
        MechKind::Vuk => MechDims::Vuk {
            radius: c.size("radius", def.radius, defaults.vuk.radius, MAX_MECH_SIZE_M)?,
        },
        MechKind::Gate | MechKind::Diverter => MechDims::Hinged {
            width: c.size(
                "length",
                def.length,
                HINGED_WIDTH_MM * 1.0e-3,
                MAX_MECH_SIZE_M,
            )?,
        },
        MechKind::NewtonBall => MechDims::NewtonBall {
            path: c.size(
                "length",
                def.length,
                NEWTON_PATH_MM * 1.0e-3,
                MAX_PATH_MM * 1.0e-3,
            )?,
            ball_radius: f64::from(STANDARD_BALL_RADIUS_MM) * 1.0e-3,
        },
    };
    Ok(ResolvedMech {
        kind: def.kind,
        position_m: p.map(|v| f64::from(v * 1.0e-3)),
        dir: [libm::cos(a), libm::sin(a)],
        layer,
        dims,
    })
}

/// The collider of `m` at rest (the solver's shapes; see the
/// module docs).
#[must_use]
pub fn mech_collider(m: &ResolvedMech) -> MechCollider {
    let p = m.position_m;
    let f = Frame { o: p, u: m.dir };
    let axes = [f.axis(0), f.axis(1), f.axis(2)];
    let cuboid = |half: [f64; 3], zc: f64| MechCollider::Cuboid {
        center: [p[0], p[1], p[2] + zc],
        axes,
        half,
    };
    match (m.kind, m.dims) {
        (_, MechDims::Bumper { radius, height }) => MechCollider::Cylinder {
            base: p,
            radius,
            height,
        },
        (
            _,
            MechDims::Slider {
                length,
                height,
                thickness,
                ..
            }
            | MechDims::DropTarget {
                length,
                height,
                thickness,
            },
        ) => cuboid([0.5 * thickness, 0.5 * length, 0.5 * height], 0.5 * height),
        (
            _,
            MechDims::Spinner {
                width,
                flap,
                pivot_height,
                thickness,
            },
        ) => cuboid(
            [0.5 * thickness, 0.5 * width, 0.5 * flap],
            pivot_height - 0.5 * flap,
        ),
        (MechKind::Gate | MechKind::Diverter, _) => MechCollider::Bound,
        _ => MechCollider::None,
    }
}

/// A glb collider node of the generated playfield (world positions, m),
/// offered to [`table_mech_visuals`] for gates and diverters.
#[derive(Copy, Clone, Debug)]
pub struct BoundCollider<'a> {
    /// Node name.
    pub name: &'a str,
    /// Positions, m.
    pub positions: &'a [[f32; 3]],
    /// Normals (one per position, or empty).
    pub normals: &'a [[f32; 3]],
    /// Triangle list.
    pub indices: &'a [u32],
}

/// One generated mech or magnet node (also a kit-III node, #107).
#[derive(Clone, Debug, PartialEq)]
pub struct MechNode {
    /// Node name: `mech:<id>.<part>` (moving) or
    /// `visual:mech:<id>#<detail>` / `visual:magnet:<id>#cap` (static);
    /// a kit-III node's `visual:<owner>` or `visual:<owner>#<detail>`.
    pub name: String,
    /// Owner (`mech:<id>`, `magnet:<id>` or a kit-III owner), the node's
    /// `visual_of`.
    pub owner: String,
    /// Collision layer of the owner.
    pub layer: u8,
    /// Whether the node is a moving part (bound to the mech's slot).
    pub moving: bool,
    /// Geometry and library material.
    pub mesh: PartMesh,
}

/// A generation failure of [`table_mech_visuals`]: the table element
/// (`mechs[i]`, `magnets[i]`, `splines[i]`, `lamps[i]`, `parts[i]`) and
/// why.
#[derive(Clone, Debug, PartialEq)]
pub struct MechGenError {
    /// `mechs[i]`, `magnets[i]`, `splines[i]`, `lamps[i]` or `parts[i]`.
    pub element: String,
    /// The cause.
    pub error: PartsError,
}

/// One piece of a mech before naming.
struct Piece {
    part: &'static str,
    moving: bool,
    mesh: Mesh,
    material: String,
}

fn piece(part: &'static str, moving: bool, mesh: Mesh, material: &str) -> Piece {
    Piece {
        part,
        moving,
        mesh,
        material: material.to_owned(),
    }
}

/// The library material of the part of `kind` bound to mech `id`
/// (`bind = "<id>"` or `"mechs:<id>"`), else `fallback`.
fn look(parts: &[ResolvedPart], id: &str, kind: Option<PartKind>, fallback: &str) -> String {
    kind.and_then(|k| {
        parts.iter().find(|p| {
            p.kind == k
                && p.bind
                    .as_deref()
                    .is_some_and(|b| b == id || b.strip_prefix("mechs:") == Some(id))
        })
    })
    .and_then(|p| p.material.as_ref())
    .map_or_else(|| fallback.to_owned(), |m| m.def.id.clone())
}

/// The visual nodes of one mech (see the [parts module docs](super)): its
/// moving parts, then its static details. `bound` are the glb colliders
/// of the playfield (a gate or diverter copies those bound to it).
///
/// Pure and deterministic.
///
/// # Errors
/// [`PartsError::InvalidMech`] for a parameter the solver would refuse,
/// or a drawing over [`MAX_MECH_VERTICES`].
pub fn mech_visual(
    def: &MechDef,
    defaults: &MechDefaults,
    parts: &[ResolvedPart],
    bound: &[BoundCollider<'_>],
) -> Result<Vec<MechNode>, PartsError> {
    let m = resolve_mech(def, defaults)?;
    let id = def.id.as_str();
    let mut pieces = match m.dims {
        MechDims::Bumper { radius, height } => bumper(&m, radius, height, parts, id),
        MechDims::Slider {
            length,
            height,
            thickness,
            stroke,
        } => slider(&m, [length, height, thickness, stroke], parts, id),
        MechDims::DropTarget {
            length,
            height,
            thickness,
        } if m.kind == MechKind::StandupTarget => {
            standup_style(parts, id)?;
            standup_target(&m, [length, height, thickness], parts, id)
        }
        MechDims::DropTarget {
            length,
            height,
            thickness,
        } => drop_target(&m, [length, height, thickness], parts, id),
        MechDims::Spinner {
            width,
            flap,
            pivot_height,
            thickness,
        } => spinner(&m, [width, flap, pivot_height, thickness], parts, id),
        MechDims::Vuk { radius } => vuk(&m, radius),
        MechDims::Hinged { width } => {
            // Only the colliders pin_sim enables at rest (#281): a
            // diverter's `.off` set, a gate's whole bound set.
            let mine: Vec<&BoundCollider<'_>> = bound
                .iter()
                .filter(|b| rest_collider(m.kind, id, b.name))
                .collect();
            hinged(&m, width, &mine, parts, id)
        }
        MechDims::NewtonBall { path, ball_radius } => newton(&m, path, ball_radius),
    };
    // Secondary finishes stay independent of the material of the face.
    // Kinds with no dedicated part style accept a bound decoration.
    if let Some(style) = parts.iter().find(|p| {
        p.bind
            .as_deref()
            .is_some_and(|b| b == id || b.strip_prefix("mechs:") == Some(id))
    }) {
        for piece in &mut pieces {
            let material = match (style.kind, piece.part) {
                (PartKind::PopBumper, "cap") | (PartKind::Slingshot, "cover") => {
                    &style.trim_material
                }
                (PartKind::PopBumper, "skirt") => &style.material,
                (PartKind::Decoration, "tip" | "rubber" | "blade" | "cradle" | "cup") => {
                    &style.material
                }
                (PartKind::Decoration, "rod" | "arm" | "hinge" | "rail" | "rim") => {
                    &style.trim_material
                }
                _ => continue,
            };
            if let Some(m) = material {
                piece.material.clone_from(&m.def.id);
            }
        }
    }
    let owner = format!("{MECH_PREFIX}{id}");
    let nodes: Vec<MechNode> = pieces
        .into_iter()
        .filter(|p| !p.mesh.indices.is_empty())
        .map(|p| MechNode {
            name: if p.moving {
                format!("{owner}.{}", p.part)
            } else {
                format!("{VISUAL_PREFIX}{owner}#{}", p.part)
            },
            owner: owner.clone(),
            layer: m.layer,
            moving: p.moving,
            mesh: PartMesh {
                positions: p.mesh.positions,
                normals: p.mesh.normals,
                indices: p.mesh.indices,
                material: p.material,
            },
        })
        .collect();
    within_budget(id, &nodes)?;
    Ok(nodes)
}

fn within_budget(id: &str, nodes: &[MechNode]) -> Result<(), PartsError> {
    let v: usize = nodes.iter().map(|n| n.mesh.positions.len()).sum();
    if v > MAX_MECH_VERTICES {
        return Err(PartsError::InvalidMech {
            id: id.to_owned(),
            field: "bound colliders".into(),
            message: format!(
                "would be drawn with {v} vertices, more than the {MAX_MECH_VERTICES} a mech may \
                 have"
            ),
        });
    }
    Ok(())
}

/// Pop bumper: `ring` (upper band of the collider cylinder) and `skirt`
/// (lower quarter), moving; `base` (flush plate), `body` (inner column)
/// and `cap` (disc on the top), static.
fn bumper(m: &ResolvedMech, r: f64, h: f64, parts: &[ResolvedPart], id: &str) -> Vec<Piece> {
    let p = m.position_m;
    let c = [p[0], p[1]];
    let n = sides(r);
    let nd = detail_sides(r);
    let skirt_top = p[2] + 0.25 * h;
    let cap_lo = p[2] + max_f64(h - 1.0e-3, 0.0);
    let top = p[2] + h;
    let mut cap = band(c, 0.9 * r, cap_lo, top + PROUD, nd, false);
    append(&mut cap, disc(c, 0.9 * r, top + PROUD, nd, false));
    let mut body = band(c, 0.8 * r, p[2], top, nd, false);
    append(&mut body, disc(c, 0.8 * r, top, nd, false));
    vec![
        piece("ring", true, band(c, r, skirt_top, top, n, false), "chrome"),
        piece(
            "skirt",
            true,
            band(c, r, p[2], skirt_top, n, false),
            "plastic_white",
        ),
        piece(
            "base",
            false,
            disc(
                c,
                r + MARGIN,
                p[2] + Z_DECAL,
                detail_sides(r + MARGIN),
                false,
            ),
            "plastic_black",
        ),
        piece(
            "body",
            false,
            body,
            &look(parts, id, Some(PartKind::PopBumper), "plastic_white"),
        ),
        piece("cap", false, cap, "plastic_translucent"),
    ]
}

/// Sling, kickback and plunger: the rest box split along `u` into the
/// front half (`rubber`, or the plunger's `tip`) and the back half (`arm`,
/// or the plunger's `rod`), both moving; static flush plates (and a
/// sling's `cover` on the box's top).
fn slider(m: &ResolvedMech, d: [f64; 4], parts: &[ResolvedPart], id: &str) -> Vec<Piece> {
    let [length, height, thickness, stroke] = d;
    let f = Frame {
        o: m.position_m,
        u: m.dir,
    };
    let (t, l) = (0.5 * thickness, 0.5 * length);
    let s = [-l, l];
    let z = [0.0, height];
    let front = cuboid(&f, [[0.0, t], s, z]);
    let back = cuboid(&f, [[-t, 0.0], s, z]);
    match m.kind {
        MechKind::Plunger => {
            // The housing and spring lie behind the tip, over the pull.
            let back_end = -t - stroke - MARGIN;
            let housing = plate(&f, [back_end, -t], [-l - MARGIN, l + MARGIN], Z_BASE);
            let mut spring = Mesh::default();
            let coils = 8;
            for k in 0..coils {
                let a = -t - stroke * (k as f64 + 0.25) / coils as f64;
                let b = a - 0.5 * stroke / coils as f64;
                append(&mut spring, plate(&f, [b, a], [-0.6 * l, 0.6 * l], Z_RIM));
            }
            vec![
                piece("rod", true, back, "chrome"),
                piece("tip", true, front, "rubber_black"),
                piece("housing", false, housing, "steel"),
                piece("spring", false, spring, "chrome"),
            ]
        }
        _ => {
            let sling = m.kind == MechKind::Sling;
            let rubber = if sling {
                look(parts, id, Some(PartKind::Slingshot), "rubber_white")
            } else {
                "rubber_black".to_owned()
            };
            let base = plate(
                &f,
                [-t - MARGIN, t + stroke + MARGIN],
                [-l - MARGIN, l + MARGIN],
                Z_BASE,
            );
            let mut out = vec![
                piece("rubber", true, front, &rubber),
                piece("arm", true, back, "steel"),
            ];
            if sling {
                let cover = cuboid(&f, [[-t, t], s, [height, height + PROUD]]);
                out.push(piece("cover", false, cover, "plastic_translucent"));
            }
            out.push(piece("base", false, base, "plastic_black"));
            out
        }
    }
}

/// Drop target: the raised box (`face`, moving); `base`, the slot it drops
/// into below the playfield, and `frame`, a flush rim around the slot.
fn drop_target(m: &ResolvedMech, d: [f64; 3], parts: &[ResolvedPart], id: &str) -> Vec<Piece> {
    let [length, height, thickness] = d;
    let f = Frame {
        o: m.position_m,
        u: m.dir,
    };
    let (t, l) = (0.5 * thickness, 0.5 * length);
    let face = cuboid(&f, [[-t, t], [-l, l], [0.0, height]]);
    let (wt, wl) = (t + 0.5e-3, l + 0.5e-3);
    // The slot: four inward walls and a floor, down one target height.
    let mut slot = Mesh::default();
    let wall = |a: [f64; 3], b: [f64; 3]| {
        let mut q = Mesh::default();
        let w = |p: [f64; 3]| shapes::f32x3(f.at(p));
        q.quad(
            w([a[0], a[1], -height]),
            w([b[0], b[1], -height]),
            w([b[0], b[1], 0.0]),
            w([a[0], a[1], 0.0]),
        );
        q
    };
    let corners = [
        [-wt, -wl, 0.0],
        [-wt, wl, 0.0],
        [wt, wl, 0.0],
        [wt, -wl, 0.0],
    ];
    for k in 0..4 {
        append(&mut slot, wall(corners[k], corners[(k + 1) % 4]));
    }
    append(&mut slot, plate(&f, [-wt, wt], [-wl, wl], -height));
    let rim = 2.0e-3;
    let mut frame = Mesh::default();
    for (u, s) in [
        ([-wt - rim, wt + rim], [-wl - rim, -wl]),
        ([-wt - rim, wt + rim], [wl, wl + rim]),
        ([-wt - rim, -wt], [-wl, wl]),
        ([wt, wt + rim], [-wl, wl]),
    ] {
        append(&mut frame, plate(&f, u, s, Z_RIM));
    }
    vec![
        piece(
            "face",
            true,
            face,
            &look(parts, id, Some(PartKind::DropTarget), "plastic_white"),
        ),
        piece("base", false, slot, "plastic_black"),
        piece("frame", false, frame, "steel"),
    ]
}

/// The `[[parts]]` `standup_target` bound to stand-up mech `id`
/// (`bind = "<id>"` or `"mechs:<id>"`) may restyle its face's material
/// and colour, but not its outline: the face is the collider's box
/// (REQ-VIS-001), so a `shape` other than `rectangle` is refused rather
/// than drawn off the collider or clipped (DECISIONS.md "#282 — Stand-up
/// face style: material only, rectangle shape").
fn standup_style(parts: &[ResolvedPart], id: &str) -> Result<(), PartsError> {
    let bound = parts.iter().filter(|p| {
        p.kind == PartKind::StandupTarget
            && p.bind
                .as_deref()
                .is_some_and(|b| b == id || b.strip_prefix("mechs:") == Some(id))
    });
    for p in bound {
        match p.fields.shape {
            None | Some(Shape::Rectangle) => {}
            Some(other) => {
                return Err(PartsError::InvalidMech {
                    id: id.to_owned(),
                    field: "shape".into(),
                    message: format!(
                        "of the bound `standup_target` part `{}` is {other:?}; a stand-up \
                         target's face is its collider's box, so only `rectangle` can be drawn \
                         (REQ-VIS-001)",
                        p.name
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Stand-up target: the collider's box (`face`, a moving node that never
/// moves: its slot publishes the identity) and `base`, a flush mounting
/// plate [`MARGIN`] wider than the footprint.
fn standup_target(m: &ResolvedMech, d: [f64; 3], parts: &[ResolvedPart], id: &str) -> Vec<Piece> {
    let [length, height, thickness] = d;
    let f = Frame {
        o: m.position_m,
        u: m.dir,
    };
    let (t, l) = (0.5 * thickness, 0.5 * length);
    let face = cuboid(&f, [[-t, t], [-l, l], [0.0, height]]);
    let base = plate(
        &f,
        [-t - MARGIN, t + MARGIN],
        [-l - MARGIN, l + MARGIN],
        Z_BASE,
    );
    vec![
        piece(
            "face",
            true,
            face,
            &look(parts, id, Some(PartKind::StandupTarget), "plastic_white"),
        ),
        piece("base", false, base, "plastic_black"),
    ]
}

/// Spinner: the flap hanging from its pivot (`flap`, moving); `pivot`, a
/// thin rod along the flap's top edge, and `bracket`, flush feet at the
/// pivot's ends.
fn spinner(m: &ResolvedMech, d: [f64; 4], parts: &[ResolvedPart], id: &str) -> Vec<Piece> {
    let [width, flap, pivot_height, thickness] = d;
    let f = Frame {
        o: m.position_m,
        u: m.dir,
    };
    let (t, w) = (0.5 * thickness, 0.5 * width);
    let face = cuboid(&f, [[-t, t], [-w, w], [pivot_height - flap, pivot_height]]);
    let s = f.s();
    let pivot = rod(
        f.at([0.0, -w, pivot_height]),
        f.at([0.0, w, pivot_height]),
        s,
        PIVOT_ROD,
    );
    let foot = 2.0e-3;
    let mut bracket = plate(&f, [-foot, foot], [-w - 2.0 * foot, -w], Z_DECAL);
    append(
        &mut bracket,
        plate(&f, [-foot, foot], [w, w + 2.0 * foot], Z_DECAL),
    );
    vec![
        piece(
            "flap",
            true,
            face,
            &look(parts, id, Some(PartKind::Spinner), "steel"),
        ),
        piece("bracket", false, bracket, "chrome"),
        piece("pivot", false, pivot, "chrome"),
    ]
}

/// VUK, scoop or saucer: a flush `rim` ring around the hole and the `cup`
/// below the playfield, the capture radius wide (REQ-VIS-007).
fn vuk(m: &ResolvedMech, r: f64) -> Vec<Piece> {
    let p = m.position_m;
    let c = [p[0], p[1]];
    let n = sides(r);
    let depth = max_f64(f64::from(VUK_CUP_DEPTH_MM * 1.0e-3), 2.0 * r);
    let mut cup = band(c, r, p[2] - depth, p[2], n, true);
    append(&mut cup, disc(c, r, p[2] - depth, n, false));
    vec![
        piece(
            "rim",
            false,
            annulus(c, r, r + MARGIN, p[2] + Z_RIM, n),
            "chrome",
        ),
        piece("cup", false, cup, "plastic_black"),
    ]
}

/// Gate (`flap`) or diverter (`blade`): a copy of its rest-set colliders
/// ([`rest_collider`]), or, with none, a flush plate (the ball passes
/// freely at rest; the node is kept so the renderer can bind the slot); flush
/// `bracket` (gate) or `hinge` and `base` (diverter) at the hinge.
fn hinged(
    m: &ResolvedMech,
    width: f64,
    bound: &[&BoundCollider<'_>],
    parts: &[ResolvedPart],
    id: &str,
) -> Vec<Piece> {
    let f = Frame {
        o: m.position_m,
        u: m.dir,
    };
    let w = 0.5 * width;
    let moving = if bound.is_empty() {
        plate(&f, [-0.25 * w, 0.25 * w], [-w, w], Z_TOP)
    } else {
        let mut copy = Mesh::default();
        for b in bound {
            append(&mut copy, copy_collider(b));
        }
        copy
    };
    let foot = 2.0e-3;
    if m.kind == MechKind::Gate {
        // A hanging gate's position is its hinge, often well above the
        // deck. Seat the feet at the bottom of the copied wall. Only
        // referenced, drawable triangles can define that datum. With no
        // wall (or a hinge at deck level) keep the original frame.
        let mut f = f;
        for p in &moving.positions {
            f.o[2] = min_f64(f.o[2], f64::from(p[2]));
        }
        let mut bracket = plate(&f, [-foot, foot], [-w - 2.0 * foot, -w], Z_DECAL);
        append(
            &mut bracket,
            plate(&f, [-foot, foot], [w, w + 2.0 * foot], Z_DECAL),
        );
        vec![
            piece(
                "flap",
                true,
                moving,
                &look(parts, id, Some(PartKind::Gate), "steel"),
            ),
            piece("bracket", false, bracket, "chrome"),
        ]
    } else {
        let p = m.position_m;
        vec![
            piece("blade", true, moving, "plastic_white"),
            piece(
                "hinge",
                false,
                disc([p[0], p[1]], 2.0 * foot, p[2] + Z_RIM, 16, false),
                "chrome",
            ),
            piece(
                "base",
                false,
                plate(
                    &f,
                    [-3.0 * foot, 3.0 * foot],
                    [-3.0 * foot, 3.0 * foot],
                    Z_BASE,
                ),
                "plastic_black",
            ),
        ]
    }
}

/// The triangles of a bound collider node (bad indices skipped), with its
/// normals (`+z` where it has none).
fn copy_collider(b: &BoundCollider<'_>) -> Mesh {
    let mut m = Mesh::default();
    for t in b.indices.chunks_exact(3) {
        let ok = t.iter().all(|&i| (i as usize) < b.positions.len());
        if !ok {
            continue;
        }
        for &i in t {
            let i = i as usize;
            let n = b.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]);
            let k = m.vertex(b.positions[i], n);
            m.indices.push(k);
        }
    }
    m
}

/// Newton ball: everything flush (it has no collider; the captive balls
/// are ordinary balls): the `cradle` ring where the ball rests (moving),
/// the `rail` along its path and a `post` disc at the path's end.
fn newton(m: &ResolvedMech, path: f64, ball: f64) -> Vec<Piece> {
    let f = Frame {
        o: m.position_m,
        u: m.dir,
    };
    let p = m.position_m;
    let end = f.at([path, 0.0, 0.0]);
    let rail = plate(&f, [0.0, path], [-MARGIN, MARGIN], Z_BASE);
    vec![
        piece(
            "cradle",
            true,
            annulus(
                [p[0], p[1]],
                0.6 * ball,
                ball,
                p[2] + Z_TOP,
                detail_sides(ball),
            ),
            "chrome",
        ),
        piece("rail", false, rail, "steel"),
        piece(
            "post",
            false,
            disc([end[0], end[1]], 4.0e-3, p[2] + Z_RIM, 16, false),
            "rubber_black",
        ),
    ]
}

/// The flush cap of a `[[magnets]]` entry: `visual:magnet:<id>#cap`,
/// [`MAGNET_CAP_RADIUS_MM`] in radius, layer 0.
///
/// # Errors
/// [`PartsError::InvalidMech`] for a non-finite position.
pub fn magnet_visual(def: &MagnetDef) -> Result<MechNode, PartsError> {
    if !def.position.iter().all(|v| v.is_finite()) {
        return Err(PartsError::InvalidMech {
            id: def.id.clone(),
            field: "position".into(),
            message: "is not finite".into(),
        });
    }
    let p = def.position.map(|v| f64::from(v * 1.0e-3));
    let r = f64::from(MAGNET_CAP_RADIUS_MM) * 1.0e-3;
    let mesh = disc([p[0], p[1]], r, p[2] + Z_DECAL, detail_sides(r), false);
    let owner = format!("{MAGNET_PREFIX}{}", def.id);
    Ok(MechNode {
        name: format!("{VISUAL_PREFIX}{owner}#cap"),
        owner,
        layer: 0,
        moving: false,
        mesh: PartMesh {
            positions: mesh.positions,
            normals: mesh.normals,
            indices: mesh.indices,
            material: "steel".into(),
        },
    })
}

/// Generated backbox hardware lives in backbox.glb except for the
/// entrance cup. Its id names the destination, its capture is on layer 0.
pub(super) fn on_playfield(def: &MechDef) -> bool {
    !def.id.starts_with(BACKBOX_PREFIX)
        || (def.id == "tablegen:backbox.vuk"
            && def.kind == MechKind::Vuk
            && def.layer.unwrap_or(0) == 0)
}

/// Every playfield mech (`[[mechs]]` order, including the entrance cup), then
/// every magnet (`[[magnets]]` order) of `table` as visual nodes
/// ([`mech_visual`], [`magnet_visual`]), then every kit-III node (#107:
/// wireforms, lamps, plastics, apron, trough cover;
/// [`table_kit3_visuals`](crate::parts::table_kit3_visuals) without a
/// layout).
///
/// # Errors
/// The first [`MechGenError`], naming `mechs[i]`, `magnets[i]` or a
/// kit-III element (`splines[i]`, `lamps[i]`, `parts[i]`).
pub fn table_mech_visuals(
    table: &TableManifest,
    defaults: &MechDefaults,
    parts: &[ResolvedPart],
    bound: &[BoundCollider<'_>],
) -> Result<Vec<MechNode>, MechGenError> {
    table_visuals_with_layout(table, None, defaults, parts, bound)
}

/// [`table_mech_visuals`] with the table's `layout.toml`, so a kit-III
/// part bound to a layout `ramps[i]` styles that ramp's spline (#107;
/// DECISIONS.md "#107 — Parts bound to `ramps[i]`"). With `None` it is
/// exactly [`table_mech_visuals`].
///
/// # Errors
/// As [`table_mech_visuals`].
pub fn table_visuals_with_layout(
    table: &TableManifest,
    layout: Option<&pin_core::schema::LayoutManifest>,
    defaults: &MechDefaults,
    parts: &[ResolvedPart],
    bound: &[BoundCollider<'_>],
) -> Result<Vec<MechNode>, MechGenError> {
    let mut out = Vec::new();
    for (i, def) in table.mechs.iter().enumerate() {
        if !on_playfield(def) {
            continue;
        }
        let nodes = mech_visual(def, defaults, parts, bound).map_err(|error| MechGenError {
            element: format!("mechs[{i}]"),
            error,
        })?;
        out.extend(nodes);
    }
    for (i, def) in table.magnets.iter().enumerate() {
        let node = magnet_visual(def).map_err(|error| MechGenError {
            element: format!("magnets[{i}]"),
            error,
        })?;
        out.push(node);
    }
    // Kit III (#107): appended after every mech and magnet node; the
    // layout generator calls only this entry point.
    out.extend(super::kit3::table_kit3_visuals(
        table, layout, parts, bound,
    )?);
    Ok(out)
}
