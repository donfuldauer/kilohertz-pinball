// post: the HDR post chain (5.2). Entry points: vs_fullscreen, fs_blur
// (exposure + ball motion blur), fs_prefilter (bloom threshold), fs_down
// (6x6 binomial downsample), fs_up (binomial upsample + level blend),
// fs_composite (bloom composite, tone mapping, sRGB), fs_fxaa (post
// anti-aliasing of the encoded composite). Group 0: the frame
// uniform; group 1: the pass inputs (tex_a, tex_b, and a linear clamp
// sampler for subpixel motion; the bloom uses textureLoad).

const MAX_BLUR_BALLS: u32 = 16u;

struct BlurBall {
    // Centre (px), radius (px), view depth (m).
    center_radius: vec4<f32>,
    // Displacement over the shutter (px), visibility tag (0 for unmasked input), unused.
    disp: vec4<f32>,
};

struct Post {
    // exposure, ball count, samples, tone map (0 ACES, 1 linear).
    params: vec4<f32>,
    // bloom threshold, knee, firefly clamp, intensity.
    bloom: vec4<f32>,
    // bloom radius, encode sRGB (0/1), output HDR (0/1), bloom on (0/1).
    flags: vec4<f32>,
    // scene width and height, inverse output size when upscaling.
    image: vec4<f32>,
    // x: post anti-aliasing (1: the composite writes the display-encoded
    // colour and its luma for fs_fxaa), y: dither the 8-bit output (0/1),
    // zw unused.
    aa: vec4<f32>,
    balls: array<BlurBall, 16>,
};

@group(0) @binding(0) var<uniform> post: Post;
@group(1) @binding(0) var tex_a: texture_2d<f32>;
@group(1) @binding(1) var tex_b: texture_2d<f32>;
@group(1) @binding(2) var lin: sampler;

@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(i & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// NaN / negative -> 0, +inf -> f16 max.
fn clean(c: vec3<f32>) -> vec3<f32> {
    let z = select(c, vec3<f32>(0.0), c != c);
    return clamp(z, vec3<f32>(0.0), vec3<f32>(65504.0));
}

fn load_a(p: vec2<i32>) -> vec3<f32> {
    let dims = vec2<i32>(textureDimensions(tex_a));
    return textureLoad(tex_a, clamp(p, vec2<i32>(0), dims - vec2<i32>(1)), 0).rgb;
}

// ---- 1. exposure + motion blur ------------------------------------------

// Distance from `p` to the segment a..b.
fn segment_distance(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-12), 0.0, 1.0);
    return length(p - (a + ab * t));
}

// HDR alpha stores a positive view depth or the exact f16 tag of an
// opaque ball fragment (motion_tag in chain.rs). Unrecognised negative
// values conservatively block the trail.
fn receiver_depth(alpha: f32) -> f32 {
    let index = (-16.0 - alpha) / 0.0625;
    if (index >= 0.0 && index < f32(MAX_BLUR_BALLS)) {
        let b = post.balls[u32(index)];
        if (b.disp.z == alpha) { return b.center_radius.w; }
    }
    return alpha;
}

fn scene_at(p: vec2<f32>) -> vec4<f32> {
    let hi = vec2<i32>(textureDimensions(tex_a)) - vec2<i32>(1);
    return textureLoad(tex_a, clamp(vec2<i32>(floor(p)), vec2<i32>(0), hi), 0);
}

// The radial exit is the closest estimate of the hidden background,
// especially when crossing a printed stripe or the edge of a guide.
// If blocked, try the two exits along the direction of travel.
fn background(p: vec2<f32>, c: vec2<f32>, r: f32, dir: vec2<f32>, depth: f32) -> vec3<f32> {
    let pc = p - c;
    let d2 = dot(pc, pc);
    if (depth > 0.0 && d2 > 0.0) {
        let outside = p + max(1.5, r + 1.15 - sqrt(d2)) * normalize(pc);
        let edge = scene_at(outside);
        if (receiver_depth(edge.a) > depth) { return edge.rgb; }
    }
    if (d2 >= r * r) {
        return load_a(vec2<i32>(floor(p)));
    }
    let projection = dot(pc, dir);
    let s = sqrt(max(projection * projection - (d2 - r * r), 0.0));
    let e1 = p + dir * (-projection + s + 1.5);
    let e2 = p + dir * (-projection - s - 1.5);
    let a = scene_at(e1);
    let b = scene_at(e2);
    if (depth > 0.0) {
        // Never spread an occluder's colour onto the visible half of a
        // ball. With both exits blocked keep this fragment sharp.
        let a_blocked = receiver_depth(a.a) <= depth;
        let b_blocked = receiver_depth(b.a) <= depth;
        if (a_blocked && b_blocked) { return load_a(vec2<i32>(floor(p))); }
        if (a_blocked) { return b.rgb; }
        if (b_blocked) { return a.rgb; }
    }
    return 0.5 * (a.rgb + b.rgb);
}

// A 4x MSAA silhouette can contain both the ball and a more distant
// surface. Keeping these pixels sharp leaves a stationary outline across
// the streak. Accept a destination only between a fully visible sample of
// this ball and a demonstrably farther receiver. Return that background
// and a blend weight, or a negative weight for an ambiguous boundary.
fn mixed_rim(p: vec2<f32>, alpha: f32, ball: BlurBall) -> vec4<f32> {
    let blocked = vec4<f32>(-1.0);
    let radial = p - ball.center_radius.xy;
    let dist = length(radial);
    if (alpha <= -13.0 || alpha >= 0.0 || dist < 0.5 ||
        abs(dist - ball.center_radius.z) > 1.5) { return blocked; }
    let axis = radial / dist;
    let tag = ball.disp.z;
    let depth = ball.center_radius.w;
    let edge = scene_at(p + 1.3 * axis);
    if (edge.a <= depth || scene_at(p - 1.3 * axis).a != tag) { return blocked; }

    // alpha = coverage * tag + (1 - coverage) * receiver depth.
    // Allow for f16 rounding (half an ulp below 13 is 0.00390625).
    // Reject discontinuities in the far surface as well as near rails.
    let f = 0.25 * round(4.0 * (alpha - edge.a) / (tag - edge.a));
    if (f <= 0.0 || f >= 1.0 || alpha - 0.004 <= mix(depth, tag, f) ||
        abs(alpha - mix(edge.a, tag, f)) > 0.020) { return blocked; }

    // Tangential motion leaves coverage nearly unchanged. Resolve only
    // as the edge sweeps across the pixel along its normal.
    let travel = abs(dot(axis, ball.disp.xy));
    return vec4<f32>(edge.rgb, smoothstep(0.25, 2.5, travel));
}

// With no bloom we can tone map before magnifying a small image. Filter
// in approximately perceptual space so one hot reflection cannot whiten
// adjacent dark type or the gaps between rails. Keep linear and HDR
// output and the bloom pyramid in scene space.
fn scale_display() -> bool {
    return post.image.z > 0.0 && all(post.image.xy * post.image.zw < vec2<f32>(1.0))
        && post.flags.w < 0.5 && post.flags.z < 0.5 && post.params.w < 0.5;
}

@fragment
fn fs_blur(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let p = frag.xy;
    let exposure = post.params.x;
    let scene = textureLoad(tex_a, vec2<i32>(floor(p)), 0);
    var color = scene.rgb;
    let count = min(u32(post.params.y), MAX_BLUR_BALLS);
    let samples = max(u32(post.params.z), 1u);
    // Every ball whose swept capsule covers `p` contributes (in any order:
    // a later ball is not dropped because an earlier one matched).
    var hits: array<u32, 16>;
    var n = 0u;
    // What `p` shows while no ball is over it: the image, or, inside a
    // ball's own disc, the background behind that disc (of the ball `p` is
    // deepest in, in disc radii).
    var bg = color;
    var bg_rank = 1.0e30;
    var weight = 1.0;
    var rim_tag = 0.0;
    for (var k = 0u; k < count; k = k + 1u) {
        let ball = post.balls[k];
        let c = ball.center_radius.xy;
        let r = ball.center_radius.z;
        let d = ball.disp.xy;
        let len = length(d);
        if (len < 1e-3 || r <= 0.0) {
            continue;
        }
        // Leave room for off-axis projection and the antialiased rim.
        // Exact tags below decide which fragments can actually move.
        if (segment_distance(p, c - 0.5 * d, c + 0.5 * d) > r + 2.5) {
            continue;
        }
        let tag = ball.disp.z;
        let depth = ball.center_radius.w;
        let mixed = tag != 0.0 && scene.a != tag && receiver_depth(scene.a) <= depth;
        var ground = vec4<f32>(scene.rgb, 1.0);
        if (mixed) {
            ground = mixed_rim(p, scene.a, ball);
            if (ground.a < 0.0) { continue; }
        }
        hits[n] = k;
        n = n + 1u;
        let pc = p - c;
        let rank = dot(pc, pc) / (r * r);
        if (rank < bg_rank) {
            bg_rank = rank;
            bg = ground.rgb;
            weight = ground.a;
            rim_tag = select(0.0, tag, mixed);
            if (tag == 0.0 || scene.a == tag) {
                bg = background(p, c, r, d / len, select(0.0, ball.center_radius.w, tag != 0.0));
            }
        }
    }
    if (n > 0u) {
        var acc = vec3<f32>(0.0);
        for (var i = 0u; i < samples; i = i + 1u) {
            // At shutter time t a ball is at c + d t; p then shows the
            // static ball image at p - d t when that lies on the disc.
            let t = (f32(i) + 0.5) / f32(samples) - 0.5;
            var on_ball = false;
            var best = 1.0e30;
            var src = vec2<f32>(0.0);
            var tag = 0.0;
            for (var j = 0u; j < n; j = j + 1u) {
                let ball = post.balls[hits[j]];
                let c = ball.center_radius.xy;
                let r = ball.center_radius.z;
                // The pixel q falls in decides, by its centre (the same
                // test the rasteriser used), so the disc smears without
                // losing its rim pixels.
                let q = p - ball.disp.xy * t;
                let qp = floor(q);
                let qc = qp + vec2<f32>(0.5) - c;
                let d2 = dot(qc, qc);
                // Two balls over p at the same time: the one p is deepest
                // in wins (there is no depth here), whatever their order.
                let rank = d2 / (r * r);
                if ((ball.disp.z != 0.0 || d2 < r * r) && rank < best) {
                    // A mixed pixel may retain its own colour during
                    // the shutter. Never move that mixture elsewhere.
                    let same = rim_tag == ball.disp.z && all(qp == floor(p));
                    if (ball.disp.z != 0.0 && !same && scene_at(q).a != ball.disp.z) {
                        continue;
                    }
                    on_ball = true;
                    best = rank;
                    src = q;
                    tag = ball.disp.z;
                }
            }
            var sample_color = bg;
            if (on_ball) {
                sample_color = scene_at(src).rgb;
                if (tag != 0.0 && any(floor(src) != floor(p))) {
                    // Filter subpixel glints only inside one visible ball.
                    // At a boundary keep the checked texel.
                    let uv = src / vec2<f32>(textureDimensions(tex_a));
                    let filtered = textureSampleLevel(tex_a, lin, uv, 0.0);
                    if (filtered.a == tag) { sample_color = filtered.rgb; }
                }
            }
            acc += sample_color;
        }
        color = mix(color, acc / f32(samples), weight);
    }
    let exposed = clean(color * exposure);
    if (scale_display()) {
        return vec4<f32>(sqrt(aces_film(exposed)), 1.0);
    }
    return vec4<f32>(exposed, 1.0);
}

// ---- 2. bloom ---------------------------------------------------------------

// Same as post::bloom_prefilter on the CPU.
fn bloom_bright(rgb: vec3<f32>) -> vec3<f32> {
    let c = clean(rgb);
    let l = luminance(c);
    if (l <= 0.0) {
        return vec3<f32>(0.0);
    }
    let t = max(post.bloom.x, 0.0);
    let knee = min(max(post.bloom.y, 0.0), t);
    var soft = clamp(l - t + knee, 0.0, 2.0 * knee);
    soft = soft * soft / (4.0 * knee + 1e-5);
    let contrib = clamp(max(soft, l - t) / l, 0.0, 1.0);
    var scale = contrib;
    let fc = post.bloom.z;
    if (fc > 0.0 && l * contrib > fc) {
        scale = fc / l;
    }
    return c * scale;
}

@fragment
fn fs_prefilter(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(bloom_bright(load_a(vec2<i32>(floor(frag.xy)))), 1.0);
}

// Bloom resampling works on texel indices with explicit weights. Level
// sizes are ceil(n / 2). 1-D kernel: binomial [1 5 10 10 5 1] / 32 at
// offsets k = -2..3 around the texel pair (2i, 2i + 1); its even and odd
// taps each sum to 1/2, so with a stride of 2 every source texel feeds the
// same total, whatever the parity of the size or the position (energy
// conserving), and every output texel's weights sum to 1 (a uniform image
// stays uniform). Outside the image the levels are mirrored about their
// edges, located on each level's grid, which keeps both properties at an
// edge while the size stays even through the levels; where a level's size
// turns odd the deeper edges fall a quarter texel off the grid, and a
// pixel next to that edge has an energy error of up to ~±30 % of its
// scattered part (see DECISIONS "5.2 — fix round 1").

fn b6(k: i32) -> f32 {
    switch k {
        case -2, 3: { return 1.0 / 32.0; }
        case -1, 2: { return 5.0 / 32.0; }
        case 0, 1: { return 10.0 / 32.0; }
        default: { return 0.0; }
    }
}

// Where the image edge falls on the grid of a bloom level `n` texels wide
// along an axis whose full image size is `full` (level sizes are
// ceil(n / 2) per step): full / 2^level, in that level's texels.
fn level_edge(n: i32, full: f32) -> f32 {
    var size = i32(full);
    var edge = full;
    for (var l = 0; l < 16 && size > n; l = l + 1) {
        size = (size + 1) / 2;
        edge = edge * 0.5;
    }
    return edge;
}

// Mirror of texel index `m` into a level of `n` texels whose image edge is
// at `edge`: half-texel symmetric at 0; at the high edge about the nearest
// texel boundary or texel centre to `edge` (an odd image size puts the edge
// of the next level through the middle of its last texel; mirroring there
// keeps the half-outside texel from counting twice).
fn mirror(m0: i32, n: i32, edge: f32) -> i32 {
    var m = m0;
    if (m < 0) {
        m = -1 - m;
    }
    let p2 = i32(round(2.0 * edge));
    if ((p2 & 1) == 0) {
        let p = p2 / 2;
        if (m >= p) {
            m = 2 * p - 1 - m;
        }
    } else {
        let c = (p2 - 1) / 2;
        if (m > c) {
            m = 2 * c - m;
        }
    }
    return clamp(m, 0, n - 1);
}

// On Metal keep the common interior free of mirror arithmetic. With
// n = ceil(edge), round(2 * edge) >= 2*n - 2. Both reflection rules
// therefore leave [0, n-2] unchanged. Keep the original fractional-edge
// handling for the last texel, even when all taps are in range.
fn interior(center: vec2<i32>, size: vec2<i32>, lo: i32, hi: i32) -> bool {
    return all(center >= vec2<i32>(lo)) && all(center + vec2<i32>(hi) < size - vec2<i32>(1));
}

// Preserve each multiply-add in row-major order, including across rows.
fn down_row(acc: vec3<f32>, p: vec2<i32>, wy: f32) -> vec3<f32> {
    let w = vec3<f32>(1.0, 5.0, 10.0) * (wy / 32.0);
    var a = acc + w.x * textureLoad(tex_a, p + vec2<i32>(-2, 0), 0).rgb;
    a = a + w.y * textureLoad(tex_a, p + vec2<i32>(-1, 0), 0).rgb;
    a = a + w.z * textureLoad(tex_a, p, 0).rgb;
    a = a + w.z * textureLoad(tex_a, p + vec2<i32>(1, 0), 0).rgb;
    a = a + w.y * textureLoad(tex_a, p + vec2<i32>(2, 0), 0).rgb;
    return a + w.x * textureLoad(tex_a, p + vec2<i32>(3, 0), 0).rgb;
}

// Downsample of tex_a into a ceil(size / 2) target.
@fragment
fn fs_down(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let src = vec2<i32>(textureDimensions(tex_a));
    let i = vec2<i32>(floor(frag.xy));
    let c = 2 * i;
    if (METAL_BLOOM && interior(c, src, 2, 3)) {
        var a = down_row(vec3<f32>(0.0), c + vec2<i32>(0, -2), 1.0 / 32.0);
        a = down_row(a, c + vec2<i32>(0, -1), 5.0 / 32.0);
        a = down_row(a, c, 10.0 / 32.0);
        a = down_row(a, c + vec2<i32>(0, 1), 10.0 / 32.0);
        a = down_row(a, c + vec2<i32>(0, 2), 5.0 / 32.0);
        a = down_row(a, c + vec2<i32>(0, 3), 1.0 / 32.0);
        return vec4<f32>(a, 1.0);
    }
    let edge = vec2<f32>(level_edge(src.x, post.image.x), level_edge(src.y, post.image.y));
    var acc = vec3<f32>(0.0);
    for (var ky = -2; ky <= 3; ky = ky + 1) {
        let sy = mirror(2 * i.y + ky, src.y, edge.y);
        let wy = b6(ky);
        for (var kx = -2; kx <= 3; kx = kx + 1) {
            let sx = mirror(2 * i.x + kx, src.x, edge.x);
            acc = acc + (b6(kx) * wy) * textureLoad(tex_a, vec2<i32>(sx, sy), 0).rgb;
        }
    }
    return vec4<f32>(acc, 1.0);
}

// 2*b6(parity - 2*offset) for offsets -1, 0 and 1.
fn up_weights(p: i32) -> vec3<f32> {
    let even = vec3<f32>(5.0, 10.0, 1.0) / 16.0;
    return select(even, even.zyx, (p & 1) != 0);
}

fn up_row(acc: vec3<f32>, p: vec2<i32>, w: vec3<f32>) -> vec3<f32> {
    var a = acc + w.x * textureLoad(tex_b, p + vec2<i32>(-1, 0), 0).rgb;
    a = a + w.y * textureLoad(tex_b, p, 0).rgb;
    return a + w.z * textureLoad(tex_b, p + vec2<i32>(1, 0), 0).rgb;
}

// Upsample of tex_b (the coarser level) at fine texel `p`: per axis, the
// three coarse texels whose kernel reaches `p`, weight 2·b6 (a coarse
// texel covers two fine ones).
fn upsample_b(p: vec2<i32>) -> vec3<f32> {
    let coarse = vec2<i32>(textureDimensions(tex_b));
    let c = p >> vec2<u32>(1u);
    if (METAL_BLOOM && interior(c, coarse, 1, 1)) {
        let x = up_weights(p.x);
        let y = up_weights(p.y);
        var a = up_row(vec3<f32>(0.0), c + vec2<i32>(0, -1), x * y.x);
        a = up_row(a, c, x * y.y);
        return up_row(a, c + vec2<i32>(0, 1), x * y.z);
    }
    let fine = vec2<i32>(textureDimensions(tex_a));
    let edge = 0.5 * vec2<f32>(level_edge(fine.x, post.image.x), level_edge(fine.y, post.image.y));
    var acc = vec3<f32>(0.0);
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        let iy = (p.y >> 1u) + dy;
        let wy = 2.0 * b6(p.y - 2 * iy);
        let ry = mirror(iy, coarse.y, edge.y);
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let ix = (p.x >> 1u) + dx;
            let wx = 2.0 * b6(p.x - 2 * ix);
            let rx = mirror(ix, coarse.x, edge.x);
            acc = acc + (wx * wy) * textureLoad(tex_b, vec2<i32>(rx, ry), 0).rgb;
        }
    }
    return acc;
}

// up_i = mix(down_i, upsample(up_(i+1)), radius); tex_a = down_i (same size as
// the target), tex_b = the coarser level.
@fragment
fn fs_up(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(floor(frag.xy));
    let here = load_a(p);
    let coarse = upsample_b(p);
    return vec4<f32>(mix(here, coarse, clamp(post.flags.x, 0.0, 1.0)), 1.0);
}

// ---- 3. composite, tone mapping, encoding --------------------------------

fn aces_film(x: vec3<f32>) -> vec3<f32> {
    let v = max(x, vec3<f32>(0.0));
    return clamp((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn srgb_encode(x: vec3<f32>) -> vec3<f32> {
    let c = clamp(x, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// When the output size changes, combine bloom and scene in the same
// grid before filtering. Otherwise the halo stays at the input position.
fn scattered(p: vec2<i32>, scene: vec3<f32>) -> vec3<f32> {
    let k = clamp(post.bloom.w, 0.0, 1.0);
    return clean(scene - k * bloom_bright(scene) + k * upsample_b(p));
}

// A fixed integer hash per pixel (the same in every frame).
fn pixel_hash(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

// The display-encoded colour `e` (0..1) of pixel `p`, rounded to 8 bits:
// plus triangular noise of +-1 code per channel (the difference of two
// uniform variables), which keeps the expected rounded value equal to the
// exact one and removes the steps of dim gradients. The noise fades out
// within one code of 0 and 1, so black and white stay exact. The shader
// rounds to a whole code itself: the float-to-UNORM conversion may round
// a value just past a half code either way (some GPUs switch up to 0.06
// code late), which would bias the mean.
fn dither_output(e: vec3<f32>, p: vec2<f32>) -> vec3<f32> {
    if (post.aa.y < 0.5) {
        return e;
    }
    let q = vec2<u32>(p);
    let a = pixel_hash(q.x + pixel_hash(q.y));
    let b = pixel_hash(a ^ 0x9e3779b9u);
    let shift = vec3<u32>(0u, 10u, 20u);
    let u = (vec3<f32>((vec3<u32>(a) >> shift) & vec3<u32>(1023u)) + 0.5) / 1024.0;
    let v = (vec3<f32>((vec3<u32>(b) >> shift) & vec3<u32>(1023u)) + 0.5) / 1024.0;
    let c = clamp(e, vec3<f32>(0.0), vec3<f32>(1.0));
    let room = clamp(min(c, vec3<f32>(1.0) - c) * 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
    return floor(c * 255.0 + (u - v) * room + 0.5) / 255.0;
}

fn composite_output(c: vec3<f32>, frag: vec2<f32>) -> vec4<f32> {
    if (post.flags.z > 0.5) {
        return vec4<f32>(c, 1.0);
    }
    var mapped: vec3<f32>;
    if (post.params.w > 0.5) {
        mapped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    } else if (scale_display()) {
        mapped = c * c;
    } else {
        mapped = aces_film(c);
    }
    if (post.aa.x > 0.5) {
        // Input of fs_fxaa: filter in display space, where edge contrast
        // is perceptual, with the luma precomputed in alpha.
        let encoded = srgb_encode(mapped);
        return vec4<f32>(encoded, fxaa_luma_of(encoded));
    }
    if (post.flags.y > 0.5) {
        mapped = dither_output(srgb_encode(mapped), frag);
    }
    return vec4<f32>(mapped, 1.0);
}

// The Metal no-bloom pipeline has no reachable bloom sampling code.
@fragment
fn fs_no_bloom(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    if (post.image.z > 0.0) {
        return composite_output(textureSampleLevel(tex_a, lin, frag.xy * post.image.zw, 0.0).rgb, frag.xy);
    }
    return composite_output(load_a(vec2<i32>(floor(frag.xy))), frag.xy);
}

// tex_a = the exposed, blurred scene; tex_b = the finest bloom level.
@fragment
fn fs_composite(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(floor(frag.xy));
    var c = load_a(p);
    if (post.image.z > 0.0) {
        let uv = frag.xy * post.image.zw;
        if (post.flags.w > 0.5) {
            let q = clamp(uv * post.image.xy - vec2<f32>(0.5), vec2<f32>(0.0), post.image.xy - vec2<f32>(1.0));
            let lo = vec2<i32>(floor(q));
            let hi = vec2<i32>(ceil(q));
            let f = fract(q);
            let a = mix(scattered(lo, load_a(lo)), scattered(vec2<i32>(hi.x, lo.y), load_a(vec2<i32>(hi.x, lo.y))), f.x);
            let b = mix(scattered(vec2<i32>(lo.x, hi.y), load_a(vec2<i32>(lo.x, hi.y))), scattered(hi, load_a(hi)), f.x);
            c = mix(a, b, f.y);
        } else {
            c = textureSampleLevel(tex_a, lin, uv, 0.0).rgb;
        }
    } else if (post.flags.w > 0.5) {
        c = scattered(p, c);
    }
    return composite_output(c, frag.xy);
}

// ---- 4. post anti-aliasing ----------------------------------------------
//
// A luma edge filter in the manner of FXAA 3.11 (quality preset 39 search
// steps). tex_a holds the display-encoded composite with its luma in
// alpha (composite_output with aa.x set). A pixel whose local contrast is
// below the thresholds passes unchanged. Otherwise the edge orientation
// comes from second differences of the 3x3 neighbourhood, the edge is
// followed in both directions (bilinear taps between the pixel's row and
// its neighbour's, at most FXAA_STEPS taps each way) until the luma pair
// changes, and the pixel is resampled across the edge by its distance to
// the nearer end of the span, the estimated coverage. There is no
// sub-pixel blend: a straight edge has no stairs and passes unchanged.
// One-pixel strokes and specks (print, text, wires) are not stair steps: a pixel brighter or darker than both its
// neighbours across the edge, or next to such a stroke (the luma two
// pixels away returns to its own), passes unchanged, so thin detail keeps
// its contrast. Only textureLoad and textureSampleLevel with fixed loop
// bounds: valid on WebGPU and WebGL2.

const FXAA_EDGE_THRESHOLD: f32 = 0.125;
const FXAA_EDGE_THRESHOLD_MIN: f32 = 0.0312;
const FXAA_STEPS: i32 = 12;

fn fxaa_luma_of(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

// Search step lengths (pixels) of quality preset 39.
fn fxaa_step(i: i32) -> f32 {
    if (i < 5) { return 1.0; }
    if (i == 5) { return 1.5; }
    if (i < 10) { return 2.0; }
    if (i == 10) { return 4.0; }
    return 8.0;
}

fn fxaa_tap(p: vec2<i32>) -> f32 {
    let hi = vec2<i32>(textureDimensions(tex_a)) - vec2<i32>(1);
    return textureLoad(tex_a, clamp(p, vec2<i32>(0), hi), 0).a;
}

fn fxaa_at(uv: vec2<f32>) -> f32 {
    return textureSampleLevel(tex_a, lin, uv, 0.0).a;
}

// Encoded colour to the output: as is when the shader encodes, decoded
// to linear when the target is an sRGB format (the hardware re-encodes).
fn fxaa_output(encoded: vec3<f32>, frag: vec2<f32>) -> vec4<f32> {
    if (post.flags.y > 0.5) {
        return vec4<f32>(dither_output(encoded, frag), 1.0);
    }
    let c = clamp(encoded, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return vec4<f32>(select(hi, lo, c <= vec3<f32>(0.04045)), 1.0);
}

@fragment
fn fs_fxaa(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let inv = 1.0 / vec2<f32>(textureDimensions(tex_a));
    let p = vec2<i32>(floor(frag.xy));
    let centre = textureLoad(tex_a, p, 0);
    let m = centre.a;
    var n = fxaa_tap(p + vec2<i32>(0, -1));
    var s = fxaa_tap(p + vec2<i32>(0, 1));
    let e = fxaa_tap(p + vec2<i32>(1, 0));
    let w = fxaa_tap(p + vec2<i32>(-1, 0));
    let hi = max(max(max(n, s), max(e, w)), m);
    let lo = min(min(min(n, s), min(e, w)), m);
    let range = hi - lo;
    if (range < max(FXAA_EDGE_THRESHOLD_MIN, hi * FXAA_EDGE_THRESHOLD)) {
        return fxaa_output(centre.rgb, frag.xy);
    }
    let nw = fxaa_tap(p + vec2<i32>(-1, -1));
    let ne = fxaa_tap(p + vec2<i32>(1, -1));
    let sw = fxaa_tap(p + vec2<i32>(-1, 1));
    let se = fxaa_tap(p + vec2<i32>(1, 1));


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
    let beyond = fxaa_tap(p + 2 * across);
    if (ridge || abs(beyond - m) < 0.25 * gradient) {
        return fxaa_output(centre.rgb, frag.xy);
    }

    let pos_m = (vec2<f32>(p) + vec2<f32>(0.5)) * inv;
    var pos_b = pos_m;
    if (horizontal) {
        pos_b.y += 0.5 * length_sign;
    } else {
        pos_b.x += 0.5 * length_sign;
    }
    let along = select(vec2<f32>(0.0, inv.y), vec2<f32>(inv.x, 0.0), horizontal);
    var pos_n = pos_b - along * fxaa_step(0);
    var pos_p = pos_b + along * fxaa_step(0);
    let half_nn = 0.5 * luma_nn;
    var end_n = fxaa_at(pos_n) - half_nn;
    var end_p = fxaa_at(pos_p) - half_nn;
    let threshold = 0.25 * gradient;
    var done_n = abs(end_n) >= threshold;
    var done_p = abs(end_p) >= threshold;
    for (var i = 1; i < FXAA_STEPS; i = i + 1) {
        if (done_n && done_p) {
            break;
        }
        if (!done_n) {
            pos_n -= along * fxaa_step(i);
            end_n = fxaa_at(pos_n) - half_nn;
            done_n = abs(end_n) >= threshold;
        }
        if (!done_p) {
            pos_p += along * fxaa_step(i);
            end_p = fxaa_at(pos_p) - half_nn;
            done_p = abs(end_p) >= threshold;
        }
    }
    let dst_n = select(pos_m.y - pos_n.y, pos_m.x - pos_n.x, horizontal);
    let dst_p = select(pos_p.y - pos_m.y, pos_p.x - pos_m.x, horizontal);
    let m_below = m - half_nn < 0.0;
    let good_n = (end_n < 0.0) != m_below;
    let good_p = (end_p < 0.0) != m_below;
    let span = dst_n + dst_p;
    let nearer_n = dst_n < dst_p;
    let good = select(good_p, good_n, nearer_n);
    let offset = select(0.0, 0.5 - min(dst_n, dst_p) / max(span, 1e-12), good);
    let shift = offset;
    var pos = pos_m;
    if (horizontal) {
        pos.y += shift * length_sign;
    } else {
        pos.x += shift * length_sign;
    }
    return fxaa_output(textureSampleLevel(tex_a, lin, pos, 0.0).rgb, frag.xy);
}
