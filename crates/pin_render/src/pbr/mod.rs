//! PBR pipeline and pinball materials (PLAN §4 Subphase 5.1).
//!
//! A clustered forward renderer with up to [`MAX_LIGHTS`] dynamic point
//! lights, drawing linear HDR radiance into an `Rgba16Float` target that the
//! HDR post chain (5.2) reads.
//!
//! # Frames and units
//! * **World**: the table frame, z up, metres (as `playfield.glb` from
//!   `pin_tablegen` and the physics). Meshes come in object space with a
//!   column-major model matrix ([`math::Mat4`], `m[column][row]`).
//! * **View**: right-handed, the camera looks down −Z with +Y up and +X
//!   right ([`math::look_at`]); clip space is wgpu's (depth 0..1).
//! * **Light**: a [`PointLight`] of intensity I gives irradiance `I / d²`
//!   (times colour, windowed to 0 at its range); outputs are radiances in the
//!   same units (a white Lambert surface reflects at most `I / (π d²)`).
//!
//! # Parts
//! * GPU-free (testable without an adapter): [`ClusterGrid`] /
//!   [`assign_lights`] (conservative view-space clustering), [`LightList`]
//!   and [`build_light_list`] (per-frame list from snapshot lamp levels),
//!   [`LampWarmup`] / [`LampBank`] (first-order warm-up from simulated time),
//!   [`MaterialKind`] / [`MaterialParams`] (the material table),
//!   [`MeshGeometry`] (test meshes), [`generate_tangents`] (per-vertex
//!   tangents of UV-mapped meshes), [`generate_mips`] (CPU mip chains of
//!   material textures, averaged in linear light for sRGB data; #93
//!   KP-013) and [`shader_sources`] (the WGSL, for naga validation).
//! * GPU: [`PbrRenderer`] — [`PbrRenderer::new`]`(&GpuContext, width,
//!   height)`, [`PbrRenderer::upload_mesh`] / [`PbrRenderer::upload_mesh_data`]
//!   (position + normal vertex, 24 bytes) and
//!   [`PbrRenderer::upload_mesh_data_uv`] (position + normal + UV0 + tangent
//!   `[x, y, z, w]`, 48 bytes, shader locations 0..=3; #92 KP-012),
//!   [`PbrRenderer::encode`] (into a
//!   command encoder) and [`PbrRenderer::render_to_image`] (render, submit
//!   and read the HDR target back as linear `f32` RGBA, for tests).
//! * 5.2 hooks: a reflection source in bind group 2
//!   ([`ReflectionBinding`], [`PbrRenderer::encode_reflected`]), rendering
//!   into external targets for probe faces ([`ExternalTarget`],
//!   [`PbrRenderer::encode_to_target`]) and MSAA
//!   ([`PbrRenderer::set_msaa_samples`]).
//! * Material textures (#93 KP-013, REQ-VIS-003, REQ-CAB-002):
//!   [`TextureImage`] / [`TextureWrap`] (an 8-bit sRGB RGBA image and its
//!   repeat or clamp sampler), [`PbrRenderer::create_material_textures`]
//!   (base colour + emissive + emissive scale → [`MaterialTexturesId`]),
//!   [`PbrRenderer::encode_textured`] and
//!   [`PbrRenderer::render_textured_to_image`] (a `materials` slice
//!   parallel to [`FrameDesc::draws`]; `None` = untextured). Textured draws
//!   need a mesh from [`PbrRenderer::upload_mesh_data_uv`].
//!
//! # Bind groups
//! * 0 — frame: frame uniform, lights, cluster ranges, cluster indices.
//! * 1 — draw: the per-draw uniform (dynamic offset).
//! * 2 — reflection source ([`PbrRenderer::reflection_layout`], 5.2).
//! * 3 — material textures: base-colour texture + sampler, emissive
//!   texture + sampler, a uniform with the emissive scale. Untextured
//!   draws and the old entry points bind a shared default group (1×1
//!   white base, 1×1 black emissive, scale 0) that their pipelines never
//!   read, so their output is unchanged.
//!
//! # Colour space
//! Material textures are display-encoded sRGB RGBA8 (row 0 = top; UV
//! `(0, 0)` = top-left, v down as in glTF). They are uploaded as
//! `Rgba8UnormSrgb`, so they are decoded to linear before shading; their
//! mips are averaged in linear light ([`generate_mips`]). The base-colour
//! texture multiplies the material base colour (diffuse, metal F0, lamp
//! emission); the emissive texture × scale adds to the emissive radiance.
//!
//! # Shading model
//! One model for every material (no per-material branches in the shader):
//! metallic-roughness Cook-Torrance (GGX, height-correlated Smith, Schlick)
//! plus Lambert diffuse; a clear-coat lobe (F0 0.04, Kelemen visibility)
//! that attenuates the base layer; wrapped diffuse for thin translucent
//! plastic (subsurface); blended transmission (premultiplied, no depth
//! write); a placeholder environment ([`Environment`]: sky / horizon / ground
//! radiance) for ambient and mirror terms; and three emission terms
//! (constant plus the scaled emissive texture, GI tint · `gi_emissive`,
//! lamp level · `lamp_emissive`).

mod cluster;
mod light;
mod material;
pub mod math;
mod mesh;
mod renderer;
mod texture;
mod warmup;

pub use cluster::{
    ClusterAssignment, ClusterGrid, DEFAULT_CLUSTER_DIMS, MAX_CLUSTER_DIM, assign_lights,
};
pub use light::{LIGHT_OFF_LEVEL, LampLight, LightList, PointLight, build_light_list};
pub use material::{MaterialKind, MaterialParams};
pub use math::PbrCamera;
pub use mesh::{MeshGeometry, generate_tangents};
pub use renderer::{
    DEPTH_FORMAT, DrawItem, Environment, ExternalTarget, FrameDesc, HDR_FORMAT, HdrImage, MeshId,
    NO_PROBE, PbrRenderer, PbrStats, ReflectionBinding, model_view_proj,
};
pub use texture::{MaterialTexturesId, MipLevel, TextureImage, TextureWrap, generate_mips};
pub use warmup::{LampBank, LampKind, LampWarmup};

/// Most dynamic lights per frame; further lights are dropped and counted.
pub const MAX_LIGHTS: usize = 128;

/// The BRDF library (functions only).
const BRDF_SOURCE: &str = include_str!("shaders/brdf.wgsl");

/// The forward shading module (the BRDF library, the reflection-source
/// include of 5.2, then the bindings and entry points `vs_main`,
/// `vs_main_uv` (the UV + tangent vertex), `fs_opaque`, `fs_blended`, and
/// the textured `vs_main_tex`, `fs_opaque_tex`, `fs_blended_tex` of #93
/// KP-013).
pub(crate) const FORWARD_SOURCE: &str = concat!(
    include_str!("shaders/brdf.wgsl"),
    "\n",
    include_str!("shaders/reflection.wgsl"),
    "\n",
    include_str!("shaders/forward.wgsl")
);

/// `(name, WGSL source)` of every shader module, each complete on its own
/// (for naga validation and translation).
pub fn shader_sources() -> &'static [(&'static str, &'static str)] {
    static SOURCES: [(&str, &str); 2] =
        [("pbr_brdf", BRDF_SOURCE), ("pbr_forward", FORWARD_SOURCE)];
    &SOURCES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgsl_light_capacity_matches() {
        let forward = shader_sources()
            .iter()
            .find(|(n, _)| *n == "pbr_forward")
            .unwrap()
            .1;
        assert!(forward.contains(&format!("array<Light, {MAX_LIGHTS}>")));
        assert!(forward.contains(&format!("MAX_LIGHTS: u32 = {MAX_LIGHTS}u")));
        assert!(forward.starts_with(BRDF_SOURCE));
    }
}
