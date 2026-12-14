// pbr_shadow: the depth-only pass of the key-light shadow map (#96
// KP-016, REQ-VIS-004). Group 0 binding 0 is the shadow uniform of the
// forward pass (only its leading light view-projection is declared);
// group 1 is the forward pass's per-draw uniform (only the model matrix is
// declared). `vs_shadow` reads the position of both vertex layouts (24-
// and 48-byte strides; the pipelines differ only in the stride).

struct ShadowPass {
    light_view_proj: mat4x4<f32>,
};

struct ShadowDraw {
    model: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> shadow_pass: ShadowPass;
@group(1) @binding(0) var<uniform> shadow_draw: ShadowDraw;

@vertex
fn vs_shadow(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return shadow_pass.light_view_proj * (shadow_draw.model * vec4<f32>(position, 1.0));
}
