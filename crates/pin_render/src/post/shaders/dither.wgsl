// dither: hides the bands of slow gradients at 8-bit quantisation (#648).
// Prepended to every post module that writes an 8-bit image.
//
// Rounds a display-encoded value to an 8-bit code after adding a
// position-only offset below 0.45 of a step: an R2 low-discrepancy sequence
// over the pixel grid (2^32 / g and 2^32 / g^2, g the plastic number; the
// product wraps). It has no time term, so a still image stays still, and it
// is the same on all channels, so it adds no colour noise. Below half a step,
// a value already on a code (black and white included) keeps its code.
// The rounding is done here because the fixed-function conversion may round
// up to 0.1 of a step off centre, which would move codes and local means; an
// exact code converts exactly.
// WebGL2 (GLSL ES 3.00) compatible: fragment stage only, no arrays.
fn dither_display(v: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    let p = vec2<u32>(frag);
    let h = p.x * 3242174889u + p.y * 2447445414u;
    let d = ((f32(h >> 24u) + 0.5) / 256.0 - 0.5) * 0.9;
    let c = clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
    return floor(c * 255.0 + vec3<f32>(0.5 + d)) / 255.0;
}

