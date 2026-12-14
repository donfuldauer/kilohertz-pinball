//! Parts kits I, II and III: generated visual meshes for the playfield
//! parts, every mechanism, the ramps, wireforms, plastics, lamps and the
//! apron, and the bundle validator rules that keep what is drawn equal to
//! what is hit (SPEC §7.4, REQ-VIS-001, REQ-VIS-002, REQ-VIS-004,
//! REQ-VIS-006, REQ-VIS-007).
//!
//! Owners: #104 (KP-024, kit I), #106 (KP-025, kit II: mechs), #107
//! (KP-026, kit III: ramps, wireforms, plastics, apron, lamps).
//!
//! # Visual nodes
//!
//! [`crate::layout::generate`] adds one **visual node** per covered part to
//! `playfield.glb`, named [`VISUAL_PREFIX`] + the part (its *owner*), with
//! `collider: false`, the owner's `collision_layer` and a string extra
//! `visual_of` naming the owner. Decoration that is not the contact surface
//! is a **detail node** `visual:<owner>#<detail>`. Every visual is built
//! from the same parameters as its collider; the collider nodes and the
//! written `table.toml` stay exactly as before.
//!
//! | part | owner | visual node | details |
//! |---|---|---|---|
//! | layout `[[walls]]` | `walls[i]` | the collider's own ribbon at the style height; **none** when a gate or diverter binds `walls[i]` ([`is_mech_bound`]): the mech's moving node draws it (#281) | — |
//! | layout `[[posts]]` | `posts[i]` | the collider's cylinder at the style height | `#ring` (rubber), `#star` (star post), `#cap` (metal cap) |
//! | `[[splines]]` of kind `guide` | the spline id | a ribbon over the loader's spline, `wall_height` tall | — |
//! | `[[switches]]` of kind `rollover` with a `position` | `rollover:<id>` | a small wire loop | — |
//! | `[[flippers]]` (not `tablegen:backbox.*`) | `flipper:<id>` | the bat at rest ([`flipper_visual`]) | `#rubber`, `#shaft` |
//!
//! ## Mechs (#106)
//!
//! Every playfield `[[mechs]]` entry (including `tablegen:backbox.vuk`), in `[[mechs]]`
//! order, then every `[[magnets]]` entry, after all the nodes above
//! ([`table_mech_visuals`], [`mech_visual`], [`magnet_visual`]). The owner
//! is `mech:<id>` (`magnet:<id>` for a magnet). A **moving part** is a
//! node named `mech:<id>.<part>` (no `visual:` prefix; the renderer binds
//! it to dynamic mesh slot `i`, the mech's index in `[[mechs]]`); a
//! **static detail** is `visual:mech:<id>#<detail>`. Both have
//! `collider: false`, the mech's `layer` and `visual_of` = the owner, and
//! are authored in world space at rest (no node transform; the renderer
//! applies `slot ∘ rest⁻¹`). Sizes resolve as the solver resolves them
//! ([`resolve_mech`]); the collider is [`mech_collider`]. A *contact*
//! part is one whose union at rest is the collider's footprint.
//!
//! | kind | moving parts | static details | contact parts | drawing |
//! |---|---|---|---|---|
//! | `bumper` | `ring`, `skirt` | `base`, `body`, `cap` | `ring` + `skirt` | ring: upper ¾ of the collider cylinder's wall; skirt: lower ¼; body: a column of 0.8 × radius; cap: a 0.9 × radius disc 0.3 mm proud of the top; base: a flush disc 3 mm wider |
//! | `sling` | `rubber`, `arm` | `cover`, `base` | `rubber` + `arm` | the rest box split along the kick direction: rubber the front half, arm the back half; cover: a 0.3 mm slab on the box's top; base: a flush plate over box and stroke |
//! | `kickback` | `rubber`, `arm` | `base` | `rubber` + `arm` | as a sling, without the cover |
//! | `drop_target` | `face` | `base`, `frame` | `face` | face: the raised box; base: the slot below the playfield, one target height deep; frame: a flush rim around the slot |
//! | `standup_target` (#282) | `face` | `base` | `face` | face: the collider's box (the drop target's raised box; a bound `standup_target` part restyles its material, and a `shape` other than `rectangle` is a generator error); base: a flush mounting plate 3 mm wider than the footprint. The face never moves (its slot is the identity) |
//! | `spinner` | `flap` | `bracket`, `pivot` | `flap` | flap: the box hanging from the pivot; pivot: a 0.4 mm rod along its top edge; bracket: flush feet at the pivot's ends |
//! | `plunger` | `rod`, `tip` | `housing`, `spring` | `tip` + `rod` | the rest box: tip the front half, rod the back half; housing and spring: flush plates behind it over the pull |
//! | `gate` | `flap` | `bracket` | `flap`, when rest-set colliders are bound | flap: a copy of the glb colliders bound to it (`<id>`, `<id>.on`; all enabled at rest), else a flush plate `length` (default 40 mm) wide; bracket: flush feet |
//! | `diverter` | `blade` | `hinge`, `base` | `blade`, when rest-set colliders are bound | blade: a copy of the colliders pin_sim enables at rest ([`rest_collider`]: `<id>.off` only; `<id>` and `<id>.on` are the active state and are not drawn), else a flush plate (the node is kept for slot binding); hinge and base: flush |
//! | `newton_ball` | `cradle` | `rail`, `post` | — | all flush (no collider): a cradle ring where the ball rests, a rail along its path, a post disc at its end |
//! | `vuk` (scoops, saucers) | — | `rim`, `cup` | — | rim: a flush ring around the hole; cup: the hole below the playfield, the capture radius wide and at least 30 mm deep (REQ-VIS-007) |
//! | `[[magnets]]` | — | `visual:magnet:<id>#cap` | — | a flush disc, [`MAGNET_CAP_RADIUS_MM`] in radius |
//!
//! ## Ramps, wireforms, plastics, lamps, apron (#107)
//!
//! After every mech and magnet node, in this order ([`table_kit3_visuals`];
//! world space, identity transforms, `collider: false`, the owner's layer,
//! `visual_of` = the owner):
//!
//! | part | owner | visual node | details |
//! |---|---|---|---|
//! | `[[splines]]` of kind `wireform` (id not `tablegen:`), `[[splines]]` order | the spline id | the two rail tubes on the physics rails ([`wireform_visual`]; radius and sides of the bound `wireform` part, else 1.5 mm and 8; material the part's, else `chrome`) | `#support<k>` (a rod under the wire, only on a layer-0 post); with a bound `plastic_ramp` part (bound to the spline, or to the `ramps[i]` using it when the layout is known) `#floor` (between the rails, `width` wide, [`FLOOR_DROP_MM`] below the rail axes), `#wall_left`, `#wall_right` (`height` tall, `thickness` thick, at the floor's edges), `#flap` ([`FLAP_LENGTH_MM`] before the spline start, in the floor's plane) |
//! | `[[lamps]]` with a `position`, `[[lamps]]` order | `lamp:<id>` (layer 0) | gi: a bulb of the bound `gi_bulb` part (default 10 × 20 mm); flasher: a dome of the bound `flasher_dome` part (default 38 × 30 mm), each whole only where no ball can reach it, else a flush lens disc ([`lamp_visual`]); insert: the bound `insert` part's lens `lift` above the position (no node without a bound part) | — |
//! | `[[parts]]` of kind `plastic` or `decoration`, not bound, `[[parts]]` order | `part:<id>` (layer 0) | a plate of the style's shape, bottom face exactly at the declared `z`, placed per SPEC A.5 ([`plastic_visual`]) | — |
//! | the apron | `apron` (layer 0) | a box in front of the playfield's front edge ([`apron_visuals`]) | — |
//! | the trough cover | `trough_cover` (layer 0) | a plate on the apron across the drain | — |
//!
//! Splines whose id starts `tablegen:`, lamps and parts of the backbox are
//! skipped. Each owner has at most [`MAX_PART_VERTICES`] vertices; a value
//! that makes a mesh impossible is a [`PartsError::InvalidPart`] naming
//! the part (the generator reports it as `splines[i]`, `lamps[i]` or
//! `parts[i]`).
//!
//! Flush pieces lie at most [`FLUSH_MM`] above the mech's playfield (the
//! `z` of its `position`); every other vertex lies within
//! [`VISUAL_TOLERANCE_MM`] of the collider's solid (REQ-VIS-006). Each
//! mech has at most [`MAX_MECH_VERTICES`] vertices. A mech the solver
//! would refuse (non-finite, non-positive or over 0.5 m sizes, a layer
//! above 7) is a generator error naming `mechs[i]`.
//!
//! # Validator rules
//!
//! [`validate_visuals`] (and [`validate_bundle`], which loads a bundle
//! first; `pin_tablegen validate` runs it next to the clearance validator)
//! reports:
//!
//! * [`VisualRule::UndrawnCollider`]: a collider of a covered kind without
//!   its visual node: glb colliders named `walls[i]` (unless mech-bound,
//!   below) or `posts[i]`, every
//!   guide spline, every flipper (except `tablegen:backbox.*`), every
//!   rollover switch with a `position` (except `tablegen:backbox.*`).
//! * [`VisualRule::ColliderVisualMismatch`]: a visual node and its collider
//!   disagree by more than [`VISUAL_TOLERANCE_MM`] (both directions); a
//!   post detail reaches more than that beyond the post's radius in plan;
//!   a wall or guide detail lies more than that off the collider; a flipper
//!   detail lies more than that outside the physics bat.
//! * Mechs (#106): every playfield mech (including the backbox entrance) must
//!   be drawn (a node `mech:<id>.<part>`, `visual:mech:<id>` or
//!   `visual:mech:<id>#<detail>`), else [`VisualRule::UndrawnCollider`]
//!   naming `mech:<id>`, file `table.toml`, path `mechs[i]`.
//!   [`VisualRule::ColliderVisualMismatch`] when a contact part is
//!   missing, when the bounds of the contact parts differ from the
//!   collider's by more than [`MECH_FOOTPRINT_TOLERANCE_MM`] on any face,
//!   or when a vertex of any of the mech's nodes is neither within
//!   [`VISUAL_TOLERANCE_MM`] of the collider nor flush. The footprint
//!   comes from [`mech_collider`] with the shipped defaults, as in the
//!   generator; a gate's or diverter's from its rest-set glb colliders
//!   ([`rest_collider`]; none for a diverter without `.off` colliders, so
//!   only the flush-or-inside check applies). A mech the solver refuses
//!   gets no footprint check (the loader reports it). Magnets are not
//!   checked (no collider).
//! * Mech-bound walls (#281): a glb collider `walls[i]` bound to a gate or
//!   diverter ([`is_mech_bound`]) is drawn by that mech's nodes, so it
//!   needs no `visual:walls[i]` (when no binding mech has a node, the
//!   mech's own [`VisualRule::UndrawnCollider`] reports it). A static
//!   `visual:walls[i]` (or
//!   `visual:walls[i]#<detail>`) drawn for it is a
//!   [`VisualRule::ColliderVisualMismatch`] naming `walls[i]`, path
//!   `meshes[k]` of the offending node (it would show the closed wall
//!   while the mech moves). The pass-through check still counts the wall
//!   as drawn.
//! * Kit III (#107): every wireform spline (not `tablegen:`) must have
//!   its node `visual:<id>`, else [`VisualRule::UndrawnCollider`] naming
//!   the spline, file `table.toml`, path `splines[i]`.
//!   [`VisualRule::ColliderVisualMismatch`] naming the spline when its
//!   tube centre line lies more than [`VISUAL_TOLERANCE_MM`] off the
//!   physics rails (the vertices' distances to the nearer rail differ by
//!   more than twice the tolerance), a vertex lies farther than the tube
//!   radius plus the tolerance from them, or a rail is not inside its
//!   tubes; naming the owner (the spline, `lamp:<id>`, `part:<id>`,
//!   `apron`, `trough_cover`) when a kit-III node is a collider or on
//!   another layer than its owner, or disagrees by more than the
//!   tolerance (both directions) with the drawing the table's own
//!   parameters give (supports, ramp floor, walls and flap, lamps,
//!   plastics, apron); and naming `part:<id>` when a plastic's bottom is
//!   not at its declared height (1 µm).
//! * [`VisualRule::DrawnPassThrough`]: a ramp or wireform (a spline on a
//!   layer above 0, or of kind wireform) or a deck (a glb collider on a
//!   layer above 0) passes over a drawn layer-0 wall `walls[i]` lower than
//!   the wall's top plus one ball diameter (the largest declared profile's,
//!   the standard ball's when none is declared). The part's lowest point:
//!   a wireform's centre-line height minus its tube radius; a guide's
//!   centre-line height (the foot of its wall); a deck's lowest vertex over
//!   the wall.
//!
//! # Pending kinds
//!
//! Kinds no kit covers yet are skipped silently (no error, no warning):
//! the `floor`, decks, the layout's own `ramps[i]` and `inserts[i]` nodes
//! (pre-existing drawings), the trough's switches and the backbox. A
//! stand-up target is a `[[mechs]]` entry of kind `standup_target` (#282),
//! drawn and checked like every mech above. A plain `[[switches]]` entry
//! of kind `target` is a sensor with no collider, so nothing is drawn for
//! it and the validator gives it no finding: drawing it would put a
//! surface the ball passes through (REQ-VIS-006; DECISIONS.md "#282
//! supersedes #106 — Stand-up targets are not drawn"). The REQ-VIS-006 guide-height
//! recommendation (at least 1.2 ball diameters) is not enforced here
//! (DECISIONS.md "#104 — Guide height of 1.2 ball diameters deferred").

mod flipper;
pub(crate) mod kit;
mod kit3;
mod mechs;
mod surface;
mod validate;

#[cfg(test)]
mod tests;

pub use flipper::{FlipperVisual, SHAFT_PROUD_M, flipper_visual};
pub use kit3::{
    APRON_DEPTH_MM, APRON_HEIGHT_MM, APRON_OWNER, FLAP_LENGTH_MM, FLASHER_DOME_MM, FLOOR_DROP_MM,
    GI_BULB_MM, INSERT_SIZE_MM, KitScene, LAMP_PREFIX, LENS_LIFT_MM, MAX_OUTLINE_POINTS,
    MAX_PART_SIZE_MM, MAX_PART_VERTICES, MAX_SUPPORTS, PART_PREFIX, PLATE_MM, PostFootprint,
    RampStyle, SUPPORT_RADIUS_MM, TROUGH_COVER_DEPTH_MM, TROUGH_COVER_OWNER,
    TROUGH_COVER_THICKNESS_MM, WireStyle, apron_visuals, ball_diameter_of, lamp_visual,
    plastic_visual, rail_params, table_kit3_visuals, wire_model, wireform_visual,
};
pub use mechs::{
    BoundCollider, FLUSH_MM, HINGED_WIDTH_MM, MAGNET_CAP_RADIUS_MM, MAGNET_PREFIX, MAX_MECH_SIZE_M,
    MAX_MECH_VERTICES, MECH_FOOTPRINT_TOLERANCE_MM, MECH_PREFIX, MechCollider, MechDims,
    MechGenError, MechNode, NEWTON_PATH_MM, ResolvedMech, STANDARD_BALL_RADIUS_MM,
    VUK_CUP_DEPTH_MM, binding_mechs, binds_collider, contact_parts, is_mech_bound, magnet_visual,
    mech_collider, mech_visual, moving_parts, resolve_mech, rest_collider, static_details,
    table_mech_visuals, table_visuals_with_layout,
};
pub use validate::{validate_bundle, validate_visuals};

pub(crate) use flipper::{FlipperStyle, flipper_visual_styled};

use core::fmt;
use pin_assets::ValidationError;

/// Name prefix of every visual node.
pub const VISUAL_PREFIX: &str = "visual:";
/// Largest disagreement between a visual surface and its collider, mm
/// (REQ-VIS-001).
pub const VISUAL_TOLERANCE_MM: f32 = 0.5;
/// Id prefix of the backbox's generated table entries (another unit's).
pub const BACKBOX_PREFIX: &str = "tablegen:backbox.";

/// A triangle mesh of one visual part, metres in the playfield frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartMesh {
    /// Positions, m.
    pub positions: Vec<[f32; 3]>,
    /// Unit normals, one per position.
    pub normals: Vec<[f32; 3]>,
    /// Triangle list.
    pub indices: Vec<u32>,
    /// Material library id, e.g. `plastic_white`.
    pub material: String,
}

/// Why a visual could not be built.
#[derive(Debug, Clone, PartialEq)]
pub enum PartsError {
    /// A flipper value the solver would refuse.
    InvalidFlipper {
        /// The `FlipperConfig` field (or argument) at fault.
        field: String,
        /// What is wrong.
        message: String,
    },
    /// A `[[mechs]]` (or `[[magnets]]`) value the solver would refuse, or
    /// a drawing over the mech vertex budget.
    InvalidMech {
        /// The mech's (or magnet's) `id`.
        id: String,
        /// The `[[mechs]]` field at fault.
        field: String,
        /// What is wrong.
        message: String,
    },
    /// A kit-III part (#107: a wireform spline, a lamp, a plastic or
    /// decoration) whose values make its mesh impossible, or a drawing
    /// over the [`MAX_PART_VERTICES`] budget.
    InvalidPart {
        /// The spline id, `lamp:<id>` or the part id.
        id: String,
        /// The field at fault (`points`, `gauge`, `tube_radius`, `width`,
        /// `outline`, ...).
        field: String,
        /// What is wrong.
        message: String,
    },
}

impl fmt::Display for PartsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PartsError::InvalidFlipper { field, message } => {
                write!(f, "flipper `{field}` {message}")
            }
            PartsError::InvalidMech { id, field, message } => {
                write!(f, "mech `{id}`: `{field}` {message}")
            }
            PartsError::InvalidPart { id, field, message } => {
                write!(f, "part `{id}`: `{field}` {message}")
            }
        }
    }
}

impl std::error::Error for PartsError {}

/// The rule a [`VisualFinding`] breaks.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VisualRule {
    /// A collider of a covered kind has no visual node (REQ-VIS-001).
    UndrawnCollider,
    /// A visual node and its collider disagree by more than 0.5 mm
    /// (REQ-VIS-001).
    ColliderVisualMismatch,
    /// A ramp, wireform or deck passes over a drawn wall with less than
    /// one ball diameter above the wall's top (REQ-VIS-006).
    DrawnPassThrough,
}

impl VisualRule {
    /// Short name used in messages.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            VisualRule::UndrawnCollider => "undrawn collider",
            VisualRule::ColliderVisualMismatch => "collider/visual mismatch",
            VisualRule::DrawnPassThrough => "drawn pass-through",
        }
    }
}

/// One finding of [`validate_visuals`].
#[derive(Clone, Debug, PartialEq)]
pub struct VisualFinding {
    /// The rule.
    pub rule: VisualRule,
    /// The offending part: `posts[3]`, `walls[1]`, a spline id,
    /// `flipper:<id>`, `rollover:<id>`, a deck node name. For
    /// [`VisualRule::DrawnPassThrough`] the ramp, wireform or deck (the
    /// message also names the wall).
    pub part: String,
    /// Bundle file: `table.toml` or the playfield glTF
    /// (`meta.playfield_mesh`).
    pub file: String,
    /// Key path in `file`: `flippers[0]`, `splines[2]`, `switches[4]`,
    /// `meshes[4]`.
    pub path: String,
    /// What is wrong, naming `part` and the numbers.
    pub message: String,
}

impl VisualFinding {
    /// The same finding as a bundle validation error (file, path, message).
    #[must_use]
    pub fn to_validation_error(&self) -> ValidationError {
        ValidationError::new(&self.file, &self.path, &self.message)
    }
}

impl fmt::Display for VisualFinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.to_validation_error(), f)
    }
}

impl std::error::Error for VisualFinding {}

/// Everything [`validate_visuals`] found, each list sorted by (file, path,
/// message).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VisualReport {
    /// Violations.
    pub errors: Vec<VisualFinding>,
    /// Findings that do not fail validation (none yet).
    pub warnings: Vec<VisualFinding>,
}

impl VisualReport {
    /// True when there is no error.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}
