//! Parts kit I: generated visual meshes for the most-touched playfield
//! parts, and the bundle validator rules that keep what is drawn equal to
//! what is hit (SPEC §7.4, REQ-VIS-001, REQ-VIS-006).
//!
//! Owner: #104 (KP-024).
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
//! all mechs (bumpers, slingshots, drop and stand-up targets, spinners,
//! gates, diverters, kickers, scoops, VUKs, magnets, Newton balls, plunger,
//! trough, apron) and the backbox. Issues #106 (KP-025: mechs) and #107
//! (KP-026: ramps, wireforms, plastics, apron, lamps) move each kind out of
//! this list when their kit lands. The REQ-VIS-006 guide-height
//! recommendation (at least 1.2 ball diameters) is not enforced here
//! (DECISIONS.md "#104 — Guide height of 1.2 ball diameters deferred").

mod flipper;
pub(crate) mod kit;
mod surface;
mod validate;

#[cfg(test)]
mod tests;

pub use flipper::{FlipperVisual, SHAFT_PROUD_M, flipper_visual};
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
}

impl fmt::Display for PartsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PartsError::InvalidFlipper { field, message } => {
                write!(f, "flipper `{field}` {message}")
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
