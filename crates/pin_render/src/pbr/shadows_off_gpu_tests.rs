//! Shadows off is byte-identical to the renderer before #96 KP-016
//! (REQ-VIS-004, brief requirement 7).
//!
//! The oracle is a same-adapter A/B: the fixed scenes are rendered with
//! the head renderer and with a renderer built from the frozen base
//! forward shader (`shaders/fixtures/forward_556aad6.wgsl`, base commit
//! 556aad6). Before any head-vs-base assertion, one `[kp016 off diag]`
//! line per scene reports the differences (count, max |delta|, max ULP).
//! The comparison is chosen by adapter (#413 KP-176):
//! - Software adapters (device type `Cpu`, or a known software rasteriser
//!   name: llvmpipe, lavapipe, SwiftShader, "Microsoft Basic Render
//!   Driver" (WARP)) on any backend other than Metal: the outputs must be
//!   bit-identical.
//! - Metal, and hardware adapters on every backend: the driver's shader
//!   compiler may contract and reorder floating-point operations (Metal
//!   compiles with fast math; the NVIDIA DX12 and Vulkan compilers fuse
//!   differently for the two texts), so the two modules (algebraically
//!   identical, textually different) may round differently. The read-back
//!   target is `Rgba16Float`, so the bound is in half (f16) ULP: every
//!   channel finite and half-representable, within [`METAL_MAX_F16_ULP`]
//!   half ULP of the base-shader channel, and at most
//!   [`METAL_MAX_DIFFERING_CHANNELS`] differing channels per scene.
//!
//! Configuring OFF versus never configuring it renders with the same
//! shader module and stays bit-identical on every backend. The pinned
//! FNV-1a/64 digests are secondary, per-adapter evidence only: the same
//! base code rasterises to different bytes on llvmpipe LLVM 20.1.2 and
//! LLVM 22.1.2, so a digest is only comparable on the exact adapter it was
//! recorded on. SKIP without an adapter unless PIN_REQUIRE_GPU=1.

use super::math::{IDENTITY, Mat4, PbrCamera, scale_translation};
use super::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialTextureSet, MeshGeometry,
    NO_PROBE, PbrRenderer, PointLight, ReflectionBinding, ShadowSettings, ShadowSphere,
    TextureImage, TextureWrap,
};
use crate::gpu::{GpuContext, shared_context_for_tests};

/// FNV-1a/64 of the little-endian bytes of every `f32` of `img`.
fn fnv1a64(img: &HdrImage) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in &img.pixels {
        for c in p {
            for b in c.to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    h
}

/// The forward module of base commit 556aad6, assembled exactly as
/// `FORWARD_SOURCE` is (brdf, reflection, forward, joined by newlines).
const BASE_FORWARD: &str = concat!(
    include_str!("shaders/brdf.wgsl"),
    "\n",
    include_str!("shaders/reflection.wgsl"),
    "\n",
    include_str!("shaders/fixtures/forward_556aad6.wgsl")
);

// The frozen shader predates WebGL. Keep its shading equations intact,
// replacing only the two storage lookups with a full list in draw order.
fn baseline(storage_slots: u32) -> std::borrow::Cow<'static, str> {
    if storage_slots >= 2 {
        return BASE_FORWARD.into();
    }
    BASE_FORWARD
        .replace(
            "@group(0) @binding(2) var<storage, read> cluster_ranges: array<vec2<u32>>;",
            "",
        )
        .replace(
            "@group(0) @binding(3) var<storage, read> cluster_indices: array<u32>;",
            "",
        )
        .replace("cluster_ranges[ci]", "vec2<u32>(0u, frame.cluster_dims.w)")
        .replace("cluster_indices[range.x + k]", "k")
        .into()
}

#[test]
fn review497_baseline_shader_matches_storage_budget() {
    assert_eq!(baseline(2), BASE_FORWARD);
    for slots in [0, 1] {
        let source = baseline(slots);
        assert!(!source.contains("var<storage"));
        let m = naga::front::wgsl::parse_str(&source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&m)
        .unwrap();
    }
}

/// Pinned digests of [`render_scenes`] (untextured, untextured with 4x
/// MSAA, textured, reflected) keyed by the exact adapter name.
fn pinned_digests(adapter: &str) -> Option<[u64; 4]> {
    match adapter {
        "llvmpipe (LLVM 20.1.2, 256 bits)" => Some([
            10_624_894_320_209_053_725,
            6_288_155_106_361_389_741,
            4_583_457_415_082_241_063,
            5_558_143_668_212_764_741,
        ]),
        "llvmpipe (LLVM 22.1.2, 256 bits)" => Some([
            7_447_158_328_552_904_669,
            1_380_071_798_445_748_557,
            4_583_457_415_082_241_063,
            15_721_718_008_450_801_221,
        ]),
        _ => None,
    }
}

/// Largest distance, in half (f16) ULP, allowed on Metal (and on hardware
/// adapters, see [`METAL_MAX_DIFFERING_CHANNELS`]) between a head
/// channel and the base-shader channel. Metal compiles with fast math, so
/// two textually different but algebraically identical shader modules can
/// round differently; the read-back is `Rgba16Float`, so one half ULP
/// (8192 `f32` ULP in the normal half range) is the smallest possible
/// difference. Measured (#413 KP-176, `ci.yml` run 48598247393, Metal job
/// 149337034001, "Apple Paravirtual device"): scenes 0, 1 and 3 each had 1
/// differing channel at 1 half ULP (max |delta| 1.2207031e-4, at x 61
/// y 60 ch 2), scene 2 none. The 1.001 mutation (run 48598252726, Metal
/// job 149336987578) reached 3 to 4 half ULP.
const METAL_MAX_F16_ULP: u64 = 1;

/// Largest number of differing channels per scene allowed on Metal and on
/// hardware adapters: 16
/// of 49152 (0.033 %), 16x the measured worst of 1 (run 48598247393) and
/// about 1700x below the 1.001 mutation's 27525 to 27559 per scene (run
/// 48598252726).
///
/// Measured on hardware outside Metal (NVIDIA GeForce RTX 4070): DX12
/// had 1 differing channel at 1 half ULP in every scene (x 91 y 80 ch 0,
/// |delta| 2.4414063e-4); Vulkan had 1 differing channel at 1 half ULP in
/// scene 2 only (x 67 y 60 ch 1, |delta| 6.1035156e-5). Both are the same
/// at commit ae57c33b, so they come from the driver compilers, not from a
/// source change; the Metal bound covers them and is used unchanged.
const METAL_MAX_DIFFERING_CHANNELS: usize = 16;

/// How the head image is compared with the base-shader image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Oracle {
    /// Bit-identical images.
    Exact,
    /// Same size, every channel finite and half-representable on both
    /// sides, every channel within `max_f16_ulp` half ULP, and at most
    /// `max_differing` channels differing.
    Bounded {
        /// Largest per-channel distance in half ULP.
        max_f16_ulp: u64,
        /// Largest number of differing channels.
        max_differing: usize,
    },
}

/// Whether an adapter is a software rasteriser: device type `Cpu`, or a
/// name of a known one (llvmpipe, lavapipe, SwiftShader, WARP), in case a
/// backend reports another device type.
fn is_software_adapter(device_type: wgpu::DeviceType, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    device_type == wgpu::DeviceType::Cpu
        || [
            "llvmpipe",
            "lavapipe",
            "swiftshader",
            "microsoft basic render driver",
        ]
        .iter()
        .any(|s| name.contains(s))
}

/// The head-vs-base oracle for an adapter: exact on software adapters
/// (outside Metal), bounded at the Metal limits on Metal (fast math) and
/// on every hardware adapter (the driver compiler may contract or reorder
/// differently for the two shader texts).
fn oracle_for(backend: wgpu::Backend, device_type: wgpu::DeviceType, name: &str) -> Oracle {
    if backend != wgpu::Backend::Metal && is_software_adapter(device_type, name) {
        Oracle::Exact
    } else {
        Oracle::Bounded {
            max_f16_ulp: METAL_MAX_F16_ULP,
            max_differing: METAL_MAX_DIFFERING_CHANNELS,
        }
    }
}

/// Monotonic integer key of an `f32`: the sign-magnitude bits mapped so
/// that ordering matches the float order, `+0.0` and `-0.0` share key 0,
/// and adjacent floats differ by 1 (also across zero).
fn ordered_key(x: f32) -> i64 {
    let b = x.to_bits();
    let mag = i64::from(b & 0x7fff_ffff);
    if b & 0x8000_0000 != 0 { -mag } else { mag }
}

/// ULP distance between two finite `f32`s on the ordered-integer mapping
/// (exact, no overflow: at most `2 * 0x7f7f_ffff`). `None` if either value
/// is NaN or infinite.
fn ulp_distance(a: f32, b: f32) -> Option<u64> {
    if !a.is_finite() || !b.is_finite() {
        return None;
    }
    Some((ordered_key(a) - ordered_key(b)).unsigned_abs())
}

/// Ordered key of `x` as an IEEE half, if `x` is exactly representable as
/// a finite half (the HDR target is `Rgba16Float`, so every read-back
/// channel is). Diagnostics only: the drift in units of the stored format.
fn f16_ordered_key(x: f32) -> Option<i64> {
    if !x.is_finite() {
        return None;
    }
    let a = x.abs();
    let mag: i64 = if a == 0.0 {
        0
    } else if a < 1.0 / 16_384.0 {
        // Half subnormal: an integer multiple of 2^-24 below 1024.
        let m = a * 16_777_216.0;
        if m.fract() != 0.0 || m >= 1024.0 {
            return None;
        }
        m as i64
    } else {
        let b = a.to_bits();
        let exp = i64::from(b >> 23) - 127 + 15;
        if !(1..=30).contains(&exp) || b & 0x1fff != 0 {
            return None;
        }
        (exp << 10) | i64::from((b >> 13) & 0x3ff)
    };
    Some(if x.is_sign_negative() { -mag } else { mag })
}

/// Per-scene differences between a head image and a base-shader image.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ImageDiff {
    /// Both images have the same size.
    same_size: bool,
    /// Channels compared (4 per pixel).
    channels: usize,
    /// Channels whose bits differ.
    differing: usize,
    /// Channels that are NaN or infinite on either side.
    non_finite: usize,
    /// Largest |head - base| over finite channels.
    max_abs: f32,
    /// Largest ULP distance over finite channels.
    max_ulp: u64,
    /// Where `max_ulp` occurs: x, y, channel, head value, base value.
    at: Option<(u32, u32, usize, f32, f32)>,
    /// Largest distance in IEEE-half ULP (both sides representable).
    max_f16_ulp: u64,
    /// Differing channels at half-ULP distance 1, 2, more than 2 (or not
    /// half-representable).
    f16_hist: [usize; 3],
    /// Differing finite channels not exactly representable as a half on
    /// one side (impossible for an `Rgba16Float` read-back).
    not_half: usize,
}

/// Compares `h` (head) with `o` (base shader) channel by channel.
fn diff_images(h: &HdrImage, o: &HdrImage) -> ImageDiff {
    let same_size = h.width == o.width && h.height == o.height && h.pixels.len() == o.pixels.len();
    let mut d = ImageDiff {
        same_size,
        channels: 0,
        differing: 0,
        non_finite: 0,
        max_abs: 0.0,
        max_ulp: 0,
        at: None,
        max_f16_ulp: 0,
        f16_hist: [0; 3],
        not_half: 0,
    };
    let w = h.width.max(1) as usize;
    for (i, (ph, po)) in h.pixels.iter().zip(&o.pixels).enumerate() {
        for c in 0..4 {
            let (a, b) = (ph[c], po[c]);
            d.channels += 1;
            if a.to_bits() != b.to_bits() {
                d.differing += 1;
                match (f16_ordered_key(a), f16_ordered_key(b)) {
                    (Some(ka), Some(kb)) => {
                        let u = (ka - kb).unsigned_abs();
                        d.max_f16_ulp = d.max_f16_ulp.max(u);
                        d.f16_hist[(u.clamp(1, 3) - 1) as usize] += 1;
                    }
                    _ => {
                        d.f16_hist[2] += 1;
                        if a.is_finite() && b.is_finite() {
                            d.not_half += 1;
                        }
                    }
                }
            }
            let Some(u) = ulp_distance(a, b) else {
                d.non_finite += 1;
                continue;
            };
            d.max_abs = d.max_abs.max((a - b).abs());
            if u > d.max_ulp {
                d.max_ulp = u;
                d.at = Some(((i % w) as u32, (i / w) as u32, c, a, b));
            }
        }
    }
    d
}

/// Applies `oracle` to scene `k` (head `h`, base shader `o`, their diff
/// `d`); `Err` describes the failure.
fn check_scene(
    oracle: Oracle,
    k: usize,
    h: &HdrImage,
    o: &HdrImage,
    d: &ImageDiff,
) -> Result<(), String> {
    match oracle {
        Oracle::Exact if h == o => Ok(()),
        Oracle::Exact => Err(format!(
            "scene {k}: head {} differs from base-shader {} on this adapter ({d:?})",
            fnv1a64(h),
            fnv1a64(o)
        )),
        Oracle::Bounded { .. } if !d.same_size => Err(format!("scene {k}: image sizes differ")),
        Oracle::Bounded { .. } if d.non_finite > 0 => Err(format!(
            "scene {k}: {} non-finite channel(s) in head or base shader",
            d.non_finite
        )),
        Oracle::Bounded { .. } if d.not_half > 0 => Err(format!(
            "scene {k}: {} differing channel(s) not representable as a half",
            d.not_half
        )),
        Oracle::Bounded { max_f16_ulp, .. } if d.max_f16_ulp > max_f16_ulp => Err(format!(
            "scene {k}: head differs from base-shader by {} half ULP > {max_f16_ulp} ({d:?})",
            d.max_f16_ulp
        )),
        Oracle::Bounded { max_differing, .. } if d.differing > max_differing => Err(format!(
            "scene {k}: {} channels differ from base-shader > {max_differing} ({d:?})",
            d.differing
        )),
        Oracle::Bounded { .. } => Ok(()),
    }
}

const W: u32 = 128;
const H: u32 = 96;

fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, -1.2, 0.9],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        50f32.to_radians(),
        W as f32 / H as f32,
        0.05,
        10.0,
    )
}

fn translate_scale(s: f32, t: [f32; 3]) -> Mat4 {
    scale_translation(s, t)
}

/// A checker texture (sRGB bytes), `n`×`n`.
fn checker(n: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let on = (x / 4 + y / 4) % 2 == 0;
            v.extend_from_slice(if on {
                &[220, 180, 60, 255]
            } else {
                &[30, 60, 140, 255]
            });
        }
    }
    v
}

/// Renders the fixed scenes with `r` (which must be a fresh renderer of
/// size `W`×`H`, or one whose shadow state is OFF / no key light / no
/// spheres) and returns the four images: untextured opaque + transparent
/// kinds, the same at 4x MSAA, a textured draw, a reflected draw.
fn render_scenes(ctx: &GpuContext, r: &mut PbrRenderer) -> [HdrImage; 4] {
    let cam = camera();
    let floor = r.upload_mesh(&MeshGeometry::quad(2.0)).unwrap();
    let sphere = r
        .upload_mesh(&MeshGeometry::uv_sphere(1.0, 24, 12))
        .unwrap();
    let q = MeshGeometry::quad(0.6);
    let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    let uv_quad = r
        .upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
        .unwrap();
    let lights = [
        PointLight::new([0.3, -0.2, 0.6], [1.0, 0.9, 0.8], 0.8, 3.0),
        PointLight::new([-0.4, 0.3, 0.4], [0.4, 0.6, 1.0], 0.5, 2.0),
    ];
    let mut draws = vec![
        DrawItem::new(floor, IDENTITY, MaterialKind::PlayfieldWood),
        DrawItem::new(
            sphere,
            translate_scale(0.13, [0.0, 0.0, 0.13]),
            MaterialKind::ChromeSteel,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.1, [0.3, 0.1, 0.1]),
            MaterialKind::Rubber,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.1, [-0.3, 0.1, 0.1]),
            MaterialKind::PowderCoatMetal,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.12, [0.15, -0.25, 0.15]),
            MaterialKind::Glass,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.1, [-0.2, -0.25, 0.12]),
            MaterialKind::Plastic,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.08, [-0.05, 0.3, 0.1]),
            MaterialKind::ClearAcrylic,
        ),
    ];
    let mut insert = DrawItem::new(
        sphere,
        translate_scale(0.05, [0.4, -0.3, 0.05]),
        MaterialKind::LightInsert,
    );
    insert.emission = 0.7;
    draws.push(insert);
    let mut frame = FrameDesc::new(&cam, &lights, &draws);
    frame.gi = [1.0, 0.9, 0.8, 0.5];
    frame.clear = [0.02, 0.03, 0.04, 1.0];

    let untextured = r.render_to_image(ctx, &frame).unwrap();
    r.set_msaa_samples(4).unwrap();
    let msaa = r.render_to_image(ctx, &frame).unwrap();
    r.set_msaa_samples(1).unwrap();

    // Textured: the checker on the UV quad over the floor.
    let tex = checker(16);
    let id = r
        .create_material_textures_pbr(&MaterialTextureSet {
            base_color: Some(TextureImage {
                width: 16,
                height: 16,
                rgba8: &tex,
                wrap: TextureWrap::Repeat,
            }),
            ..MaterialTextureSet::default()
        })
        .unwrap();
    let tex_draws = [
        DrawItem::new(floor, IDENTITY, MaterialKind::PlayfieldWood),
        DrawItem::new(
            uv_quad,
            translate_scale(1.0, [0.0, 0.0, 0.01]),
            MaterialKind::PaintedWood,
        ),
        DrawItem::new(
            sphere,
            translate_scale(0.13, [0.0, 0.0, 0.13]),
            MaterialKind::ChromeSteel,
        ),
    ];
    let mut tex_frame = FrameDesc::new(&cam, &lights, &tex_draws);
    tex_frame.environment = Environment::STUDIO;
    let textured = r
        .render_textured_to_image(ctx, &tex_frame, &[None, Some(id), None])
        .unwrap();

    // Reflected: a two-layer probe atlas, the chrome ball on layer 1.
    let device = ctx.device();
    let atlas = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("kp016 off atlas"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut texels = Vec::new();
    for layer in 0..2u16 {
        for i in 0..16u16 {
            // f16 bit patterns of small positive values.
            let v = 0x3000 + i * 0x40 + layer * 0x400;
            for c in [v, v / 2 + 0x1000, 0x3800, 0x3c00] {
                texels.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    ctx.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &atlas,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * 8),
            rows_per_image: Some(4),
        },
        atlas.size(),
    );
    let view = atlas.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("kp016 off reflections"),
        layout: r.reflection_layout(),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let layers = [NO_PROBE, 1, 0, NO_PROBE, 1];
    let binding = ReflectionBinding {
        bind_group: &group,
        draw_layers: &layers,
    };
    let reflected = r
        .render_reflected_to_image(ctx, &frame, Some(&binding))
        .unwrap();
    [untextured, msaa, textured, reflected]
}

/// REQ-VIS-004 (#96 KP-016, requirement 7): with shadows OFF, no key
/// light and no contact spheres, the render is bit-identical to the code
/// before shadows existed (the base shader rendered on the same adapter,
/// plus per-adapter pinned digests), and explicitly
/// configuring that state equals never configuring it.
#[test]
fn req_vis_004_shadows_off_is_byte_identical_to_base() {
    let Some(ctx) = shared_context_for_tests("req_vis_004_shadows_off_is_byte_identical_to_base")
    else {
        return;
    };
    let mut fresh = PbrRenderer::new(ctx, W, H).unwrap();
    let base = render_scenes(ctx, &mut fresh);
    let digests = base.each_ref().map(fnv1a64);
    println!("[kp016 off] digests {digests:#018x?}");
    for img in &base {
        assert!(img.pixels.iter().all(|p| p.iter().all(|c| c.is_finite())));
        // Non-trivial scenes: the centre is lit and differs from the clear.
        let centre = img.region_mean(W / 2 - 8, H / 2 - 8, W / 2 + 8, H / 2 + 8);
        println!("[kp016 off] centre mean {centre:?}");
        assert!(centre[0] + centre[1] + centre[2] > 0.05, "{centre:?}");
    }
    // Primary oracle: the base-commit forward shader on this adapter,
    // compared per adapter (exact on software adapters; bounded half ULP
    // and count on Metal and hardware adapters).
    // Diagnostics for
    // every scene first, then the assertions.
    let info = ctx.adapter_info();
    let oracle = oracle_for(info.backend, info.device_type, &info.name);
    let source = baseline(ctx.device().limits().max_storage_buffers_per_shader_stage);
    let mut base_renderer = PbrRenderer::with_forward_source(ctx, W, H, &source).unwrap();
    let base_shader = render_scenes(ctx, &mut base_renderer);
    let diffs: Vec<ImageDiff> = base
        .iter()
        .zip(&base_shader)
        .map(|(h, o)| diff_images(h, o))
        .collect();
    for (k, d) in diffs.iter().enumerate() {
        let at = d.at.map_or_else(
            || "none".to_string(),
            |(x, y, c, hv, bv)| format!("x {x} y {y} ch {c} head {hv:e} base {bv:e}"),
        );
        println!(
            "[kp016 off diag] scene {k} backend {:?} adapter {:?} oracle {oracle:?} \
             channels {} differing {} non_finite {} max_abs {:e} max_ulp {} at {at} \
             max_f16_ulp {} f16_ulp_hist [1: {}, 2: {}, >2: {}] not_half {} same_size {}",
            info.backend,
            info.name,
            d.channels,
            d.differing,
            d.non_finite,
            d.max_abs,
            d.max_ulp,
            d.max_f16_ulp,
            d.f16_hist[0],
            d.f16_hist[1],
            d.f16_hist[2],
            d.not_half,
            d.same_size,
        );
    }
    for (k, ((h, o), d)) in base.iter().zip(&base_shader).zip(&diffs).enumerate() {
        if let Err(e) = check_scene(oracle, k, h, o, d) {
            panic!("{e}");
        }
    }
    // Explicitly configured OFF (after a round trip through ON) renders
    // exactly what the never-configured renderer renders.
    let mut configured = PbrRenderer::new(ctx, W, H).unwrap();
    configured.set_shadow_settings(ShadowSettings {
        enabled: true,
        map_size: 512,
        ..ShadowSettings::OFF
    });
    assert_eq!(configured.shadow_map_size(), Some(512));
    configured.set_contact_spheres(&[ShadowSphere {
        center: [0.0, 0.0, 0.13],
        radius: 0.13,
    }]);
    configured.set_shadow_settings(ShadowSettings::OFF);
    configured.set_key_light(None);
    configured.set_contact_spheres(&[]);
    assert_eq!(configured.shadow_map_size(), None);
    assert_eq!(configured.shadow_settings(), ShadowSettings::OFF);
    assert_eq!(configured.key_light(), None);
    assert!(configured.contact_spheres().is_empty());
    let again = render_scenes(ctx, &mut configured);
    for (k, (a, b)) in base.iter().zip(&again).enumerate() {
        assert!(
            a == b,
            "scene {k}: configured OFF differs from never configured"
        );
    }
    println!("[kp016 off] adapter {:?}", info.name);
    if let Some(pinned) = pinned_digests(&info.name) {
        assert_eq!(digests, pinned, "output differs from pinned digests");
        println!("[kp016 off] pinned digests checked on {}", info.name);
    } else {
        eprintln!(
            "[kp016 off] adapter {} has no pinned digests: pinned check skipped",
            info.name
        );
    }
}

/// 2x1 image of the given channels (pixel 0 = `a`, pixel 1 = `b`).
fn img2(a: [f32; 4], b: [f32; 4]) -> HdrImage {
    HdrImage {
        width: 2,
        height: 1,
        pixels: vec![a, b],
    }
}

/// REQ-VIS-004 (#413): equal values are 0 ULP apart.
#[test]
fn req_vis_004_ulp_distance_of_equal_values_is_zero() {
    for x in [
        0.0f32,
        1.0,
        -1.0,
        0.25,
        60_000.0,
        f32::MIN_POSITIVE,
        f32::MAX,
    ] {
        assert_eq!(ulp_distance(x, x), Some(0), "{x}");
    }
}

/// REQ-VIS-004 (#413): adjacent `f32`s are 1 ULP apart, both orders and
/// signs.
#[test]
fn req_vis_004_ulp_distance_of_adjacent_values_is_one() {
    for x in [1.0f32, 0.5, 3.0, 1.0e-3, 60_000.0, f32::MIN_POSITIVE] {
        let next = f32::from_bits(x.to_bits() + 1);
        assert_eq!(ulp_distance(x, next), Some(1), "{x}");
        assert_eq!(ulp_distance(next, x), Some(1), "{x}");
        assert_eq!(ulp_distance(-x, -next), Some(1), "{x}");
    }
}

/// REQ-VIS-004 (#413): +0.0 and -0.0 are 0 ULP apart.
#[test]
fn req_vis_004_ulp_distance_of_signed_zeros_is_zero() {
    assert_eq!(ulp_distance(0.0, -0.0), Some(0));
    assert_eq!(ulp_distance(-0.0, 0.0), Some(0));
}

/// REQ-VIS-004 (#413): the distance is continuous across zero: the
/// smallest positive and smallest negative subnormals are 2 ULP apart,
/// each 1 ULP from zero.
#[test]
fn req_vis_004_ulp_distance_straddling_zero_is_two() {
    let tiny = f32::from_bits(1);
    assert_eq!(ulp_distance(tiny, -tiny), Some(2));
    assert_eq!(ulp_distance(-tiny, tiny), Some(2));
    assert_eq!(ulp_distance(tiny, 0.0), Some(1));
    assert_eq!(ulp_distance(-tiny, 0.0), Some(1));
    assert_eq!(ulp_distance(-tiny, -0.0), Some(1));
}

/// REQ-VIS-004 (#413): large distances are exact and do not overflow.
#[test]
fn req_vis_004_ulp_distance_large_is_exact_without_overflow() {
    let max_key = u64::from(f32::MAX.to_bits());
    assert_eq!(ulp_distance(f32::MAX, -f32::MAX), Some(2 * max_key));
    assert_eq!(ulp_distance(-f32::MAX, f32::MAX), Some(2 * max_key));
    assert_eq!(ulp_distance(f32::MAX, 0.0), Some(max_key));
    assert_eq!(ulp_distance(1.0, 2.0), Some(1 << 23));
    // The 1.001 mutation scale: relative 2^-10 is 2^13 ULP at f32 precision.
    assert_eq!(ulp_distance(1.0, 1.0 + 1.0 / 1024.0), Some(1 << 13));
}

/// REQ-VIS-004 (#413): NaN and infinity have no ULP distance, and the
/// bounded checker rejects them on either side even at an unlimited bound.
#[test]
fn req_vis_004_ulp_checker_rejects_non_finite() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(ulp_distance(bad, 1.0), None);
        assert_eq!(ulp_distance(1.0, bad), None);
        assert_eq!(ulp_distance(bad, bad), None);
        let ok = img2([0.5, 0.5, 0.5, 1.0], [0.1, 0.2, 0.3, 1.0]);
        let broken = img2([0.5, 0.5, bad, 1.0], [0.1, 0.2, 0.3, 1.0]);
        for (h, o) in [(&broken, &ok), (&ok, &broken), (&broken, &broken)] {
            let d = diff_images(h, o);
            assert_eq!(d.non_finite, 1, "{bad}");
            assert!(check_scene(UNLIMITED, 0, h, o, &d).is_err());
        }
        // The exact oracle rejects any change (identical non-finite images
        // are caught by the test's own finiteness assertion on the head).
        let d = diff_images(&broken, &ok);
        assert!(check_scene(Oracle::Exact, 0, &broken, &ok, &d).is_err());
    }
}

/// A bounded oracle with no effective limits (only the finiteness, size
/// and half-representability rules apply).
const UNLIMITED: Oracle = Oracle::Bounded {
    max_f16_ulp: u64::MAX,
    max_differing: usize::MAX,
};

/// Base image for the bound tests: `n` pixels of half-representable
/// values (0.75 = half 0x3a00).
fn halves(n: usize) -> HdrImage {
    HdrImage {
        width: n as u32,
        height: 1,
        pixels: vec![[0.75, 0.25, 0.125, 1.0]; n],
    }
}

/// `base` with channel 0 of the first `count` pixels raised by `ulp` half
/// ULP (0.75 has half spacing 2^-11).
fn bumped(base: &HdrImage, count: usize, ulp: u32) -> HdrImage {
    let mut h = base.clone();
    for p in h.pixels.iter_mut().take(count) {
        p[0] = 0.75 + ulp as f32 / 2048.0;
    }
    h
}

/// REQ-VIS-004 (#413): the half-ULP bound is inclusive: 1 half ULP passes
/// at `max_f16_ulp: 1`, 2 fail; the exact checker rejects any bit change.
#[test]
fn req_vis_004_bounded_checker_half_ulp_bound_is_inclusive() {
    let o = halves(4);
    let bound = |max_f16_ulp| Oracle::Bounded {
        max_f16_ulp,
        max_differing: usize::MAX,
    };
    let d = diff_images(&o, &o);
    assert_eq!((d.differing, d.max_ulp, d.max_f16_ulp), (0, 0, 0));
    assert!(check_scene(Oracle::Exact, 0, &o, &o, &d).is_ok());
    assert!(check_scene(bound(0), 0, &o, &o, &d).is_ok());
    let h = bumped(&o, 1, 1);
    let d = diff_images(&h, &o);
    assert_eq!((d.differing, d.max_f16_ulp, d.max_ulp), (1, 1, 8192));
    assert_eq!(d.at, Some((0, 0, 0, h.pixels[0][0], 0.75)));
    assert_eq!(d.f16_hist, [1, 0, 0]);
    assert!(check_scene(Oracle::Exact, 0, &h, &o, &d).is_err());
    assert!(check_scene(bound(1), 0, &h, &o, &d).is_ok());
    assert!(check_scene(bound(0), 0, &h, &o, &d).is_err());
    let h = bumped(&o, 1, 2);
    let d = diff_images(&h, &o);
    assert_eq!((d.max_f16_ulp, d.f16_hist), (2, [0, 1, 0]));
    assert!(check_scene(bound(1), 0, &h, &o, &d).is_err());
    assert!(check_scene(bound(2), 0, &h, &o, &d).is_ok());
}

/// REQ-VIS-004 (#413): the differing-channel cap is inclusive: 16
/// differing channels pass at `max_differing: 16`, 17 fail.
#[test]
fn req_vis_004_bounded_checker_differing_cap_is_inclusive() {
    let o = halves(32);
    let cap = |max_differing| Oracle::Bounded {
        max_f16_ulp: 1,
        max_differing,
    };
    let h = bumped(&o, 16, 1);
    let d = diff_images(&h, &o);
    assert_eq!((d.differing, d.max_f16_ulp), (16, 1));
    assert!(check_scene(cap(16), 0, &h, &o, &d).is_ok());
    assert!(check_scene(cap(15), 0, &h, &o, &d).is_err());
    let h = bumped(&o, 17, 1);
    let d = diff_images(&h, &o);
    assert_eq!(d.differing, 17);
    assert!(check_scene(cap(16), 0, &h, &o, &d).is_err());
    assert!(check_scene(cap(17), 0, &h, &o, &d).is_ok());
}

/// REQ-VIS-004 (#413): the bounded checker rejects images of different
/// sizes and differing channels a half cannot hold, at any limit.
#[test]
fn req_vis_004_bounded_checker_rejects_size_and_non_half() {
    let o = halves(2);
    let small = halves(1);
    let d = diff_images(&o, &small);
    assert!(!d.same_size);
    assert!(check_scene(UNLIMITED, 0, &o, &small, &d).is_err());
    let mut h = o.clone();
    h.pixels[1][1] = f32::from_bits(0.25f32.to_bits() + 1);
    let d = diff_images(&h, &o);
    assert_eq!((d.differing, d.not_half, d.max_ulp), (1, 1, 1));
    assert!(check_scene(UNLIMITED, 0, &h, &o, &d).is_err());
}

/// REQ-VIS-004 (#413): software adapters (device type `Cpu` or a known
/// software rasteriser name, on any backend but Metal) keep exact
/// bit-identity; Metal and every hardware adapter get the bounded oracle
/// at `METAL_MAX_F16_ULP` (1) and `METAL_MAX_DIFFERING_CHANNELS` (16),
/// which covers the measured NVIDIA GeForce RTX 4070 differences (DX12: 1
/// channel at 1 half ULP per scene; Vulkan: 1 channel at 1 half ULP in
/// scene 2).
#[test]
fn req_vis_004_oracle_is_exact_except_on_metal() {
    use wgpu::{Backend, DeviceType};
    assert_eq!((METAL_MAX_F16_ULP, METAL_MAX_DIFFERING_CHANNELS), (1, 16));
    let bounded = Oracle::Bounded {
        max_f16_ulp: METAL_MAX_F16_ULP,
        max_differing: METAL_MAX_DIFFERING_CHANNELS,
    };
    let software = [
        (
            Backend::Vulkan,
            DeviceType::Cpu,
            "llvmpipe (LLVM 22.1.2, 256 bits)",
        ),
        (
            Backend::Vulkan,
            DeviceType::Other,
            "llvmpipe (LLVM 20.1.2, 256 bits)",
        ),
        (
            Backend::Gl,
            DeviceType::Other,
            "llvmpipe (LLVM 22.1.2, 256 bits)",
        ),
        (Backend::Vulkan, DeviceType::Other, "lavapipe"),
        (
            Backend::Vulkan,
            DeviceType::Other,
            "SwiftShader Device (Subzero)",
        ),
        (
            Backend::Dx12,
            DeviceType::Cpu,
            "Microsoft Basic Render Driver",
        ),
        (
            Backend::Dx12,
            DeviceType::Other,
            "Microsoft Basic Render Driver",
        ),
        (Backend::Gl, DeviceType::Cpu, "some renderer"),
        (Backend::Noop, DeviceType::Cpu, "noop"),
    ];
    for (b, t, name) in software {
        assert!(is_software_adapter(t, name), "{b:?} {t:?} {name}");
        assert_eq!(oracle_for(b, t, name), Oracle::Exact, "{b:?} {t:?} {name}");
    }
    let hardware = [
        (
            Backend::Dx12,
            DeviceType::DiscreteGpu,
            "NVIDIA GeForce RTX 4070",
        ),
        (
            Backend::Vulkan,
            DeviceType::DiscreteGpu,
            "NVIDIA GeForce RTX 4070",
        ),
        (
            Backend::Vulkan,
            DeviceType::IntegratedGpu,
            "AMD Radeon Graphics",
        ),
        (
            Backend::Gl,
            DeviceType::IntegratedGpu,
            "Mesa Intel(R) Graphics",
        ),
        (Backend::Dx12, DeviceType::VirtualGpu, "a virtual GPU"),
        (Backend::Vulkan, DeviceType::Other, "an unknown GPU"),
        (Backend::Metal, DeviceType::IntegratedGpu, "Apple M1"),
        (
            Backend::Metal,
            DeviceType::VirtualGpu,
            "Apple Paravirtual device",
        ),
        // Metal stays bounded even if a software device were reported.
        (Backend::Metal, DeviceType::Cpu, "a software device"),
    ];
    for (b, t, name) in hardware {
        assert_eq!(oracle_for(b, t, name), bounded, "{b:?} {t:?} {name}");
    }
    // The bound rejects what it must on hardware too: one channel two
    // half ULP off, and seventeen channels one half ULP off.
    let rtx = oracle_for(
        Backend::Dx12,
        DeviceType::DiscreteGpu,
        "NVIDIA GeForce RTX 4070",
    );
    let o = halves(32);
    for (h, want_ok) in [
        (bumped(&o, 1, 1), true),
        (bumped(&o, 16, 1), true),
        (bumped(&o, 1, 2), false),
        (bumped(&o, 17, 1), false),
    ] {
        let d = diff_images(&h, &o);
        assert_eq!(check_scene(rtx, 0, &h, &o, &d).is_ok(), want_ok, "{d:?}");
    }
}

/// REQ-VIS-004 (#413): the half-ULP diagnostic matches the read-back
/// conversion (every finite half maps to its ordered half key) and
/// rejects values a half cannot hold.
#[test]
fn req_vis_004_f16_ordered_key_matches_half_readback() {
    use super::renderer::f16_to_f32;
    for h in 0u16..=0xffff {
        let x = f16_to_f32(h);
        if !x.is_finite() {
            assert_eq!(f16_ordered_key(x), None, "{h:#06x}");
            continue;
        }
        let mag = i64::from(h & 0x7fff);
        let want = if h & 0x8000 != 0 { -mag } else { mag };
        assert_eq!(f16_ordered_key(x), Some(want), "{h:#06x}");
    }
    assert_eq!(f16_ordered_key(1.0 + f32::EPSILON), None);
    assert_eq!(f16_ordered_key(f32::from_bits(1)), None);
    assert_eq!(f16_ordered_key(70_000.0), None);
}
