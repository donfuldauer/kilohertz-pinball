// post_aa: post-process anti-aliasing (KP-234).
//
// Runs at scene size on the tone-mapped, display-encoded image (Rgba8Unorm
// intermediate), before any render-scale resampling. Luma-based edge
// detect on display values: a pixel whose centre-and-diagonals luma range is
// below max(EDGE_MIN, EDGE_REL * brightest) is passed through exactly.
// Elsewhere the local edge direction comes from the four diagonal lumas and
// the pixel is blended, in linear light, with bilinear taps along that
// direction (two inner and two outer taps; the wider blend is dropped when
// it leaves the neighbourhood's luma range). Every tap is clamped to the
// image. No temporal data, no uniforms.
//
// Entry points: vs_fullscreen (full-screen triangle with the target's UV),
// fs_post_aa (writes display values: Unorm targets), fs_post_aa_srgb
// (writes linear values, for sRGB targets that encode on write), and
// fs_bilinear / fs_bilinear_srgb: the bilinear render-scale upscale of the
// anti-aliased scene-size image to a larger target, filtered in linear
// light with clamp-to-edge (the bilinear upscaler's filter) and dithered.
// The anti-aliasing pass is not dithered: pixels it passes through are exact
// 8-bit codes, and the pixels it blends are edges.
//
// WebGL2 (GLSL ES 3.00) compatible: fragment stage only, textureLoad only,
// straight-line code, no arrays, no derivatives.

@group(0) @binding(0) var src_tex: texture_2d<f32>;

// Pass-through below this luma range, absolute and relative to the
// brightest tap.
const EDGE_MIN: f32 = 0.0312;
const EDGE_REL: f32 = 0.125;
// Direction normalisation and the longest blend span (pixels).
const REDUCE_MIN: f32 = 0.0078125;
const REDUCE_MUL: f32 = 0.125;
const SPAN_MAX: f32 = 8.0;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    // Target UV: (0, 0) top-left, (1, 1) bottom-right.
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> VsOut {
    let x = f32((i << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(i & 2u) * 2.0 - 1.0;
    return VsOut(vec4<f32>(x, y, 0.0, 1.0), vec2<f32>(0.5 * (x + 1.0), 0.5 * (1.0 - y)));
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn srgb_decode(x: vec3<f32>) -> vec3<f32> {
    let c = clamp(x, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn srgb_encode(x: vec3<f32>) -> vec3<f32> {
    let c = clamp(x, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// Display value of texel `p`, clamped to the image.
fn texel(p: vec2<i32>) -> vec3<f32> {
    let hi = vec2<i32>(textureDimensions(src_tex)) - vec2<i32>(1);
    return textureLoad(src_tex, clamp(p, vec2<i32>(0), hi), 0).rgb;
}

// Linear value at `q` (texel units, texel centres at +0.5), bilinear over
// the four nearest texels (clamped to the image).
fn tap(q: vec2<f32>) -> vec3<f32> {
    let s = q - vec2<f32>(0.5);
    let base = floor(s);
    let f = s - base;
    let b = vec2<i32>(base);
    let top = mix(srgb_decode(texel(b)), srgb_decode(texel(b + vec2<i32>(1, 0))), f.x);
    let bottom = mix(
        srgb_decode(texel(b + vec2<i32>(0, 1))),
        srgb_decode(texel(b + vec2<i32>(1, 1))),
        f.x,
    );
    return mix(top, bottom, f.y);
}

// The anti-aliased pixel: (display value, 0) when passed through, (linear
// value, 1) when blended.
fn post_aa(frag: vec2<f32>) -> vec4<f32> {
    let p = vec2<i32>(floor(frag));
    let m = texel(p);
    let nw = texel(p + vec2<i32>(-1, -1));
    let ne = texel(p + vec2<i32>(1, -1));
    let sw = texel(p + vec2<i32>(-1, 1));
    let se = texel(p + vec2<i32>(1, 1));
    let lm = luma(m);
    let lnw = luma(nw);
    let lne = luma(ne);
    let lsw = luma(sw);
    let lse = luma(se);
    let hi = max(lm, max(max(lnw, lne), max(lsw, lse)));
    let lo = min(lm, min(min(lnw, lne), min(lsw, lse)));
    if (hi - lo < max(EDGE_MIN, hi * EDGE_REL)) {
        return vec4<f32>(m, 0.0);
    }
    // Along the edge: perpendicular to the luma gradient.
    var dir = vec2<f32>((lsw + lse) - (lnw + lne), (lnw + lsw) - (lne + lse));
    let reduce = max((lnw + lne + lsw + lse) * 0.25 * REDUCE_MUL, REDUCE_MIN);
    let scale = 1.0 / (min(abs(dir.x), abs(dir.y)) + reduce);
    dir = clamp(dir * scale, vec2<f32>(-SPAN_MAX), vec2<f32>(SPAN_MAX));
    let c = vec2<f32>(p) + vec2<f32>(0.5);
    let a = 0.5 * (tap(c - dir * (1.0 / 6.0)) + tap(c + dir * (1.0 / 6.0)));
    let b = 0.5 * a + 0.25 * (tap(c - dir * 0.5) + tap(c + dir * 0.5));
    // The neighbourhood's linear luma range.
    let llo = luma(srgb_decode(vec3<f32>(lo)));
    let lhi = luma(srgb_decode(vec3<f32>(hi)));
    let lb = luma(b);
    return vec4<f32>(select(b, a, lb < llo || lb > lhi), 1.0);
}

@fragment
fn fs_post_aa(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let r = post_aa(frag.xy);
    return vec4<f32>(select(r.rgb, srgb_encode(r.rgb), r.w > 0.5), 1.0);
}

@fragment
fn fs_post_aa_srgb(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let r = post_aa(frag.xy);
    return vec4<f32>(select(srgb_decode(r.rgb), r.rgb, r.w > 0.5), 1.0);
}

// Linear value of the source at the target UV `uv`.
fn upscale(uv: vec2<f32>) -> vec3<f32> {
    return tap(uv * vec2<f32>(textureDimensions(src_tex)));
}

@fragment
fn fs_bilinear(v: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(dither_display(srgb_encode(upscale(v.uv)), v.pos.xy), 1.0);
}

@fragment
fn fs_bilinear_srgb(v: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(srgb_decode(dither_display(srgb_encode(upscale(v.uv)), v.pos.xy)), 1.0);
}
