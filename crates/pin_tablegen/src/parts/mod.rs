//! Parts kits I and II: generated visual meshes for the playfield parts
//! and every mechanism, and the bundle validator rules that keep what is
//! drawn equal to what is hit (SPEC §7.4, REQ-VIS-001, REQ-VIS-002,
//! REQ-VIS-006, REQ-VIS-007).
//!
//! Owners: #104 (KP-024, kit I), #106 (KP-025, kit II: mechs).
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
//! | layout `[[walls]]` | `walls[i]` | the collider's own ribbon at the style height | — |
//! | layout `[[posts]]` | `posts[i]` | the collider's cylinder at the style height | `#ring` (rubber), `#star` (star post), `#cap` (metal cap) |
//! | `[[splines]]` of kind `guide` | the spline id | a ribbon over the loader's spline, `wall_height` tall | — |
//! | `[[switches]]` of kind `rollover` with a `position` | `rollover:<id>` | a small wire loop | — |
//! | `[[flippers]]` (not `tablegen:backbox.*`) | `flipper:<id>` | the bat at rest ([`flipper_visual`]) | `#rubber`, `#shaft` |
//!
//! ## Mechs (#106)
//!
//! Every `[[mechs]]` entry (not `tablegen:backbox.*`), in `[[mechs]]`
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
//! | `spinner` | `flap` | `bracket`, `pivot` | `flap` | flap: the box hanging from the pivot; pivot: a 0.4 mm rod along its top edge; bracket: flush feet at the pivot's ends |
//! | `plunger` | `rod`, `tip` | `housing`, `spring` | `tip` + `rod` | the rest box: tip the front half, rod the back half; housing and spring: flush plates behind it over the pull |
//! | `gate` | `flap` | `bracket` | `flap`, when colliders are bound | flap: a copy of the glb colliders bound to it (`<id>`, `<id>.on`), else a flush plate `length` (default 40 mm) wide; bracket: flush feet |
//! | `diverter` | `blade` | `hinge`, `base` | `blade`, when colliders are bound | blade: a copy of the bound colliders (`<id>`, `<id>.on`, `<id>.off`), else a flush plate; hinge and base: flush |
//! | `newton_ball` | `cradle` | `rail`, `post` | — | all flush (no collider): a cradle ring where the ball rests, a rail along its path, a post disc at its end |
//! | `vuk` (scoops, saucers) | — | `rim`, `cup` | — | rim: a flush ring around the hole; cup: the hole below the playfield, the capture radius wide and at least 30 mm deep (REQ-VIS-007) |
//! | `[[magnets]]` | — | `visual:magnet:<id>#cap` | — | a flush disc, [`MAGNET_CAP_RADIUS_MM`] in radius |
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
//!   its visual node: glb colliders named `walls[i]` or `posts[i]`, every
//!   guide spline, every flipper (except `tablegen:backbox.*`), every
//!   rollover switch with a `position` (except `tablegen:backbox.*`).
//! * [`VisualRule::ColliderVisualMismatch`]: a visual node and its collider
//!   disagree by more than [`VISUAL_TOLERANCE_MM`] (both directions); a
//!   post detail reaches more than that beyond the post's radius in plan;
//!   a wall or guide detail lies more than that off the collider; a flipper
//!   detail lies more than that outside the physics bat.
//! * Mechs (#106): every `[[mechs]]` entry (not `tablegen:backbox.*`) must
//!   be drawn (a node `mech:<id>.<part>`, `visual:mech:<id>` or
//!   `visual:mech:<id>#<detail>`), else [`VisualRule::UndrawnCollider`]
//!   naming `mech:<id>`, file `table.toml`, path `mechs[i]`.
//!   [`VisualRule::ColliderVisualMismatch`] when a contact part is
//!   missing, when the bounds of the contact parts differ from the
//!   collider's by more than [`MECH_FOOTPRINT_TOLERANCE_MM`] on any face,
//!   or when a vertex of any of the mech's nodes is neither within
//!   [`VISUAL_TOLERANCE_MM`] of the collider nor flush. The footprint
//!   comes from [`mech_collider`] with the shipped defaults, as in the
//!   generator; a gate's or diverter's from the glb colliders bound to
//!   it. A mech the solver refuses gets no footprint check (the loader
//!   reports it). Magnets are not checked (no collider).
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
//! the `floor`, decks, ramp and wireform splines (the `ramps[i]` nodes),
//! the trough, the apron, plastics, lamps, the backbox, and stand-up
//! targets (a `target` switch has no collider owner yet, so nothing is
//! drawn for it: DECISIONS.md "#106 — Stand-up targets are not drawn").
//! Issue #107 (KP-026: ramps, wireforms, plastics, apron, lamps) moves
//! its kinds out of this list when its kit lands. The REQ-VIS-006 guide-height
//! recommendation (at least 1.2 ball diameters) is not enforced here
//! (DECISIONS.md "#104 — Guide height of 1.2 ball diameters deferred").

mod flipper;
pub(crate) mod kit;
mod mechs;
mod surface;
mod validate;

#[cfg(test)]
mod tests;

pub use flipper::{FlipperVisual, SHAFT_PROUD_M, flipper_visual};
pub use mechs::{
    BoundCollider, FLUSH_MM, HINGED_WIDTH_MM, MAGNET_CAP_RADIUS_MM, MAGNET_PREFIX, MAX_MECH_SIZE_M,
    MAX_MECH_VERTICES, MECH_FOOTPRINT_TOLERANCE_MM, MECH_PREFIX, MechCollider, MechDims,
    MechGenError, MechNode, NEWTON_PATH_MM, ResolvedMech, STANDARD_BALL_RADIUS_MM,
    VUK_CUP_DEPTH_MM, binds_collider, contact_parts, magnet_visual, mech_collider, mech_visual,
    moving_parts, resolve_mech, static_details, table_mech_visuals,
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
