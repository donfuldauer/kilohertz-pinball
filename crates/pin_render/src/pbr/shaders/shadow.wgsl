// pbr_shadow: the depth-only pass of the key-light shadow map (#96
// KP-016, REQ-VIS-004). Group 0 binding 0 is the shadow uniform of the
// forward pass (only its leading light view-projection is declared);
// group 1 is the forward pass's per-draw uniform (its leading fields).
// `vs_shadow` reads the position of both vertex layouts (24- and 48-byte
// strides; the pipelines differ only in the stride). `fs_transmit` is the
// transmittance pass of the focus map (transparent draws).

struct ShadowPass {
    light_view_proj: mat4x4<f32>,
};

struct ShadowDraw {
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
    base_color: vec4<f32>,
    emissive_metallic: vec4<f32>,
    // roughness, specular, clearcoat, clearcoat roughness.
    surface: vec4<f32>,
    // transmission, ...
    extra: vec4<f32>,
};

@group(0) @binding(0) var<uniform> shadow_pass: ShadowPass;
@group(1) @binding(0) var<uniform> shadow_draw: ShadowDraw;

@vertex
fn vs_shadow(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return shadow_pass.light_view_proj * (shadow_draw.model * vec4<f32>(position, 1.0));
}

fn unit(x: f32) -> f32 {
    return select(0.0, clamp(x, 0.0, 1.0), x == x);
}

// The transmittance pass: one face of a transparent draw passes
// transmission (1 - F0) base of the key light (multiplied into RGB); A
// keeps the light-space depth of the farthest face (Max blend).
@fragment
fn fs_transmit(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let f0 = unit(0.04 * shadow_draw.surface.y);
    let t = unit(shadow_draw.extra.x) * (1.0 - f0);
    let b = shadow_draw.base_color;
    return vec4<f32>(t * vec3<f32>(unit(b.r), unit(b.g), unit(b.b)), frag.z);
}
