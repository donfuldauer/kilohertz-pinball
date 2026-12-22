// Frozen copy of the forward shader at base commit 556aad6 (before #96 KP-016).
// Used only as the oracle of the shadows-off byte-identity test
// (shadows_off_gpu_tests.rs); not a live shader. Never edit.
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
    // environment, k + 1 = probe layer k, 5.2); zw unused.
    emission: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> lights: Lights;
@group(0) @binding(2) var<storage, read> cluster_ranges: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> cluster_indices: array<u32>;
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

struct Shaded {
    color: vec3<f32>,
    // Coverage for blended output (1 for opaque materials).
    alpha: f32,
};

fn shade(in: VsOut, front: bool, frag_xy: vec2<f32>) -> Shaded {
    return shade_surface(
        in,
        front,
        frag_xy,
        max(draw.base_color.rgb, vec3<f32>(0.0)),
        max(draw.emissive_metallic.rgb, vec3<f32>(0.0)),
        draw.emissive_metallic.w,
        draw.surface.x,
        geometric_normal(in.world_normal),
        1.0,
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
// one), flipped here for back faces; `occlusion` (0..1) scales the
// ambient / environment term only (diffuse irradiance, specular and
// clear-coat environment), never direct light or emission.
fn shade_surface(
    in: VsOut,
    front: bool,
    frag_xy: vec2<f32>,
    base: vec3<f32>,
    emissive: vec3<f32>,
    metallic_in: f32,
    roughness_in: f32,
    n_front: vec3<f32>,
    occlusion: f32,
) -> Shaded {
    var n = n_front;
    if (!front) {
        n = -n;
    }
    let to_eye = frame.camera_pos.xyz - in.world_pos;
    let v = to_eye / max(length(to_eye), 1e-8);
    let n_o_v = clamp(dot(n, v), 1e-4, 1.0);

    let metallic = clamp(metallic_in, 0.0, 1.0);
    let roughness = clamp(roughness_in, MIN_ROUGHNESS, 1.0);
    let alpha = roughness * roughness;
    let specular = max(draw.surface.y, 0.0);
    let clearcoat = clamp(draw.surface.z, 0.0, 1.0);
    let cc_roughness = clamp(draw.surface.w, MIN_ROUGHNESS, 1.0);
    let cc_alpha = cc_roughness * cc_roughness;
    let transmission = clamp(draw.extra.x, 0.0, 1.0);
    let wrap = clamp(draw.extra.y, 0.0, 1.0);

    let f0 = mix(vec3<f32>(min(0.04 * specular, 1.0)), base, metallic);
    let f90 = f90_of(f0);
    let diffuse = base * (1.0 - metallic) * (1.0 - transmission);
    // Energy split by the view angle (5.1 review N2): the diffuse and the
    // base layer under the coat are scaled by what the specular / coat
    // Fresnel lets through at n.v (not v.h, which let the grazing albedo
    // exceed 1).
    let f_view = f_schlick(f0, f90, n_o_v);
    let fc_view = f_schlick_scalar(0.04, 1.0, n_o_v) * clearcoat;

    var color = vec3<f32>(0.0);
    let ci = cluster_index(frag_xy, in.view_depth);
    let range = cluster_ranges[ci];
    let count = min(range.y, MAX_LIGHTS);
    for (var k = 0u; k < count; k = k + 1u) {
        let li = cluster_indices[range.x + k];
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

        let n_o_l_signed = dot(n, l);
        let n_o_l = clamp(n_o_l_signed, 0.0, 1.0);
        let hv = l + v;
        let h = hv / max(length(hv), 1e-6);
        let n_o_h = clamp(dot(n, h), 0.0, 1.0);
        let v_o_h = clamp(dot(v, h), 0.0, 1.0);

        let f = f_schlick(f0, f90, v_o_h);
        let spec = f * (d_ggx(n_o_h, alpha) * v_smith_ggx(n_o_v, n_o_l, alpha) * n_o_l);
        let diff = (vec3<f32>(1.0) - f_view) * diffuse * (wrapped_n_o_l(n_o_l_signed, wrap) / PI);
        var lobe = diff + spec;
        let fc = f_schlick_scalar(0.04, 1.0, v_o_h) * clearcoat;
        let spec_c = d_ggx(n_o_h, cc_alpha) * v_smith_ggx(n_o_v, n_o_l, cc_alpha) * fc * n_o_l;
        lobe = lobe * (1.0 - fc_view) + vec3<f32>(spec_c);
        color = color + lobe * radiance;
    }

    // Ambient from the placeholder environment.
    let refl = reflect(-v, n);
    let f_amb = f_schlick_roughness(f0, f90, n_o_v, roughness);
    let spec_env = mix(mirror_radiance(refl), env_irradiance(refl), roughness);
    var ambient = diffuse * env_irradiance(n) * (vec3<f32>(1.0) - f_amb) + spec_env * f_amb;
    let fc_amb = f_schlick_scalar(0.04, 1.0, n_o_v) * clearcoat;
    let cc_env = mix(mirror_radiance(refl), env_irradiance(refl), cc_roughness);
    ambient = ambient * (1.0 - fc_amb) + cc_env * fc_amb;
    color = color + ambient * occlusion;

    // Emission: constant, GI-tint driven (UV), lamp driven (inserts).
    let gi = max(frame.gi.rgb, vec3<f32>(0.0)) * max(frame.gi.w, 0.0);
    color = color + emissive;
    color = color + gi * max(draw.extra.z, 0.0);
    color = color + base * (max(draw.extra.w, 0.0) * clamp(draw.emission.x, 0.0, 1.0));

    // NaN and overflow guard (the HDR target is 16-bit float).
    color = select(color, vec3<f32>(0.0), color != color);
    color = clamp(color, vec3<f32>(0.0), vec3<f32>(MAX_RADIANCE));

    let f_avg = (f_amb.x + f_amb.y + f_amb.z) / 3.0;
    var out: Shaded;
    out.color = color;
    out.alpha = clamp(1.0 - transmission * (1.0 - f_avg), 0.0, 1.0);
    return out;
}

@fragment
fn fs_opaque(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade(in, front, in.clip.xy);
    return vec4<f32>(s.color, 1.0);
}

// Premultiplied output: blend with src One, dst OneMinusSrcAlpha.
@fragment
fn fs_blended(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade(in, front, in.clip.xy);
    return vec4<f32>(s.color, s.alpha);
}

// Material textures (group 3; #93 KP-013, #94 KP-014). Colour data:
// base colour and emissive, each an sRGB texture (Rgba8UnormSrgb view:
// samples are linear RGB). Non-colour data (Rgba8Unorm, values sampled
// as stored): a tangent-space normal map, a glTF metallic-roughness
// texture (G = roughness, B = metallic) and an occlusion texture
// (R = occlusion, 1 = unoccluded). Every texture has a full mip chain and
// a trilinear sampler. Only the *_tex entry points read group 3.
struct MaterialTex {
    // x: emissive scale; y: normal scale; z: occlusion strength; w unused.
    scale: vec4<f32>,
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
    let v = vec3<f32>(xy, z);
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

// Samples the draw's textures (in uniform control flow, before any
// branch) and shades: base = draw base colour x base texture RGB,
// emissive = draw emissive + emissive texture RGB x scale, metallic =
// draw metallic x MR.b, roughness = draw roughness x MR.g, the normal
// from the normal map, occlusion = 1 + strength (occlusion.r - 1).
fn shade_textured(in: VsOutTex, front: bool) -> Shaded {
    let base_sample = textureSample(base_color_tex, base_color_sampler, in.uv).rgb;
    let emissive_sample = textureSample(emissive_tex, emissive_sampler, in.uv).rgb;
    let normal_sample = textureSample(normal_tex, normal_sampler, in.uv).rgb;
    let mr_sample = textureSample(metallic_roughness_tex, metallic_roughness_sampler, in.uv);
    let occlusion_sample = textureSample(occlusion_tex, occlusion_sampler, in.uv).r;
    let base = max(draw.base_color.rgb, vec3<f32>(0.0)) * max(base_sample, vec3<f32>(0.0));
    let scale = max(material_tex.scale.x, 0.0);
    let emissive = max(draw.emissive_metallic.rgb, vec3<f32>(0.0)) + max(emissive_sample, vec3<f32>(0.0)) * scale;
    let metallic = draw.emissive_metallic.w * mr_sample.b;
    let roughness = draw.surface.x * mr_sample.g;
    let n_ts = decode_normal(normal_sample, max(material_tex.scale.y, 0.0));
    let n = perturb_normal(geometric_normal(in.world_normal), in.world_tangent, n_ts);
    let strength = clamp(material_tex.scale.z, 0.0, 1.0);
    let occlusion = clamp(1.0 + strength * (occlusion_sample - 1.0), 0.0, 1.0);
    var v: VsOut;
    v.clip = in.clip;
    v.world_pos = in.world_pos;
    v.world_normal = in.world_normal;
    v.view_depth = in.view_depth;
    return shade_surface(v, front, in.clip.xy, base, emissive, metallic, roughness, n, occlusion);
}

@fragment
fn fs_opaque_tex(in: VsOutTex, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade_textured(in, front);
    return vec4<f32>(s.color, 1.0);
}

// Premultiplied output, as fs_blended.
@fragment
fn fs_blended_tex(in: VsOutTex, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let s = shade_textured(in, front);
    return vec4<f32>(s.color, s.alpha);
}
