// post_aa: post-process anti-aliasing (KP-234).
//
// Runs at scene size on the tone-mapped, display-encoded image (Rgba8Unorm
// intermediate), before any render-scale resampling. A luma edge filter in
// the manner of FXAA 3.11 (quality preset 39 search steps), on display
// values, where edge contrast is perceptual. A pixel whose local contrast
// (centre and its four neighbours) is below max(EDGE_MIN, EDGE_REL *
// brightest) is passed through exactly. Otherwise the edge orientation comes
// from second differences of the 3x3 neighbourhood, the edge is followed in
// both directions (bilinear luma taps between the pixel's row and its
// neighbour's, at most STEPS taps each way) until the luma pair changes,
// and the pixel is resampled across the edge by its distance to the nearer
// end of the span, the estimated coverage, blending the two sides in linear
// light (bilinear over the four nearest texels). There is no sub-pixel blend: a
// straight axis-aligned edge has no stairs and passes unchanged. One-pixel
// strokes and specks (print, text, wires) are not stair steps: a pixel
// brighter or darker than both its neighbours across the edge, or next to
// such a stroke (the luma two pixels away returns to its own), passes
// unchanged, so thin detail keeps its contrast. Every tap is clamped to the
// image. No temporal data, no uniforms.
//
// Entry points: vs_fullscreen (full-screen triangle with the target's UV),
// fs_post_aa (writes display values: Unorm targets), fs_post_aa_srgb
// (writes linear values, for sRGB targets that encode on write), and
// fs_bilinear / fs_bilinear_srgb: the bilinear render-scale upscale of the
// anti-aliased scene-size image to a larger target, filtered in linear
// light with clamp-to-edge (the bilinear upscaler's filter).
//
// WebGL2 (GLSL ES 3.00) compatible: fragment stage only, textureLoad and
// textureSampleLevel with fixed loop bounds, no derivatives.

@group(0) @binding(0) var src_tex: texture_2d<f32>;
// The chain's linear clamp sampler (the edge search's bilinear taps).
@group(0) @binding(2) var lin: sampler;

// Pass-through below this luma range, absolute and relative to the
// brightest tap.
const EDGE_MIN: f32 = 0.0312;
const EDGE_REL: f32 = 0.125;
// Edge-search taps each way.
const STEPS: i32 = 12;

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

// Luma of a display value.
fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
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

// Search step lengths (pixels) of quality preset 39.
fn search_step(i: i32) -> f32 {
    if (i < 5) { return 1.0; }
    if (i == 5) { return 1.5; }
    if (i < 10) { return 2.0; }
    if (i == 10) { return 4.0; }
    return 8.0;
}

// Luma of texel `p`, clamped to the image.
fn luma_at(p: vec2<i32>) -> f32 {
    return luma(texel(p));
}

// Bilinear luma at `uv` (0..1 over the image).
fn luma_uv(uv: vec2<f32>) -> f32 {
    return luma(textureSampleLevel(src_tex, lin, uv, 0.0).rgb);
}

// The anti-aliased pixel at `frag`: (display value, 0) when it passes
// through, (linear value, 1) when it is resampled across an edge.
fn post_aa(frag: vec2<f32>) -> vec4<f32> {
    let inv = 1.0 / vec2<f32>(textureDimensions(src_tex));
    let p = vec2<i32>(floor(frag));
    let centre = texel(p);
    let m = luma(centre);
    var n = luma_at(p + vec2<i32>(0, -1));
    var s = luma_at(p + vec2<i32>(0, 1));
    let e = luma_at(p + vec2<i32>(1, 0));
    let w = luma_at(p + vec2<i32>(-1, 0));
    let hi = max(max(max(n, s), max(e, w)), m);
    let lo = min(min(min(n, s), min(e, w)), m);
    if (hi - lo < max(EDGE_MIN, hi * EDGE_REL)) {
        return vec4<f32>(centre, 0.0);
    }
    let nw = luma_at(p + vec2<i32>(-1, -1));
    let ne = luma_at(p + vec2<i32>(1, -1));
    let sw = luma_at(p + vec2<i32>(-1, 1));
    let se = luma_at(p + vec2<i32>(1, 1));
    // Orientation: a horizontal edge (luma changes along y) when the
    // second differences across rows dominate.
    let edge_h = abs(nw + sw - 2.0 * w) + 2.0 * abs(n + s - 2.0 * m) + abs(ne + se - 2.0 * e);
    let edge_v = abs(nw + ne - 2.0 * n) + 2.0 * abs(w + e - 2.0 * m) + abs(sw + se - 2.0 * s);
    let horizontal = edge_h >= edge_v;
    if (!horizontal) {
        n = w;
        s = e;
    }
    var length_sign = select(inv.x, inv.y, horizontal);
    let grad_n = n - m;
    let grad_s = s - m;
    let pair_n = abs(grad_n) >= abs(grad_s);
    let gradient = max(abs(grad_n), abs(grad_s));
    if (pair_n) {
        length_sign = -length_sign;
    }
    let luma_nn = select(s, n, pair_n) + m;
    // A one-pixel stroke: M itself (both neighbours across the edge on the
    // same side of it), or the neighbour M pairs with (the luma beyond it
    // returns to M's).
    let ridge = grad_n * grad_s > 0.0 && min(abs(grad_n), abs(grad_s)) >= 0.5 * gradient;
    let across = select(vec2<i32>(1, 0), vec2<i32>(0, 1), horizontal) * select(1, -1, pair_n);
    let beyond = luma_at(p + 2 * across);
    if (ridge || abs(beyond - m) < 0.25 * gradient) {
        return vec4<f32>(centre, 0.0);
    }
    let pos_m = (vec2<f32>(p) + vec2<f32>(0.5)) * inv;
    var pos_b = pos_m;
    if (horizontal) {
        pos_b.y += 0.5 * length_sign;
    } else {
        pos_b.x += 0.5 * length_sign;
    }
    let along = select(vec2<f32>(0.0, inv.y), vec2<f32>(inv.x, 0.0), horizontal);
    var pos_n = pos_b - along * search_step(0);
    var pos_p = pos_b + along * search_step(0);
    let half_nn = 0.5 * luma_nn;
    var end_n = luma_uv(pos_n) - half_nn;
    var end_p = luma_uv(pos_p) - half_nn;
    let threshold = 0.25 * gradient;
    var done_n = abs(end_n) >= threshold;
    var done_p = abs(end_p) >= threshold;
    for (var i = 1; i < STEPS; i = i + 1) {
        if (done_n && done_p) {
            break;
        }
        if (!done_n) {
            pos_n -= along * search_step(i);
            end_n = luma_uv(pos_n) - half_nn;
            done_n = abs(end_n) >= threshold;
        }
        if (!done_p) {
            pos_p += along * search_step(i);
            end_p = luma_uv(pos_p) - half_nn;
            done_p = abs(end_p) >= threshold;
        }
    }
    let dst_n = select(pos_m.y - pos_n.y, pos_m.x - pos_n.x, horizontal);
    let dst_p = select(pos_p.y - pos_m.y, pos_p.x - pos_m.x, horizontal);
    let m_below = m - half_nn < 0.0;
    let good_n = (end_n < 0.0) != m_below;
    let good_p = (end_p < 0.0) != m_below;
    let span = dst_n + dst_p;
    let good = select(good_p, good_n, dst_n < dst_p);
    let offset = select(0.0, 0.5 - min(dst_n, dst_p) / max(span, 1e-12), good);
    var pos = pos_m;
    if (horizontal) {
        pos.y += offset * length_sign;
    } else {
        pos.x += offset * length_sign;
    }
    // Resample in linear light (the coverage blend of the two sides).
    return vec4<f32>(tap(pos * vec2<f32>(textureDimensions(src_tex))), 1.0);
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
    return vec4<f32>(srgb_encode(upscale(v.uv)), 1.0);
}

@fragment
fn fs_bilinear_srgb(v: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(upscale(v.uv), 1.0);
}
