//! The table as the render thread draws it (Subphase 6.0 wiring; the room
//! frame of KP-019, SPEC §7.1 REQ-VIEW-001 / REQ-VIEW-004).
//!
//! * [`TableVisuals`] (GPU-free): the playfield glTF's meshes with their
//!   materials (5.1 [`MaterialKind`](pin_render::pbr::MaterialKind) by glTF
//!   material name or, for a material-library id, by the entry's render
//!   parameters and physical material through [`material_kind`] (#95
//!   KP-015); plain dielectric factors otherwise), lamp-tagged
//!   meshes, the flipper outlines, the table bounds, the table's
//!   `meta.pitch_deg`, and the display assets of `backglass.toml` and the
//!   `[[scenes]]` ([`DisplayAssets`]), all read from the validated bundle
//!   snapshot.
//! * [`TableRenderer`] (GPU): the 5.1 PBR renderer draws the table, balls
//!   and flippers of each `FrameStateSnapshot` into its HDR target, inside
//!   a room (a floor, a back wall, a soft ambient and one key light, so no
//!   view shows a black void); the 5.2 post chain tone-maps it into the
//!   playfield target; the 5.3 `DisplaySet` draws the backglass and score
//!   display (DMD / LCD) into their viewports (PiPs on the playfield window
//!   or their own windows); the 1.4 debug lines are an optional overlay
//!   ([`TableRenderOptions::debug_overlay`], default off) drawn through the
//!   same perspective view-projection as the PBR scene. The displays may be
//!   built for a different layer format than the target (the non-sRGB twin
//!   of an `*Srgb` target, issue #10: [`TableRenderer::with_layer_format`]),
//!   and are then drawn through a `LayerCompositor`
//!   ([`TableRenderer::encode_composited`]).
//! * [`TableRenderer::render_to_image`]: the same frame offscreen, read
//!   back (analytic pixel tests, D30).
//!
//! # Frames
//!
//! * **Table frame** (the sim's world, every snapshot position): metres,
//!   x across the playfield, y up the playfield toward the back, z the
//!   playfield normal. Table gravity is `g·(0, −sin p, −cos p)` for the
//!   pitch `p`.
//! * **Room frame** (the PBR world): metres, x to the player's right, y
//!   away from the player toward the back wall, z up, the floor at z = 0;
//!   gravity is −z. The playfield is pitched as in a cabinet: its back edge
//!   is `L·sin p` higher than its front edge, whose centre is at
//!   `(0, 0, PLAYFIELD_FRONT_HEIGHT_M)` (0.80 m).
//!   [`TableRenderer::room_from_table`] is the rigid table → room transform
//!   (pitch from `meta.pitch_deg` now, from the cabinet attitude later).
//!
//! # Cameras
//!
//! [`TableRenderer::set_camera`] takes a room-frame camera
//! ([`TableRenderer::room_camera`] returns it as set);
//! [`TableRenderer::camera`] returns the same camera expressed in the table
//! frame (project a table point through it). Before any `set_camera`, the
//! camera is [`table_camera`] (top-down over the table) mapped into the
//! room, recomputed by [`TableRenderer::resize`].

mod camera;
mod displays;
mod materials;
mod mechs;
mod scene;

pub use camera::table_camera;
pub use displays::{DisplayAssets, load_scene_images, routes_for_window};
// Re-exported for `pin_app::orchestrator` (#95 KP-015); until
// `orchestrator/mod.rs` lists it in its `pub use view::{..}`, only this
// module's users see it.
#[allow(unused_imports)]
pub use materials::material_kind;
pub use scene::{
    MAX_OVERLAY_TABLE_LINES, TableRenderOptions, TableRenderer, TableVisuals, VisualMesh,
    vertex_normals,
};

/// Column-major 4×4 (`m[column][row]`), as `pin_render::pbr::math`.
pub type Mat4 = [[f32; 4]; 4];
