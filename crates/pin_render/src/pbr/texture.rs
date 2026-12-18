//! Material textures (#93 KP-013, REQ-VIS-003, REQ-CAB-002): the image and
//! id types of the textured 3D pass and the GPU-free mip-chain generator.
//!
//! Images are tightly packed RGBA8, row 0 = the top row; RGB is
//! display-encoded (sRGB), alpha linear. UV `(0, 0)` is the top-left corner
//! of texel `(0, 0)` and UV `(1, 1)` the bottom-right corner of the last
//! texel (glTF convention, v down). On the GPU the textures use an
//! `Rgba8UnormSrgb` view, so the shader samples linear RGB.

use crate::gpu::GpuError;

/// Largest side of a material texture accepted by [`generate_mips`] and
/// [`PbrRenderer::create_material_textures`](super::PbrRenderer::create_material_textures)
/// whatever the device allows (D25: bundle images are limited to 16384 px).
pub(crate) const MAX_TEXTURE_SIDE: u32 = 16_384;

/// Sampler address mode of a material texture (both axes).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum TextureWrap {
    /// Both axes wrap (UV `1.25` samples like `0.25`): tiled art.
    Repeat,
    /// Both axes clamp to the edge texels (UV past `0..=1` repeats the
    /// border colour): decals and single-image art.
    Clamp,
}

/// A borrowed 8-bit RGBA image for
/// [`PbrRenderer::create_material_textures`](super::PbrRenderer::create_material_textures).
///
/// `rgba8` holds `width · height · 4` bytes, row 0 = the **top** row, RGB
/// display-encoded (sRGB), alpha linear. UV `(0, 0)` is the top-left corner
/// of texel `(0, 0)`, UV `(1, 1)` the bottom-right corner (glTF, v down).
#[derive(Copy, Clone, Debug)]
pub struct TextureImage<'a> {
    /// Width in texels (`1..=16384`, and at most the device's
    /// `max_texture_dimension_2d`).
    pub width: u32,
    /// Height in texels (same limits as `width`).
    pub height: u32,
    /// Tightly packed RGBA8 texels, top row first.
    pub rgba8: &'a [u8],
    /// Sampler address mode.
    pub wrap: TextureWrap,
}

/// One level of a mip chain from [`generate_mips`]: tightly packed RGBA8,
/// row 0 = the top row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MipLevel {
    /// Width in texels.
    pub width: u32,
    /// Height in texels.
    pub height: u32,
    /// `width · height · 4` bytes.
    pub rgba8: Vec<u8>,
}

/// A set of material textures created by
/// [`PbrRenderer::create_material_textures`](super::PbrRenderer::create_material_textures)
/// (one bind group 3 of the forward pass). Ids are never reused; an id is
/// only meaningful to the renderer that created it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct MaterialTexturesId(pub(crate) u32);

/// The full texture set of one textured material (REQ-VIS-004; #94
/// KP-014), for
/// [`PbrRenderer::create_material_textures_pbr`](super::PbrRenderer::create_material_textures_pbr).
///
/// Every image is optional; a missing image is a 1×1 texture that leaves
/// the material's uniform parameters unchanged. All images use the
/// [`TextureImage`] layout (tightly packed RGBA8, row 0 = the top row, UV
/// `(0, 0)` = the top-left corner, v down as in glTF) and carry their own
/// [`TextureWrap`]. Each gets a full mip chain ([`generate_mips`]) and a
/// trilinear sampler (linear magnification, minification and mip filter,
/// 16x anisotropic filtering).
///
/// Colour textures (`base_color`, `emissive`) are display-encoded sRGB:
/// uploaded as `Rgba8UnormSrgb`, mips averaged in linear light. Data
/// textures (`normal`, `metallic_roughness`, `occlusion`) are linear
/// values: uploaded as `Rgba8Unorm` (no sRGB decode), mips averaged in
/// value space (`generate_mips(.., srgb = false)`).
///
/// `Default` is the empty set: no images, `emissive_scale` 1,
/// `normal_scale` 1 and `occlusion_strength` 1.
#[derive(Copy, Clone, Debug)]
pub struct MaterialTextureSet<'a> {
    /// Base colour (sRGB RGB; alpha ignored): its linear RGB multiplies the
    /// material's base colour (diffuse, metal F0 and lamp emission).
    /// Missing: 1×1 white.
    pub base_color: Option<TextureImage<'a>>,
    /// Emissive (sRGB RGB; alpha ignored): its linear RGB ×
    /// `emissive_scale` is added to the material's emissive radiance.
    /// Missing: 1×1 black.
    pub emissive: Option<TextureImage<'a>>,
    /// Scale of the emissive texture; finite and `>= 0`.
    pub emissive_scale: f32,
    /// Tangent-space normal map (linear data; alpha ignored). A texel
    /// `(r, g, b)` decodes to `x = clamp((r − 128) / 127, −1, 1) ·
    /// normal_scale`, `y = clamp((g − 128) / 127, −1, 1) · normal_scale`,
    /// `z = clamp((b − 128) / 127, 0, 1)`, then normalised: byte 128 is
    /// exactly 0 and 255 exactly 1, so `(128, 128, 255)` is the exact
    /// identity (the unperturbed normal). `+x` points along the tangent
    /// (increasing u), `+y` along the bitangent `w · cross(n, t)`
    /// (increasing v, i.e. down the image, #92 KP-012), `+z` along the
    /// surface normal. Missing: 1×1 `(128, 128, 255, 255)`.
    pub normal: Option<TextureImage<'a>>,
    /// Scale of the decoded normal's x and y (glTF `normalTexture.scale`);
    /// finite and `>= 0` (0 = no perturbation).
    pub normal_scale: f32,
    /// Metallic-roughness (linear data, glTF): G = roughness, B =
    /// metallic, R and A ignored. Roughness = material roughness × G and
    /// metallic = material metallic × B (both before the shader's clamps).
    /// Missing: 1×1 white (the uniform parameters unchanged).
    pub metallic_roughness: Option<TextureImage<'a>>,
    /// Ambient occlusion (linear data, glTF): R = occlusion (1 =
    /// unoccluded), G, B and A ignored. The ambient / environment light
    /// (diffuse irradiance, specular and clear-coat environment) is
    /// multiplied by `1 + occlusion_strength · (R − 1)`; direct light and
    /// every emission term are not occluded. Missing: 1×1 white.
    pub occlusion: Option<TextureImage<'a>>,
    /// Strength of the occlusion texture (glTF `occlusionTexture.strength`);
    /// finite, within `0..=1` (0 = no occlusion).
    pub occlusion_strength: f32,
}

impl Default for MaterialTextureSet<'_> {
    fn default() -> Self {
        MaterialTextureSet {
            base_color: None,
            emissive: None,
            emissive_scale: 1.0,
            normal: None,
            normal_scale: 1.0,
            metallic_roughness: None,
            occlusion: None,
            occlusion_strength: 1.0,
        }
    }
}

/// Checks the scalars of a [`MaterialTextureSet`]: `emissive_scale` and
/// `normal_scale` finite and `>= 0`, `occlusion_strength` finite within
/// `0..=1`.
pub(crate) fn validate_set_scalars(set: &MaterialTextureSet<'_>) -> Result<(), GpuError> {
    for (name, v) in [
        ("emissive scale", set.emissive_scale),
        ("normal scale", set.normal_scale),
    ] {
        if !v.is_finite() || v < 0.0 {
            return Err(GpuError::InvalidArgument(format!(
                "{name} {v} (must be finite and >= 0)"
            )));
        }
    }
    let s = set.occlusion_strength;
    if !s.is_finite() || !(0.0..=1.0).contains(&s) {
        return Err(GpuError::InvalidArgument(format!(
            "occlusion strength {s} (must be finite and within 0..=1)"
        )));
    }
    Ok(())
}

/// The CPU mirror of the shader's normal-map decode (`decode_normal` in
/// `forward.wgsl`) for a texel `rgb` and `normal_scale`, in `f32`: byte
/// 128 → 0, 255 → 1, 0 → −1 (x, y; clamped), z clamped to `0..=1`,
/// normalised (`(0, 0, 1)` when shorter than 1e-6). Used by the tests as
/// the reference of the GPU decode.
#[cfg(test)]
pub(crate) fn decode_normal_texel(rgb: [u8; 3], normal_scale: f32) -> [f32; 3] {
    let axis = |b: u8, lo: f32| ((f32::from(b) - 128.0) / 127.0).clamp(lo, 1.0);
    let v = [
        axis(rgb[0], -1.0) * normal_scale,
        axis(rgb[1], -1.0) * normal_scale,
        axis(rgb[2], 0.0),
    ];
    let largest = v[0].abs().max(v[1].abs());
    let v = if largest > 1e18 {
        v.map(|x| x / largest)
    } else {
        v
    };
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len >= 1e-6 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Checks an RGBA8 image: both sides `1..=16384` and
/// `rgba8.len() == width · height · 4` (checked arithmetic).
pub(crate) fn validate_rgba8(rgba8: &[u8], width: u32, height: u32) -> Result<(), GpuError> {
    if width == 0 || height == 0 || width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
        return Err(GpuError::InvalidArgument(format!(
            "texture size {width}x{height} (each side must be 1..={MAX_TEXTURE_SIDE})"
        )));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4));
    if expected != Some(rgba8.len()) {
        return Err(GpuError::InvalidArgument(format!(
            "texture {width}x{height}: {} bytes of RGBA8, expected width * height * 4",
            rgba8.len()
        )));
    }
    Ok(())
}

/// Exact sRGB EOTF (display-encoded `0..=1` → linear).
fn srgb_to_linear(s: f64) -> f64 {
    if s <= 0.040_45 {
        s / 12.92
    } else {
        libm::pow((s + 0.055) / 1.055, 2.4)
    }
}

/// Exact sRGB OETF (linear → display-encoded), clamped to `0..=1`.
fn linear_to_srgb(l: f64) -> f64 {
    let l = l.clamp(0.0, 1.0);
    if l <= 0.003_130_8 {
        12.92 * l
    } else {
        1.055 * libm::pow(l, 1.0 / 2.4) - 0.055
    }
}

/// `0..=255` rounded to nearest (halves away from zero) as a byte.
fn to_byte(v: f64) -> u8 {
    v.clamp(0.0, 255.0).round() as u8
}

/// Up to three `(parent index, weight)` taps of one child texel along one
/// axis; the weights of a child sum to the parent side `n`.
#[derive(Copy, Clone, Default)]
struct Taps {
    first: u32,
    weights: [u32; 3],
}

/// The taps of every child along an axis of `n` parent texels reduced to
/// `c = max(1, n / 2)` children: child `x` covers the parent interval
/// `[x · n / c, (x + 1) · n / c)` and each parent texel weighs its overlap
/// with it (an exact box filter of the footprint, in units of `1 / c`).
fn axis_taps(n: u32, c: u32) -> Vec<Taps> {
    let (n64, c64) = (u64::from(n), u64::from(c));
    (0..c64)
        .map(|x| {
            let (lo, hi) = (x * n64, (x + 1) * n64);
            let first = lo / c64;
            let mut taps = Taps {
                first: first as u32,
                weights: [0; 3],
            };
            for (k, w) in taps.weights.iter_mut().enumerate() {
                let p = first + k as u64;
                if p >= n64 {
                    break;
                }
                let (plo, phi) = (p * c64, (p + 1) * c64);
                let overlap = hi.min(phi).saturating_sub(lo.max(plo));
                *w = overlap as u32;
            }
            taps
        })
        .collect()
}

/// The next level of `prev` (see [`generate_mips`] for the rule).
fn downsample(prev: &MipLevel, srgb: bool, decode: &[f64; 256]) -> MipLevel {
    let (w, h) = (prev.width, prev.height);
    let (cw, ch) = ((w / 2).max(1), (h / 2).max(1));
    let tx = axis_taps(w, cw);
    let ty = axis_taps(h, ch);
    let area = f64::from(w) * f64::from(h);
    let mut out = Vec::with_capacity(cw as usize * ch as usize * 4);
    for ry in &ty {
        for rx in &tx {
            let mut sum = [0.0f64; 4];
            for (ky, &wy) in ry.weights.iter().enumerate() {
                if wy == 0 {
                    continue;
                }
                let py = (ry.first as usize + ky) * w as usize;
                for (kx, &wx) in rx.weights.iter().enumerate() {
                    if wx == 0 {
                        continue;
                    }
                    let i = (py + rx.first as usize + kx) * 4;
                    let weight = f64::from(wx) * f64::from(wy);
                    let px = &prev.rgba8[i..i + 4];
                    for (c, s) in sum.iter_mut().enumerate() {
                        let v = if srgb && c < 3 {
                            decode[px[c] as usize]
                        } else {
                            f64::from(px[c])
                        };
                        *s += weight * v;
                    }
                }
            }
            for (c, s) in sum.iter().enumerate() {
                // Byte-weight sums fit exactly in binary64 (<= 255 * 16384²).
                // Dividing directly preserves ties at half a byte.
                let mean = s / area;
                out.push(if srgb && c < 3 {
                    to_byte(linear_to_srgb(mean) * 255.0)
                } else {
                    to_byte(mean)
                });
            }
        }
    }
    MipLevel {
        width: cw,
        height: ch,
        rgba8: out,
    }
}

/// The full mip chain of an RGBA8 image (REQ-VIS-003, REQ-CAB-002), on the
/// CPU (no adapter needed).
///
/// Level 0 is a copy of the input; level `k` is `max(1, ⌊w / 2^k⌋)` ×
/// `max(1, ⌊h / 2^k⌋)`, down to 1×1 (`⌊log2(max(w, h))⌋ + 1` levels). Each
/// level is made from the one above it with an **exact box filter of the
/// footprint**, separably per axis: along an axis of `n` parent texels and
/// `c = max(1, ⌊n / 2⌋)` children, child `x` covers the parent interval
/// `[x · n / c, (x + 1) · n / c)` and each parent texel is weighted by its
/// overlap with that interval. For an even side this is the plain 2-texel
/// average; for a side of 1 the single texel is reused (clamp to edge); for
/// an odd side `n > 1` each child spans `2 + 1 / c` texels, so no parent
/// texel is dropped and every parent texel contributes the same total
/// weight (the level mean is preserved).
///
/// With `srgb` the RGB bytes are decoded to linear light with the exact
/// sRGB EOTF, averaged in linear light, re-encoded with the exact OETF and
/// rounded to the nearest byte (halves up); alpha is averaged in value
/// space. Without `srgb` all four channels are averaged in value space.
/// Sums are in `f64`, so the result is the same on every platform.
///
/// Errors ([`GpuError::InvalidArgument`], never a panic, the bytes are
/// untrusted bundle art): a side of 0 or above 16384, or
/// `rgba8.len() != width · height · 4`.
pub fn generate_mips(
    rgba8: &[u8],
    width: u32,
    height: u32,
    srgb: bool,
) -> Result<Vec<MipLevel>, GpuError> {
    validate_rgba8(rgba8, width, height)?;
    let levels = 32 - width.max(height).leading_zeros();
    let mut decode = [0.0f64; 256];
    for (b, d) in decode.iter_mut().enumerate() {
        *d = srgb_to_linear(b as f64 / 255.0);
    }
    let mut chain = Vec::with_capacity(levels as usize);
    chain.push(MipLevel {
        width,
        height,
        rgba8: rgba8.to_vec(),
    });
    for _ in 1..levels {
        let next = downsample(chain.last().expect("level 0"), srgb, &decode);
        chain.push(next);
    }
    Ok(chain)
}

#[cfg(test)]
mod tests {
    //! `generate_mips` (REQ-VIS-003, REQ-CAB-002; #93 acceptance 7e).

    #[test]
    fn review497_linear_channels_round_half_up() {
        for h in [3, 49] {
            let data = [1, 3, 255, 1, 0, 0, 0, 0].repeat(h);
            let linear = generate_mips(&data, 2, h as u32, false).unwrap();
            let color = generate_mips(&data, 2, h as u32, true).unwrap();
            for px in linear[1].rgba8.chunks_exact(4) {
                assert_eq!(px, [1, 2, 128, 1]);
            }
            for px in color[1].rgba8.chunks_exact(4) {
                assert_eq!(px[3], 1);
            }
        }
    }
    #[test]
    fn review497_normal_at_huge_scale() {
        for scale in [1e20, f32::MAX] {
            let [x, y, z] = decode_normal_texel([255, 128, 255], scale);
            assert_eq!([x, y], [1., 0.]);
            assert!((0.0..1e-18).contains(&z));
        }
    }

    use super::*;
    use proptest::prelude::*;

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        px.repeat((w * h) as usize)
    }

    fn decode(b: u8) -> f64 {
        srgb_to_linear(f64::from(b) / 255.0)
    }

    #[test]
    fn req_vis_003_chain_lengths_and_sizes() {
        let sizes = |w: u32, h: u32| -> Vec<(u32, u32)> {
            generate_mips(&solid(w, h, [1, 2, 3, 4]), w, h, true)
                .unwrap()
                .iter()
                .map(|l| {
                    assert_eq!(l.rgba8.len(), (l.width * l.height * 4) as usize);
                    (l.width, l.height)
                })
                .collect()
        };
        assert_eq!(sizes(1, 1), vec![(1, 1)]);
        assert_eq!(sizes(4, 4), vec![(4, 4), (2, 2), (1, 1)]);
        assert_eq!(sizes(5, 3), vec![(5, 3), (2, 1), (1, 1)]);
        assert_eq!(sizes(1, 7), vec![(1, 7), (1, 3), (1, 1)]);
        assert_eq!(sizes(8, 1), vec![(8, 1), (4, 1), (2, 1), (1, 1)]);
        assert_eq!(sizes(6, 10).len(), 4);
        assert_eq!(sizes(6, 10)[3], (1, 1));
        assert_eq!(sizes(256, 256).len(), 9);
    }

    #[test]
    fn req_vis_003_level_zero_is_a_copy() {
        let data: Vec<u8> = (0..3 * 2 * 4).map(|i| i as u8 * 7).collect();
        let chain = generate_mips(&data, 3, 2, true).unwrap();
        assert_eq!(chain[0].rgba8, data);
        assert_eq!((chain[0].width, chain[0].height), (3, 2));
    }

    #[test]
    fn req_vis_003_value_space_box_average_exact() {
        // 2x2 -> 1x1: plain mean of four texels, rounded half up.
        let data = [
            0, 10, 100, 0, //
            255, 20, 100, 255, //
            0, 30, 101, 0, //
            0, 40, 100, 255,
        ];
        let chain = generate_mips(&data, 2, 2, false).unwrap();
        assert_eq!(chain[1].rgba8, vec![64, 25, 100, 128]);
        // 2x1 -> 1x1 halves round up: (0 + 255) / 2 = 127.5 -> 128.
        let chain = generate_mips(&[0, 0, 0, 0, 255, 1, 3, 255], 2, 1, false).unwrap();
        assert_eq!(chain[1].rgba8, vec![128, 1, 2, 128]);
    }

    #[test]
    fn req_vis_003_odd_side_box_footprint() {
        // 3x1 -> 1x1: the child covers all three texels equally (nothing
        // dropped).
        let data = [30, 0, 0, 255, 60, 0, 0, 255, 90, 0, 0, 0];
        let chain = generate_mips(&data, 3, 1, false).unwrap();
        assert_eq!(chain[1].rgba8, vec![60, 0, 0, 170]);
        // 5x1 -> 2x1: child 0 = [0, 2.5) (weights 1, 1, 0.5), child 1 =
        // [2.5, 5) (weights 0.5, 1, 1).
        let vals = [10u8, 20, 50, 80, 100];
        let data: Vec<u8> = vals.iter().flat_map(|&v| [v, v, v, 255]).collect();
        let chain = generate_mips(&data, 5, 1, false).unwrap();
        let c0 = ((10.0 + 20.0 + 0.5 * 50.0) / 2.5f64).round() as u8; // 22
        let c1 = ((0.5 * 50.0 + 80.0 + 100.0) / 2.5f64).round() as u8; // 82
        assert_eq!(chain[1].rgba8, vec![c0, c0, c0, 255, c1, c1, c1, 255]);
        // Every parent texel contributes the same total weight: the
        // two-child mean equals the five-texel mean (52) before rounding.
        assert_eq!(f64::from(c0) + f64::from(c1), 104.0);
    }

    #[test]
    fn req_vis_003_one_wide_axis_clamps_to_edge() {
        // 1x2 -> 1x1: the single column is reused (clamp to edge).
        let data = [100, 0, 0, 0, 200, 0, 0, 100];
        let chain = generate_mips(&data, 1, 2, false).unwrap();
        assert_eq!(chain[1].rgba8, vec![150, 0, 0, 50]);
    }

    #[test]
    fn req_vis_003_srgb_checker_averages_in_linear_light() {
        // 1-pixel black / white checker: linear mean 0.5 -> byte 188, not 127.
        for size in [2u32, 4, 16, 64] {
            let mut data = Vec::new();
            for y in 0..size {
                for x in 0..size {
                    let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                    data.extend_from_slice(&[v, v, v, 255]);
                }
            }
            let chain = generate_mips(&data, size, size, true).unwrap();
            let last = chain.last().unwrap();
            assert_eq!((last.width, last.height), (1, 1));
            assert_eq!(last.rgba8, vec![188, 188, 188, 255], "size {size}");
            assert!((decode(188) - 0.5).abs() <= 0.003);
            // In value space the same checker averages to 128.
            let chain = generate_mips(&data, size, size, false).unwrap();
            assert_eq!(chain.last().unwrap().rgba8, vec![128, 128, 128, 255]);
        }
    }

    #[test]
    fn req_vis_003_srgb_alpha_is_value_space() {
        let data = [0, 0, 0, 0, 255, 255, 255, 255];
        let chain = generate_mips(&data, 2, 1, true).unwrap();
        assert_eq!(chain[1].rgba8, vec![188, 188, 188, 128]);
    }

    #[test]
    fn req_vis_003_srgb_hand_computed_value() {
        // 50 and 200: mean of the decoded values, re-encoded.
        let data = [50, 50, 50, 255, 200, 200, 200, 255];
        let chain = generate_mips(&data, 2, 1, true).unwrap();
        let expected = to_byte(linear_to_srgb(0.5 * (decode(50) + decode(200))) * 255.0);
        assert_eq!(expected, 150);
        assert_eq!(chain[1].rgba8[0], expected);
    }

    #[test]
    fn req_vis_003_transfer_functions_round_trip() {
        for b in 0..=255u8 {
            assert_eq!(to_byte(linear_to_srgb(decode(b)) * 255.0), b);
        }
        assert_eq!(linear_to_srgb(-1.0), 0.0);
        // Inputs above 1 clamp to 1 (the OETF of 1 is 1 up to f64 rounding).
        assert_eq!(linear_to_srgb(2.0), linear_to_srgb(1.0));
        assert!((linear_to_srgb(1.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn req_cab_002_invalid_images_are_errors() {
        let err = |r: Result<Vec<MipLevel>, GpuError>| {
            assert!(matches!(r, Err(GpuError::InvalidArgument(_))), "{r:?}");
        };
        err(generate_mips(&[], 0, 1, true));
        err(generate_mips(&[], 1, 0, true));
        err(generate_mips(&[0; 3], 1, 1, true));
        err(generate_mips(&[0; 5], 1, 1, false));
        err(generate_mips(&[0; 16], 2, 1, true));
        err(generate_mips(&[0; 4], 16_385, 1, true));
        err(generate_mips(&[0; 4], 1, 16_385, true));
        err(generate_mips(&[0; 4], u32::MAX, u32::MAX, true));
        assert!(validate_rgba8(&[0; 4], 1, 1).is_ok());
    }

    #[test]
    fn req_vis_003_footprint_weights_sum_to_parent_side() {
        for n in 1..64u32 {
            let c = (n / 2).max(1);
            let taps = axis_taps(n, c);
            assert_eq!(taps.len(), c as usize);
            let mut per_parent = vec![0u32; n as usize];
            for t in &taps {
                assert_eq!(t.weights.iter().sum::<u32>(), n, "n {n}");
                for (k, &w) in t.weights.iter().enumerate() {
                    if w > 0 {
                        per_parent[t.first as usize + k] += w;
                    }
                }
            }
            // Every parent texel weighs the same in total (c units).
            assert!(per_parent.iter().all(|&w| w == c), "n {n}: {per_parent:?}");
        }
    }

    /// REQ-VIS-004: `MaterialTextureSet::default()` is the empty set with
    /// unit scales.
    #[test]
    fn req_vis_004_material_texture_set_default() {
        let d = MaterialTextureSet::default();
        assert!(d.base_color.is_none());
        assert!(d.emissive.is_none());
        assert!(d.normal.is_none());
        assert!(d.metallic_roughness.is_none());
        assert!(d.occlusion.is_none());
        assert_eq!(d.emissive_scale, 1.0);
        assert_eq!(d.normal_scale, 1.0);
        assert_eq!(d.occlusion_strength, 1.0);
        assert!(validate_set_scalars(&d).is_ok());
    }

    /// REQ-VIS-004 (deliverable 8): bad scalars are `InvalidArgument`.
    #[test]
    fn req_vis_004_set_scalars_are_validated() {
        let bad = |set: MaterialTextureSet<'_>| {
            let r = validate_set_scalars(&set);
            assert!(matches!(r, Err(GpuError::InvalidArgument(_))), "{set:?}");
        };
        let d = MaterialTextureSet::default();
        for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, -1e-30] {
            bad(MaterialTextureSet {
                emissive_scale: v,
                ..d
            });
            bad(MaterialTextureSet {
                normal_scale: v,
                ..d
            });
        }
        for v in [f32::NAN, f32::INFINITY, -0.001, 1.0001, 2.0] {
            bad(MaterialTextureSet {
                occlusion_strength: v,
                ..d
            });
        }
        for (e, n, o) in [(0.0, 0.0, 0.0), (1e6, 3.0, 1.0), (2.5, 0.5, 0.25)] {
            let set = MaterialTextureSet {
                emissive_scale: e,
                normal_scale: n,
                occlusion_strength: o,
                ..d
            };
            assert!(validate_set_scalars(&set).is_ok());
        }
    }

    /// REQ-VIS-004 (deliverable 4): byte 128 decodes to exactly 0, 255 to
    /// exactly 1, 0 to −1 (clamped); the identity texel is exactly
    /// (0, 0, 1); the scale applies to x and y only.
    #[test]
    fn req_vis_004_normal_decode_exact_points() {
        assert_eq!(decode_normal_texel([128, 128, 255], 1.0), [0.0, 0.0, 1.0]);
        assert_eq!(decode_normal_texel([128, 128, 255], 7.0), [0.0, 0.0, 1.0]);
        assert_eq!(decode_normal_texel([255, 128, 128], 1.0), [1.0, 0.0, 0.0]);
        assert_eq!(decode_normal_texel([128, 0, 128], 1.0), [0.0, -1.0, 0.0]);
        // z below 128 clamps to 0; all-128 is degenerate -> (0, 0, 1).
        assert_eq!(decode_normal_texel([128, 128, 0], 1.0), [0.0, 0.0, 1.0]);
        assert_eq!(decode_normal_texel([128, 128, 128], 1.0), [0.0, 0.0, 1.0]);
        assert_eq!(decode_normal_texel([0, 128, 0], 1.0), [-1.0, 0.0, 0.0]);
        // Scale 0 removes the perturbation.
        assert_eq!(decode_normal_texel([255, 0, 200], 0.0), [0.0, 0.0, 1.0]);
        // 45° tilt: x = z = 1 before normalising; scale 2 doubles x.
        let n = decode_normal_texel([255, 128, 255], 1.0);
        assert!((n[0] - core::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert!((n[2] - core::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        let n = decode_normal_texel([255, 128, 255], 2.0);
        assert!((n[0] / n[2] - 2.0).abs() < 1e-6);
    }

    /// REQ-VIS-004: the WGSL `decode_normal` matches the CPU mirror's
    /// formula (the constants appear verbatim in the shader).
    #[test]
    fn req_vis_004_shader_decode_uses_byte_128_zero() {
        let src = include_str!("shaders/forward.wgsl");
        assert!(src.contains("c.xy * 255.0 - vec2<f32>(128.0)"));
        assert!(src.contains("(c.z * 255.0 - 128.0) / 127.0"));
        assert!(src.contains("d / 127.0"));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        /// Random sizes and bytes (bounded): never panics; valid inputs give
        /// a well-formed chain whose 1x1 level of a constant image is that
        /// constant (REQ-CAB-002: untrusted art, R11).
        #[test]
        fn req_cab_002_random_inputs_never_panic(
            w in 0u32..40,
            h in 0u32..40,
            bytes in proptest::collection::vec(any::<u8>(), 0..7000),
            srgb in any::<bool>(),
        ) {
            let r = generate_mips(&bytes, w, h, srgb);
            let ok = w > 0 && h > 0 && bytes.len() == (w * h * 4) as usize;
            prop_assert_eq!(r.is_ok(), ok);
            // A correctly sized buffer always succeeds.
            if w > 0 && h > 0 {
                let mut data = bytes.clone();
                data.resize((w * h * 4) as usize, 7);
                let chain = generate_mips(&data, w, h, srgb).unwrap();
                prop_assert_eq!(chain.len() as u32, 32 - w.max(h).leading_zeros());
                for (k, l) in chain.iter().enumerate() {
                    prop_assert_eq!(l.width, (w >> k).max(1));
                    prop_assert_eq!(l.height, (h >> k).max(1));
                    prop_assert_eq!(l.rgba8.len(), (l.width * l.height * 4) as usize);
                }
            }
        }

        #[test]
        fn req_vis_003_constant_image_stays_constant(
            w in 1u32..50,
            h in 1u32..50,
            px in any::<[u8; 4]>(),
            srgb in any::<bool>(),
        ) {
            let chain = generate_mips(&solid(w, h, px), w, h, srgb).unwrap();
            let last = chain.last().unwrap();
            prop_assert_eq!((last.width, last.height), (1, 1));
            for (&got, &want) in last.rgba8.iter().zip(&px) {
                prop_assert!((i16::from(got) - i16::from(want)).abs() <= 1);
            }
        }

        /// REQ-VIS-004: the decoded normal is unit length, has z >= 0, is
        /// monotonic in each of r and g, and odd about byte 128.
        #[test]
        fn req_vis_004_normal_decode_properties(
            r in any::<u8>(),
            g in any::<u8>(),
            b in any::<u8>(),
            scale in 0.0f32..4.0,
        ) {
            let n = decode_normal_texel([r, g, b], scale);
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            prop_assert!((len - 1.0).abs() < 1e-5, "{n:?}");
            prop_assert!(n[2] >= 0.0);
            prop_assert!(n.iter().all(|v| v.is_finite()));
            if r < 255 {
                let m = decode_normal_texel([r + 1, g, b], scale);
                prop_assert!(m[0] >= n[0], "x not monotonic: {n:?} {m:?}");
            }
            if g < 255 {
                let m = decode_normal_texel([r, g + 1, b], scale);
                prop_assert!(m[1] >= n[1], "y not monotonic: {n:?} {m:?}");
            }
            // Mirror symmetry about 128 (bytes 1..=255).
            if r >= 1 {
                let m = decode_normal_texel([255 - r + 1, g, b], scale);
                prop_assert!((m[0] + n[0]).abs() < 1e-6, "{n:?} {m:?}");
            }
            if r == 128 {
                prop_assert_eq!(n[0], 0.0);
            }
            if g == 128 {
                prop_assert_eq!(n[1], 0.0);
            }
        }
    }
}

#[cfg(all(test, feature = "gpu-tests"))]
mod gpu_tests {
    //! The textured 3D pass on a real adapter (REQ-VIS-003, REQ-CAB-002;
    //! #93 acceptance 7a–7d, 7f), D30 order: analytic pixel assertions,
    //! then sample images for the visual checklist (written to the cargo
    //! target directory, never the repository). SKIP without an adapter
    //! unless PIN_REQUIRE_GPU=1.
    use super::*;
    use crate::gpu::{GpuContext, shared_context_for_tests};
    use crate::pbr::math::{IDENTITY, Mat4, PbrCamera, transform_point};
    use crate::pbr::{
        DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MeshGeometry,
        MeshId, PbrRenderer, PointLight, model_view_proj,
    };

    const SIZE: u32 = 96;
    const QUAD: f32 = 1.0;
    const CAM_Z: f32 = 2.0;
    const FOV_DEG: f32 = 30.0;
    /// Light on the axis at distance D from the quad plane, intensity I.
    const D: f32 = 10.0;
    const I: f32 = 100.0;

    fn gpu(test: &str) -> Option<&'static GpuContext> {
        shared_context_for_tests(test)
    }

    fn camera_at(z: f32) -> PbrCamera {
        PbrCamera::look_at(
            [0.0, 0.0, z],
            [0.0; 3],
            [0.0, 1.0, 0.0],
            FOV_DEG.to_radians(),
            1.0,
            0.05,
            100.0,
        )
    }

    /// Exact sRGB decode of a byte (f32).
    fn dec(b: u8) -> f32 {
        srgb_to_linear(f64::from(b) / 255.0) as f32
    }

    /// The quad with UVs `uv_max · ((x / size + 0.5), (0.5 − y / size))`:
    /// UV (0, 0) at the top-left corner (+y up on screen), v down.
    fn upload_uv_quad(r: &mut PbrRenderer, uv_max: f32) -> MeshId {
        let q = MeshGeometry::quad(QUAD);
        let uvs: Vec<[f32; 2]> = q
            .positions
            .iter()
            .map(|p| [uv_max * (p[0] / QUAD + 0.5), uv_max * (0.5 - p[1] / QUAD)])
            .collect();
        r.upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
            .expect("uv quad")
    }

    /// Pixel position `(x, y)` (row 0 = top) of world point `p`.
    fn to_px(cam: &PbrCamera, p: [f32; 3]) -> (f32, f32) {
        let m = model_view_proj(cam, &IDENTITY);
        let c = transform_point(&m, p);
        let w = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
        let (nx, ny) = (c[0] / w, c[1] / w);
        (
            (nx * 0.5 + 0.5) * SIZE as f32,
            (0.5 - ny * 0.5) * SIZE as f32,
        )
    }

    /// Pixel rectangle `[x0, x1) × [y0, y1)` of the quad's UV rectangle
    /// `[u0, u1] × [v0, v1]` (for UVs spanning `0..uv_max`), shrunk by
    /// `margin` pixels.
    fn uv_rect(
        cam: &PbrCamera,
        uv_max: f32,
        (u0, v0, u1, v1): (f32, f32, f32, f32),
        margin: f32,
    ) -> (u32, u32, u32, u32) {
        let world = |u: f32, v: f32| [(u / uv_max - 0.5) * QUAD, (0.5 - v / uv_max) * QUAD, 0.0];
        let (ax, ay) = to_px(cam, world(u0, v0));
        let (bx, by) = to_px(cam, world(u1, v1));
        let x0 = (ax.min(bx) + margin).ceil() as u32;
        let y0 = (ay.min(by) + margin).ceil() as u32;
        let x1 = (ax.max(bx) - margin).floor() as u32;
        let y1 = (ay.max(by) - margin).floor() as u32;
        assert!(x1 > x0 + 2 && y1 > y0 + 2, "region too small");
        (x0, y0, x1, y1)
    }

    /// A `size`² image of 2×2 flat blocks (TL, TR, BL, BR), row 0 = top.
    fn blocks(size: u32, colours: [[u8; 3]; 4]) -> Vec<u8> {
        let mut data = Vec::with_capacity((size * size * 4) as usize);
        for y in 0..size {
            for x in 0..size {
                let k = usize::from(x >= size / 2) + 2 * usize::from(y >= size / 2);
                let c = colours[k];
                data.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        data
    }

    fn checker(size: u32) -> Vec<u8> {
        let mut data = Vec::with_capacity((size * size * 4) as usize);
        for y in 0..size {
            for x in 0..size {
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                data.extend_from_slice(&[v, v, v, 255]);
            }
        }
        data
    }

    const COLOURS: [[u8; 3]; 4] = [[200, 40, 40], [40, 200, 40], [40, 40, 200], [230, 220, 60]];

    fn frame<'a>(
        cam: &'a PbrCamera,
        lights: &'a [PointLight],
        draws: &'a [DrawItem],
    ) -> FrameDesc<'a> {
        FrameDesc {
            camera: cam,
            lights,
            draws,
            environment: Environment::BLACK,
            gi: [0.0; 4],
            clear: [0.0, 0.0, 0.0, 1.0],
        }
    }

    fn quad_draw(mesh: MeshId, albedo: [f32; 3]) -> DrawItem {
        DrawItem {
            mesh,
            model: IDENTITY,
            material: MaterialParams::lambert(albedo),
            transparent: false,
            emission: 0.0,
            double_sided: false,
        }
    }

    fn rel_close(got: f32, want: f32, tol: f32) -> bool {
        (got - want).abs() <= tol * want.abs() + 2e-3 * want.abs().max(1e-3)
    }

    /// Writes `img` (scaled by `exposure`) as a PNG under the cargo target
    /// directory (or the temp dir) for the visual checklist; returns the path.
    fn save(img: &HdrImage, name: &str, exposure: f32) -> std::path::PathBuf {
        let dir = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("kp013_visual");
        std::fs::create_dir_all(&dir).expect("visual dir");
        let scaled = HdrImage {
            width: img.width,
            height: img.height,
            pixels: img
                .pixels
                .iter()
                .map(|p| [p[0] * exposure, p[1] * exposure, p[2] * exposure, 1.0])
                .collect(),
        };
        let path = dir.join(name);
        image::save_buffer(
            &path,
            &scaled.to_srgb8(),
            img.width,
            img.height,
            image::ExtendedColorType::Rgba8,
        )
        .expect("write png");
        println!("[kp013] wrote {}", path.display());
        path
    }

    /// 7a (REQ-VIS-003): a 2×2 sRGB colour checker (64² texels, flat
    /// blocks) on a face-on quad under one light: each quadrant's interior
    /// mean = decoded albedo × I / (π d²) within 3 %; texel block (0, 0)
    /// appears top-left. Repeated with MSAA ×4.
    #[test]
    fn req_vis_003_checker_quadrants_match_analytic_lighting() {
        let Some(ctx) = gpu("req_vis_003_checker_quadrants_match_analytic_lighting") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let mesh = upload_uv_quad(&mut r, 1.0);
        let data = blocks(64, COLOURS);
        let tex = TextureImage {
            width: 64,
            height: 64,
            rgba8: &data,
            wrap: TextureWrap::Clamp,
        };
        let id = r.create_material_textures(Some(tex), None, 0.0).unwrap();
        let cam = camera_at(CAM_Z);
        let lights = [PointLight::new([0.0, 0.0, D], [1.0; 3], I, 1000.0 * D)];
        let draws = [quad_draw(mesh, [1.0, 1.0, 1.0])];
        let ratio = D / (1000.0 * D);
        let window = (1.0 - ratio.powi(4)).powi(2);
        let e = I * window / (core::f32::consts::PI * D * D);
        for samples in [1u32, 4] {
            r.set_msaa_samples(samples).unwrap();
            let img = r
                .render_textured_to_image(ctx, &frame(&cam, &lights, &draws), &[Some(id)])
                .unwrap();
            if samples == 1 {
                save(&img, "kp013_checker_lit.png", 2.5);
            }
            let quads = [
                (0.0, 0.0, 0.5, 0.5),
                (0.5, 0.0, 1.0, 0.5),
                (0.0, 0.5, 0.5, 1.0),
                (0.5, 0.5, 1.0, 1.0),
            ];
            for (k, uv) in quads.into_iter().enumerate() {
                let (x0, y0, x1, y1) = uv_rect(&cam, 1.0, uv, 2.0);
                let mean = img.region_mean(x0, y0, x1, y1);
                for c in 0..3 {
                    let want = dec(COLOURS[k][c]) * e;
                    assert!(
                        (mean[c] - want).abs() <= 0.03 * want,
                        "samples {samples} quadrant {k} channel {c}: {} vs {want}",
                        mean[c]
                    );
                }
            }
        }
    }

    /// 7b (REQ-VIS-003, REQ-CAB-002): an emissive texture, black
    /// environment, no lights, draw emissive 0, scale s: every interior
    /// pixel = decoded value × s (1 % plus f16 rounding); with a draw
    /// emissive e as well, every interior pixel = e + decoded × s.
    #[test]
    fn req_vis_003_emissive_texture_adds_decoded_value_times_scale() {
        let Some(ctx) = gpu("req_vis_003_emissive_texture_adds_decoded_value_times_scale") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let mesh = upload_uv_quad(&mut r, 1.0);
        let data = blocks(64, COLOURS);
        let tex = TextureImage {
            width: 64,
            height: 64,
            rgba8: &data,
            wrap: TextureWrap::Clamp,
        };
        let s = 3.5;
        let id = r.create_material_textures(None, Some(tex), s).unwrap();
        let cam = camera_at(CAM_Z);
        for draw_emissive in [[0.0f32; 3], [0.2, 0.5, 1.5]] {
            let mut draw = quad_draw(mesh, [1.0, 1.0, 1.0]);
            draw.material.emissive = draw_emissive;
            let draws = [draw];
            let img = r
                .render_textured_to_image(ctx, &frame(&cam, &[], &draws), &[Some(id)])
                .unwrap();
            if draw_emissive == [0.0; 3] {
                save(&img, "kp013_emissive.png", 0.3);
            }
            let quads = [
                (0.0, 0.0, 0.5, 0.5),
                (0.5, 0.0, 1.0, 0.5),
                (0.0, 0.5, 0.5, 1.0),
                (0.5, 0.5, 1.0, 1.0),
            ];
            for (k, uv) in quads.into_iter().enumerate() {
                let (x0, y0, x1, y1) = uv_rect(&cam, 1.0, uv, 2.0);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let p = img.at(x, y);
                        for c in 0..3 {
                            let want = draw_emissive[c] + dec(COLOURS[k][c]) * s;
                            assert!(
                                rel_close(p[c], want, 0.01),
                                "emissive {draw_emissive:?} quadrant {k} ({x}, {y}) \
                                 channel {c}: {} vs {want}",
                                p[c]
                            );
                        }
                    }
                }
            }
            // Outside the quad: the clear colour, untouched.
            assert_eq!(img.at(0, 0), [0.0, 0.0, 0.0, 1.0]);
        }
    }

    /// A row of thin vertical strokes on an oblique print. Each pixel
    /// spans one texel across the strokes and eight along them. Resolve
    /// the two-pixel strokes, while still averaging fine lines along the
    /// compressed direction. Green is solid to catch sampling dropouts.
    /// The plain sampled path (no cabinet lighting) blurs the strokes to
    /// 0.5 with isotropic trilinear filtering; on a GPU adapter the
    /// material sampler's 16x hardware anisotropy resolves them instead
    /// (each pixel shows its own stroke: 0 or 1). The cabinet path keeps
    /// its own filter.
    #[test]
    fn req_vis_003_oblique_print_keeps_detail_on_the_short_axis() {
        let Some(ctx) = gpu("oblique_print") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let mesh = upload_uv_quad(&mut r, 1.0);
        let cam = camera_at(0.5 * SIZE as f32 / (64. * (FOV_DEG.to_radians() * 0.5).tan()));
        let data: Vec<_> = (0..512_u32)
            .flat_map(|y| {
                (0..64).flat_map(move |x| [255 * ((x / 2) % 2), 255, 255 * (y % 2) as u8, 255])
            })
            .collect();
        let tex = TextureImage {
            width: 64,
            height: 512,
            rgba8: &data,
            wrap: TextureWrap::Clamp,
        };
        let id = r.create_material_textures(Some(tex), None, 0.).unwrap();
        let draws = [quad_draw(mesh, [1.; 3])];
        let mut f = frame(&cam, &[], &draws);
        f.environment = Environment {
            sky: [1.; 3],
            horizon: [1.; 3],
            ground: [1.; 3],
        };
        for cabinet in [false, true] {
            r.set_cabinet_lighting(cabinet);
            let im = r.render_textured_to_image(ctx, &f, &[Some(id)]).unwrap();
            for y in 20..76 {
                for x in 20..76 {
                    let [red, green, blue, _] = im.at(x, y);
                    let (expected, tolerance) = if cabinet {
                        (0.25 + 0.5 * ((x / 2) % 2) as f32, 0.02)
                    } else if r.material_anisotropy() > 1 {
                        (((x / 2) % 2) as f32, 0.05)
                    } else {
                        (0.5, 0.02)
                    };
                    assert!(
                        (red - expected).abs() < tolerance,
                        "pixel {x},{y}: {red} vs {expected}"
                    );
                    assert!((green - 1.).abs() < 0.01 && (blue - 0.5).abs() < 0.01);
                }
            }
        }
    }

    /// 7c (REQ-VIS-003): a minified 1-pixel black / white checker (512²
    /// texels on 16×16 pixels, 32 texels per pixel), as emissive
    /// and as lit base colour: region mean 0.5 ± 2 % of the decoded-white
    /// expectation and every 4×4 sub-block within 2 % of the mean.
    #[test]
    fn req_vis_003_minified_checker_is_uniform_mid_grey() {
        let Some(ctx) = gpu("req_vis_003_minified_checker_is_uniform_mid_grey") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let mesh = upload_uv_quad(&mut r, 1.0);
        let data = checker(512);
        let tex = TextureImage {
            width: 512,
            height: 512,
            rgba8: &data,
            wrap: TextureWrap::Repeat,
        };
        let emissive = r.create_material_textures(None, Some(tex), 1.0).unwrap();
        let base = r.create_material_textures(Some(tex), None, 0.0).unwrap();
        // The quad spans 16 px of SIZE (NDC half-size 16 / SIZE):
        // 0.5 / (z · tan 15°) = 16 / SIZE.
        let z = 0.5 / ((16.0 / SIZE as f32) * (FOV_DEG.to_radians() * 0.5).tan());
        let cam = camera_at(z);
        let lights = [PointLight::new([0.0, 0.0, D], [1.0; 3], I, 1000.0 * D)];
        let e = I / (core::f32::consts::PI * D * D);
        for (name, id, white, lights) in [
            ("emissive", emissive, 1.0, &[][..]),
            ("base", base, e, &lights[..]),
        ] {
            let draws = [quad_draw(mesh, [1.0, 1.0, 1.0])];
            let img = r
                .render_textured_to_image(ctx, &frame(&cam, lights, &draws), &[Some(id)])
                .unwrap();
            if name == "emissive" {
                save(&img, "kp013_minified_checker.png", 1.0);
            }
            let world = |x: f32, y: f32| [x, y, 0.0];
            let (ax, ay) = to_px(&cam, world(-0.5, 0.5));
            let (bx, by) = to_px(&cam, world(0.5, -0.5));
            assert!(bx - ax <= 17.0 && bx - ax >= 15.0, "quad width {}", bx - ax);
            let (x0, y0) = ((ax + 2.0).ceil() as u32, (ay + 2.0).ceil() as u32);
            let (x1, y1) = (x0 + 12, y0 + 12);
            assert!(x1 as f32 <= bx - 1.0 && y1 as f32 <= by - 1.0);
            let mean = img.region_mean(x0, y0, x1, y1);
            for (c, &m) in mean.iter().take(3).enumerate() {
                assert!(
                    (m - 0.5 * white).abs() <= 0.02 * white,
                    "{name} channel {c}: mean {m} vs {}",
                    0.5 * white
                );
            }
            for by in (y0..y1).step_by(4) {
                for bx in (x0..x1).step_by(4) {
                    let m = img.region_mean(bx, by, bx + 4, by + 4);
                    for c in 0..3 {
                        assert!(
                            (m[c] - mean[c]).abs() <= 0.02 * mean[c],
                            "{name} block ({bx}, {by}) channel {c}: {} vs {}",
                            m[c],
                            mean[c]
                        );
                    }
                }
            }
        }
    }

    /// The colour of block texture `COLOURS` at UV `(u, v)` under `wrap`
    /// (cell centres only, away from block edges).
    fn expected_block(u: f32, v: f32, wrap: TextureWrap) -> [u8; 3] {
        let f = |t: f32| match wrap {
            TextureWrap::Repeat => t - t.floor(),
            TextureWrap::Clamp => t.clamp(0.0, 1.0),
        };
        let (u, v) = (f(u), f(v));
        COLOURS[usize::from(u >= 0.5) + 2 * usize::from(v >= 0.5)]
    }

    /// 7d (REQ-VIS-003, REQ-CAB-002): UVs over `[0, 2]²`: Repeat shows 2×2
    /// tiles, Clamp one tile and the edge texels past 1.
    #[test]
    fn req_cab_002_repeat_tiles_and_clamp_extends_edges() {
        let Some(ctx) = gpu("req_cab_002_repeat_tiles_and_clamp_extends_edges") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let mesh = upload_uv_quad(&mut r, 2.0);
        let data = blocks(16, COLOURS);
        let cam = camera_at(CAM_Z);
        let draws = [quad_draw(mesh, [1.0, 1.0, 1.0])];
        for wrap in [TextureWrap::Repeat, TextureWrap::Clamp] {
            let tex = TextureImage {
                width: 16,
                height: 16,
                rgba8: &data,
                wrap,
            };
            let id = r.create_material_textures(None, Some(tex), 1.0).unwrap();
            let img = r
                .render_textured_to_image(ctx, &frame(&cam, &[], &draws), &[Some(id)])
                .unwrap();
            let name = match wrap {
                TextureWrap::Repeat => "kp013_wrap_repeat.png",
                TextureWrap::Clamp => "kp013_wrap_clamp.png",
            };
            save(&img, name, 1.0);
            // 4×4 cells of half a tile each; their interiors are flat.
            for j in 0..4 {
                for i in 0..4 {
                    let (u0, v0) = (0.5 * i as f32, 0.5 * j as f32);
                    let rect = uv_rect(&cam, 2.0, (u0, v0, u0 + 0.5, v0 + 0.5), 3.0);
                    let mean = img.region_mean(rect.0, rect.1, rect.2, rect.3);
                    let want = expected_block(u0 + 0.25, v0 + 0.25, wrap);
                    for c in 0..3 {
                        let w = dec(want[c]);
                        assert!(
                            (mean[c] - w).abs() <= 0.02 * w + 1e-3,
                            "{wrap:?} cell ({i}, {j}) channel {c}: {} vs {w}",
                            mean[c]
                        );
                    }
                }
            }
        }
    }

    /// Deliverable 3 (REQ-VIS-003): the material sampler magnifies
    /// linearly in linear light. A 2×2 sRGB texture (Clamp) stretched over
    /// the quad: the corner regions (UV < 0.25 or > 0.75 on both axes) are
    /// flat at the decoded texel, the quad centre is the mean of the four
    /// decoded texels (filtering after the sRGB decode), and the rest of a
    /// quadrant is a ramp, not flat.
    #[test]
    fn req_vis_003_linear_magnification_of_a_2x2_texture() {
        let Some(ctx) = gpu("req_vis_003_linear_magnification_of_a_2x2_texture") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let mesh = upload_uv_quad(&mut r, 1.0);
        let data = blocks(2, COLOURS);
        let tex = TextureImage {
            width: 2,
            height: 2,
            rgba8: &data,
            wrap: TextureWrap::Clamp,
        };
        let id = r.create_material_textures(None, Some(tex), 1.0).unwrap();
        let cam = camera_at(CAM_Z);
        let draws = [quad_draw(mesh, [1.0; 3])];
        let img = r
            .render_textured_to_image(ctx, &frame(&cam, &[], &draws), &[Some(id)])
            .unwrap();
        // Flat corner: UV [0, 0.25)².
        let (x0, y0, x1, y1) = uv_rect(&cam, 1.0, (0.0, 0.0, 0.25, 0.25), 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let p = img.at(x, y);
                for (&got, &texel) in p.iter().zip(&COLOURS[0]) {
                    let want = dec(texel);
                    assert!(rel_close(got, want, 0.01), "corner ({x}, {y})");
                }
            }
        }
        // Centre: the four pixels around the quad centre are symmetric about
        // it, so their mean is the bilinear value there.
        let (cx, cy) = to_px(&cam, [0.0; 3]);
        let (cx, cy) = (cx.round() as u32, cy.round() as u32);
        let centre = img.region_mean(cx - 1, cy - 1, cx + 1, cy + 1);
        for (c, &got) in centre.iter().take(3).enumerate() {
            let want = COLOURS.iter().map(|k| dec(k[c])).sum::<f32>() / 4.0;
            assert!(
                rel_close(got, want, 0.01),
                "centre channel {c}: {got} vs {want}"
            );
        }
        // The rest of the top-left quadrant ramps towards the neighbours:
        // at UV (0.45, 0.1) red has fallen well below the texel value.
        let (px, py) = to_px(&cam, [0.45 - 0.5, 0.5 - 0.1, 0.0]);
        let p = img.at(px as u32, py as u32);
        assert!(p[0] < 0.9 * dec(COLOURS[0][0]), "ramp {p:?}");
        save(&img, "kp013_magnified_2x2.png", 1.0);
    }

    /// 7f (REQ-VIS-003): with no textures bound, `render_textured_to_image`
    /// with all `None` is bit for bit `render_to_image` (24-byte and UV
    /// meshes, opaque, double-sided, mirrored, transparent), also after
    /// material textures exist and with MSAA.
    #[test]
    fn req_vis_003_untextured_output_is_byte_identical() {
        let Some(ctx) = gpu("req_vis_003_untextured_output_is_byte_identical") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let sphere = MeshGeometry::uv_sphere(0.3, 24, 12);
        let s = r.upload_mesh(&sphere).unwrap();
        let q = upload_uv_quad(&mut r, 1.0);
        let mirrored: Mat4 = [
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.2, 0.0, -0.2, 1.0],
        ];
        let draws = [
            DrawItem::new(q, IDENTITY, MaterialKind::PlayfieldWood).with_double_sided(true),
            DrawItem::new(q, mirrored, MaterialKind::ChromeSteel),
            DrawItem::new(
                s,
                crate::pbr::math::translation([0.1, 0.1, 0.4]),
                MaterialKind::ClearAcrylic,
            ),
            DrawItem::new(
                q,
                crate::pbr::math::translation([0.0, 0.0, 0.2]),
                MaterialKind::ClearAcrylic,
            ),
        ];
        let cam = camera_at(CAM_Z);
        let lights = [
            PointLight::new([0.5, 0.5, 1.5], [1.0, 0.9, 0.8], 6.0, 20.0),
            PointLight::new([-0.6, -0.2, 1.0], [0.4, 0.6, 1.0], 3.0, 10.0),
        ];
        let f = FrameDesc {
            environment: Environment::STUDIO,
            gi: [1.0, 0.8, 0.6, 1.0],
            ..frame(&cam, &lights, &draws)
        };
        let none = [None; 4];
        let check = |r: &mut PbrRenderer, what: &str| {
            let a = r.render_to_image(ctx, &f).unwrap();
            let b = r.render_textured_to_image(ctx, &f, &none).unwrap();
            assert!(a.pixels.iter().any(|p| p[0] > 0.0), "{what}: empty render");
            let bits = |img: &HdrImage| -> Vec<u32> {
                img.pixels.iter().flatten().map(|v| v.to_bits()).collect()
            };
            assert_eq!(bits(&a), bits(&b), "{what}: not byte-identical");
        };
        check(&mut r, "before textures");
        let data = blocks(8, COLOURS);
        let tex = TextureImage {
            width: 8,
            height: 8,
            rgba8: &data,
            wrap: TextureWrap::Repeat,
        };
        r.create_material_textures(Some(tex), Some(tex), 1.0)
            .unwrap();
        check(&mut r, "after textures");
        r.set_msaa_samples(4).unwrap();
        check(&mut r, "msaa");
    }

    /// Textured transparent, double-sided and mirrored draws render (both
    /// pipelines families), and a default material (no images, scale 0)
    /// renders like the untextured draw within f16 rounding.
    #[test]
    fn req_vis_003_textured_draw_variants_render() {
        let Some(ctx) = gpu("req_vis_003_textured_draw_variants_render") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let q = upload_uv_quad(&mut r, 1.0);
        let plain = r.create_material_textures(None, None, 0.0).unwrap();
        let cam = camera_at(CAM_Z);
        let lights = [PointLight::new([0.0, 0.0, D], [1.0; 3], I, 1000.0 * D)];
        let draws = [quad_draw(q, [0.6, 0.5, 0.4])];
        let f = frame(&cam, &lights, &draws);
        let a = r.render_to_image(ctx, &f).unwrap();
        let b = r.render_textured_to_image(ctx, &f, &[Some(plain)]).unwrap();
        for (pa, pb) in a.pixels.iter().zip(&b.pixels) {
            for c in 0..3 {
                assert!((pa[c] - pb[c]).abs() <= 1e-3 * pa[c].abs().max(1e-3));
            }
        }
        // Transparent + double-sided + mirrored textured draws.
        let data = blocks(16, COLOURS);
        let tex = TextureImage {
            width: 16,
            height: 16,
            rgba8: &data,
            wrap: TextureWrap::Clamp,
        };
        let id = r
            .create_material_textures(Some(tex), Some(tex), 0.5)
            .unwrap();
        let mirrored: Mat4 = [
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let mut glass = DrawItem::new(
            q,
            crate::pbr::math::translation([0.0, 0.0, 0.3]),
            MaterialKind::ClearAcrylic,
        );
        glass.transparent = true;
        let draws = [
            DrawItem {
                model: mirrored,
                double_sided: true,
                ..quad_draw(q, [1.0; 3])
            },
            glass,
        ];
        let f = frame(&cam, &lights, &draws);
        let img = r
            .render_textured_to_image(ctx, &f, &[Some(id), Some(id)])
            .unwrap();
        // Mirrored in x: the top-left screen quadrant shows the TR block
        // (green) emission + lighting.
        let (x0, y0, x1, y1) = uv_rect(&cam, 1.0, (0.0, 0.0, 0.5, 0.5), 3.0);
        let m = img.region_mean(x0, y0, x1, y1);
        assert!(m[1] > m[0] && m[1] > m[2], "mirrored TL quadrant {m:?}");
        assert_eq!(r.stats().draws_skipped, 0);
    }

    /// Creation and encode errors are `InvalidArgument`, never a panic, and
    /// nothing is recorded (REQ-CAB-002: untrusted bundle art, R11).
    #[test]
    fn req_cab_002_invalid_inputs_are_errors() {
        let Some(ctx) = gpu("req_cab_002_invalid_inputs_are_errors") else {
            return;
        };
        let mut r = PbrRenderer::new(ctx, 16, 16).unwrap();
        let invalid = |res: Result<MaterialTexturesId, GpuError>| {
            assert!(matches!(res, Err(GpuError::InvalidArgument(_))), "{res:?}");
        };
        let px = [255u8; 16];
        let img = |w, h, bytes: &'static [u8]| TextureImage {
            width: w,
            height: h,
            rgba8: bytes,
            wrap: TextureWrap::Repeat,
        };
        static PX: [u8; 16] = [255; 16];
        invalid(r.create_material_textures(Some(img(2, 2, &PX[..15])), None, 1.0));
        invalid(r.create_material_textures(None, Some(img(0, 2, &PX[..0])), 1.0));
        invalid(r.create_material_textures(None, Some(img(16_385, 1, &PX[..])), 1.0));
        invalid(r.create_material_textures(None, None, f32::NAN));
        invalid(r.create_material_textures(None, None, f32::INFINITY));
        invalid(r.create_material_textures(None, None, -1.0));
        let ok = TextureImage {
            width: 2,
            height: 2,
            rgba8: &px,
            wrap: TextureWrap::Clamp,
        };
        let a = r.create_material_textures(Some(ok), None, 0.0).unwrap();
        let b = r.create_material_textures(None, Some(ok), 2.0).unwrap();
        assert_ne!(a, b, "ids are never reused");

        let plain = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
        let uv = upload_uv_quad(&mut r, 1.0);
        let cam = camera_at(CAM_Z);
        let draws = [quad_draw(plain, [1.0; 3]), quad_draw(uv, [1.0; 3])];
        let f = frame(&cam, &[], &draws);
        let frames = r.stats().frames;
        let err = |res: Result<HdrImage, GpuError>| {
            assert!(matches!(res, Err(GpuError::InvalidArgument(_))), "{res:?}");
        };
        err(r.render_textured_to_image(ctx, &f, &[None]));
        err(r.render_textured_to_image(ctx, &f, &[None, None, None]));
        err(r.render_textured_to_image(ctx, &f, &[Some(a), None]));
        err(r.render_textured_to_image(ctx, &f, &[None, Some(MaterialTexturesId(99))]));
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        assert!(matches!(
            r.encode_textured(&mut encoder, &f, &[Some(b), Some(b)]),
            Err(GpuError::InvalidArgument(_))
        ));
        assert_eq!(r.stats().frames, frames, "nothing recorded on error");
        r.encode_textured(&mut encoder, &f, &[None, Some(b)])
            .unwrap();
        ctx.queue().submit([encoder.finish()]);
        assert_eq!(r.stats().frames, frames + 1);
    }
}
