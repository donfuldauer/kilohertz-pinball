// post_upscale: render-scale resampling of the tone-mapped image (KP-233).
//
// Every pass works on display-encoded values (after tone mapping and the
// sRGB curve), stored in Rgba8Unorm intermediates. Entry points:
//   vs_fullscreen    full-screen triangle;
//   fs_resample_mid  scene-size image -> output-size intermediate;
//   fs_resample_out  the same, written to the output format (no sharpening);
//   fs_sharpen       contrast-adaptive sharpening of the output-size
//                    intermediate, written to the output format.
// Resampling is the edge-adaptive upscaler when the output is at least the
// scene size on both axes (render scale up to 100 %), otherwise the
// bounded-tap area filter (supersampling above 100 %).
//
// WebGL2 (GLSL ES 3.00) compatible: fragment stage only, textureLoad only,
// constant-bounded straight-line code, no arrays, no derivatives.

struct Upscale {
    // Source width, height (px); source pixels per output pixel (x, y).
    src: vec4<f32>,
    // Output width, height (px); unused, unused.
    dst: vec4<f32>,
    // Sharpness (0..=1); output is an sRGB format, so decode before the
    // write (0/1); area filter instead of the upscaler (0/1); unused.
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> up: Upscale;
@group(1) @binding(0) var src_tex: texture_2d<f32>;

// Negative-lobe weight of the upscale kernel (1 = full lobe).
const LOBE: f32 = 0.5;
// Kernel stretch along an edge and compression across it at full edge
// strength (distance scales 1 / (1 + ALONG) and 1 + ACROSS).
const ALONG: f32 = 1.0;
const ACROSS: f32 = 0.45;
// Luma gradient (over two texels) where the anisotropy starts and is full.
const EDGE_LO: f32 = 0.02;
const EDGE_HI: f32 = 0.25;
// Sharpening gain at sharpness 1.
const SHARPEN_GAIN: f32 = 2.0;

@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(i & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Source texel `p`, clamped to the image.
fn texel(p: vec2<i32>) -> vec3<f32> {
    let hi = vec2<i32>(textureDimensions(src_tex)) - vec2<i32>(1);
    return textureLoad(src_tex, clamp(p, vec2<i32>(0), hi), 0).rgb;
}

fn srgb_decode(x: vec3<f32>) -> vec3<f32> {
    let c = clamp(x, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Dithered display value -> what the output format stores (an sRGB format
// encodes on write, so give it the linear value).
fn to_output(c: vec3<f32>, frag: vec2<f32>) -> vec4<f32> {
    var v = dither_display(c, frag);
    if (up.params.y > 0.5) {
        v = srgb_decode(v);
    }
    return vec4<f32>(v, 1.0);
}

// ---- edge-adaptive upscale ---------------------------------------------

// Radial kernel on squared distance `d2` (source texels): main lobe
// (1 - d2) inside 1, a negative lobe scaled by LOBE between 1 and 2, both
// under the smooth window (1 - d2 / 4)^2, zero from 2 on.
fn kernel(d2: f32) -> f32 {
    if (d2 >= 4.0) {
        return 0.0;
    }
    let win = 1.0 - 0.25 * d2;
    let base = (1.0 - d2) * win * win;
    return select(base, base * LOBE, d2 > 1.0);
}

struct Acc {
    color: vec3<f32>,
    weight: f32,
};

// The oriented frame of the kernel: unit normal (across the edge), the
// distance scale along the edge and the one across it.
struct Frame {
    n: vec2<f32>,
    along: f32,
    across: f32,
};

fn add_tap(acc: Acc, color: vec3<f32>, d: vec2<f32>, f: Frame) -> Acc {
    let t = vec2<f32>(-f.n.y, f.n.x);
    let a = dot(d, t) * f.along;
    let b = dot(d, f.n) * f.across;
    let w = kernel(a * a + b * b);
    return Acc(acc.color + w * color, acc.weight + w);
}

// Structure tensor (xx, yy, xy) of one central texel's luma gradient,
// weighted by `w`.
fn tensor(gx: f32, gy: f32, w: f32) -> vec3<f32> {
    return w * vec3<f32>(gx * gx, gy * gy, gx * gy);
}

fn edge_upscale(frag: vec2<f32>) -> vec3<f32> {
    // Source position in texel-centre units.
    let q = frag * up.src.zw - vec2<f32>(0.5);
    let base = floor(q);
    let f = q - base;
    let b = vec2<i32>(base);
    // 12 taps: the 4x4 block around q without its corners.
    //        c10 c20
    //    c01 c11 c21 c31
    //    c02 c12 c22 c32
    //        c13 c23
    let c10 = texel(b + vec2<i32>(0, -1));
    let c20 = texel(b + vec2<i32>(1, -1));
    let c01 = texel(b + vec2<i32>(-1, 0));
    let c11 = texel(b);
    let c21 = texel(b + vec2<i32>(1, 0));
    let c31 = texel(b + vec2<i32>(2, 0));
    let c02 = texel(b + vec2<i32>(-1, 1));
    let c12 = texel(b + vec2<i32>(0, 1));
    let c22 = texel(b + vec2<i32>(1, 1));
    let c32 = texel(b + vec2<i32>(2, 1));
    let c13 = texel(b + vec2<i32>(0, 2));
    let c23 = texel(b + vec2<i32>(1, 2));
    let l10 = luma(c10);
    let l20 = luma(c20);
    let l01 = luma(c01);
    let l11 = luma(c11);
    let l21 = luma(c21);
    let l31 = luma(c31);
    let l02 = luma(c02);
    let l12 = luma(c12);
    let l22 = luma(c22);
    let l32 = luma(c32);
    let l13 = luma(c13);
    let l23 = luma(c23);
    // Central-difference gradients of the four central texels, combined
    // into a bilinearly weighted structure tensor.
    var j = tensor(l21 - l01, l12 - l10, (1.0 - f.x) * (1.0 - f.y));
    j = j + tensor(l31 - l11, l22 - l20, f.x * (1.0 - f.y));
    j = j + tensor(l22 - l02, l13 - l11, (1.0 - f.x) * f.y);
    j = j + tensor(l32 - l12, l23 - l21, f.x * f.y);
    let trace = j.x + j.y;
    let diff = j.x - j.y;
    let r = sqrt(diff * diff + 4.0 * j.z * j.z);
    // Coherence 0 (isotropic or flat) .. 1 (one clear direction).
    let coherence = r / max(trace, 1e-6);
    let strength = smoothstep(EDGE_LO, EDGE_HI, sqrt(trace)) * coherence;
    // Dominant gradient direction: the angle 2θ has cosine diff / r.
    let cos2 = select(1.0, diff / r, r > 1e-8);
    let nx = sqrt(max(0.5 * (1.0 + cos2), 0.0));
    let ny = sqrt(max(0.5 * (1.0 - cos2), 0.0));
    let frame = Frame(
        vec2<f32>(nx, select(-ny, ny, j.z >= 0.0)),
        1.0 / (1.0 + ALONG * strength),
        1.0 + ACROSS * strength,
    );
    var acc = Acc(vec3<f32>(0.0), 0.0);
    acc = add_tap(acc, c10, vec2<f32>(0.0, -1.0) - f, frame);
    acc = add_tap(acc, c20, vec2<f32>(1.0, -1.0) - f, frame);
    acc = add_tap(acc, c01, vec2<f32>(-1.0, 0.0) - f, frame);
    acc = add_tap(acc, c11, -f, frame);
    acc = add_tap(acc, c21, vec2<f32>(1.0, 0.0) - f, frame);
    acc = add_tap(acc, c31, vec2<f32>(2.0, 0.0) - f, frame);
    acc = add_tap(acc, c02, vec2<f32>(-1.0, 1.0) - f, frame);
    acc = add_tap(acc, c12, vec2<f32>(0.0, 1.0) - f, frame);
    acc = add_tap(acc, c22, vec2<f32>(1.0, 1.0) - f, frame);
    acc = add_tap(acc, c32, vec2<f32>(2.0, 1.0) - f, frame);
    acc = add_tap(acc, c13, vec2<f32>(0.0, 2.0) - f, frame);
    acc = add_tap(acc, c23, vec2<f32>(1.0, 2.0) - f, frame);
    let color = acc.color / max(acc.weight, 1e-4);
    // No ringing: stay inside the range of the four nearest texels.
    let lo = min(min(c11, c21), min(c12, c22));
    let hi = max(max(c11, c21), max(c12, c22));
    return clamp(color, lo, hi);
}

// ---- supersample (area) downscale -----------------------------------------

// Overlap of the footprint [lo, hi) with texel k ([k, k + 1)).
fn overlap(lo: f32, hi: f32, k: f32) -> f32 {
    return max(min(hi, k + 1.0) - max(lo, k), 0.0);
}

fn area_row(y: i32, x0: i32, wx: vec3<f32>) -> vec3<f32> {
    return wx.x * texel(vec2<i32>(x0, y)) + wx.y * texel(vec2<i32>(x0 + 1, y))
        + wx.z * texel(vec2<i32>(x0 + 2, y));
}

// Box filter over the output pixel's footprint on the source, at most three
// texels per axis (render scales up to 200 %): every covering texel counts
// by its covered area, and the weights are normalised (a constant image
// stays constant).
fn area_downscale(frag: vec2<f32>) -> vec3<f32> {
    let pixel = floor(frag);
    let lo = pixel * up.src.zw;
    let hi = min((pixel + vec2<f32>(1.0)) * up.src.zw, up.src.xy);
    let start = floor(lo);
    let wx = vec3<f32>(
        overlap(lo.x, hi.x, start.x),
        overlap(lo.x, hi.x, start.x + 1.0),
        overlap(lo.x, hi.x, start.x + 2.0),
    );
    let wy = vec3<f32>(
        overlap(lo.y, hi.y, start.y),
        overlap(lo.y, hi.y, start.y + 1.0),
        overlap(lo.y, hi.y, start.y + 2.0),
    );
    let s = vec2<i32>(start);
    var acc = wy.x * area_row(s.y, s.x, wx);
    acc = acc + wy.y * area_row(s.y + 1, s.x, wx);
    acc = acc + wy.z * area_row(s.y + 2, s.x, wx);
    let total = (wx.x + wx.y + wx.z) * (wy.x + wy.y + wy.z);
    return acc / max(total, 1e-6);
}

fn resample(frag: vec2<f32>) -> vec3<f32> {
    if (up.params.z > 0.5) {
        return area_downscale(frag);
    }
    return edge_upscale(frag);
}

@fragment
fn fs_resample_mid(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(dither_display(resample(frag.xy), frag.xy), 1.0);
}

@fragment
fn fs_resample_out(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    return to_output(resample(frag.xy), frag.xy);
}

// ---- contrast-adaptive sharpening -------------------------------------------

// Unsharp mask against the cross mean, with a per-pixel weight limited so
// the luma stays inside the 3x3 neighbourhood's luma range (no overshoot,
// so edges are not over-sharpened), then clamped per channel to the
// neighbourhood range. Flat areas have no detail and pass unchanged.
fn sharpen(frag: vec2<f32>) -> vec3<f32> {
    let p = vec2<i32>(floor(frag));
    let a = texel(p + vec2<i32>(-1, -1));
    let n = texel(p + vec2<i32>(0, -1));
    let b = texel(p + vec2<i32>(1, -1));
    let w = texel(p + vec2<i32>(-1, 0));
    let c = texel(p);
    let e = texel(p + vec2<i32>(1, 0));
    let d = texel(p + vec2<i32>(-1, 1));
    let s = texel(p + vec2<i32>(0, 1));
    let g = texel(p + vec2<i32>(1, 1));
    let mn = min(min(min(a, n), min(b, w)), min(min(c, e), min(min(d, s), g)));
    let mx = max(max(max(a, n), max(b, w)), max(max(c, e), max(max(d, s), g)));
    let lmn = luma(mn);
    let lmx = luma(mx);
    let detail = c - 0.25 * (n + s + e + w);
    let lc = luma(c);
    let ld = luma(detail);
    var limit = 0.0;
    if (ld > 1e-6) {
        limit = max(lmx - lc, 0.0) / ld;
    } else if (ld < -1e-6) {
        limit = max(lc - lmn, 0.0) / -ld;
    }
    let k = min(clamp(up.params.x, 0.0, 1.0) * SHARPEN_GAIN, limit);
    return clamp(c + k * detail, mn, mx);
}

@fragment
fn fs_sharpen(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    return to_output(sharpen(frag.xy), frag.xy);
}
