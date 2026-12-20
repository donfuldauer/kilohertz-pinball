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
//!   command encoder) and native `PbrRenderer::render_to_image` (render, submit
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
//!   native `PbrRenderer::render_textured_to_image` (a `materials` slice
//!   parallel to [`FrameDesc::draws`]; `None` = untextured). Textured draws
//!   need a mesh from [`PbrRenderer::upload_mesh_data_uv`].
//! * The full material texture set (#94 KP-014, REQ-VIS-004):
//!   [`MaterialTextureSet`] and [`PbrRenderer::create_material_textures_pbr`]
//!   add a tangent-space normal map, a glTF metallic-roughness texture and
//!   an occlusion texture to base colour and emissive (same id type, same
//!   `encode_textured`).
//!
//! * Shadows (#96 KP-016, REQ-VIS-004): [`KeyLight`] (one directional
//!   room key light, [`PbrRenderer::set_key_light`]), [`ShadowSettings`] /
//!   [`ShadowFilter`] (the quality knobs and the off switch,
//!   [`PbrRenderer::set_shadow_settings`]; [`ShadowSettings::OFF`] is the
//!   default and renders exactly as before), and [`ShadowSphere`] (the
//!   balls' analytic contact shadows, [`PbrRenderer::set_contact_spheres`],
//!   at most [`MAX_SHADOW_SPHERES`]). The GPU-free maths (light-matrix
//!   fitting, biases, PCF weights, the CPU reference of the sphere
//!   occlusion) is [`shadows`].
//!
//! # Bind groups
//! * 0 — frame: frame uniform, lights, cluster ranges, cluster indices;
//!   4 the shadow uniform, 5 the shadow map (`texture_depth_2d`, a 1×1
//!   dummy while shadows are off), 6 its comparison sampler (#96 KP-016);
//!   7 the playfield focus map, 8 the transmittance map, and on devices
//!   that read the focus map through its float view
//!   ([`uses_focus_texels`]: GL, or no storage buffers) 9 that view.
//! * 1 — draw: the per-draw uniform (dynamic offset).
//! * 2 — reflection source ([`PbrRenderer::reflection_layout`], 5.2).
//! * 3 — material textures: 0 base-colour texture, 1 its sampler, 2
//!   emissive texture, 3 its sampler, 4 a uniform (x emissive scale, y
//!   normal scale, z occlusion strength), 5 normal map, 6 its sampler, 7
//!   metallic-roughness texture, 8 its sampler, 9 occlusion texture, 10
//!   its sampler. Untextured draws and the old entry points bind a shared
//!   default group (1×1 white base, black emissive, flat normal, white
//!   metallic-roughness and occlusion) that their pipelines never read, so
//!   their output is unchanged. [`PbrRenderer::new`] refuses a device
//!   with fewer than 7 sampled textures or 7 samplers per shader stage
//!   (group 0's shadow map and comparison sampler, group 2's atlas and
//!   sampler plus group 3's five of each).
//!
//! # Colour space
//! Material textures are RGBA8 (row 0 = top; UV `(0, 0)` = top-left, v
//! down as in glTF). The colour textures (base colour, emissive) are
//! display-encoded sRGB, uploaded as `Rgba8UnormSrgb`, so they are decoded
//! to linear before shading; their mips are averaged in linear light
//! ([`generate_mips`]). The base-colour texture multiplies the material
//! base colour (diffuse, metal F0, lamp emission); the emissive texture ×
//! scale adds to the emissive radiance. The data textures (normal,
//! metallic-roughness, occlusion) are linear values, uploaded as
//! `Rgba8Unorm` with mips averaged in value space.
//!
//! # Normal, metallic-roughness and occlusion (#94 KP-014)
//! * Normal map: a texel decodes to `((r − 128) / 127, (g − 128) / 127)`
//!   (clamped to ±1, times the normal scale) and `z = (b − 128) / 127`
//!   (clamped to 0..1), renormalised; byte 128 is exactly 0, so
//!   `(128, 128, 255)` is the exact identity. It is applied in the world
//!   frame N (interpolated normal), T (vertex tangent through the model
//!   matrix, orthogonalised against N), B = w · cross(N, T) (w negated for
//!   mirroring models); back faces flip the perturbed normal.
//! * Metallic-roughness (glTF): roughness × G, metallic × B.
//! * Occlusion (glTF): the ambient / environment term × `1 + strength ·
//!   (R − 1)`; direct light and emission are not occluded.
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
//! lamp level · `lamp_emissive`). The optional key light goes through the
//! same direct-light BRDF as the point lights, its visibility the
//! `min` of the PCF shadow map and the analytic sphere term; the spheres'
//! ambient occlusion scales the same ambient term as the occlusion texture.

mod cluster;
mod external_texture;
mod insert;
mod light;
mod material;
pub mod math;
mod mesh;
mod renderer;
mod shadow_gpu;
#[path = "../shadows/mod.rs"]
pub mod shadows;
mod texture;
mod warmup;

pub use cluster::{
    ClusterAssignment, ClusterGrid, DEFAULT_CLUSTER_DIMS, MAX_CLUSTER_DIM, assign_lights,
};
pub use external_texture::ReflectedPanel;
pub use insert::{INSERT_RIM, InsertHotspot, insert_profile};
pub use light::{
    LIGHT_OFF_LEVEL, LampLight, LightList, PointLight, build_light_list, lamp_pool_radiance,
};
pub use material::{MaterialKind, MaterialParams};
pub use math::PbrCamera;
pub use mesh::{MeshGeometry, generate_tangents};
pub use renderer::{
    DEPTH_FORMAT, DrawItem, Environment, ExternalTarget, FrameDesc, HDR_FORMAT, HdrImage, MeshId,
    NO_PROBE, PbrRenderer, PbrStats, ReflectionBinding, model_view_proj,
};
pub use shadows::{
    KeyLight, MAX_SHADOW_SPHERES, ShadowDetail, ShadowFilter, ShadowSettings, ShadowSphere,
};
pub use texture::{
    MaterialTextureSet, MaterialTexturesId, MipLevel, TextureImage, TextureWrap, generate_mips,
};
pub use warmup::{LampBank, LampKind, LampWarmup};

/// Most dynamic lights per frame; further lights are dropped and counted.
pub const MAX_LIGHTS: usize = 128;

/// The BRDF library (functions only).
const BRDF_SOURCE: &str = include_str!("shaders/brdf.wgsl");

/// The forward shading module (the BRDF library, the reflection-source
/// include of 5.2, then the bindings and entry points `vs_main`,
/// `vs_main_uv` (the UV + tangent vertex), `fs_opaque`, `fs_ball`, `fs_blended`, and
/// the textured `vs_main_tex`, `fs_opaque_tex`, `fs_blended_tex` of #93
/// KP-013, which sample the full texture set of #94 KP-014).
pub(crate) const FORWARD_SOURCE: &str = shader_text!(concat!(
    include_str!("shaders/brdf.wgsl"),
    "\n",
    include_str!("shaders/reflection.wgsl"),
    "\n",
    include_str!("shaders/clustered.wgsl"),
    include_str!("shaders/soft_search.wgsl"),
    include_str!("shaders/forward.wgsl"),
    include_str!("shaders/browser_depth.wgsl")
));

pub(crate) const FORWARD_GL_SOURCE: &str = shader_text!(concat!(
    include_str!("shaders/brdf.wgsl"),
    "\n",
    include_str!("shaders/reflection.wgsl"),
    "\n",
    include_str!("shaders/all_lights.wgsl"),
    include_str!("shaders/soft_search_gl.wgsl"),
    include_str!("shaders/forward.wgsl"),
    include_str!("shaders/browser_depth.wgsl")
));

/// The clustered forward module for GL devices that have storage buffers
/// (native GL / GLES 3.1+): clustered light lists as in [`FORWARD_SOURCE`],
/// but the contact-hardening blocker search reads the focus map's float
/// view, because GLSL cannot load raw depth from a depth texture.
pub(crate) const FORWARD_CLUSTERED_GL_SOURCE: &str = shader_text!(concat!(
    include_str!("shaders/brdf.wgsl"),
    "\n",
    include_str!("shaders/reflection.wgsl"),
    "\n",
    include_str!("shaders/clustered.wgsl"),
    include_str!("shaders/soft_search_gl.wgsl"),
    include_str!("shaders/forward.wgsl"),
    include_str!("shaders/browser_depth.wgsl")
));

/// Whether a device on `backend` reads the focus map through its float
/// view (group 0 binding 9) for the blocker search. GL always does (its
/// shading language cannot load raw depth); so does every device without
/// two storage buffers per stage, which uses the WebGL2-shaped module.
pub fn uses_focus_texels(backend: wgpu::Backend, clustered: bool) -> bool {
    backend == wgpu::Backend::Gl || !clustered
}

/// The forward module the renderer compiles for a device on `backend`
/// with (`clustered`) or without two storage buffers per fragment stage.
/// Only non-GL devices with storage buffers get the module whose blocker
/// search loads depth directly.
pub fn forward_source_for(backend: wgpu::Backend, clustered: bool) -> &'static str {
    match (clustered, uses_focus_texels(backend, clustered)) {
        (true, false) => FORWARD_SOURCE,
        (true, true) => FORWARD_CLUSTERED_GL_SOURCE,
        (false, _) => FORWARD_GL_SOURCE,
    }
}

/// Whether a device on `backend` whose downlevel capabilities are `flags`
/// can write a fragment's sample mask (the `sample_mask` builtin as an
/// output), which the swept draws of [`PbrRenderer::set_sample_masks`]
/// use. Every backend but GL can. GL can from desktop GL 4.0 or GLES 3.2,
/// or with `OES_sample_variables`, which is exactly when wgpu reports
/// [`wgpu::DownlevelFlags::MULTISAMPLED_SHADING`]; WebGL2 (GLSL ES 3.00)
/// never can.
pub fn writes_sample_masks(backend: wgpu::Backend, flags: wgpu::DownlevelFlags) -> bool {
    backend != wgpu::Backend::Gl || flags.contains(wgpu::DownlevelFlags::MULTISAMPLED_SHADING)
}

/// Every entry point of the forward module a renderer on a device on
/// `backend` with downlevel capabilities `flags` can build a pipeline with,
/// in a fixed order: the vertex entry points, then the fragment entry
/// points of every pipeline family (browser targets included). The
/// sample-mask writers are listed only where [`writes_sample_masks`] holds,
/// so a WebGL2 device is never given them.
pub fn forward_entry_points(
    backend: wgpu::Backend,
    flags: wgpu::DownlevelFlags,
) -> Vec<&'static str> {
    let masks = writes_sample_masks(backend, flags);
    let mut out: Vec<&'static str> = renderer::VERTEX_ENTRIES.to_vec();
    for browser_depth in [false, true] {
        for textured in [false, true] {
            let e = renderer::fragment_entries(browser_depth, textured);
            let masked = (masks && !browser_depth).then_some(e.masked);
            for entry in [Some(e.opaque), Some(e.blended), e.ball, masked]
                .into_iter()
                .flatten()
            {
                if !out.contains(&entry) {
                    out.push(entry);
                }
            }
        }
    }
    out
}

/// `(name, WGSL source)` of every forward module variant the renderer can
/// select with [`forward_source_for`].
pub fn forward_variants() -> &'static [(&'static str, &'static str)] {
    static VARIANTS: [(&str, &str); 3] = [
        ("pbr_forward", FORWARD_SOURCE),
        ("pbr_forward_clustered_gl", FORWARD_CLUSTERED_GL_SOURCE),
        ("pbr_forward_gl", FORWARD_GL_SOURCE),
    ];
    &VARIANTS
}

/// `(name, WGSL source)` of every shader module, each complete on its own
/// (for naga validation and translation).
pub fn shader_sources() -> &'static [(&'static str, &'static str)] {
    static SOURCES: [(&str, &str); 4] = [
        ("pbr_brdf", BRDF_SOURCE),
        ("pbr_forward", FORWARD_SOURCE),
        ("pbr_forward_gl", FORWARD_GL_SOURCE),
        ("pbr_shadow", shadow_gpu::SHADOW_SOURCE),
    ];
    &SOURCES
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Masked (motion-blur) pipelines: every non-GL backend writes sample
    /// masks whatever its downlevel flags; GL only with sample variables
    /// (GL 4.0 / GLES 3.2 / `OES_sample_variables`), so never on WebGL2.
    #[test]
    fn sample_mask_capability_follows_backend_and_gl_sample_variables() {
        use wgpu::{Backend, DownlevelFlags};
        let full = DownlevelFlags::all();
        let webgl2 = DownlevelFlags::all() - DownlevelFlags::MULTISAMPLED_SHADING;
        for backend in [
            Backend::Vulkan,
            Backend::Metal,
            Backend::Dx12,
            Backend::BrowserWebGpu,
        ] {
            assert!(writes_sample_masks(backend, full), "{backend:?}");
            assert!(writes_sample_masks(backend, webgl2), "{backend:?}");
            assert!(
                writes_sample_masks(backend, DownlevelFlags::empty()),
                "{backend:?}"
            );
        }
        assert!(writes_sample_masks(Backend::Gl, full));
        assert!(writes_sample_masks(
            Backend::Gl,
            DownlevelFlags::MULTISAMPLED_SHADING
        ));
        assert!(!writes_sample_masks(Backend::Gl, webgl2));
        assert!(!writes_sample_masks(Backend::Gl, DownlevelFlags::empty()));
    }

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

    /// REQ-VIS-004 (#94 KP-014): the forward module validates with naga,
    /// has every entry point, and group 3 holds the five material textures
    /// (bindings 0, 2, 5, 7, 9), their samplers (1, 3, 6, 8, 10) and the
    /// uniform (4); `vs_main_tex` passes the world tangent at location 4.
    #[test]
    fn req_vis_004_forward_shader_validates_with_material_group_3() {
        use naga::valid::{Capabilities, ValidationFlags, Validator};
        let module = naga::front::wgsl::parse_str(FORWARD_SOURCE)
            .unwrap_or_else(|e| panic!("parse:\n{}", e.emit_to_string(FORWARD_SOURCE)));
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("validate:\n{}", e.emit_to_string(FORWARD_SOURCE)));
        let names: Vec<_> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for ep in [
            "vs_main",
            "vs_main_uv",
            "fs_opaque",
            "fs_ball",
            "fs_blended",
            "vs_main_tex",
            "fs_opaque_tex",
            "fs_blended_tex",
            "fs_browser_opaque",
            "fs_browser_ball",
            "fs_browser_blended",
            "fs_browser_opaque_tex",
            "fs_browser_blended_tex",
        ] {
            assert!(names.contains(&ep), "missing {ep}: {names:?}");
        }
        let mut group3: Vec<(u32, &'static str)> = module
            .global_variables
            .iter()
            .filter_map(|(_, g)| {
                let b = g.binding.as_ref()?;
                (b.group == 3).then(|| {
                    let kind = match module.types[g.ty].inner {
                        naga::TypeInner::Image { .. } => "texture",
                        naga::TypeInner::Sampler { .. } => "sampler",
                        _ => "uniform",
                    };
                    (b.binding, kind)
                })
            })
            .collect();
        group3.sort_unstable();
        assert_eq!(
            group3,
            vec![
                (0, "texture"),
                (1, "sampler"),
                (2, "texture"),
                (3, "sampler"),
                (4, "uniform"),
                (5, "texture"),
                (6, "sampler"),
                (7, "texture"),
                (8, "sampler"),
                (9, "texture"),
                (10, "sampler"),
            ]
        );
        let vs = module
            .entry_points
            .iter()
            .find(|e| e.name == "vs_main_tex")
            .unwrap();
        let out = module.types[vs.function.result.as_ref().unwrap().ty]
            .inner
            .clone();
        let naga::TypeInner::Struct { members, .. } = out else {
            panic!("vs_main_tex returns a struct");
        };
        assert!(members.iter().any(|m| {
            m.name.as_deref() == Some("world_tangent")
                && matches!(m.binding, Some(naga::Binding::Location { location: 4, .. }))
        }));
    }

    /// REQ-VIS-004 (#96 KP-016): group 0 of the forward module is the old
    /// four bindings (frame, lights, cluster ranges, cluster indices) plus
    /// the shadow uniform (4), the depth shadow map (5), the comparison
    /// sampler (6), the playfield focus map (7) and the transmittance map
    /// (8); the shadow module validates with its `vs_shadow`.
    #[test]
    fn req_vis_004_group_0_adds_the_shadow_bindings() {
        use naga::valid::{Capabilities, ValidationFlags, Validator};
        let parse = |src: &str| {
            let m = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("parse:\n{}", e.emit_to_string(src)));
            Validator::new(ValidationFlags::all(), Capabilities::empty())
                .validate(&m)
                .unwrap_or_else(|e| panic!("validate:\n{}", e.emit_to_string(src)));
            m
        };
        let module = parse(FORWARD_SOURCE);
        let mut group0: Vec<(u32, String)> = module
            .global_variables
            .iter()
            .filter_map(|(_, g)| {
                let b = g.binding.as_ref()?;
                (b.group == 0).then(|| {
                    let kind = match &module.types[g.ty].inner {
                        naga::TypeInner::Image {
                            class: naga::ImageClass::Depth { multi: false },
                            dim: naga::ImageDimension::D2,
                            arrayed: false,
                        } => "depth_2d".to_string(),
                        naga::TypeInner::Sampler { comparison } => {
                            format!("sampler(comparison={comparison})")
                        }
                        _ => format!("{:?}", g.space),
                    };
                    (
                        b.binding,
                        format!("{}: {kind}", g.name.as_deref().unwrap_or("")),
                    )
                })
            })
            .collect();
        group0.sort();
        let names: Vec<&str> = group0.iter().map(|(_, k)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "frame: Uniform",
                "lights: Uniform",
                "cluster_ranges: Storage { access: StorageAccess(LOAD) }",
                "cluster_indices: Storage { access: StorageAccess(LOAD) }",
                "shadow: Uniform",
                "shadow_map: depth_2d",
                "shadow_sampler: sampler(comparison=true)",
                "shadow_focus: depth_2d",
                "shadow_transmit: Handle",
            ]
        );
        assert_eq!(
            group0.iter().map(|(b, _)| *b).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5, 6, 7, 8]
        );
        let shadow = parse(shadow_gpu::SHADOW_SOURCE);
        let entries: Vec<&str> = shadow
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(entries, ["vs_shadow", "fs_transmit"]);
        assert!(shader_sources().iter().any(|(n, _)| *n == "pbr_shadow"));
    }

    #[test]
    fn browser_selects_one_forward_shader_for_its_device() {
        for (webgl, expected) in [(false, FORWARD_SOURCE), (true, FORWARD_GL_SOURCE)] {
            let shaders = crate::gpu::app_shaders(webgl);
            let forward: Vec<_> = shaders
                .iter()
                .filter(|(name, _)| name.starts_with("pbr_forward"))
                .map(|(name, src)| (*name, src.as_ref()))
                .collect();
            assert_eq!(forward, [("pbr_forward", expected)]);
        }
    }

    /// REQ-VIS-004: the per-stage texture / sampler counts fit the
    /// downlevel defaults; fewer are refused.
    #[test]
    fn req_vis_004_stage_limits_checked() {
        use crate::gpu::GpuError;
        let ok = wgpu::Limits::downlevel_defaults();
        assert!(renderer::check_stage_limits(&ok).is_ok());
        assert!(renderer::check_stage_limits(&wgpu::Limits::downlevel_webgl2_defaults()).is_ok());
        let few_textures = wgpu::Limits {
            max_sampled_textures_per_shader_stage: renderer::FRAGMENT_SAMPLED_TEXTURES - 1,
            ..ok.clone()
        };
        assert!(matches!(
            renderer::check_stage_limits(&few_textures),
            Err(GpuError::InvalidArgument(_))
        ));
        let few_samplers = wgpu::Limits {
            max_samplers_per_shader_stage: renderer::FRAGMENT_SAMPLERS - 1,
            ..ok
        };
        assert!(matches!(
            renderer::check_stage_limits(&few_samplers),
            Err(GpuError::InvalidArgument(_))
        ));
        // #96 KP-016: the shadow map and its comparison sampler add one
        // sampled texture and one sampler to the fragment stage; the
        // playfield focus map and the transmittance map two more textures
        // (they share the comparison sampler or are loaded unfiltered).
        assert_eq!(renderer::FRAGMENT_SAMPLED_TEXTURES, 9);
        assert_eq!(renderer::FRAGMENT_SAMPLERS, 7);
    }
}

#[cfg(all(test, feature = "gpu-tests"))]
mod nmr_gpu_tests;

#[cfg(all(test, feature = "gpu-tests"))]
mod kinds_gpu_tests;

#[cfg(all(test, feature = "gpu-tests"))]
mod shadows_off_gpu_tests;

#[cfg(all(test, feature = "gpu-tests"))]
mod shadows_gpu_tests;

#[cfg(all(test, feature = "gpu-tests"))]
mod shadows_soft_gpu_tests;

#[cfg(all(test, feature = "gpu-tests"))]
mod coat_reflection_gpu_tests;

#[cfg(all(test, feature = "gpu-tests"))]
mod swept_gpu_tests;
