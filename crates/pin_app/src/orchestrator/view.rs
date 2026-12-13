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
//! * [`TableParts`] (GPU-free, #108 KP-027): the moving parts (mech nodes
//!   posed from their dynamic-mesh slots, true flipper bats, balls with
//!   their orientation), the held-ball rule and the `[backbox]` scene.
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
//!
//! The camera presets of SPEC §7.2 (KP-020) produce those room-frame
//! cameras: [`MachineFrame`] places the cabinet, side panels and backbox
//! around the playfield; [`CameraRig`] holds the current
//! [`CameraPreset`] (the twelve desktop presets of REQ-CAM-001, Custom with
//! [`CustomCameraParams`] and Cabinet with [`CabinetCameraParams`] /
//! [`ScreenRotation`]), follows the lowest live ball for the following
//! presets and blends preset switches; its
//! [`camera`](CameraRig::camera) goes to [`TableRenderer::set_camera`]
//! (re-set it after [`CameraRig::set_aspect`] on a resize). Keys, menu and
//! config reach the rig via [`super::CameraShare`] and
//! [`super::RenderConfig::camera_select`].

mod camera;
mod displays;
mod materials;
mod mechs;
mod scene;

pub use camera::{
    CabinetCameraParams, CameraPreset, CameraRig, CustomCameraParams, FOLLOW_CLOSE_RADIUS_M,
    MachineFrame, ScreenRotation, table_camera,
};
pub use displays::{DisplayAssets, filter_pip_routes, load_scene_images, routes_for_window};
// #132: the bundle fonts and persist key names for the display seam; unused
// until `view/scene.rs` and `orchestrator/mod.rs` wire them (DECISIONS
// "#132 KP-051 — App wiring deferred").
#[allow(unused_imports)]
pub use displays::{load_display_fonts, persist_key_names};
pub use materials::material_kind;
pub use materials::{
    DEFAULT_FLASHER_COLOR, DEFAULT_LAMP_COLOR, FLASHER_DEFAULT_RANGE_M, FLASHER_LIGHT_INTENSITY,
    GI_LIGHT_INTENSITY, GI_LIGHT_RANGE_M, INSERT_LIGHT_INTENSITY, INSERT_LIGHT_RANGE_M,
    LAMP_INSERT_LIFT_M, LampLighting, MAX_FLASHER_RANGE_M, MAX_LAMP_COORD_M, ROOM_ALBEDO,
    lamp_default_color, lamp_intensity, lamp_light, lamp_parse_color, lamp_position_is_valid,
    lamp_radius_is_valid, lamp_range_m, lamp_srgb_to_linear,
};
// #108: the moving-parts API (re-exported from `orchestrator` by a later
// unit; DECISIONS "#108 KP-027 — Moving parts bound by mesh index").
#[allow(unused_imports)]
pub use mechs::{
    BackboxAssets, BackboxBat, BackboxPlacement, GeneratedPart, Hole, HoleTracker, PartBinding,
    PartMotion, SlotMotion, TableParts, ball_model, bat_pose, slot_pose,
};
pub use scene::LampSource;
pub use scene::{
    BACKBOX_DISPLAY_EMISSIVE_SCALE, BACKBOX_DISPLAY_NODE, BACKBOX_TEXTURE_LONG_SIDE,
    BACKBOX_TRANSLITE_NODE, MAX_OVERLAY_TABLE_LINES, TableRenderOptions, TableRenderer,
    TableVisuals, VisualMesh, vertex_normals,
};

/// Column-major 4×4 (`m[column][row]`), as `pin_render::pbr::math`.
pub type Mat4 = [[f32; 4]; 4];

/// Radius of a built-in ball profile (index into
/// `pin_core::profiles::BUILTIN_PROFILE_NAMES`), or the standard 27 mm ball's
/// radius for unknown ids.
pub fn default_ball_radius(id: pin_core::ProfileId) -> f32 {
    pin_core::profiles::builtin_profiles()
        .nth(id.index())
        .map_or(0.0135, |p| p.radius_m())
}

/// Colour of flipper bats in the debug view.
pub const FLIPPER_LINE_COLOR: [f32; 4] = [0.95, 0.95, 0.3, 1.0];
