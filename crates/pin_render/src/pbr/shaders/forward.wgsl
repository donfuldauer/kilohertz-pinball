// pbr_forward: clustered forward shading (vertex + opaque and blended
// fragment entry points). Concatenated after pbr_brdf and pbr_reflection.
//
// Frames: world = table frame (z up, metres); view space right-handed,
// camera looking down -Z. Output: linear HDR radiance (Rgba16Float target),
// clamped to MAX_RADIANCE; blended materials output premultiplied colour.

const MAX_LIGHTS: u32 = 128u;
const MAX_RADIANCE: f32 = 60000.0;

struct Frame {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    // w enables cabinet lighting.
    env_sky: vec4<f32>,
    env_horizon: vec4<f32>,
    env_ground: vec4<f32>,
    // GI tint: rgb, intensity.
    gi: vec4<f32>,
    // Tiles x, tiles y, depth slices, light count.
    cluster_dims: vec4<u32>,
    // near, far, slice scale (slices / ln(far / near)), unused.
    cluster_params: vec4<f32>,
    // width, height, 1 / width, 1 / height (pixels).
    screen: vec4<f32>,
};

struct Light {
    // xyz position (world), w range.
    position_range: vec4<f32>,
    // rgb colour, w intensity.
    color_intensity: vec4<f32>,
};

struct Lights {
    items: array<Light, 128>,
};

struct Draw {
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
    base_color: vec4<f32>,
    // rgb emissive, w metallic.
    emissive_metallic: vec4<f32>,
    // roughness, specular, clearcoat, clearcoat roughness.
    surface: vec4<f32>,
    // transmission, subsurface, gi_emissive, lamp_emissive.
    extra: vec4<f32>,
    // x: lamp emission level (0..1); y: reflection probe (0 = placeholder
    // environment, k + 1 = probe layer k, 5.2); z: motion coverage enabled; w: ball tag.
    emission: vec4<f32>,
    // x: registered ball sphere, y: polar mark variance, z: sample mask of
    // a swept copy (0: every sample), w: reserved.
    sphere: vec4<f32>,
    // Lit-insert hotspot: world centre xyz, radius w (InsertHotspot).
    insert: vec4<f32>,
    // x: hotspot gain (0 = uniform lamp emission), yzw unused.
    insert_gain: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> lights: Lights;
// Shadows (#96 KP-016, REQ-VIS-004): the room key light (a directional
// light through the same BRDF as the point lights), its orthographic
// shadow map with box PCF, and the analytic ball contact shadows. Mirrors
// pin_render::pbr::shadows (the CPU reference) term for term.
const MAX_SHADOW_SPHERES: u32 = 16u;
const CONTACT_FADE_START: f32 = 2.0;
const CONTACT_CUTOFF: f32 = 4.0;
const CONTACT_PENUMBRA_SLOPE: f32 = 0.5;
const CONTACT_MIN_PENUMBRA: f32 = 0.1;
const MAX_RECEIVER_SLOPE: f32 = 4.0;
// Point-light ball shadows: the bulb is a sphere of this radius (metres);
// at most POINT_SHADOW_SPHERES balls within POINT_SHADOW_REACH of a
// receiver are tested per light, fading out from POINT_SHADOW_FADE_START.
const POINT_SHADOW_BULB_RADIUS: f32 = 0.005;
const POINT_SHADOW_SPHERES: u32 = 4u;
const POINT_SHADOW_FADE_START: f32 = 0.09;
const POINT_SHADOW_REACH: f32 = 0.15;
// Bits of shadow.flags.x.
const SHADOW_KEY_LIGHT: u32 = 1u;
const SHADOW_MAP: u32 = 2u;
const SHADOW_CONTACT: u32 = 4u;
// Playfield detail (pin_render::pbr::shadows::soft): the focus map,
// contact hardening on it, the transmittance map.
const SHADOW_FOCUS: u32 = 8u;
const SHADOW_SOFT: u32 = 16u;
const SHADOW_TRANSMIT: u32 = 32u;
// Glossy coats reflect the balls (the contact spheres).
const SHADOW_REFLECT: u32 = 64u;
// Normal-incidence reflectance of a steel ball (linear RGB).
const BALL_F0: vec3<f32> = vec3<f32>(0.530, 0.513, 0.494);
const MAX_PENUMBRA_TEXELS: f32 = 24.0;
const TRANSMIT_BIAS: f32 = 0.003;
const POOL_SOURCE_RADIUS: f32 = 0.012;

struct ShadowUniform {
    // World -> light clip (x, y in -1..1 over the footprint, depth 0..1).
    light_view_proj: mat4x4<f32>,
    // xyz: unit direction toward the key light.
    key_dir: vec4<f32>,
    // rgb: key-light radiance (colour x irradiance).
    key_radiance: vec4<f32>,
    // Light-space axes (world, unit): right, up, forward (travel).
    // Their w components hold the key centre in world space.
    right: vec4<f32>,
    up: vec4<f32>,
    forward: vec4<f32>,
    // x: depth bias, y: normal bias (metres), z: contact strength,
    // w: map texel edge (metres).
    params: vec4<f32>,
    // x: clip depth per metre, y: texel edge in uv, z: PCF kernel radius.
    map: vec4<f32>,
    // x: SHADOW_* bits (0 = shadows and key light off); w: sphere count.
    flags: vec4<u32>,
    // xyz: ball centre, w: radius (metres).
    spheres: array<vec4<f32>, 16>,
    // World -> focus map clip (same depth row as light_view_proj).
    focus_view_proj: mat4x4<f32>,
    // x: texel edge (m), y: texel edge in uv, z: light size (tan of its
    // angular radius), w: blocker search radius (m).
    focus: vec4<f32>,
    // xy: the focus box's clip-depth slab (outside: the room map).
    focus_depth: vec4<f32>,
};

@group(0) @binding(4) var<uniform> shadow: ShadowUniform;
@group(0) @binding(5) var shadow_map: texture_depth_2d;
@group(0) @binding(6) var shadow_sampler: sampler_comparison;
@group(0) @binding(7) var shadow_focus: texture_depth_2d;
// RGB: product of the transmissive faces; A: depth of the farthest one.
@group(0) @binding(8) var shadow_transmit: texture_2d<f32>;
@group(1) @binding(0) var<uniform> draw: Draw;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) view_depth: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    let world = draw.model * vec4<f32>(in.position, 1.0);
    let view = frame.view * world;
    out.clip = frame.proj * view;
    out.world_pos = world.xyz;
    out.world_normal = (draw.normal_matrix * vec4<f32>(in.normal, 0.0)).xyz;
    out.view_depth = -view.z;
    return out;
}

// UV0 + tangent vertex (#92 KP-012; 48-byte stride, locations 0..3): the
// tangent is xyz plus the handedness w (bitangent = w * cross(n, t)). The
// shading does not read uv or tangent yet, so this entry point computes
// exactly what vs_main computes (meshes render the same in either layout).
struct VsInUv {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
};

@vertex
fn vs_main_uv(in: VsInUv) -> VsOut {
    var out: VsOut;
    let world = draw.model * vec4<f32>(in.position, 1.0);
    let view = frame.view * world;
    out.clip = frame.proj * view;
    out.world_pos = world.xyz;
    out.world_normal = (draw.normal_matrix * vec4<f32>(in.normal, 0.0)).xyz;
    out.view_depth = -view.z;
    return out;
}

// Placeholder environment (5.2 replaces it with probes): a sky above, a
// horizon band and a ground below, in world z-up.
fn env_radiance(dir: vec3<f32>) -> vec3<f32> {
    let z = clamp(dir.z, -1.0, 1.0);
    let up = smoothstep(0.0, 0.6, z);
    let down = smoothstep(0.0, 0.6, -z);
    return frame.env_horizon.rgb * (1.0 - up - down) + frame.env_sky.rgb * up + frame.env_ground.rgb * down;
}

// Mirror radiance towards `dir`: the draw's reflection probe when it has
// one (5.2), else the placeholder environment.
fn mirror_radiance(dir: vec3<f32>) -> vec3<f32> {
    let slot = draw.emission.y;
    if (slot >= 0.5) {
        let last = max(textureNumLayers(probe_atlas), 1u) - 1u;
        return probe_radiance(dir, min(u32(slot - 0.5), last));
    }
    return env_radiance(dir);
}

// Cosine-weighted average of env_radiance around `n` (approximation: the
// lower-hemisphere average facing down, the upper one facing up).
fn env_irradiance(n: vec3<f32>) -> vec3<f32> {
    let t = clamp(n.z * 0.5 + 0.5, 0.0, 1.0);
    let lower = mix(frame.env_ground.rgb, frame.env_horizon.rgb, 0.5);
    let upper = mix(frame.env_horizon.rgb, frame.env_sky.rgb, 0.5);
    return mix(lower, upper, t);
}

// A smooth band between inner and outer radii has area inner+outer.
// Convolving the two edges independently preserves that integral even
// when a leaning rail subtends a fraction of a pixel. The derivative of
// smoothstep over width w has variance w²/20. Add the pixel's
// variance (slope²/12) before converting back to width.
fn reflected_band(d: f32, inner: f32, outer: f32, slope2: f32) -> f32 {
    let half_band = 0.5 * (outer + inner);
    let width = outer - inner;
    let soft = 0.5 * sqrt(width * width + (20.0 / 12.0) * slope2);
    return smoothstep(-soft, soft, d + half_band) - smoothstep(-soft, soft, d - half_band);
}

// Overhead strips, a dark ceiling and the seam below the side panels.
fn cabinet_reflection(dir: vec3<f32>, roughness: f32, env: vec3<f32>, slope2: vec2<f32>) -> vec3<f32> {
    let wide = 0.05 + 0.18 * roughness;
    let stripe = (reflected_band(dir.x - 0.56, 0.02, wide, slope2.x)
                + reflected_band(dir.x + 0.56, 0.02, wide, slope2.x))
               * smoothstep(0.04, 0.26, dir.z);
    let trim = reflected_band(dir.z + 0.19, 0.015, wide, slope2.y);
    let band = reflected_band(dir.z - 0.33, 0.0, 0.08 + wide, slope2.y);
    let tint = mix(vec3<f32>(1.0, 0.64, 0.31), vec3<f32>(0.26, 0.65, 1.0),
                   smoothstep(-0.36, 0.36, dir.x));
    return env * (0.24 + 1.5 * band) + (stripe * 5.0 + trim * 2.5) * tint;
}

// A polished sphere reflects 4 pi steradians over its projected disc.
// At radius r pixels a pixel therefore covers about 4/r² steradians.
// Integrate on the screen before octahedral mapping. A footprint can
// cross the atlas fold, where filtering linearly in UV would sample
// an entirely different part of the room.
fn sphere_environment(dir: vec3<f32>, pixel: f32, normal: vec3<f32>, view: vec3<f32>) -> vec3<f32> {
    let dx = dpdx(dir);
    let dy = dpdy(dir);
    if (pixel == 0.0) {
        return mirror_radiance(dir);
    }
    if (draw.emission.y >= 0.5) {
        let slot = min(u32(draw.emission.y - 0.5), max(textureNumLayers(probe_atlas), 1u) - 1u);
        let side = f32(textureDimensions(probe_atlas, 0).x);
        // A texel averages 4 pi / side². Cap the grid on small balls
        // and taper to one sample as the probe is magnified.
        let n = clamp(ceil(side * pixel / sqrt(PI)), 1.0, 8.0);
        // Project the pixel on the unit disc perpendicular to the eye
        // ray. Reconstruct the sphere at each sample. A linear change of
        // reflection direction leaves gaps even at the pole of a small
        // sphere and folds over at the rim.
        let basis = transpose(frame.view);
        let right = basis[0].xyz;
        let up = basis[1].xyz;
        let x = (right - dot(right, view) * view) * pixel;
        let y = (up - dot(up, view) * view) * pixel;
        let disk = normal - dot(normal, view) * view;
        var sum = vec3<f32>(0.0);
        var count = 0.0;
        for (var i = 0; i < i32(n); i++) {
            for (var j = 0; j < i32(n); j++) {
                let uv = vec2<f32>(f32(i), f32(j)) + 0.5;
                let rel = uv / n - 0.5;
                // Rotate the grid so each axis gets n² distinct phases.
                let offset = rel + vec2<f32>(rel.y, -rel.x) / n;
                let pt = disk + x * offset.x + y * offset.y;
                // The normal is pt + sqrt(z2) * view. Discard samples
                // outside the disc. Clamping them to its edge would
                // repeat a single ray from behind the ball.
                let z2 = 1.0 - dot(pt, pt);
                if (z2 > 0.0) {
                    sum += probe_radiance((2.0 * z2 - 1.0) * view + (2.0 * sqrt(z2)) * pt, slot);
                    count += 1.0;
                }
            }
        }
        if (count == 0.0) { return probe_radiance(dir, slot); }
        return sum / count;
    }
    // The low tier has no probe. Convolve both edges of the room's
    // bright strips with the reflected footprint, as for the key.
    let blur = max(vec2<f32>(0.05), sqrt(dx.xz * dx.xz + dy.xz * dy.xz) * 0.94);
    let u = vec2<f32>(abs(dir.x) - 0.56, dir.z + 0.19);
    let lines = smoothstep(-blur, blur, u + 0.045) - smoothstep(-blur, blur, u - 0.045);
    let stripe = lines.x * smoothstep(0.04, 0.26, dir.z);
    let tint = mix(vec3<f32>(1.0, 0.64, 0.31), vec3<f32>(0.26, 0.65, 1.0),
                   smoothstep(-0.36, 0.36, dir.x));
    let band = 1.0 - smoothstep(0.0, 0.21, abs(dir.z - 0.33));
    // Downward rays see the lit playfield. Approximate its diffuse
    // bounce when the reflection capture is unavailable. Keep the
    // specular strips independent of this soft fill.
    let room = env_radiance(dir) * (0.24 + 0.76 * band);
    let table = mix(room, env_irradiance(dir), smoothstep(0.3, 0.8, -dir.z));
    return table + (stripe + lines.y * 0.5) * tint * 1.25;
}

// The room as a polished steel ball reflects it when no probe is bound:
// the low tier's model of sphere_environment at a fixed edge blur.
fn room_in_ball(dir: vec3<f32>, blur: f32) -> vec3<f32> {
    let b = vec2<f32>(blur);
    let u = vec2<f32>(abs(dir.x) - 0.56, dir.z + 0.19);
    let lines = smoothstep(-b, b, u + 0.045) - smoothstep(-b, b, u - 0.045);
    let stripe = lines.x * smoothstep(0.04, 0.26, dir.z);
    let tint = mix(vec3<f32>(1.0, 0.64, 0.31), vec3<f32>(0.26, 0.65, 1.0),
                   smoothstep(-0.36, 0.36, dir.x));
    let band = 1.0 - smoothstep(0.0, 0.21, abs(dir.z - 0.33));
    let room = env_radiance(dir) * (0.24 + 0.76 * band);
    let table = mix(room, env_irradiance(dir), smoothstep(0.3, 0.8, -dir.z));
    return table + (stripe + lines.y * 0.5) * tint * 1.25;
}

// The nearest ball a mirror ray from `p` along unit `ray` meets: rgb the
// radiance the steel sends back along the ray, a its coverage. The rim is
// spread over the ray's footprint there: the pixel's angle `pixel` times
// the length of the folded path from the eye (`eye` + the distance along
// the ray), plus `spread` (the coat lobe's angular radius) times the
// distance along the ray, so a reflection neither aliases nor crawls.
fn balls_in_mirror(p: vec3<f32>, ray: vec3<f32>, eye: f32, pixel: f32, spread: f32) -> vec4<f32> {
    var seen = vec4<f32>(0.0);
    var nearest = 3.4e38;
    let count = min(shadow.flags.w, MAX_SHADOW_SPHERES);
    for (var k = 0u; k < count; k = k + 1u) {
        let sph = shadow.spheres[k];
        let r = sph.w;
        let oc = sph.xyz - p;
        let t = dot(oc, ray);
        if (r <= 0.0 || t <= 0.0 || t >= nearest) {
            continue;
        }
        let d = sqrt(max(dot(oc, oc) - t * t, 0.0));
        let width = max(pixel * (eye + t) + spread * t, 1e-6);
        let cover = 1.0 - smoothstep(-width, width, d - r);
        if (cover <= 0.0) {
            continue;
        }
        // The point the ray meets, or past the rim the rim point nearest
        // to the ray.
        let inside = sqrt(max(r * r - d * d, 0.0));
        let to_rim = p + ray * t - sph.xyz;
        var ns = (p + ray * (t - inside) - sph.xyz) / r;
        if (d >= r) {
            ns = to_rim / max(length(to_rim), 1e-9);
        }
        let cos_i = clamp(-dot(ray, ns), 0.0, 1.0);
        let f = BALL_F0 + (vec3<f32>(1.0) - BALL_F0) * pow(1.0 - cos_i, 5.0);
        seen = vec4<f32>(f * room_in_ball(reflect(ray, ns), 0.05 + spread), cover);
        nearest = t;
    }
    return seen;
}

// Cluster of a fragment (pixel position, view depth); same formulas as
// ClusterGrid::cluster_of on the CPU.
fn cluster_index(frag_xy: vec2<f32>, depth: f32) -> u32 {
    let dims = frame.cluster_dims;
    let fx = frag_xy.x * frame.screen.z * f32(dims.x);
    let fy = (1.0 - frag_xy.y * frame.screen.w) * f32(dims.y);
    let tx = min(u32(max(fx, 0.0)), dims.x - 1u);
    let ty = min(u32(max(fy, 0.0)), dims.y - 1u);
    let near = frame.cluster_params.x;
    let s = log(max(depth, near) / near) * frame.cluster_params.z;
    let tz = min(u32(max(s, 0.0)), dims.z - 1u);
    return tx + dims.x * (ty + dims.y * tz);
}

// The BRDF inputs of one fragment, shared by every direct light.
struct SurfaceBrdf {
    n: vec3<f32>,
    v: vec3<f32>,
    n_o_v: f32,
    f0: vec3<f32>,
    f90: f32,
    f_view: vec3<f32>,
    fc_view: f32,
    diffuse: vec3<f32>,
    alpha: f32,
    cc_alpha: f32,
    clearcoat: f32,
    wrap: f32,
    steel: bool,
};

// Polished iron has a shallow dip just before grazing. The sixth-order
// Lazanyi-Schlick term is fitted to Fe with projected-disc weighting,
// preserving both Fresnel endpoints. See docs/FIDELITY.md.
fn surface_fresnel(f0: vec3<f32>, f90: f32, cosine: f32, steel: bool) -> vec3<f32> {
    let f = f_schlick(f0, f90, cosine);
    if (!steel) { return f; }
    let u = 1.0 - cosine;
    let correction = vec3<f32>(3.054, 2.974, 2.511) * (cosine * u * pow5(u));
    return max(vec3<f32>(0.0), f - correction);
}

// Reflected radiance per unit incident radiance from unit direction `l`
// (toward the light): Cook-Torrance + wrapped Lambert under a clear coat.
// Every direct light (the clustered point lights and the key light) goes
// through this one function.
fn direct_lobe(s: SurfaceBrdf, l: vec3<f32>) -> vec3<f32> {
    let n_o_l_signed = dot(s.n, l);
    let n_o_l = clamp(n_o_l_signed, 0.0, 1.0);
    let hv = l + s.v;
    let h = hv / max(length(hv), 1e-6);
    let n_o_h = clamp(dot(s.n, h), 0.0, 1.0);
    let v_o_h = clamp(dot(s.v, h), 0.0, 1.0);

    let f = surface_fresnel(s.f0, s.f90, v_o_h, s.steel);
    let spec = f * (d_ggx(n_o_h, s.alpha) * v_smith_ggx(s.n_o_v, n_o_l, s.alpha) * n_o_l);
    let diff = (vec3<f32>(1.0) - s.f_view) * s.diffuse * (wrapped_n_o_l(n_o_l_signed, s.wrap) / PI);
    var lobe = diff + spec;
    let fc = f_schlick_scalar(0.04, 1.0, v_o_h) * s.clearcoat;
    let spec_c = d_ggx(n_o_h, s.cc_alpha) * v_smith_ggx(s.n_o_v, n_o_l, s.cc_alpha) * fc * n_o_l;
    lobe = lobe * (1.0 - s.fc_view) + vec3<f32>(spec_c);
    return lobe;
}

// The cabinet key is a luminous panel. A point-source GGX lobe on polished
// steel is much smaller than a pixel, so a rolling ball can go from grey to
// a single saturated pixel and back. Use an equal-area projection around
// the light and filter both edges of the panel by a pixel on the sphere. The
// integral stays constant as the two edges of a narrow reflection overlap.
fn panel_reflection(dir: vec3<f32>, footprint: f32) -> f32 {
    // Build the basis from the light, including unshadowed probe views
    // where no shadow map (and hence no light-space basis) is bound.
    let key = shadow.key_dir.xyz;
    let axis = select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 1.0, 0.0), abs(key.z) > 0.99);
    let right = normalize(cross(axis, key));
    let up = cross(key, right);
    let facing = dot(dir, key);
    let p = vec2<f32>(dot(dir, right), dot(dir, up)) * sqrt(2.0 / (1.0 + max(facing, 0.0)));
    let half_size = vec2<f32>(0.36, 0.135);
    let edge = vec2<f32>(footprint);
    let window = smoothstep(-edge, edge, p + half_size)
        - smoothstep(-edge, edge, p - half_size);
    return select(0.0, window.x * window.y / (4.0 * half_size.x * half_size.y), facing > 0.0);
}

// Relative lamp emission at the rim of a lit insert (INSERT_RIM on the CPU).
const INSERT_RIM: f32 = 0.35;

// Radial profile of a lit insert, 1 at the centre and INSERT_RIM at the
// rim (insert_profile on the CPU).
fn insert_profile(rho: f32) -> f32 {
    let u = 1.0 - clamp(rho * rho, 0.0, 1.0);
    return INSERT_RIM + (1.0 - INSERT_RIM) * u * u;
}

// The lamp-emission scale of a hotspot draw at `p`; its area mean over the
// insert is 1, so the insert emits as much light as a uniform one.
fn insert_scale(p: vec3<f32>) -> f32 {
    let gain = draw.insert_gain.x;
    if (!(gain > 0.0) || !(draw.insert.w > 0.0)) {
        return 1.0;
    }
    return gain * insert_profile(length(p - draw.insert.xyz) / draw.insert.w);
}

// The fade of the contact terms with distance `x` from a sphere of
// radius `r` (1 up to CONTACT_FADE_START r, 0 from CONTACT_CUTOFF r).
fn contact_window(x: f32, r: f32) -> f32 {
    return 1.0 - smoothstep(CONTACT_FADE_START * r, CONTACT_CUTOFF * r, x);
}

// Key-light occlusion (0..1) of receiver `p` (unit normal `n`) by the
// sphere `sph` (xyz centre, w radius); `l` points toward the light. No
// occlusion when the sphere is not between p and the light (t <= 0) or
// its centre is behind the receiver's tangent plane (its own surface,
// surfaces above it); a penumbra of width max(0.5 t, 0.1 r) outside the
// silhouette.
fn sphere_key_occlusion(p: vec3<f32>, n: vec3<f32>, l: vec3<f32>, sph: vec4<f32>) -> f32 {
    let r = sph.w;
    let pc = sph.xyz - p;
    let d2 = dot(pc, pc);
    let t = dot(pc, l);
    if (!(t > 0.0) || !(dot(n, pc) > 0.0)) {
        return 0.0;
    }
    let s = sqrt(max(d2 - t * t, 0.0));
    let w = max(CONTACT_PENUMBRA_SLOPE * t, CONTACT_MIN_PENUMBRA * r);
    return (1.0 - smoothstep(r, r + w, s)) * contact_window(t, r);
}

// Reach of a ball's point-light shadow at receiver `p` (normal `n`): 1
// within POINT_SHADOW_FADE_START of the centre, 0 from POINT_SHADOW_REACH
// on, and 0 when the centre is behind the receiver's tangent plane.
fn point_shadow_reach(p: vec3<f32>, n: vec3<f32>, sph: vec4<f32>) -> f32 {
    let pc = sph.xyz - p;
    if (!(dot(n, pc) > 0.0)) {
        return 0.0;
    }
    return 1.0 - smoothstep(POINT_SHADOW_FADE_START, POINT_SHADOW_REACH, length(pc));
}

// Fraction (0..1) of a spherical bulb at `light` hidden from receiver `p`
// by the sphere `sph`: both are discs on the receiver's sky, the bulb of
// angular radius b = atan(bulb radius / distance), the ball of angular
// radius s = asin(r / distance), their centres an angle a apart. Fully
// apart (a >= s + b): 0. Concentric: the covered fraction min(1, s²/b²)
// (1 in the umbra of a ball larger than the bulb). Between |s - b| and
// s + b the overlap falls off as a smoothstep: the penumbra. Times the
// reach fade. No shadow when the ball is not between the receiver and
// the light, or the receiver is inside the ball.
fn sphere_point_occlusion(p: vec3<f32>, n: vec3<f32>, light: vec3<f32>, sph: vec4<f32>) -> f32 {
    let r = sph.w;
    let pc = sph.xyz - p;
    let pl = light - p;
    let dl = length(pl);
    let dc2 = dot(pc, pc);
    if (!(dl > 1e-6) || !(dc2 > r * r)) {
        return 0.0;
    }
    let t = dot(pc, pl) / dl;
    if (!(t > 0.0) || !(t < dl)) {
        return 0.0;
    }
    let dc = sqrt(dc2);
    let apart = atan2(sqrt(max(dc2 - t * t, 0.0)), t);
    let ball = asin(min(r / dc, 1.0));
    let bulb = atan(POINT_SHADOW_BULB_RADIUS / dl);
    let cover = min(1.0, (ball * ball) / (bulb * bulb));
    let overlap = 1.0 - smoothstep(abs(ball - bulb), ball + bulb, apart);
    return cover * overlap * point_shadow_reach(p, n, sph);
}

// The same for a glowing source of radius `source` (a lamp's pool).
fn sphere_area_occlusion(p: vec3<f32>, n: vec3<f32>, light: vec3<f32>, sph: vec4<f32>, source: f32) -> f32 {
    let r = sph.w;
    let pc = sph.xyz - p;
    let pl = light - p;
    let dl = length(pl);
    let dc2 = dot(pc, pc);
    if (!(dl > 1e-6) || !(dc2 > r * r)) {
        return 0.0;
    }
    let t = dot(pc, pl) / dl;
    if (!(t > 0.0) || !(t < dl)) {
        return 0.0;
    }
    let dc = sqrt(dc2);
    let apart = atan2(sqrt(max(dc2 - t * t, 0.0)), t);
    let ball = asin(min(r / dc, 1.0));
    let bulb = atan(source / dl);
    let cover = min(1.0, (ball * ball) / (bulb * bulb));
    let overlap = 1.0 - smoothstep(abs(ball - bulb), ball + bulb, apart);
    return cover * overlap * point_shadow_reach(p, n, sph);
}

// Sphere ambient occlusion (0..1): (r^2 / d^2) max(n . dir_to_centre, 0),
// faded by contact_window(d).
fn sphere_ambient_occlusion(p: vec3<f32>, n: vec3<f32>, sph: vec4<f32>) -> f32 {
    let r = sph.w;
    let pc = sph.xyz - p;
    let d2 = dot(pc, pc);
    if (!(d2 > 1e-12)) {
        return 0.0;
    }
    let d = sqrt(d2);
    let cosine = max(dot(n, pc) / d, 0.0);
    return clamp((r * r / d2) * cosine * contact_window(d, r), 0.0, 1.0);
}

// The light-space grid turned by 23 degrees (no steps along edges).
fn turn(o: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(0.9205 * o.x - 0.3907 * o.y, 0.3907 * o.x + 0.9205 * o.y);
}

// Focus-map visibility of `p` (receiver slopes `g`, normal . forward
// `nd`), or -1 outside the map. Soft: the nearest blocker gives the
// penumbra half width light size x depth difference (contact
// hardening), clamped to 1..MAX_PENUMBRA_TEXELS texels; otherwise the
// room map's box kernel. (2k + 1)^2 comparison taps either way.
fn focus_visibility(p: vec3<f32>, g: vec2<f32>, nd: f32) -> f32 {
    let c = shadow.focus_view_proj * vec4<f32>(p, 1.0);
    let uv = vec2<f32>(0.5 + 0.5 * c.x, 0.5 - 0.5 * c.y);
    let texel = shadow.focus.x;
    let scale = shadow.map.x;
    let base = c.z + (shadow.params.y * nd - shadow.params.x - (abs(g.x) + abs(g.y)) * texel) * scale;
    let soft = (shadow.flags.x & SHADOW_SOFT) != 0u;
    let k = max(i32(shadow.map.z), select(0, 1, soft));
    let search = min(shadow.focus.w / max(texel, 1e-9), MAX_PENUMBRA_TEXELS);
    let reach = (select(f32(k), max(search, f32(k)), soft) + 1.0) * shadow.focus.y;
    if (any(abs(uv - vec2<f32>(0.5)) > vec2<f32>(0.5 - reach)) || !in_focus_slab(c.z)) {
        return -1.0;
    }
    var step = 1.0;
    if (soft) {
        let b = blocker_search(uv, base, g, texel, scale, k, search);
        step = clamp(shadow.focus.z * b / max(texel, 1e-9), 1.0, MAX_PENUMBRA_TEXELS) / f32(k);
    }
    var sum = 0.0;
    for (var j = -k; j <= k; j = j + 1) {
        for (var i = -k; i <= k; i = i + 1) {
            var o = vec2<f32>(f32(i), f32(j)) * step;
            if (soft) {
                o = turn(o);
            }
            let ref_depth = base + (g.x * o.x - g.y * o.y) * texel * scale;
            sum += textureSampleCompareLevel(shadow_focus, shadow_sampler, uv + o * shadow.focus.y, ref_depth);
        }
    }
    let side = f32(2 * k + 1);
    return sum / (side * side);
}

fn in_focus_slab(z: f32) -> bool {
    return z >= shadow.focus_depth.x && z <= shadow.focus_depth.y;
}

// Key light let through by the transmissive casters in front of `p`
// (bilinear over four texels; a texel tints only when p lies more than
// TRANSMIT_BIAS behind its farthest transmissive face). Transmissive
// receivers (the sheets themselves) are never tinted.
fn key_transmittance(p: vec3<f32>) -> vec3<f32> {
    let c = shadow.focus_view_proj * vec4<f32>(p, 1.0);
    let uv = vec2<f32>(0.5 + 0.5 * c.x, 0.5 - 0.5 * c.y);
    if (any(abs(uv - vec2<f32>(0.5)) > vec2<f32>(0.5)) || !in_focus_slab(c.z) || draw.extra.x > 0.5) {
        return vec3<f32>(1.0);
    }
    let size = vec2<f32>(textureDimensions(shadow_transmit));
    let x = uv * size - 0.5;
    let i0 = floor(x);
    let f = x - i0;
    let z = c.z - TRANSMIT_BIAS * shadow.map.x;
    let a = transmit_tap(i0, size, z);
    let b = transmit_tap(i0 + vec2<f32>(1.0, 0.0), size, z);
    let d = transmit_tap(i0 + vec2<f32>(0.0, 1.0), size, z);
    let e = transmit_tap(i0 + vec2<f32>(1.0, 1.0), size, z);
    return mix(mix(a, b, f.x), mix(d, e, f.x), f.y);
}

fn transmit_tap(t: vec2<f32>, size: vec2<f32>, z: f32) -> vec3<f32> {
    let q = textureLoad(shadow_transmit, vec2<i32>(clamp(t, vec2<f32>(0.0), size - 1.0)), 0);
    return select(vec3<f32>(1.0), clamp(q.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), z > q.a);
}

// Shadow-map visibility (0..1) of receiver `p` with unit geometric normal
// `n`: box PCF of (2k + 1)^2 bilinear comparison taps at texel steps. Each
// tap compares the receiver plane's own depth at that tap (receiver-plane
// depth bias, slopes clamped to MAX_RECEIVER_SLOPE) minus the depth bias,
// the normal offset's component along the light and one texel of slope
// for the bilinear footprint. Taps outside the map or its depth range are
// lit; nothing outside the map is read. Return direct visibility and
// the broader receiver footprint for cabinet fill, respectively.
fn shadow_map_visibility(p: vec3<f32>, n: vec3<f32>) -> vec2<f32> {
    let clip = shadow.light_view_proj * vec4<f32>(p, 1.0);
    let uv = vec2<f32>(0.5 + 0.5 * clip.x, 0.5 - 0.5 * clip.y);
    let ns = dot(n, shadow.right.xyz);
    let nu = dot(n, shadow.up.xyz);
    let nd = dot(n, shadow.forward.xyz);
    let nd_safe = select(select(1e-6, -1e-6, nd < 0.0), nd, abs(nd) >= 1e-6);
    let g = clamp(
        vec2<f32>(-ns / nd_safe, -nu / nd_safe),
        vec2<f32>(-MAX_RECEIVER_SLOPE),
        vec2<f32>(MAX_RECEIVER_SLOPE),
    );
    let texel = shadow.params.w;
    let scale = shadow.map.x;
    let margin = (abs(g.x) + abs(g.y)) * texel;
    let base = clip.z + (shadow.params.y * nd - shadow.params.x - margin) * scale;
    let k = i32(shadow.map.z);
    let step_uv = shadow.map.y;
    // The body is far above the room floor, producing a much wider
    // penumbra there than on the playfield. Spread the existing taps,
    // rotating the kernel to avoid steps along the edges of the case.
    let floor = frame.env_sky.w > 0.5 && p.z < 0.001 && n.z > 0.95;
    var direct = -1.0;
    if ((shadow.flags.x & SHADOW_FOCUS) != 0u) {
        direct = focus_visibility(p, g, nd);
    }
    if (direct < 0.0) {
    var sum = 0.0;
    for (var j = -k; j <= k; j = j + 1) {
        for (var i = -k; i <= k; i = i + 1) {
            var o = vec2<f32>(f32(i), f32(j));
            if (floor) {
                o = vec2<f32>(o.x - 0.43 * o.y, o.y + 0.43 * o.x) * (0.095 / max(f32(k) * texel, 1e-6));
            }
            let tuv = uv + o * step_uv;
            // Light-space metres: +i along right, +j along -up (v down).
            let ref_depth = base + (g.x * o.x - g.y * o.y) * texel * scale;
            var v = 1.0;
            let inside = all(tuv >= vec2<f32>(0.0)) && all(tuv <= vec2<f32>(1.0)) && ref_depth >= 0.0 && ref_depth <= 1.0;
            if (inside) {
                v = textureSampleCompareLevel(shadow_map, shadow_sampler, tuv, ref_depth);
            }
            sum = sum + v;
        }
    }
    let side = f32(2 * k + 1);
    direct = sum / (side * side);
    }
    // The floor receives the direct projected shadow only. The cabinet
    // deck starts at 0.80 m, well above the legs.
    if (frame.env_sky.w < 0.5 || p.z < 0.45 || n.z < 0.72 || draw.extra.x > 0.5) {
        return vec2<f32>(direct, 1.0);
    }

    // Estimate blocked side light on upward-facing receivers. The opaque
    // geometry in the key depth map already includes the moving mechanisms.
    // Gather a soft 16 mm footprint around their feet, displaced towards
    // the projection of the casing. Apply the same receiver-plane bias
    // as PCF to keep sloped playfields from darkening themselves.
    var fill = direct * 3.0;
    var axis = vec2<f32>(1.0, 0.0);
    let offset = vec2<f32>(dot(n, shadow.right.xyz), -dot(n, shadow.up.xyz)) * 0.021;
    for (var i = 0; i < 8; i++) {
        let o = (offset + axis * select(0.008, 0.016, i % 2 == 0)) / max(texel, 1e-6);
        let tuv = uv + o * step_uv;
        let ref_depth = base + (g.x * o.x - g.y * o.y) * texel * scale;
        var vis = 1.0;
        if (all(tuv >= vec2<f32>(0.0)) && all(tuv <= vec2<f32>(1.0)) && ref_depth >= 0.0 && ref_depth <= 1.0) {
            vis = textureSampleCompareLevel(shadow_map, shadow_sampler, tuv, ref_depth);
        }
        fill += vis;
        axis = vec2<f32>(axis.x - axis.y, axis.x + axis.y) * 0.70710678;
    }
    return vec2<f32>(direct, fill / 11.0);
}

struct Shaded {
    color: vec3<f32>,
    // Coverage for blended output (1 for opaque materials).
    alpha: f32,
};

fn shade(in: VsOut, front: bool, ball: vec2<f32>) -> Shaded {
    let n_geo = geometric_normal(in.world_normal);
    return shade_surface(
        in,
        front,
        ball,
        max(draw.base_color.rgb, vec3<f32>(0.0)),
        max(draw.emissive_metallic.rgb, vec3<f32>(0.0)),
        draw.emissive_metallic.w,
        draw.surface.x,
        n_geo,
        n_geo,
        1.0,
        vec4<f32>(0.0),
    );
}

// The unit interpolated normal (+z when degenerate), before any back-face
// flip.
fn geometric_normal(world_normal: vec3<f32>) -> vec3<f32> {
    let n_len = length(world_normal);
    return select(vec3<f32>(0.0, 0.0, 1.0), world_normal / n_len, n_len > 1e-8);
}

// The shading of one fragment with the surface's linear base colour
// (`base`, >= 0: diffuse, F0 of metals, lamp emission) and constant
// emitted radiance (`emissive`, >= 0) given: untextured draws pass the
// draw's own values (shade), textured draws multiply / add their texture
// samples first (#93 KP-013). `metallic_in` and `roughness_in` are
// clamped here (the draw's values, or the draw's values times the
// metallic-roughness texture, #94 KP-014); `n_front` is the unit shading
// normal of the front face (the geometric normal, or the normal-mapped
// one), flipped here for back faces; `n_geo_front` is the unit geometric
// normal of the front face (the shadow receiver normal, #96 KP-016);
// `occlusion` (0..1) scales the
// ambient / environment term only (diffuse irradiance, specular and
// clear-coat environment), never direct light or emission.
fn shade_surface(
    in: VsOut,
    front: bool,
    ball: vec2<f32>,
    base: vec3<f32>,
    emissive: vec3<f32>,
    metallic_in: f32,
    roughness_in: f32,
    n_front: vec3<f32>,
    n_geo_front: vec3<f32>,
    occlusion: f32,
    panel: vec4<f32>,
) -> Shaded {
    var n = n_front;
    var n_geo = n_geo_front;
    if (!front) {
        n = -n;
        n_geo = -n_geo;
    }
    let to_eye = frame.camera_pos.xyz - in.world_pos;
    let v = to_eye / max(length(to_eye), 1e-8);
    let n_o_v = clamp(dot(n, v), 1e-4, 1.0);

    let metallic = clamp(metallic_in, 0.0, 1.0);
    let roughness = clamp(roughness_in, MIN_ROUGHNESS, 1.0);
    let specular = max(draw.surface.y, 0.0);
    let clearcoat = clamp(draw.surface.z, 0.0, 1.0);
    let cc_roughness = clamp(draw.surface.w, MIN_ROUGHNESS, 1.0);
    // Integrate narrow reflections over the range of surface normals
    // seen by a pixel. The variance of a linear slope across one
    // pixel is slope²/12. Add twice that variance to the GGX lobe
    // width squared. Limit the contribution of discontinuities at
    // silhouettes. Keep the analytic sphere filter independent.
    var alpha = roughness * roughness;
    var cc_alpha = cc_roughness * cc_roughness;
    if (frame.env_sky.w > 0.5 && ball.x == 0.0) {
        let dx = dpdx(n);
        let dy = dpdy(n);
        let variance = min(0.35, (dot(dx, dx) + dot(dy, dy)) / 6.0);
        alpha = min(1.0, sqrt(alpha * alpha + variance));
        cc_alpha = min(1.0, sqrt(cc_alpha * cc_alpha + variance));
    }
    let transmission = clamp(draw.extra.x, 0.0, 1.0);
    let wrap = clamp(draw.extra.y, 0.0, 1.0);

    let f0 = mix(vec3<f32>(min(0.04 * specular, 1.0)), base, metallic);
    let f90 = f90_of(f0);
    let diffuse = base * (1.0 - metallic) * (1.0 - transmission);
    // Energy split by the view angle (5.1 review N2): the diffuse and the
    // base layer under the coat are scaled by what the specular / coat
    // Fresnel lets through at n.v (not v.h, which let the grazing albedo
    // exceed 1).
    let cabinet = frame.env_sky.w > 0.5;
    let steel = cabinet && ball.x > 0.0 && metallic > 0.9 && roughness < 0.3;
    let f_view = surface_fresnel(f0, f90, n_o_v, steel);
    let fc_view = f_schlick_scalar(0.04, 1.0, n_o_v) * clearcoat;

    var brdf: SurfaceBrdf;
    brdf.n = n;
    brdf.v = v;
    brdf.n_o_v = n_o_v;
    brdf.f0 = f0;
    brdf.f90 = f90;
    brdf.f_view = f_view;
    brdf.fc_view = fc_view;
    brdf.diffuse = diffuse;
    brdf.alpha = alpha;
    brdf.cc_alpha = cc_alpha;
    brdf.clearcoat = clearcoat;
    brdf.wrap = wrap;
    brdf.steel = steel;

    let refl = reflect(-v, n);
    var footprint = 0.0;
    if (steel) {
        let radius = length(in.world_pos - draw.model[3].xyz);
        let proj = abs(frame.proj[1].y);
        footprint = min(0.45, 2.0 * max(0.0, in.view_depth) * frame.screen.w / max(1e-6, proj * radius));
        // Side softboxes also have finite angular width. Filter the direct
        // specular lobe without blurring the ball's captured surroundings.
        brdf.alpha = max(alpha, 0.065 + 0.4 * footprint);
    }
    var color = vec3<f32>(0.0);
    // The ball contact terms (#96 KP-016), gathered before the point
    // lights: each light combines them with its own ball shadow.
    let shadow_bits = shadow.flags.x;
    let key_on = (shadow_bits & SHADOW_KEY_LIGHT) != 0u;
    let contact_on = (shadow_bits & SHADOW_CONTACT) != 0u;
    let strength = select(0.0, clamp(shadow.params.z, 0.0, 1.0), contact_on);
    var key_occ = 0.0;
    var amb_occ = 0.0;
    var near: array<vec4<f32>, 4>;
    var near_count = 0u;
    if (contact_on) {
        let count = min(shadow.flags.w, MAX_SHADOW_SPHERES);
        for (var k = 0u; k < count; k = k + 1u) {
            let sph = shadow.spheres[k];
            if (key_on) {
                key_occ = max(key_occ, sphere_key_occlusion(in.world_pos, n_geo, shadow.key_dir.xyz, sph));
            }
            amb_occ = amb_occ + sphere_ambient_occlusion(in.world_pos, n_geo, sph);
            if (near_count < POINT_SHADOW_SPHERES && point_shadow_reach(in.world_pos, n_geo, sph) > 0.0) {
                near[near_count] = sph;
                near_count = near_count + 1u;
            }
        }
    }
    // The room's broad fill and the cluster of playfield bulbs see less
    // of the receiver next to a ball (the projected solid angle). In the
    // cabinet the strip lights' bounce off the adjacent field is lost on
    // both legs (visible²); the indirect fill weighs the tight crevice
    // more (visible³). Each point light is also shadowed explicitly, so
    // its direct light keeps only the bounce legs (visible² in the
    // cabinet, visible elsewhere) and takes the darker of that and its
    // own shadow: it is never darkened twice. Strength bounds the total.
    let visible = 1.0 - clamp(amb_occ, 0.0, 1.0);
    var local = visible;
    var direct_local = visible;
    var ambient_vis = visible * visible * visible;
    if (cabinet) {
        let fill = visible * visible;
        local *= fill;
        direct_local = fill;
        ambient_vis *= fill;
    }
    let iso = mix(1.0, local, strength);
    let iso_direct = mix(1.0, direct_local, strength);
    let range = light_range(in.clip.xy, in.view_depth);
    let count = min(range.y, MAX_LIGHTS);
    for (var k = 0u; k < count; k = k + 1u) {
        let li = light_index(range.x + k);
        if (li >= min(frame.cluster_dims.w, MAX_LIGHTS)) {
            continue;
        }
        let light = lights.items[li];
        let to_l = light.position_range.xyz - in.world_pos;
        let d2 = dot(to_l, to_l);
        let d = sqrt(d2);
        let r = light.position_range.w;
        if (d >= r || d < 1e-6) {
            continue;
        }
        let l = to_l / d;
        let ratio = d / r;
        let w = clamp(1.0 - ratio * ratio * ratio * ratio, 0.0, 1.0);
        let radiance = light.color_intensity.rgb * (light.color_intensity.w * w * w / max(d2, 1e-4));
        var occ = 0.0;
        for (var j = 0u; j < POINT_SHADOW_SPHERES; j = j + 1u) {
            if (j >= near_count) {
                break;
            }
            occ = max(occ, sphere_point_occlusion(in.world_pos, n_geo, light.position_range.xyz, near[j]));
        }
        let vis = min(iso_direct, 1.0 - strength * occ);
        color = color + direct_lobe(brdf, l) * radiance * vis;
        // A small bulb is surrounded by a translucent diffuser. Unlike
        // the bare point source, this also illuminates a surface at grazing
        // incidence. Integrate over a finite footprint with a soft edge.
        // The glass transmits the field below, so do not light it twice.
        if (cabinet && r <= 0.65 && d < 0.145 && transmission < 0.5) {
            let edge = 1.0 - smoothstep(0.045, 0.145, d);
            let fade = 0.0016 / (0.0016 + d2);
            let scatter = light.color_intensity.rgb * (light.color_intensity.w * 145.0 * edge * w * w);
            let exposure = 0.13 + 0.87 * smoothstep(-0.55, 0.30, dot(n, l));
            // A ball between the receiver and the glow shadows the pool.
            var pool = 0.0;
            for (var j = 0u; j < near_count; j = j + 1u) {
                pool = max(pool, sphere_area_occlusion(in.world_pos, n_geo, light.position_range.xyz, near[j], POOL_SOURCE_RADIUS));
            }
            let pool_vis = min(iso, 1.0 - strength * pool);
            color += scatter * (fade * fade * exposure * pool_vis) * (vec3<f32>(0.46) + diffuse * 2.2);
        }
    }

    // The key light and the contact shadows (#96 KP-016): one flag test
    // when shadows and the key light are off.
    var contact_ambient = 1.0;
    if (shadow_bits != 0u) {
        let p = in.world_pos;
        let l = shadow.key_dir.xyz;
        var map_vis = 1.0;
        if (key_on && (shadow_bits & SHADOW_MAP) != 0u) {
            let visibility = shadow_map_visibility(p, n_geo);
            map_vis = visibility.x;
            color *= mix(0.45, 1.0, visibility.y);
            contact_ambient = mix(0.28, 1.0, visibility.y);
        }
        var key_vis = 1.0;
        if (contact_on) {
            key_vis = 1.0 - strength * key_occ;
            if (cabinet) {
                // For the key, bound the penumbra instead of multiplying
                // overlapping shadow terms.
                key_vis = min(key_vis, mix(1.0, visible * visible, strength));
            }
            contact_ambient *= mix(1.0, ambient_vis, strength);
        }
        if (key_on) {
            // Map and analytic visibility combine with min, not a product.
            let vis = min(map_vis, key_vis);
            var response = direct_lobe(brdf, l);
            if (steel) {
                response = f_view * panel_reflection(refl, footprint * 1.44 + 2.0 * alpha + 0.02);
            }
            if (cabinet) {
                // Most of the pool from the overhead key falls on the
                // game. More distant room surfaces see weaker direct
                // illumination. Their own sconces and toe lights stay local.
                let centre = vec3<f32>(shadow.right.w, shadow.up.w, shadow.forward.w);
                let cone = 1.0 - smoothstep(0.55, 2.1, length(p.xy - centre.xy));
                let height = 1.0 - smoothstep(0.15, 0.8, centre.z - p.z);
                response *= 0.12 + 0.88 * height * cone;
            }
            var key_rad = max(shadow.key_radiance.rgb, vec3<f32>(0.0)) * vis;
            if ((shadow_bits & SHADOW_TRANSMIT) != 0u) {
                key_rad *= key_transmittance(p);
            }
            color = color + response * key_rad;
        }
    }

    // Ambient from the placeholder environment.
    let f_amb = select(f_schlick_roughness(f0, f90, n_o_v, roughness), f_view, steel);
    var mirrored: vec3<f32>;
    if (cabinet && ball.x > 0.0) {
        mirrored = sphere_environment(refl, footprint, n, v);
    } else {
        mirrored = mirror_radiance(refl);
    }
    // A glossy coat mirrors the balls above it: the ray the coat reflects
    // towards the eye meets a ball instead of the room. A draw with its
    // own reflection map (a traced clear coat) already sees them there.
    if ((shadow_bits & SHADOW_REFLECT) != 0u && ball.x == 0.0 && clearcoat > 0.0
        && draw.emission.y < 0.5) {
        let pixel = 2.0 * frame.screen.w / max(abs(frame.proj[1].y), 1e-6);
        let seen = balls_in_mirror(in.world_pos, refl, length(to_eye), pixel, 2.0 * cc_alpha);
        mirrored = mix(mirrored, seen.rgb, seen.a);
    }
    let sx = dpdx(in.world_normal);
    let sy = dpdy(in.world_normal);
    // Differentiate the interpolated normal before normalising and
    // reflecting. A finite difference of reflected rays on a two-pixel
    // wire can miss the entire sweep between them.
    let inv_scale = 1.0 / max(0.00001, length(in.world_normal));
    let nx = (sx - dot(sx, n) * n) * inv_scale;
    let ny = (sy - dot(sy, n) * n) * inv_scale;
    var spec_env = mix(mirrored, env_irradiance(refl), roughness);
    if (cabinet && !steel && metallic > 0.3 && draw.emission.y == 0.0) {
        let rx = 2.0 * (dot(n, v) * nx + dot(nx, v) * n).xz;
        let ry = 2.0 * (dot(n, v) * ny + dot(ny, v) * n).xz;
        spec_env = mix(spec_env, cabinet_reflection(refl, roughness, spec_env, rx * rx + ry * ry),
                       metallic * (1.0 - sqrt(alpha)));
    }
    // Only replace the incident environment ray. The glass still uses
    // its ordinary Fresnel response, transmission and direct lighting.
    spec_env = mix(spec_env, panel.rgb, panel.a);
    var ambient = diffuse * env_irradiance(n) * (vec3<f32>(1.0) - f_amb) + spec_env * f_amb;
    let fc_amb = f_schlick_scalar(0.04, 1.0, n_o_v) * clearcoat;
    let cc_env = mix(mirrored, env_irradiance(refl), cc_roughness);
    ambient = ambient * (1.0 - fc_amb) + cc_env * fc_amb;
    var occ = occlusion;
    if (shadow_bits != 0u) {
        // The contact ambient term scales what the occlusion texture
        // scales (the ambient / environment light).
        occ = occlusion * contact_ambient;
    }
    color = color + ambient * occ;

    // Emission: constant, GI-tint driven (UV), lamp driven (inserts).
    let gi = max(frame.gi.rgb, vec3<f32>(0.0)) * max(frame.gi.w, 0.0);
    color = color + emissive;
    var fluorescence = max(draw.extra.z, 0.0);
    if (ball.x > 0.0) {
        // In a unit sphere the half-chord along the view ray is N.V.
        // Integrating a fluorescent core fading as (1 - radius²)
        // along that chord gives (N.V)³ relative to the centre.
        fluorescence *= n_o_v * n_o_v * n_o_v;
    }
    color = color + gi * fluorescence;
    color = color + base * (max(draw.extra.w, 0.0) * clamp(draw.emission.x, 0.0, 1.0) * insert_scale(in.world_pos));

    // Two dark spin marks. h is half the squared chord to the nearer
    // pole. Approximate the projected pixel with the mean of its two
    // tangent-plane variances (box variance = width² / 12). As the mark
    // broadens, scale its peak to keep the integrated attenuation fixed.
    if (ball.y > 0.0) {
        let axis = draw.model[1].xyz / max(1e-8, length(draw.model[1].xyz));
        let pixel = (dot(nx, nx) + dot(ny, ny)) / 24.0;
        let core = ball.y;
        let variance = core + pixel;
        let h = max(0.0, 1.0 - abs(dot(n, axis)));
        color *= 1.0 - 0.91 * (core / variance) * exp(-h / variance);
    }

    // Inside a capture cup approximate the available light and its
    // reflection with one exposed-area factor each. Once the equator
    // passes the lip, fade into the actual lining. Only the front
    // surface contributes to the premultiplied result.
    var cover = 1.0;
    if (ball.x > 0.0 && draw.base_color.a < 1.0) {
        let u = clamp(draw.base_color.a, 0.0, 1.0);
        cover = smoothstep(0.0, 0.5, u) * select(0.0, 1.0, front);
        color *= u * u * cover;
    }

    // NaN and overflow guard (the HDR target is 16-bit float).
    color = select(color, vec3<f32>(0.0), color != color);
    color = clamp(color, vec3<f32>(0.0), vec3<f32>(MAX_RADIANCE));

    let f_avg = (f_amb.x + f_amb.y + f_amb.z) / 3.0;
    var out: Shaded;
    out.color = color;
    out.alpha = cover * clamp(1.0 - transmission * (1.0 - f_avg), 0.0, 1.0);
    return out;
}

// In a motion frame, only fragments which passed the scene depth test
// publish a ball tag. Positive values are opaque occluder depths in metres.
fn scene_alpha(depth: f32) -> f32 {
    let coverage = select(depth, draw.emission.w, draw.emission.w < 0.0);
    return select(1.0, coverage, draw.emission.z > 0.0);
}

// A constant zero lets the compiler remove the ball's reflection filter,
// conductor fit and spin marks from the bulk of the table. Both opaque
// paths keep identical depth and motion encoding.
fn opaque(in: VsOut, front: bool, ball: vec2<f32>) -> vec4<f32> {
    let s = shade(in, front, ball);
    return vec4<f32>(s.color, scene_alpha(in.view_depth));
}

@fragment
fn fs_opaque(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return opaque(in, front, vec2<f32>(0.0));
}

@fragment
fn fs_ball(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return opaque(in, front, draw.sphere.xy);
}

// An opaque draw covering only the samples of its mask (draw.sphere.z,
// PbrRenderer::set_sample_masks): one instant of a part swept over the
// exposure.
struct MaskedOut {
    @location(0) color: vec4<f32>,
    @builtin(sample_mask) mask: u32,
};

@fragment
fn fs_opaque_masked(in: VsOut, @builtin(front_facing) front: bool) -> MaskedOut {
    var out: MaskedOut;
    out.color = opaque(in, front, vec2<f32>(0.0));
    out.mask = u32(draw.sphere.z);
    return out;
}

// Premultiplied output: blend with src One, dst OneMinusSrcAlpha.
@fragment
fn fs_blended(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade(in, front, draw.sphere.xy);
    return vec4<f32>(s.color, s.alpha);
}

// Material textures (group 3; #93 KP-013, #94 KP-014). Colour data:
// base colour and emissive, each an sRGB texture (Rgba8UnormSrgb view:
// samples are linear RGB). Non-colour data (Rgba8Unorm, values sampled
// as stored): a tangent-space normal map, a glTF metallic-roughness
// texture (G = roughness, B = metallic) and an occlusion texture
// (R = occlusion, 1 = unoccluded). Every texture has a full mip chain and
// a trilinear sampler. Only the *_tex entry points read group 3.
struct Panel {
    plane: vec4<f32>,
    u: vec4<f32>,
    v: vec4<f32>,
};

struct MaterialTex {
    // x: emissive scale; y: normal scale; z: occlusion strength; w: mirror.
    scale: vec4<f32>,
    artwork: Panel,
    score: Panel,
};

@group(3) @binding(0) var base_color_tex: texture_2d<f32>;
@group(3) @binding(1) var base_color_sampler: sampler;
@group(3) @binding(2) var emissive_tex: texture_2d<f32>;
@group(3) @binding(3) var emissive_sampler: sampler;
@group(3) @binding(4) var<uniform> material_tex: MaterialTex;
@group(3) @binding(5) var normal_tex: texture_2d<f32>;
@group(3) @binding(6) var normal_sampler: sampler;
@group(3) @binding(7) var metallic_roughness_tex: texture_2d<f32>;
@group(3) @binding(8) var metallic_roughness_sampler: sampler;
@group(3) @binding(9) var occlusion_tex: texture_2d<f32>;
@group(3) @binding(10) var occlusion_sampler: sampler;

// VsOut plus UV0 (glTF convention: (0, 0) = top-left of the image) and
// the world tangent (xyz = the vertex tangent through the model matrix,
// w = handedness, negated for mirroring models so that w * cross(n, t)
// stays the direction of increasing v in world space).
struct VsOutTex {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) view_depth: f32,
    @location(3) uv: vec2<f32>,
    @location(4) world_tangent: vec4<f32>,
};

@vertex
fn vs_main_tex(in: VsInUv) -> VsOutTex {
    var out: VsOutTex;
    let world = draw.model * vec4<f32>(in.position, 1.0);
    let view = frame.view * world;
    out.clip = frame.proj * view;
    out.world_pos = world.xyz;
    out.world_normal = (draw.normal_matrix * vec4<f32>(in.normal, 0.0)).xyz;
    out.view_depth = -view.z;
    out.uv = in.uv;
    let m = mat3x3<f32>(draw.model[0].xyz, draw.model[1].xyz, draw.model[2].xyz);
    let det = dot(m[0], cross(m[1], m[2]));
    let w = select(1.0, -1.0, in.tangent.w < 0.0) * select(1.0, -1.0, det < 0.0);
    out.world_tangent = vec4<f32>(m * in.tangent.xyz, w);
    return out;
}

// Tangent-space normal of a normal-map sample `c` (values 0..1 of bytes):
// byte 128 decodes to exactly 0 and 255 to exactly 1, so the identity
// texel (128, 128, 255) is exactly (0, 0, 1). x, y are scaled by
// `normal_scale` (glTF); the result is unit length ((0, 0, 1) when the
// decoded vector is degenerate). Offsets within 1/64 of a byte step of
// 128 snap to 0, so filtering of a constant identity map cannot leave a
// rounding residue.
fn decode_normal(c: vec3<f32>, normal_scale: f32) -> vec3<f32> {
    var d = c.xy * 255.0 - vec2<f32>(128.0);
    d = select(d, vec2<f32>(0.0), abs(d) < vec2<f32>(1.0 / 64.0));
    let xy = clamp(d / 127.0, vec2<f32>(-1.0), vec2<f32>(1.0)) * normal_scale;
    let z = clamp((c.z * 255.0 - 128.0) / 127.0, 0.0, 1.0);
    // Avoid squaring components above sqrt(f32::MAX) in length().
    let largest = max(abs(xy.x), abs(xy.y));
    let v = vec3<f32>(xy, z) / select(1.0, largest, largest > 1e18);
    let len = length(v);
    return select(vec3<f32>(0.0, 0.0, 1.0), v / len, len >= 1e-6);
}

// The front-face shading normal of a textured fragment: the unit
// geometric normal `n` when the decoded tangent-space normal `n_ts` has
// x = y = 0 exactly (bit-identical to the untextured path), else
// normalize(n_ts.x T + n_ts.y B + n_ts.z N) in the world frame N = n,
// T = the tangent Gram-Schmidt orthogonalised against N (any
// perpendicular when degenerate), B = w cross(N, T).
fn perturb_normal(n: vec3<f32>, tangent: vec4<f32>, n_ts: vec3<f32>) -> vec3<f32> {
    let t_raw = tangent.xyz - n * dot(n, tangent.xyz);
    let t_len = length(t_raw);
    let axis = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(n.x) > 0.9);
    let t_fallback = normalize(axis - n * dot(n, axis));
    let t = select(t_fallback, t_raw / t_len, t_len > 1e-6);
    let w = select(1.0, -1.0, tangent.w < 0.0);
    let b = w * cross(n, t);
    let p = n_ts.x * t + n_ts.y * b + n_ts.z * n;
    let p_len = length(p);
    let perturbed = select(n, p / p_len, p_len > 1e-6);
    let identity = n_ts.x == 0.0 && n_ts.y == 0.0;
    return select(perturbed, n, identity);
}

// Oblique prints (apron cards, cabinet lettering) can cover many
// texels across a pixel but less than one along it. Filter along the
// major axis of the projected texel ellipse, up to 4:1, and select the
// mip level from the minor axis. Keep the ordinary trilinear path on
// unlit previews and use one tap for magnification or circular footprints.
fn print_colour(uv: vec2<f32>) -> vec3<f32> {
    if (frame.env_sky.w < 0.5) {
        return textureSample(base_color_tex, base_color_sampler, uv).rgb;
    }
    let size = vec2<f32>(textureDimensions(base_color_tex, 0));
    let x = dpdx(uv) * size;
    let y = dpdy(uv) * size;
    // Eigenvalues of J Jᵀ give the squared lengths of the two axes.
    let diag = x * x + y * y;
    let cross_term = x.x * x.y + y.x * y.y;
    let gap = length(vec2<f32>(diag.x - diag.y, 2.0 * cross_term));
    let major = 0.5 * (diag.x + diag.y + gap);
    let minor = max(max(major - gap, major / 16.0), 1.0);
    let lod = 0.5 * log2(minor);
    if (major < 1.1 * minor) {
        return textureSampleLevel(base_color_tex, base_color_sampler, uv, lod).rgb;
    }
    let axis = select(vec2<f32>(cross_term, major - diag.x), vec2<f32>(major - diag.y, cross_term), diag.x > diag.y);
    let step = normalize(axis) / size * sqrt((major - minor) / 60.0);
    return 0.25 * (
        textureSampleLevel(base_color_tex, base_color_sampler, uv - step * 3.0, lod).rgb
        + textureSampleLevel(base_color_tex, base_color_sampler, uv - step, lod).rgb
        + textureSampleLevel(base_color_tex, base_color_sampler, uv + step, lod).rgb
        + textureSampleLevel(base_color_tex, base_color_sampler, uv + step * 3.0, lod).rgb);
}

// Project the reflected ray onto an actual backbox quad. A zero plane
// disables a missing display. Reject back faces and intersections behind
// the glass. Filter the boundary by the footprint of one screen pixel.
fn panel_uv(panel: Panel, p: vec3<f32>, ray: vec3<f32>) -> vec3<f32> {
    let facing = dot(panel.plane.xyz, ray);
    let t = -dot(panel.plane, vec4<f32>(p, 1.0)) / max(facing, 1e-5);
    let point = vec4<f32>(p + ray * t, 1.0);
    let uv = vec2<f32>(dot(panel.u, point), dot(panel.v, point));
    let edge = min(uv, vec2<f32>(1.0) - uv);
    let fade = clamp(edge / max(fwidth(uv), vec2<f32>(0.0001)) + 0.5, vec2<f32>(0.0), vec2<f32>(1.0));
    return vec3<f32>(uv, select(0.0, fade.x * fade.y, facing > 1e-5 && t > 0.0));
}

fn reflected_panels(in: VsOutTex, n: vec3<f32>, scale: f32) -> vec4<f32> {
    let incoming = in.world_pos - frame.camera_pos.xyz;
    let ray = reflect(incoming / max(length(incoming), 1e-6), n);
    let a = panel_uv(material_tex.artwork, in.world_pos, ray);
    let b = panel_uv(material_tex.score, in.world_pos, ray);
    // The reflected images are a little softer than the direct ones.
    let art = textureSampleBias(base_color_tex, base_color_sampler, a.xy, 1.25).rgb;
    let score = textureSampleBias(emissive_tex, emissive_sampler, b.xy, 1.25).rgb;
    // Only the outside of the upward-facing sheet gets the reflection.
    // Repeating it on the underside would give a double image.
    let weight = select(0.0, max(a.z, b.z), n.z > 0.5 && dot(n, incoming) < 0.0);
    return vec4<f32>(scale * select(art, score, b.z > a.z), weight);
}

fn shade_textured(in: VsOutTex, front: bool) -> Shaded {
    let n_geo = geometric_normal(in.world_normal);
    var n = n_geo;
    var base = max(draw.base_color.rgb, vec3<f32>(0.0));
    var emissive = max(draw.emissive_metallic.rgb, vec3<f32>(0.0));
    var metallic = draw.emissive_metallic.w;
    var roughness = draw.surface.x;
    var occlusion = 1.0;
    var panel = vec4<f32>(0.0);
    let scale = max(material_tex.scale.x, 0.0);
    // Uniform per draw so texture derivatives remain well defined.
    if (material_tex.scale.w > 0.5) {
        panel = reflected_panels(in, n_geo, scale);
    } else {
        let base_sample = print_colour(in.uv);
        let emissive_sample = textureSample(emissive_tex, emissive_sampler, in.uv).rgb;
        let normal_sample = textureSample(normal_tex, normal_sampler, in.uv).rgb;
        let mr_sample = textureSample(metallic_roughness_tex, metallic_roughness_sampler, in.uv);
        let occlusion_sample = textureSample(occlusion_tex, occlusion_sampler, in.uv).r;
        base *= max(base_sample, vec3<f32>(0.0));
        emissive += max(emissive_sample, vec3<f32>(0.0)) * scale;
        metallic *= mr_sample.b;
        roughness *= mr_sample.g;
        let n_ts = decode_normal(normal_sample, max(material_tex.scale.y, 0.0));
        n = perturb_normal(n_geo, in.world_tangent, n_ts);
        let strength = clamp(material_tex.scale.z, 0.0, 1.0);
        occlusion = clamp(1.0 + strength * (occlusion_sample - 1.0), 0.0, 1.0);
    }
    var v: VsOut;
    v.clip = in.clip;
    v.world_pos = in.world_pos;
    v.world_normal = in.world_normal;
    v.view_depth = in.view_depth;
    // Ball meshes have position and normal only.
    return shade_surface(v, front, vec2<f32>(0.0), base, emissive, metallic, roughness, n, n_geo, occlusion, panel);
}

@fragment
fn fs_opaque_tex(in: VsOutTex, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade_textured(in, front);
    return vec4<f32>(s.color, scene_alpha(in.view_depth));
}

// The textured fs_opaque_masked.
@fragment
fn fs_opaque_tex_masked(in: VsOutTex, @builtin(front_facing) front: bool) -> MaskedOut {
    let s = shade_textured(in, front);
    var out: MaskedOut;
    out.color = vec4<f32>(s.color, scene_alpha(in.view_depth));
    out.mask = u32(draw.sphere.z);
    return out;
}

// Premultiplied output, as fs_blended.
@fragment
fn fs_blended_tex(in: VsOutTex, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade_textured(in, front);
    return vec4<f32>(s.color, s.alpha);
}
