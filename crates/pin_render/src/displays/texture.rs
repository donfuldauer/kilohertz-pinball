//! Render-to-texture displays (KP-017, REQ-VIEW-002): the translite and the
//! score display drawn into sampleable textures for the 3D backbox.
//!
//! Display colour convention: each display owns one
//! texture with a full mip chain whose level 0
//! holds display-encoded (sRGB) bytes. Mip level 0 is drawn by the existing
//! renderer ([`BackglassRenderer`] / [`ScoreRenderer`]) over the whole
//! texture, exactly as `render_*_to_image` draws an offscreen image of the
//! same size. Levels 1.. are an area-weighted average of the level above
//! (the 2 × 2 box average for an exact 2:1 reduction; on an odd side every
//! texel contributes by its overlap), in one of two spaces chosen at
//! construction:
//!
//! * **Encoded mips** (`new`, the #97 default): the average is computed on
//!   the stored (display-encoded) bytes in integers with round-to-nearest,
//!   for the picture-in-picture path and readback consumers that treat the
//!   bytes as plain values.
//! * **Linear-light mips** (`new_linear_mips`, #115 KP-034 fix 1,
//!   REQ-VIEW-002): the level above is read through a single-level
//!   [`DISPLAY_TEXTURE_SRGB_FORMAT`] view (hardware sRGB decode), averaged
//!   with the same footprints and weights in `f32`, and written through a
//!   single-level sRGB view (hardware encode), so every level is the
//!   linear-light average of the level above, consistent with sampling
//!   through `sampled_view()` (the 3D backbox). Alpha is averaged as
//!   stored. Each browser backend allocates the texture directly in sRGB to support this
//!   without alternate views. Other devices lacking view formats fall back
//!   to encoded mips (`linear_mips()` is `false`).
//!
//! Encoded mips: each level is rounded to nearest on its own, from the
//! rounded bytes of the level above. The 1 × 1 level is therefore the
//! area-weighted average computed level by level: every texel of level 0
//! contributes to it, but it need not equal the original mean rounded once.
//! The area weighting keeps the mean of a level equal to the mean of the
//! level above before rounding, so each reduction moves the mean by at most
//! half a byte, and the 1 × 1 byte is within half a byte times the number of
//! reductions of the original mean. Example: a 5 × 1 image with red bytes
//! `[1, 1, 0, 0, 0]` reduces to `[1, 0]` and then `[1]`, while its mean 0.4
//! rounds to 0.
//!
//! A redraw happens only when the content changed (DMD
//! frame, LCD draw list, lamp levels per
//! [`BackglassRenderer::needs_redraw`]) or after `mark_dirty`; it redraws
//! level 0 and regenerates every mip in one submit. The GPU texture object is
//! created once and kept for the life of the display, so a material bound to
//! [`BackglassTexture::view`] / [`ScoreTexture::view`] never needs rebuilding.
//!
//! LCD images: the owner of an LCD [`ScoreTexture`] registers every image the
//! scenes' image layers use with [`ScoreTexture::set_image`] (keyed by the
//! layer's `file`). An image item whose file is not registered is skipped
//! when drawing: a missing bundle image never aborts rendering (untrusted
//! bundles, D25), and registering the file is the way to draw it.

use super::{
    BackglassDesc, BackglassRenderer, DisplayContent, DmdSpec, LcdSpec, RgbaImage,
    ScoreDisplayConfig, ScoreRenderer,
};
use crate::gpu::{GpuContext, GpuError};
use crate::topology::Rect;

/// Default format of the display textures: `Rgba8Unorm`, a non-sRGB format, so the
/// stored bytes are the display-encoded values the renderers write (the
/// colour convention of the displays module; no extra encode step). A
/// sampler reading it returns display-encoded values; the consumer decodes
/// to linear if it lights in linear space.
pub const DISPLAY_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The sRGB twin of [`DISPLAY_TEXTURE_FORMAT`] (`Rgba8UnormSrgb`): the
/// format of [`BackglassTexture::sampled_view`] and
/// [`ScoreTexture::sampled_view`] (#115 KP-034, REQ-VIEW-002). The bytes are
/// the same display-encoded values; a view in this format makes the
/// hardware decode them to linear before filtering, which is what a
/// consumer lighting in linear space (the PBR emissive slot) needs. The
/// display textures list it in their `view_formats` when the device
/// supports view formats (`DownlevelFlags::VIEW_FORMATS`). The browser uses this
/// format directly for linear-light mip chains.
pub const DISPLAY_TEXTURE_SRGB_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Number of mip levels of a full chain for a `width × height` texture:
/// `1 + floor(log2(max(width, height)))`, or 0 when either side is 0 (no
/// texture of that size exists).
pub fn mip_level_count(width: u32, height: u32) -> u32 {
    if width == 0 || height == 0 {
        return 0;
    }
    u32::BITS - width.max(height).leading_zeros()
}

/// Refuses a side of 0 or above `max` (the device's
/// `max_texture_dimension_2d`).
pub(super) fn check_texture_size(width: u32, height: u32, max: u32) -> Result<(), GpuError> {
    if width == 0 || height == 0 || width > max || height > max {
        return Err(GpuError::InvalidArgument(format!(
            "display texture size {width}x{height} (each side must be 1..={max})"
        )));
    }
    Ok(())
}

/// Refuses a score display `config` its renderer cannot build without a
/// wgpu panic: a DMD spec outside [`DmdSpec::new`]'s bounds, or whose dot
/// texture has a side above `max` (the device's `max_texture_dimension_2d`).
/// An LCD config creates no canvas-sized texture and is accepted.
fn check_score_config(config: &ScoreDisplayConfig, max: u32) -> Result<(), GpuError> {
    match *config {
        ScoreDisplayConfig::Dmd(spec) => {
            DmdSpec::new(spec.width, spec.height, spec.color)
                .map_err(|e| GpuError::InvalidArgument(format!("score display: {e}")))?;
            if spec.width > max || spec.height > max {
                return Err(GpuError::InvalidArgument(format!(
                    "score display: DMD dot texture {}x{} (each side must be 1..={max})",
                    spec.width, spec.height
                )));
            }
            Ok(())
        }
        ScoreDisplayConfig::Lcd(spec) => {
            // The canvas must be a valid `LcdSpec` (16..=8192 per side); the
            // device texture-size limit is checked separately on the target.
            LcdSpec::new(spec.width, spec.height)
                .map_err(|e| GpuError::InvalidArgument(format!("score display: {e}")))?;
            Ok(())
        }
    }
}

/// Refuses a backglass `desc` any of whose images or masks the renderer
/// would refuse (invalid per [`RgbaImage::is_valid`], or a side above `max`),
/// before anything is uploaded, so a failed construction queues no upload
/// (every image and mask is checked first, in layer order).
fn check_backglass_images(desc: &BackglassDesc, max: u32) -> Result<(), GpuError> {
    let check = |what: &str, i: usize, img: &RgbaImage| {
        if !img.is_valid() || img.width > max || img.height > max {
            return Err(GpuError::InvalidArgument(format!(
                "backglass layer {i} {what}: invalid image {}x{} (sides 1..={max}, pixels = w*h*4)",
                img.width, img.height
            )));
        }
        Ok(())
    };
    for (i, l) in desc.layers.iter().enumerate() {
        check("image", i, &l.image)?;
        if let Some(ll) = &l.lamp {
            check("mask", i, &ll.mask)?;
        }
    }
    Ok(())
}

/// Area-weighted mip step: one fullscreen triangle per level, reading the
/// level above with `textureLoad` and averaging its bytes with integer
/// weights, rounded to nearest (halves round up).
///
/// Per axis, a source side `s` maps to `t = max(1, s / 2)` destination
/// texels; destination texel `d` covers the source span
/// `[d * s / t, (d + 1) * s / t)` and each source texel is weighted by its
/// overlap with that span:
///
/// * `s` even (an exact 2:1 axis): texels `2d, 2d + 1`, weights `1, 1` of 2;
/// * `s` odd and above 1: texels `2d, 2d + 1, 2d + 2`, weights
///   `t - d, t, d + 1` of `s` (every texel of the axis contributes; with
///   `s = 3` the one destination texel covers the whole axis);
/// * `s == 1`: texel 0, weight 1 of 1.
///
/// The two axes combine as the product of their weights over the divisor
/// `D = Dx * Dy`; the result is `floor((S + floor(D / 2)) / D)` of the
/// weighted byte sum `S`, so an exact 2 × 2 reduction is
/// `(sum + 2) / 4`, the plain four-texel average. `S` can exceed 32 bits on
/// large odd sides, so it is carried as quotient and remainder per row
/// (every intermediate stays below `2.5 * D`, within `u32` for sides up to
/// 32 768). All arithmetic on bytes is integer, so the result is the same
/// on every adapter.
pub(crate) const MIP_WGSL: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn load_bytes(p: vec2<u32>, last: vec2<u32>) -> vec4<u32> {
    let c = textureLoad(src, vec2<i32>(min(p, last)), 0);
    return vec4<u32>(round(clamp(c, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0));
}

// Weights of the source texels 2d, 2d + 1, 2d + 2 for destination texel d
// of a source side s, and their divisor (w).
fn axis_weights(s: u32, d: u32) -> vec4<u32> {
    if (s == 1u) {
        return vec4<u32>(1u, 0u, 0u, 1u);
    }
    if ((s & 1u) == 0u) {
        return vec4<u32>(1u, 1u, 0u, 2u);
    }
    let t = s / 2u;
    return vec4<u32>(t - d, t, d + 1u, s);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = textureDimensions(src);
    let last = size - vec2<u32>(1u, 1u);
    let d = vec2<u32>(floor(pos.xy));
    let base = d * 2u;
    let wx = axis_weights(size.x, d.x);
    let wy = axis_weights(size.y, d.y);
    // S = dx * a + b with a = sum wy * (row / dx), b = sum wy * (row % dx).
    var a = vec4<u32>(0u);
    var b = vec4<u32>(0u);
    for (var j = 0u; j < 3u; j = j + 1u) {
        let wyj = wy[j];
        if (wyj == 0u) {
            continue;
        }
        var row = vec4<u32>(0u);
        for (var i = 0u; i < 3u; i = i + 1u) {
            let wxi = wx[i];
            if (wxi == 0u) {
                continue;
            }
            row = row + wxi * load_bytes(base + vec2<u32>(i, j), last);
        }
        a = a + wyj * (row / wx.w);
        b = b + wyj * (row % wx.w);
    }
    let den = wx.w * wy.w;
    let avg = a / wy.w + (wx.w * (a % wy.w) + b + den / 2u) / den;
    return vec4<f32>(avg) / 255.0;
}
"#;

/// Linear-light area-weighted mip step (#115 KP-034 fix 1, REQ-VIEW-002):
/// the same footprints and weights as [`MIP_WGSL`] (`axis_weights`, odd-side
/// rule included), computed in `f32` on the values `textureLoad` returns.
/// The source is bound through a single-level
/// [`DISPLAY_TEXTURE_SRGB_FORMAT`] view, so those values are hardware-decoded
/// linear light, and the target is a single-level sRGB view, so the hardware
/// encodes the linear average on write. Alpha is not sRGB-converted by the
/// hardware and is averaged as stored. Each axis is normalised by its own
/// divisor before the two are combined, so no sum grows beyond the
/// texel range.
pub(crate) const MIP_LINEAR_WGSL: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

// Browser backends store the sampled chain directly in sRGB. Convert the
// finished UNORM composition once, after all encoded-space OVER/ADD blends.
@fragment
fn copy_base(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(src, vec2<i32>(pos.xy), 0);
    let rgb = select(pow((c.rgb + 0.055) / 1.055, vec3<f32>(2.4)),
                     c.rgb / 12.92, c.rgb <= vec3<f32>(0.04045));
    return vec4<f32>(rgb, c.a);
}

fn axis_weights(s: u32, d: u32) -> vec4<u32> {
    if (s == 1u) {
        return vec4<u32>(1u, 0u, 0u, 1u);
    }
    if ((s & 1u) == 0u) {
        return vec4<u32>(1u, 1u, 0u, 2u);
    }
    let t = s / 2u;
    return vec4<u32>(t - d, t, d + 1u, s);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = textureDimensions(src);
    let last = size - vec2<u32>(1u, 1u);
    let d = vec2<u32>(floor(pos.xy));
    let base = d * 2u;
    let wx = axis_weights(size.x, d.x);
    let wy = axis_weights(size.y, d.y);
    var sum = vec4<f32>(0.0);
    for (var j = 0u; j < 3u; j = j + 1u) {
        let wyj = wy[j];
        if (wyj == 0u) {
            continue;
        }
        var row = vec4<f32>(0.0);
        for (var i = 0u; i < 3u; i = i + 1u) {
            let wxi = wx[i];
            if (wxi == 0u) {
                continue;
            }
            let p = min(base + vec2<u32>(i, j), last);
            row = row + f32(wxi) * textureLoad(src, vec2<i32>(p), 0);
        }
        sum = sum + f32(wyj) * (row / f32(wx.w));
    }
    return clamp(sum / f32(wy.w), vec4<f32>(0.0), vec4<f32>(1.0));
}
"#;

/// WGSL of the mip generator (for naga validation in tests).
#[cfg(test)]
pub(super) fn mip_shader_source() -> &'static str {
    MIP_WGSL
}

/// WGSL of the linear-light mip generator (for naga validation in tests).
#[cfg(test)]
fn mip_linear_shader_source() -> &'static str {
    MIP_LINEAR_WGSL
}

/// Per-axis weights `[w0, w1, w2, divisor]` of the source texels `2d`,
/// `2d + 1`, `2d + 2` for destination texel `d` of a source side `s`, as in
/// `axis_weights` of [`MIP_WGSL`].
#[cfg(test)]
pub(super) fn mip_axis_weights(s: u32, d: u32) -> [u32; 4] {
    if s == 1 {
        [1, 0, 0, 1]
    } else if s.is_multiple_of(2) {
        [1, 1, 0, 2]
    } else {
        let t = s / 2;
        [t - d, t, d + 1, s]
    }
}

/// CPU reference of one step of [`MIP_WGSL`]: the next level of the
/// `w × h` level `src` (row-major texels), with its size
/// `(max(1, w / 2), max(1, h / 2))`. Each byte is the area-weighted sum
/// `S` over the divisor `D` of [`mip_axis_weights`], computed exactly in
/// 64 bits and rounded to nearest with halves up: `(S + D / 2) / D`.
#[cfg(test)]
pub(super) fn mip_reference(src: &[[u8; 4]], w: u32, h: u32) -> (Vec<[u8; 4]>, u32, u32) {
    assert_eq!(src.len(), (w as usize) * (h as usize), "mip_reference size");
    let (w2, h2) = ((w / 2).max(1), (h / 2).max(1));
    let at = |x: u32, y: u32| src[(y.min(h - 1) * w + x.min(w - 1)) as usize];
    let mut out = Vec::with_capacity((w2 * h2) as usize);
    for y in 0..h2 {
        let wy = mip_axis_weights(h, y);
        for x in 0..w2 {
            let wx = mip_axis_weights(w, x);
            let den = u64::from(wx[3]) * u64::from(wy[3]);
            let mut texel = [0u8; 4];
            for (c, out_c) in texel.iter_mut().enumerate() {
                let mut sum = 0u64;
                for j in 0..3 {
                    for i in 0..3 {
                        let weight = u64::from(wx[i as usize]) * u64::from(wy[j as usize]);
                        sum += weight * u64::from(at(2 * x + i, 2 * y + j)[c]);
                    }
                }
                *out_c = u8::try_from((sum + den / 2) / den).expect("weighted mean of bytes");
            }
            out.push(texel);
        }
    }
    (out, w2, h2)
}

/// The final division of [`MIP_WGSL`] in its 32-bit form: given the weighted
/// row sums `rows[j] = (wy_j, sum_i wx_i * byte_ij)` and the divisors
/// `dx`, `dy`, returns `(S + D / 2) / D` for `S = sum_j wy_j * row_j`,
/// `D = dx * dy`, or `None` if any intermediate overflows `u32`.
#[cfg(test)]
pub(super) fn mip_split_divide(rows: &[(u32, u32)], dx: u32, dy: u32) -> Option<u32> {
    let (mut a, mut b) = (0u32, 0u32);
    for &(wy, row) in rows {
        a = a.checked_add(wy.checked_mul(row / dx)?)?;
        b = b.checked_add(wy.checked_mul(row % dx)?)?;
    }
    let den = dx.checked_mul(dy)?;
    let rest = dx
        .checked_mul(a % dy)?
        .checked_add(b)?
        .checked_add(den / 2)?;
    Some(a / dy + rest / den)
}

/// The texture, its views and the mip generator shared by both displays.
/// Level 0 holds display-encoded bytes (the display colour convention);
/// levels 1.. are encoded-space mips ([`MIP_WGSL`], the #97 default) or,
/// when built with `linear` on a device with view formats, linear-light mips
/// ([`MIP_LINEAR_WGSL`], #115 KP-034 fix 1) for consumers that sample
/// through `sampled_view`. The redraw encoder is created on, and submitted to, the device and queue
/// of the context the texture was created with (kept here), never a
/// caller's (#163 round 12, finding 21).
struct MipTexture {
    encoded: Option<Box<EncodedBase>>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// A 2D view of every level in [`DISPLAY_TEXTURE_SRGB_FORMAT`] when the
    /// device supports view formats; otherwise a second
    /// [`DISPLAY_TEXTURE_FORMAT`] view (`sampled_srgb` false).
    sampled_view: wgpu::TextureView,
    /// Whether `sampled_view` is in [`DISPLAY_TEXTURE_SRGB_FORMAT`].
    sampled_srgb: bool,
    /// One single-level view per mip level (render targets).
    level_views: Vec<wgpu::TextureView>,
    /// Whether the mips are linear-light averages ([`MIP_LINEAR_WGSL`]).
    linear_mips: bool,
    /// With `linear_mips`: one single-level [`DISPLAY_TEXTURE_SRGB_FORMAT`]
    /// view per mip level (mip sources and targets); otherwise empty.
    srgb_level_views: Vec<wgpu::TextureView>,
    /// `mip_groups[k]` binds level `k` as the source of level `k + 1`
    /// (through its sRGB view with `linear_mips`).
    mip_groups: Vec<wgpu::BindGroup>,
    mip_pipeline: wgpu::RenderPipeline,
    size: (u32, u32),
    redraws: u64,
}

struct EncodedBase {
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
}

impl MipTexture {
    /// A `width × height` texture with a full chain, every level transparent
    /// black. `linear` asks for linear-light mips; it is honoured only when
    /// the device supports view formats or is a browser backend.
    fn new(
        ctx: &GpuContext,
        label: &str,
        width: u32,
        height: u32,
        linear: bool,
    ) -> Result<MipTexture, GpuError> {
        Self::build(
            ctx,
            label,
            width,
            height,
            linear,
            linear && cfg!(target_arch = "wasm32"),
        )
    }

    fn build(
        ctx: &GpuContext,
        label: &str,
        width: u32,
        height: u32,
        linear: bool,
        direct_srgb: bool,
    ) -> Result<Self, GpuError> {
        let device = ctx.device();
        check_texture_size(width, height, device.limits().max_texture_dimension_2d)?;
        let levels = mip_level_count(width, height);
        // The sRGB view format needs `VIEW_FORMATS` (missing on some
        // downlevel backends, where listing it would be a validation error).
        let view_formats_supported = ctx
            .adapter()
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::VIEW_FORMATS);
        // WebGL2 cannot reinterpret UNORM as sRGB. Both browsers render
        // to a temporary UNORM level before populating the sampled chain.
        let sampled_srgb = view_formats_supported || direct_srgb;
        let view_formats: &[wgpu::TextureFormat] = if view_formats_supported && !direct_srgb {
            &[DISPLAY_TEXTURE_SRGB_FORMAT]
        } else {
            &[]
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if direct_srgb {
                DISPLAY_TEXTURE_SRGB_FORMAT
            } else {
                DISPLAY_TEXTURE_FORMAT
            },
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some(label),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });
        let sampled_view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some(label),
            format: sampled_srgb.then_some(DISPLAY_TEXTURE_SRGB_FORMAT),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });
        let level_views: Vec<wgpu::TextureView> = (0..levels)
            .map(|k| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("display texture level"),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_mip_level: k,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        // Linear-light mips need sRGB single-level views.
        let linear_mips = linear && sampled_srgb;
        let srgb_level_views: Vec<wgpu::TextureView> = if linear_mips {
            (0..levels)
                .map(|k| {
                    texture.create_view(&wgpu::TextureViewDescriptor {
                        label: Some("display texture level (sRGB)"),
                        format: Some(DISPLAY_TEXTURE_SRGB_FORMAT),
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_mip_level: k,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let (mip_source, mip_format, mip_views) = if linear_mips {
            (
                MIP_LINEAR_WGSL,
                DISPLAY_TEXTURE_SRGB_FORMAT,
                &srgb_level_views,
            )
        } else {
            (MIP_WGSL, DISPLAY_TEXTURE_FORMAT, &level_views)
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("display mips"),
            source: wgpu::ShaderSource::Wgsl(mip_source.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("display mips"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("display mips"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("display mips"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: mip_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let mip_pipeline = pipeline("fs");
        let bind = |v: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("display mips"),
                layout: &layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(v),
                }],
            })
        };
        let mip_groups = mip_views
            .iter()
            .take(mip_views.len().saturating_sub(1))
            .map(bind)
            .collect();
        let encoded = direct_srgb.then(|| {
            let base = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("encoded display composition"),
                size: texture.size(),
                dimension: wgpu::TextureDimension::D2,
                mip_level_count: 1,
                sample_count: 1,
                format: DISPLAY_TEXTURE_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = base.create_view(&Default::default());
            Box::new(EncodedBase {
                group: bind(&view),
                pipeline: pipeline("copy_base"),
                view,
            })
        });
        let t = MipTexture {
            encoded,
            device: device.clone(),
            queue: ctx.queue().clone(),
            texture,
            view,
            sampled_view,
            sampled_srgb,
            level_views,
            linear_mips,
            srgb_level_views,
            mip_groups,
            mip_pipeline,
            size: (width, height),
            redraws: 0,
        };
        // Every level starts transparent black.
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("display texture clear"),
        });
        for v in &t.level_views {
            clear_pass(&mut encoder, v);
        }
        t.queue.submit([encoder.finish()]);
        Ok(t)
    }

    fn levels(&self) -> u32 {
        self.level_views.len() as u32
    }

    /// Clears level 0, records `draw` into it over the whole texture,
    /// regenerates every mip and submits it all at once, on the owning
    /// device and queue.
    fn redraw(
        &mut self,
        draw: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::TextureView, (u32, u32), Rect),
    ) {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("display texture redraw"),
            });
        let (w, h) = self.size;
        // Clearing first makes level 0 match `render_*_to_image`, which draws
        // into a freshly cleared texture.
        let base = self
            .encoded
            .as_ref()
            .map_or(&self.level_views[0], |e| &e.view);
        clear_pass(&mut encoder, base);
        draw(&mut encoder, base, self.size, Rect::new(0, 0, w, h));
        let mip_targets = if self.linear_mips {
            &self.srgb_level_views
        } else {
            &self.level_views
        };
        let copy = self
            .encoded
            .iter()
            .map(|e| (&mip_targets[0], &e.group, &e.pipeline));
        let levels = mip_targets
            .iter()
            .skip(1)
            .zip(&self.mip_groups)
            .map(|(dst, group)| (dst, group, &self.mip_pipeline));
        for (dst, group, pipeline) in copy.chain(levels) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("display mip"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: dst,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.redraws += 1;
    }
}

/// A pass that clears `view` to transparent black.
fn clear_pass(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
    let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("display texture clear"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
}

/// The translite (layers, lamp masks, flashers) rendered into a sampleable
/// mip-mapped texture for the 3D backbox (REQ-VIEW-002).
pub struct BackglassTexture {
    composite_behind: Option<usize>,
    renderer: BackglassRenderer,
    target: MipTexture,
}

impl BackglassTexture {
    /// Builds the renderer for [`DISPLAY_TEXTURE_FORMAT`] and a
    /// `width × height` texture with [`mip_level_count`] levels, every level
    /// transparent black. A side of 0 or above the device's
    /// `max_texture_dimension_2d`, or an image refused by
    /// [`BackglassRenderer::new`], is a [`GpuError::InvalidArgument`]. Every
    /// layer image and lamp mask is validated (valid per
    /// [`RgbaImage::is_valid`], sides within the device limit) before any
    /// upload is queued, so a failed construction queues nothing.
    ///
    /// The mips are encoded-space averages of the display-encoded bytes (the
    /// #97 behaviour, for the picture-in-picture path and readback
    /// consumers); see [`new_linear_mips`](Self::new_linear_mips) for a
    /// texture sampled through [`sampled_view`](Self::sampled_view).
    pub fn new(
        ctx: &GpuContext,
        desc: &BackglassDesc,
        width: u32,
        height: u32,
    ) -> Result<BackglassTexture, GpuError> {
        Self::build(ctx, desc, width, height, false)
    }

    /// [`new`](Self::new) with linear-light mips (#115 KP-034 fix 1,
    /// REQ-VIEW-002): level 0 still holds display-encoded bytes, and every
    /// level 1.. is the area-weighted average of the level above computed in
    /// linear light (decoded from sRGB, averaged, re-encoded), so sampling
    /// [`sampled_view`](Self::sampled_view) of a minified texture gives the
    /// same linear brightness as level 0. Same arguments and errors as
    /// [`new`](Self::new). The browser uses an sRGB target. On other devices without
    /// `DownlevelFlags::VIEW_FORMATS` it falls back to encoded mips
    /// ([`linear_mips`](Self::linear_mips) is `false`).
    pub fn new_linear_mips(
        ctx: &GpuContext,
        desc: &BackglassDesc,
        width: u32,
        height: u32,
    ) -> Result<BackglassTexture, GpuError> {
        Self::build(ctx, desc, width, height, true)
    }

    fn build(
        ctx: &GpuContext,
        desc: &BackglassDesc,
        width: u32,
        height: u32,
        linear: bool,
    ) -> Result<BackglassTexture, GpuError> {
        check_texture_size(
            width,
            height,
            ctx.device().limits().max_texture_dimension_2d,
        )?;
        check_backglass_images(desc, ctx.device().limits().max_texture_dimension_2d)?;
        let target = MipTexture::new(ctx, "backglass texture", width, height, linear)?;
        let renderer = BackglassRenderer::new(ctx, DISPLAY_TEXTURE_FORMAT, desc)?;
        Ok(BackglassTexture {
            renderer,
            target,
            composite_behind: None,
        })
    }

    /// Redraws level 0 with `lamps` (indexed by `LampId`) and regenerates
    /// every mip, in one submit, only when
    /// [`BackglassRenderer::needs_redraw`] says so (first call, after
    /// [`mark_dirty`](Self::mark_dirty), or a referenced lamp moved by at
    /// least [`LAMP_REDRAW_EPSILON`](super::LAMP_REDRAW_EPSILON)). Returns
    /// whether it redrew; otherwise no GPU work is recorded and nothing is
    /// allocated.
    ///
    /// `ctx` must be the context `self` was created with. The redraw is
    /// recorded on that creating context's device and submitted to its
    /// queue (both kept by `self`), never `ctx`'s (#163 round 12, finding
    /// 21).
    pub fn update(&mut self, ctx: &GpuContext, lamps: &[f32]) -> bool {
        let _ = ctx; // the owning device and queue are used (see above)
        self.update_on_owner(lamps)
    }

    /// [`update`](Self::update) without a context argument (#115 KP-034):
    /// the same redraw on the device and queue `self` was created with, for
    /// an owner that keeps only those (the table renderer's frame path has
    /// a queue, not the [`GpuContext`]).
    pub fn update_on_owner(&mut self, lamps: &[f32]) -> bool {
        if self.composite_behind.take().is_none() && !self.renderer.needs_redraw(lamps) {
            return false;
        }
        let renderer = &mut self.renderer;
        self.target.redraw(|encoder, view, size, viewport| {
            renderer.encode(encoder, view, size, viewport, lamps);
        });
        true
    }

    /// Composites a mini-playfield between the translite layers, then
    /// regenerates the complete mip chain for sampling by the cabinet.
    /// Construct `scene` on the same device for [`DISPLAY_TEXTURE_FORMAT`].
    /// The caller tracks moving parts and passes `moved` when they change.
    /// If allocating the 3D target fails, keep the ordinary translite.
    pub fn update_with_backbox(
        &mut self,
        lamps: &[f32],
        scene: &mut crate::backbox::BackboxRenderer,
        behind: usize,
        moved: bool,
    ) -> bool {
        if !moved && self.composite_behind == Some(behind) && !self.renderer.needs_redraw(lamps) {
            return false;
        }
        let renderer = &mut self.renderer;
        self.target.redraw(|encoder, view, size, viewport| {
            if let Err(e) = crate::backbox::encode_backglass_with_backbox(
                encoder, view, size, viewport, lamps, renderer, behind, scene,
            ) {
                self.composite_behind = None;
                eprintln!("backbox texture: {e}");
                renderer.encode(encoder, view, size, viewport, lamps);
            } else {
                self.composite_behind = Some(behind);
            }
        });
        true
    }

    /// Makes the next [`update`](Self::update) redraw.
    pub fn mark_dirty(&mut self) {
        self.renderer.mark_dirty();
    }

    /// The texture; the same object for the life of `self`.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.target.texture
    }

    /// A 2D view of every mip level, for sampling.
    pub fn view(&self) -> &wgpu::TextureView {
        &self.target.view
    }

    /// A 2D view of every mip level in [`DISPLAY_TEXTURE_SRGB_FORMAT`]
    /// (#115 KP-034, REQ-VIEW-002): sampling it returns linear values,
    /// decoded by the hardware before filtering, for a consumer that
    /// lights in linear space (the backbox's emissive material). The same
    /// texture as [`view`](Self::view), so it never needs rebuilding. On a
    /// device without alternate views or direct sRGB storage it is a
    /// [`DISPLAY_TEXTURE_FORMAT`] view instead
    /// ([`sampled_view_is_srgb`](Self::sampled_view_is_srgb) is `false`).
    pub fn sampled_view(&self) -> &wgpu::TextureView {
        &self.target.sampled_view
    }

    /// Whether [`sampled_view`](Self::sampled_view) is in
    /// [`DISPLAY_TEXTURE_SRGB_FORMAT`].
    pub fn sampled_view_is_srgb(&self) -> bool {
        self.target.sampled_srgb
    }

    /// Whether the mip levels are linear-light averages (#115 KP-034 fix 1,
    /// REQ-VIEW-002): `true` only for a texture made with
    /// [`new_linear_mips`](Self::new_linear_mips) on a browser or a device with
    /// alternate views. [`new`](Self::new) uses encoded-space mips.
    pub fn linear_mips(&self) -> bool {
        self.target.linear_mips
    }

    /// Size of mip level 0, `(width, height)`.
    pub fn size(&self) -> (u32, u32) {
        self.target.size
    }

    /// Number of mip levels ([`mip_level_count`] of [`size`](Self::size)).
    pub fn mip_level_count(&self) -> u32 {
        self.target.levels()
    }

    /// Number of redraws since [`new`](Self::new) (0 before the first
    /// [`update`](Self::update)).
    pub fn redraw_count(&self) -> u64 {
        self.target.redraws
    }

    /// Aspect of the translite ([`BackglassDesc::aspect`]); the art is
    /// letterboxed in black when the texture has another aspect.
    pub fn aspect(&self) -> (u32, u32) {
        self.renderer.aspect()
    }
}

/// The score display (DMD or LCD) rendered into a sampleable mip-mapped
/// texture for the 3D backbox (REQ-VIEW-002).
pub struct ScoreTexture {
    renderer: ScoreRenderer,
    target: MipTexture,
}

impl ScoreTexture {
    /// Builds the renderer of `config` for [`DISPLAY_TEXTURE_FORMAT`] and a
    /// `width × height` texture with [`mip_level_count`] levels, every level
    /// transparent black.
    ///
    /// Errors, all [`GpuError::InvalidArgument`] and never a wgpu panic
    /// (D25), checked before any GPU resource is created:
    ///
    /// * a `width` or `height` of 0 or above the device's
    ///   `max_texture_dimension_2d`;
    /// * a DMD `config` whose [`DmdSpec`] is outside the bounds of
    ///   [`DmdSpec::new`] (16..=512 × 8..=256 dots; the fields are public, so
    ///   a spec can bypass that constructor) or whose dot texture
    ///   (`spec.width × spec.height`) exceeds `max_texture_dimension_2d`
    ///   (#163 round 13, finding 16);
    /// * an LCD `config` whose [`LcdSpec`] canvas is outside the bounds of
    ///   [`LcdSpec::new`] (16..=8192 per side; the fields are public, so a
    ///   spec can bypass that constructor), e.g. a zero side. The canvas is
    ///   not a texture size, so the device limit is checked only on
    ///   `width` and `height`.
    ///
    /// Valid configurations are unchanged.
    ///
    /// The mips are encoded-space averages of the display-encoded bytes (the
    /// #97 behaviour, for the picture-in-picture path and readback
    /// consumers); see [`new_linear_mips`](Self::new_linear_mips) for a
    /// texture sampled through [`sampled_view`](Self::sampled_view).
    pub fn new(
        ctx: &GpuContext,
        config: ScoreDisplayConfig,
        width: u32,
        height: u32,
    ) -> Result<ScoreTexture, GpuError> {
        Self::build(ctx, config, width, height, false)
    }

    /// [`new`](Self::new) with linear-light mips (#115 KP-034 fix 1,
    /// REQ-VIEW-002): level 0 still holds display-encoded bytes, and every
    /// level 1.. is the area-weighted average of the level above computed in
    /// linear light (decoded from sRGB, averaged, re-encoded), so sampling
    /// [`sampled_view`](Self::sampled_view) of a minified texture gives the
    /// same linear brightness as level 0 (a half-lit DMD area is half as
    /// bright, not about a fifth). Same arguments and errors as
    /// [`new`](Self::new). The browser uses an sRGB target. On other devices without
    /// `DownlevelFlags::VIEW_FORMATS` it falls back to encoded mips
    /// ([`linear_mips`](Self::linear_mips) is `false`).
    pub fn new_linear_mips(
        ctx: &GpuContext,
        config: ScoreDisplayConfig,
        width: u32,
        height: u32,
    ) -> Result<ScoreTexture, GpuError> {
        Self::build(ctx, config, width, height, true)
    }

    fn build(
        ctx: &GpuContext,
        config: ScoreDisplayConfig,
        width: u32,
        height: u32,
        linear: bool,
    ) -> Result<ScoreTexture, GpuError> {
        let max = ctx.device().limits().max_texture_dimension_2d;
        check_texture_size(width, height, max)?;
        check_score_config(&config, max)?;
        let target = MipTexture::new(ctx, "score texture", width, height, linear)?;
        let renderer = ScoreRenderer::new(ctx, DISPLAY_TEXTURE_FORMAT, config);
        Ok(ScoreTexture { renderer, target })
    }

    /// Registers the image that LCD scene image layers with `file = <file>`
    /// draw (forwards to [`ScoreRenderer::set_image`]). Call it for every
    /// image the scenes use (the bundle's [`ImageSet`](super::ImageSet));
    /// setting the same file again replaces its texture in place. A
    /// successful call makes the next `update` with LCD content redraw, so
    /// the image appears without a content change.
    ///
    /// How much a caller must do depends on the layer's height (#163 round
    /// 13, finding 17):
    ///
    /// * **Explicit height** (`h > 0`): the composed draw list already holds
    ///   the [`LcdItem::Image`](super::LcdItem::Image) with its rectangle, so
    ///   calling `set_image` before or after the first
    ///   [`update`](Self::update) is enough (redraw only); replacing the
    ///   image redraws the same rectangle with the new pixels.
    /// * **Auto height** (`h = 0`): [`LcdDrawList::compose`](super::LcdDrawList::compose)
    ///   takes the height from the image's aspect ratio, so the image must
    ///   *also* be in the `ImageSet` passed to `compose`. When it is missing
    ///   (or invalid) there, `compose` leaves the layer out of the draw list,
    ///   and `set_image` cannot add it to an existing list. After
    ///   registering such an image late, or replacing it with one of a
    ///   different aspect ratio, add it to that `ImageSet`, recompose the
    ///   draw list and pass the new list to [`update`](Self::update).
    ///
    /// An [`LcdItem::Image`](super::LcdItem::Image) whose file was never
    /// registered is skipped when drawing (no error, no log): a missing
    /// bundle image never aborts rendering, and the rest of the scene still
    /// draws. Registering the file is the way to draw it.
    ///
    /// Errors, all [`GpuError::InvalidArgument`] and never a panic
    /// (untrusted bundles, D25): an invalid image, or one with a side above
    /// the device's `max_texture_dimension_2d` (a previous image of that
    /// file stays and the display is not marked changed), and any image on a
    /// DMD score display, which has no image layers.
    ///
    /// `ctx` must be the context `self` was created with. The upload always
    /// uses the queue of that creating context (kept by the renderer), so
    /// another context can neither panic wgpu nor replace the previous image
    /// with a texture that lacks its pixels (#163 round 12, finding 21).
    pub fn set_image(
        &mut self,
        ctx: &GpuContext,
        file: &str,
        image: &RgbaImage,
    ) -> Result<(), GpuError> {
        self.renderer.set_image(ctx, file, image)
    }

    /// Takes `content` and, only when [`ScoreRenderer::update`] reports a
    /// change (a different DMD frame or LCD draw list, the first call, or
    /// after [`mark_dirty`](Self::mark_dirty) or a successful
    /// [`set_image`](Self::set_image)), redraws level 0 and regenerates every
    /// mip in one submit. Returns whether it redrew; content of the other
    /// display mode is ignored (`false`). LCD image items draw the image
    /// registered for their file with [`set_image`](Self::set_image); an
    /// image item whose file is not registered is skipped (the rest of the
    /// draw list still draws).
    ///
    /// `ctx` must be the context `self` was created with. Frame uploads and
    /// the redraw use that creating context's device and queue (kept by
    /// `self`), never `ctx`'s (#163 round 12, finding 21).
    pub fn update(&mut self, ctx: &GpuContext, content: &DisplayContent) -> bool {
        let _ = ctx; // the owning device and queue are used (see above)
        self.update_on_owner(content)
    }

    /// [`update`](Self::update) without a context argument (#115 KP-034):
    /// the same uploads and redraw on the device and queue `self` was
    /// created with, for an owner that keeps only those (the table
    /// renderer's frame path has a queue, not the [`GpuContext`]).
    pub fn update_on_owner(&mut self, content: &DisplayContent) -> bool {
        if !self.renderer.update(&self.target.queue, content) {
            return false;
        }
        let renderer = &mut self.renderer;
        self.target.redraw(|encoder, view, size, viewport| {
            renderer.encode(encoder, view, size, viewport);
        });
        true
    }

    /// Makes the next [`update`](Self::update) with content of this
    /// display's mode redraw.
    pub fn mark_dirty(&mut self) {
        self.renderer.mark_dirty();
    }

    /// The texture; the same object for the life of `self`.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.target.texture
    }

    /// A 2D view of every mip level, for sampling.
    pub fn view(&self) -> &wgpu::TextureView {
        &self.target.view
    }

    /// A 2D view of every mip level in [`DISPLAY_TEXTURE_SRGB_FORMAT`]
    /// (#115 KP-034, REQ-VIEW-002): sampling it returns linear values,
    /// decoded by the hardware before filtering, for a consumer that
    /// lights in linear space (the backbox's emissive material). The same
    /// texture as [`view`](Self::view), so it never needs rebuilding. On a
    /// device without alternate views or direct sRGB storage it is a
    /// [`DISPLAY_TEXTURE_FORMAT`] view instead
    /// ([`sampled_view_is_srgb`](Self::sampled_view_is_srgb) is `false`).
    pub fn sampled_view(&self) -> &wgpu::TextureView {
        &self.target.sampled_view
    }

    /// Whether [`sampled_view`](Self::sampled_view) is in
    /// [`DISPLAY_TEXTURE_SRGB_FORMAT`].
    pub fn sampled_view_is_srgb(&self) -> bool {
        self.target.sampled_srgb
    }

    /// Whether the mip levels are linear-light averages (#115 KP-034 fix 1,
    /// REQ-VIEW-002): `true` only for a texture made with
    /// [`new_linear_mips`](Self::new_linear_mips) on a browser or a device with
    /// alternate views. [`new`](Self::new) uses encoded-space mips.
    pub fn linear_mips(&self) -> bool {
        self.target.linear_mips
    }

    /// Size of mip level 0, `(width, height)`.
    pub fn size(&self) -> (u32, u32) {
        self.target.size
    }

    /// Number of mip levels ([`mip_level_count`] of [`size`](Self::size)).
    pub fn mip_level_count(&self) -> u32 {
        self.target.levels()
    }

    /// Number of redraws since [`new`](Self::new) (0 before the first
    /// [`update`](Self::update)).
    pub fn redraw_count(&self) -> u64 {
        self.target.redraws
    }
}

/// GPU smoke tests (one shared lib-test context, tiny textures). The
/// Independent Tester's `tests/displays_textures_gpu.rs` is the spec
/// evidence; these check the plumbing of this module.
#[cfg(test)]
mod validation_tests {
    use super::*;
    use crate::displays::{BackglassLayer, LayerBlend, LayerLamp};
    use pin_core::LampId;

    fn lcd(width: u32, height: u32) -> ScoreDisplayConfig {
        ScoreDisplayConfig::Lcd(LcdSpec { width, height })
    }

    /// SPEC section 4 displays: an invalid LCD canvas is refused with
    /// `InvalidArgument` (zero width, zero height, both), a valid one is
    /// accepted, and the device size limit is a separate check.
    #[test]
    fn spec_4_lcd_canvas_validated_at_construction() {
        for (w, h) in [(0, 32), (32, 0), (0, 0), (32, 8193), (8193, 32)] {
            assert!(
                matches!(
                    check_score_config(&lcd(w, h), 16384),
                    Err(GpuError::InvalidArgument(_))
                ),
                "{w}x{h}"
            );
        }
        assert!(check_score_config(&lcd(32, 18), 16384).is_ok());
        assert!(check_score_config(&lcd(1920, 1080), 16384).is_ok());
        // The texture-size limit is not folded into the canvas check.
        assert!(check_score_config(&lcd(1920, 1080), 64).is_ok());
        assert!(check_texture_size(1920, 1080, 64).is_err());
        assert!(check_texture_size(0, 5, 64).is_err());
    }

    fn glass(images: &[RgbaImage], bad_mask_last: bool) -> BackglassDesc {
        let mut layers: Vec<BackglassLayer> = images
            .iter()
            .map(|i| BackglassLayer {
                image: i.clone(),
                lamp: None,
            })
            .collect();
        if bad_mask_last {
            layers.push(BackglassLayer {
                image: RgbaImage::new(4, 4),
                lamp: Some(LayerLamp {
                    lamp: LampId(0),
                    mask: RgbaImage {
                        width: 4,
                        height: 4,
                        pixels: vec![0; 3],
                    },
                    blend: LayerBlend::Over,
                }),
            });
        }
        BackglassDesc { layers }
    }

    /// SPEC section 4 displays: every backglass image and mask is validated
    /// before any upload, so an invalid last image or mask fails the whole
    /// set up front; a valid set passes.
    #[test]
    fn spec_4_backglass_images_validated_before_upload() {
        let ok = RgbaImage::new(4, 4);
        let bad = RgbaImage {
            width: 4,
            height: 4,
            pixels: vec![0; 5],
        };
        let zero = RgbaImage {
            width: 0,
            height: 4,
            pixels: Vec::new(),
        };
        assert!(check_backglass_images(&glass(&[ok.clone(), ok.clone()], false), 64).is_ok());
        for last in [bad, zero] {
            let d = glass(&[ok.clone(), ok.clone(), last], false);
            assert!(matches!(
                check_backglass_images(&d, 64),
                Err(GpuError::InvalidArgument(_))
            ));
        }
        assert!(matches!(
            check_backglass_images(&glass(std::slice::from_ref(&ok), true), 64),
            Err(GpuError::InvalidArgument(_))
        ));
        // Oversized for the device.
        assert!(check_backglass_images(&glass(&[ok], false), 3).is_err());
    }

    /// #115 KP-034 fix 1, REQ-VIEW-002: the linear-light mip generator WGSL
    /// validates, and it shares the encoded generator's `axis_weights`
    /// (same footprints and weights, odd-side rule included).
    #[test]
    fn kp115_impl_req_view_002_linear_mip_shader_validates() {
        let module =
            naga::front::wgsl::parse_str(mip_linear_shader_source()).expect("linear mip WGSL");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("linear mip WGSL validates");
        let weights = |src: &str| {
            let a = src.find("fn axis_weights").expect("axis_weights");
            let b = a + src[a..].find("\n}\n").expect("end of axis_weights");
            src[a..b].to_owned()
        };
        assert_eq!(weights(MIP_WGSL), weights(MIP_LINEAR_WGSL));
    }
}

#[cfg(all(test, feature = "gpu-tests"))]
mod gpu_tests {
    use super::*;
    use crate::displays::{
        BackglassLayer, DMD_128X32, DmdFrame, LayerBlend, LayerLamp, RgbaImage,
        render_backglass_to_image, render_dmd_to_image,
    };
    use pin_core::LampId;

    /// Reads mip `level` of an `Rgba8Unorm` texture (bounded wait).
    fn read_level(ctx: &GpuContext, texture: &wgpu::Texture, level: u32) -> RgbaImage {
        let device = ctx.device();
        let size = texture
            .size()
            .mip_level_size(level, wgpu::TextureDimension::D2);
        let (width, height) = (size.width, size.height);
        let row = width as usize * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let padded = row.div_ceil(align) * align;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("texture test readback"),
            size: crate::gpu::readback_buffer_size(device, padded, height).unwrap(),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded as u32),
                    rows_per_image: Some(height),
                },
            },
            size,
        );
        ctx.queue().submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buf.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        crate::gpu::finish_map(device, &buf, &rx, crate::gpu::READBACK_WAIT_TIMEOUT).unwrap();
        let mut pixels = Vec::with_capacity(row * height as usize);
        {
            let mapped = buf.get_mapped_range(..).unwrap();
            for y in 0..height as usize {
                pixels.extend_from_slice(&mapped[y * padded..y * padded + row]);
            }
        }
        buf.unmap();
        RgbaImage {
            width,
            height,
            pixels,
        }
    }

    /// Mean per channel of `img` over `x0..x1 × y0..y1`.
    fn mean(img: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> [f64; 4] {
        let mut s = [0.0; 4];
        for y in y0..y1 {
            for x in x0..x1 {
                let p = img.pixel(x, y);
                for c in 0..4 {
                    s[c] += f64::from(p[c]);
                }
            }
        }
        let n = f64::from((x1 - x0) * (y1 - y0));
        s.map(|v| v / n)
    }

    /// Optional dumps for the visual checklist (`PIN_TEXTURE_DUMP_DIR`).
    fn dump(name: &str, img: &RgbaImage) {
        if let Ok(dir) = std::env::var("PIN_TEXTURE_DUMP_DIR") {
            let dir = std::path::Path::new(&dir);
            std::fs::create_dir_all(dir).unwrap();
            image::save_buffer(
                dir.join(format!("{name}.png")),
                &img.pixels,
                img.width,
                img.height,
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
    }

    /// Every level's aligned-quadrant means are within 2/255 of level 0's
    /// (power-of-two sizes).
    fn assert_mips_preserve_means(ctx: &GpuContext, texture: &wgpu::Texture, levels: u32) {
        let l0 = read_level(ctx, texture, 0);
        for k in 1..levels {
            let lk = read_level(ctx, texture, k);
            assert_eq!(lk.width, (l0.width >> k).max(1));
            assert_eq!(lk.height, (l0.height >> k).max(1));
            let (qx, qy) = ((lk.width / 2).max(1), (lk.height / 2).max(1));
            for (ax, ay) in [(0, 0), (qx, 0), (0, qy), (qx, qy)] {
                let (bx, by) = ((ax + qx).min(lk.width), (ay + qy).min(lk.height));
                if bx <= ax || by <= ay {
                    continue;
                }
                let mk = mean(&lk, ax, ay, bx, by);
                // Level-0 texels per level-k texel along each axis (a side
                // clamped at 1 covers the whole level-0 side).
                let (sx, sy) = (l0.width / lk.width, l0.height / lk.height);
                let m0 = mean(&l0, ax * sx, ay * sy, bx * sx, by * sy);
                for c in 0..4 {
                    assert!(
                        (mk[c] - m0[c]).abs() <= 2.0,
                        "REQ-VIEW-002 level {k} region ({ax},{ay}) ch {c}: {} vs {}",
                        mk[c],
                        m0[c]
                    );
                }
            }
        }
    }

    /// REQ-VIEW-002: DMD texture redraws only on change, keeps its texture,
    /// level 0 matches `render_dmd_to_image`, mips preserve region means.
    #[test]
    fn req_view_002_dmd_score_texture_smoke() {
        let Some(ctx) = crate::gpu::shared_context_for_tests("req_view_002_dmd_score_texture")
        else {
            return;
        };
        let (w, h) = (128, 32);
        let mut t = ScoreTexture::new(ctx, ScoreDisplayConfig::Dmd(DMD_128X32), w, h).unwrap();
        assert_eq!(t.size(), (w, h));
        assert_eq!(t.mip_level_count(), mip_level_count(w, h));
        assert_eq!(t.redraw_count(), 0);
        let blank = read_level(ctx, t.texture(), 0);
        assert!(blank.pixels.iter().all(|&b| b == 0), "starts transparent");
        let original = t.texture().clone();

        let off = DmdFrame::new(DMD_128X32.width, DMD_128X32.height);
        let mut lit = off.clone();
        for y in 0..DMD_128X32.height {
            for x in 0..DMD_128X32.width {
                lit.set(x, y, [255, 255, 255]);
            }
        }
        assert!(t.update(ctx, &DisplayContent::Dmd(off.clone())));
        assert_eq!(t.redraw_count(), 1);
        let off0 = read_level(ctx, t.texture(), 0);
        assert!(!t.update(ctx, &DisplayContent::Dmd(off.clone())));
        assert_eq!(t.redraw_count(), 1);
        assert!(t.update(ctx, &DisplayContent::Dmd(lit.clone())));
        assert_eq!(t.redraw_count(), 2);
        assert!(*t.texture() == original, "same GPU texture object");
        assert_eq!(t.size(), (w, h));
        let lit0 = read_level(ctx, t.texture(), 0);
        assert_ne!(lit0.pixels, off0.pixels);

        let reference = render_dmd_to_image(ctx, DMD_128X32, &lit, w, h).unwrap();
        for (a, b) in lit0.pixels.iter().zip(&reference.pixels) {
            assert!(a.abs_diff(*b) <= 1, "REQ-VIEW-002 level 0 vs reference");
        }
        assert_mips_preserve_means(ctx, t.texture(), t.mip_level_count());
        let last = t.mip_level_count() - 1;
        dump("dmd_lit_mip0", &lit0);
        dump("dmd_lit_mip1", &read_level(ctx, t.texture(), 1));
        dump("dmd_lit_mip_last", &read_level(ctx, t.texture(), last));

        // Mode mismatch is ignored; mark_dirty forces one redraw.
        let lcd = DisplayContent::Lcd(crate::displays::LcdDrawList {
            width: 16,
            height: 9,
            background: [0, 0, 0],
            items: Vec::new(),
        });
        assert!(!t.update(ctx, &lcd));
        t.mark_dirty();
        assert!(t.update(ctx, &DisplayContent::Dmd(lit)));
        assert_eq!(t.redraw_count(), 3);
    }

    /// REQ-VIEW-002: lamp toggle changes level 0 only inside the mask; the
    /// result matches `render_backglass_to_image`; refused sizes error.
    #[test]
    fn req_view_002_backglass_texture_smoke() {
        let Some(ctx) = crate::gpu::shared_context_for_tests("req_view_002_backglass_texture")
        else {
            return;
        };
        let (w, h) = (32, 16);
        let base = RgbaImage::from_rgb(w, h, vec![40; (w * h * 3) as usize]).unwrap();
        let lit = RgbaImage::from_rgb(w, h, [250, 200, 20].repeat((w * h) as usize)).unwrap();
        let mut mask = RgbaImage::new(w, h);
        let (mx0, my0, mx1, my1) = (8, 4, 20, 12);
        for y in my0..my1 {
            for x in mx0..mx1 {
                let o = ((y * w + x) * 4) as usize;
                mask.pixels[o..o + 4].copy_from_slice(&[255; 4]);
            }
        }
        let desc = BackglassDesc {
            layers: vec![
                BackglassLayer {
                    image: base,
                    lamp: None,
                },
                BackglassLayer {
                    image: lit,
                    lamp: Some(LayerLamp {
                        lamp: LampId(0),
                        mask,
                        blend: LayerBlend::Over,
                    }),
                },
            ],
        };
        assert!(matches!(
            BackglassTexture::new(ctx, &desc, 0, h),
            Err(GpuError::InvalidArgument(_))
        ));
        let max = ctx.device().limits().max_texture_dimension_2d;
        assert!(matches!(
            BackglassTexture::new(ctx, &desc, max + 1, h),
            Err(GpuError::InvalidArgument(_))
        ));
        let mut t = BackglassTexture::new(ctx, &desc, w, h).unwrap();
        assert_eq!(t.aspect(), desc.aspect());
        assert_eq!(t.mip_level_count(), 6);
        assert!(t.update(ctx, &[0.0]));
        let before = read_level(ctx, t.texture(), 0);
        assert!(!t.update(ctx, &[0.0]));
        assert!(!t.update(ctx, &[LAMP_EPS_HALF]));
        assert!(t.update(ctx, &[1.0]));
        assert_eq!(t.redraw_count(), 2);
        let after = read_level(ctx, t.texture(), 0);
        let mut changed_inside = false;
        for y in 0..h {
            for x in 0..w {
                let inside = (mx0..mx1).contains(&x) && (my0..my1).contains(&y);
                if inside {
                    changed_inside |= before.pixel(x, y) != after.pixel(x, y);
                } else {
                    assert_eq!(before.pixel(x, y), after.pixel(x, y), "outside ({x},{y})");
                }
            }
        }
        assert!(changed_inside);
        let reference = render_backglass_to_image(ctx, &desc, &[1.0], w, h).unwrap();
        for (a, b) in after.pixels.iter().zip(&reference.pixels) {
            assert!(a.abs_diff(*b) <= 1);
        }
        assert_mips_preserve_means(ctx, t.texture(), t.mip_level_count());
        let _ = t.view();
        assert_eq!(t.size(), (w, h));
    }

    #[test]
    fn encoded_composition_survives_direct_srgb_storage_and_mode_switches() {
        use crate::backbox::{BackboxRenderer, BackboxScene, BackboxView};
        let Some(ctx) = crate::gpu::shared_context_for_tests("display composition") else {
            return;
        };
        let white = RgbaImage::from_rgb(16, 16, vec![255; 16 * 16 * 3]).unwrap();
        let desc = BackglassDesc {
            layers: vec![
                BackglassLayer {
                    image: white.clone(),
                    lamp: None,
                },
                BackglassLayer {
                    image: white.clone(),
                    lamp: Some(LayerLamp {
                        lamp: LampId(0),
                        mask: white,
                        blend: LayerBlend::Over,
                    }),
                },
            ],
        };
        let mut t = BackglassTexture {
            target: MipTexture::build(ctx, "direct sRGB", 16, 16, true, true).unwrap(),
            renderer: BackglassRenderer::new(ctx, DISPLAY_TEXTURE_FORMAT, &desc).unwrap(),
            composite_behind: None,
        };
        let mut scene = BackboxRenderer::new(
            ctx,
            DISPLAY_TEXTURE_FORMAT,
            &BackboxScene::default(),
            BackboxView {
                eye: [0., -1., 0.],
                target: [0.; 3],
                fov_y: 1.,
            },
        )
        .unwrap();
        let lamps = [0.5];
        assert!(t.update_on_owner(&lamps));
        assert!(!t.update_on_owner(&lamps));
        for level in 0..t.mip_level_count() {
            let image = read_level(ctx, t.texture(), level);
            assert!(
                image.pixels.iter().all(|&c| c >= 254),
                "mip {level}: {:?}",
                image.pixel(0, 0)
            );
        }
        assert!(t.update_with_backbox(&lamps, &mut scene, 1, false));
        assert!(!t.update_with_backbox(&lamps, &mut scene, 1, false));
        assert!(t.update_with_backbox(&lamps, &mut scene, 2, false));
        assert!(t.update_on_owner(&lamps));
        assert!(!t.update_on_owner(&lamps));
    }

    const LAMP_EPS_HALF: f32 = crate::displays::LAMP_REDRAW_EPSILON / 2.0;

    /// REQ-VIEW-002: a non-power-of-two LCD texture builds a full chain and
    /// redraws without validation errors; the last level is 1×1 and opaque
    /// (the LCD letterbox is opaque black).
    #[test]
    fn req_view_002_npot_lcd_score_texture_smoke() {
        let Some(ctx) = crate::gpu::shared_context_for_tests("req_view_002_npot_lcd_texture")
        else {
            return;
        };
        let spec = crate::displays::LcdSpec::new(32, 18).unwrap();
        let mut t = ScoreTexture::new(ctx, ScoreDisplayConfig::Lcd(spec), 27, 13).unwrap();
        assert_eq!(t.mip_level_count(), 5);
        let list = crate::displays::LcdDrawList {
            width: 32,
            height: 18,
            background: [0, 0, 200],
            items: Vec::new(),
        };
        assert!(t.update(ctx, &DisplayContent::Lcd(list.clone())));
        assert!(!t.update(ctx, &DisplayContent::Lcd(list)));
        let last = read_level(ctx, t.texture(), t.mip_level_count() - 1);
        assert_eq!((last.width, last.height), (1, 1));
        assert_eq!(last.pixels[3], 255);
        assert!(
            last.pixels[2] > 100,
            "blue survives the chain: {:?}",
            last.pixels
        );
        let _ = t.view();
        assert!(matches!(
            ScoreTexture::new(ctx, ScoreDisplayConfig::Lcd(spec), 5, 0),
            Err(GpuError::InvalidArgument(_))
        ));
    }

    /// #115 KP-034, REQ-VIEW-002: `sampled_view()` is a 2D view of every
    /// mip of the same texture, in `DISPLAY_TEXTURE_SRGB_FORMAT` on a device
    /// with view formats (lavapipe has them), and the texture stays a
    /// sampleable `Rgba8Unorm` texture with the documented usages.
    #[test]
    fn kp115_impl_sampled_view_is_an_srgb_view_of_every_mip() {
        let Some(ctx) = crate::gpu::shared_context_for_tests("kp115_impl_sampled_view") else {
            return;
        };
        assert_eq!(
            DISPLAY_TEXTURE_SRGB_FORMAT,
            wgpu::TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(
            DISPLAY_TEXTURE_SRGB_FORMAT.remove_srgb_suffix(),
            DISPLAY_TEXTURE_FORMAT
        );
        let has_view_formats = ctx
            .adapter()
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::VIEW_FORMATS);
        let spec = crate::displays::LcdSpec::new(32, 18).unwrap();
        let s = ScoreTexture::new(ctx, ScoreDisplayConfig::Lcd(spec), 40, 20).unwrap();
        let b = BackglassTexture::new(
            ctx,
            &BackglassDesc {
                layers: vec![BackglassLayer {
                    image: RgbaImage::new(4, 3),
                    lamp: None,
                }],
            },
            16,
            12,
        )
        .unwrap();
        for (tex, view, srgb, levels) in [
            (s.texture(), s.sampled_view(), s.sampled_view_is_srgb(), 6),
            (b.texture(), b.sampled_view(), b.sampled_view_is_srgb(), 5),
        ] {
            assert_eq!(srgb, has_view_formats);
            assert_eq!(view.texture(), tex, "the same texture object");
            assert_eq!(
                tex.format(),
                DISPLAY_TEXTURE_FORMAT,
                "storage format unchanged"
            );
            assert_eq!(tex.dimension(), wgpu::TextureDimension::D2);
            assert_eq!(tex.mip_level_count(), levels);
            assert!(tex.usage().contains(
                wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC
            ));
        }
        assert!(
            has_view_formats,
            "lavapipe / every CI adapter has view formats"
        );
    }

    // ---- #115 KP-034 fix 1: linear-light mips (REQ-VIEW-002) ----

    /// sRGB decode of an encoded byte (the exact piecewise transfer).
    fn srgb_lin(b: u8) -> f64 {
        let c = f64::from(b) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// Per-channel mean of `img` in linear light: colour decoded from
    /// sRGB, alpha as stored (`/ 255`).
    fn linear_mean(img: &RgbaImage) -> [f64; 4] {
        let mut s = [0.0; 4];
        for p in img.pixels.chunks_exact(4) {
            for c in 0..3 {
                s[c] += srgb_lin(p[c]);
            }
            s[3] += f64::from(p[3]) / 255.0;
        }
        let n = f64::from(img.width * img.height);
        s.map(|v| v / n)
    }

    /// One encoding step in linear light at encoded byte `b`:
    /// `lin(b) - lin(b - 1)` (`lin(1)` at 0). The step grows with `b`, so
    /// the step at the largest byte of a level bounds the rounding of every
    /// texel of it.
    fn step_at(b: u8) -> f64 {
        if b == 0 {
            srgb_lin(1)
        } else {
            srgb_lin(b) - srgb_lin(b - 1)
        }
    }

    /// Largest byte of channel `c` in `img`.
    fn max_byte(img: &RgbaImage, c: usize) -> u8 {
        img.pixels.chunks_exact(4).map(|p| p[c]).max().unwrap_or(0)
    }

    /// An opaque `w × h` image whose texel `(x, y)` is `on` where
    /// `(x + y)` is even and `offv` elsewhere (colour channels).
    fn checker(w: u32, h: u32, on: u8, offv: u8) -> RgbaImage {
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let c = if (x + y) % 2 == 0 { on } else { offv };
                let o = ((y * w + x) * 4) as usize;
                img.pixels[o..o + 4].copy_from_slice(&[c, c, c, 255]);
            }
        }
        img
    }

    /// A backglass texture of `img`'s size whose level 0 is `img` (one
    /// opaque layer drawn over the whole texture), redrawn once.
    fn texture_of(ctx: &GpuContext, img: &RgbaImage, linear: bool) -> BackglassTexture {
        let desc = BackglassDesc {
            layers: vec![BackglassLayer {
                image: img.clone(),
                lamp: None,
            }],
        };
        let mut t = if linear {
            BackglassTexture::new_linear_mips(ctx, &desc, img.width, img.height)
        } else {
            BackglassTexture::new(ctx, &desc, img.width, img.height)
        }
        .unwrap();
        assert!(t.update(ctx, &[]));
        t
    }

    /// #115 KP-034 fix 1, REQ-VIEW-002: with `new_linear_mips` every mip
    /// level of a 255 / 0 checkerboard keeps level 0's linear mean.
    ///
    /// Tolerance: per colour channel, one encoding step in linear light at
    /// the largest byte of level `k` ([`step_at`]). Each level is the exact
    /// linear area-weighted average of the level above (the area weights
    /// preserve the mean) followed by the hardware's round-to-nearest
    /// encode, which moves every texel by at most half a step at its value;
    /// a full step leaves room for the encoder's permitted inaccuracy. The
    /// 50 % checkerboard's levels are uniform after the first reduction on
    /// even sides, so the error does not grow level by level there; on odd
    /// sides the measured drift is printed. Alpha stays 255. The 1 × 1 level
    /// of the even 50 % checkerboard decodes to 0.5 linear (encoded 187 or
    /// 188: 0.5 encodes to 187.5), not the encoded-space 128.
    #[test]
    fn kp115_impl_req_view_002_linear_mips_preserve_linear_means() {
        let Some(ctx) = crate::gpu::shared_context_for_tests("kp115_impl_linear_mips") else {
            return;
        };
        for (w, h) in [(64, 16), (65, 17), (7, 5), (1, 16), (16, 1), (1, 1), (3, 3)] {
            let img = checker(w, h, 255, 0);
            let t = texture_of(ctx, &img, true);
            assert!(t.linear_mips(), "lavapipe has view formats");
            let l0 = read_level(ctx, t.texture(), 0);
            assert_eq!(l0.pixels, img.pixels, "{w}x{h}: level 0 is the image");
            let m0 = linear_mean(&l0);
            for k in 1..t.mip_level_count() {
                let lk = read_level(ctx, t.texture(), k);
                let mk = linear_mean(&lk);
                for c in 0..3 {
                    let tol = step_at(max_byte(&lk, c));
                    println!(
                        "[kp115 fix1] {w}x{h} level {k} ch {c}: linear mean {:.6} vs level 0 \
                         {:.6} (diff {:.6}, tol {tol:.6})",
                        mk[c],
                        m0[c],
                        (mk[c] - m0[c]).abs()
                    );
                    assert!(
                        (mk[c] - m0[c]).abs() <= tol,
                        "REQ-VIEW-002 {w}x{h} level {k} ch {c}: linear mean {} vs level 0 {} \
                         (tol {tol})",
                        mk[c],
                        m0[c]
                    );
                }
                assert!(
                    lk.pixels.chunks_exact(4).all(|p| p[3] == 255),
                    "{w}x{h} level {k}: alpha stays 255"
                );
            }
            if (w, h) == (64, 16) {
                let last = read_level(ctx, t.texture(), t.mip_level_count() - 1);
                assert_eq!((last.width, last.height), (1, 1));
                for c in 0..3 {
                    let b = last.pixels[c];
                    assert!(
                        (187..=188).contains(&b),
                        "REQ-VIEW-002: the 1x1 level encodes 0.5 linear (187.5), got {b}"
                    );
                    assert!((srgb_lin(b) - 0.5).abs() <= step_at(188));
                }
                dump("linear_checker_mip_last", &last);
            }
        }
    }

    /// #115 KP-034 fix 1, REQ-VIEW-002 (contrast): `new` keeps the #97
    /// encoded-space mips, so the same 255 / 0 checkerboard reduces to the
    /// encoded average, about 128 at 1 × 1 (127.5 rounded half up), and
    /// `linear_mips()` is false.
    #[test]
    fn kp115_impl_req_view_002_default_mips_stay_encoded() {
        let Some(ctx) = crate::gpu::shared_context_for_tests("kp115_impl_encoded_mips") else {
            return;
        };
        let img = checker(64, 16, 255, 0);
        let t = texture_of(ctx, &img, false);
        assert!(!t.linear_mips());
        let last = read_level(ctx, t.texture(), t.mip_level_count() - 1);
        assert_eq!((last.width, last.height), (1, 1));
        assert_eq!(&last.pixels[..3], &[128, 128, 128], "#97 encoded average");
        assert_eq!(last.pixels[3], 255);
    }

    /// #115 KP-034 fix 1, REQ-VIEW-002: `linear_mips()` is true for
    /// `new_linear_mips` on a device with view formats and false for `new`
    /// (both displays); both constructors refuse the same invalid sizes and
    /// configurations as `new`.
    #[test]
    fn kp115_impl_req_view_002_linear_mips_constructors() {
        let Some(ctx) = crate::gpu::shared_context_for_tests("kp115_impl_linear_ctors") else {
            return;
        };
        let has_view_formats = ctx
            .adapter()
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::VIEW_FORMATS);
        assert!(has_view_formats, "lavapipe / every CI adapter");
        let desc = BackglassDesc {
            layers: vec![BackglassLayer {
                image: RgbaImage::new(4, 3),
                lamp: None,
            }],
        };
        let lin = BackglassTexture::new_linear_mips(ctx, &desc, 16, 12).unwrap();
        assert!(lin.linear_mips() && lin.sampled_view_is_srgb());
        assert_eq!(lin.mip_level_count(), 5);
        assert!(
            !BackglassTexture::new(ctx, &desc, 16, 12)
                .unwrap()
                .linear_mips()
        );
        let spec = crate::displays::LcdSpec::new(32, 18).unwrap();
        let lcd = ScoreDisplayConfig::Lcd(spec);
        let dmd = ScoreDisplayConfig::Dmd(DMD_128X32);
        for config in [lcd, dmd] {
            let s = ScoreTexture::new_linear_mips(ctx, config, 40, 20).unwrap();
            assert!(s.linear_mips() && s.sampled_view_is_srgb());
            assert_eq!(s.mip_level_count(), 6);
            assert!(
                !ScoreTexture::new(ctx, config, 40, 20)
                    .unwrap()
                    .linear_mips()
            );
        }
        let max = ctx.device().limits().max_texture_dimension_2d;
        let bad_mask = BackglassDesc {
            layers: vec![BackglassLayer {
                image: RgbaImage::new(4, 4),
                lamp: Some(LayerLamp {
                    lamp: LampId(0),
                    mask: RgbaImage {
                        width: 4,
                        height: 4,
                        pixels: vec![0; 3],
                    },
                    blend: LayerBlend::Over,
                }),
            }],
        };
        for (d, w, h) in [
            (&desc, 0, 12),
            (&desc, 16, 0),
            (&desc, max + 1, 12),
            (&bad_mask, 16, 12),
        ] {
            for linear in [false, true] {
                let r = if linear {
                    BackglassTexture::new_linear_mips(ctx, d, w, h)
                } else {
                    BackglassTexture::new(ctx, d, w, h)
                };
                assert!(
                    matches!(r, Err(GpuError::InvalidArgument(_))),
                    "backglass {w}x{h} linear {linear}"
                );
            }
        }
        let mut bad_dmd = DMD_128X32;
        bad_dmd.width = 8;
        for (config, w, h) in [
            (lcd, 5, 0),
            (lcd, 0, 5),
            (lcd, max + 1, 5),
            (
                ScoreDisplayConfig::Lcd(LcdSpec {
                    width: 0,
                    height: 18,
                }),
                40,
                20,
            ),
            (ScoreDisplayConfig::Dmd(bad_dmd), 40, 20),
        ] {
            for linear in [false, true] {
                let r = if linear {
                    ScoreTexture::new_linear_mips(ctx, config, w, h)
                } else {
                    ScoreTexture::new(ctx, config, w, h)
                };
                assert!(
                    matches!(r, Err(GpuError::InvalidArgument(_))),
                    "score {config:?} {w}x{h} linear {linear}"
                );
            }
        }
    }

    proptest::proptest! {
        // Each case builds a texture and reads back every level on the
        // software adapter (a few hundred ms), so the case count is bounded.
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(24))]

        /// #115 KP-034 fix 1, REQ-VIEW-002: for `new_linear_mips` over random
        /// sizes up to 65 × 65 and random level-0 bytes, every level's
        /// linear mean (colour decoded from sRGB) is within one encoding
        /// step (at the larger of the two levels' largest bytes) of the
        /// previous level's, and alpha's stored mean within 1/255: the
        /// linear-light analogue of the #97 mean-preservation property.
        #[test]
        fn kp115_impl_req_view_002_linear_mips_preserve_means_prop(
            w in 1u32..=65,
            h in 1u32..=65,
            seed in proptest::prelude::any::<u64>(),
        ) {
            let Some(ctx) = crate::gpu::shared_context_for_tests("kp115_impl_linear_prop") else {
                return Ok(());
            };
            // A small LCG fills the bytes (proptest shrinks the seed).
            let mut state = seed | 1;
            let mut img = RgbaImage::new(w, h);
            for b in &mut img.pixels {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                *b = (state >> 56) as u8;
            }
            let t = texture_of(ctx, &img, true);
            proptest::prop_assert!(t.linear_mips());
            let mut prev = read_level(ctx, t.texture(), 0);
            for k in 1..t.mip_level_count() {
                let lk = read_level(ctx, t.texture(), k);
                let (mp, mk) = (linear_mean(&prev), linear_mean(&lk));
                for c in 0..3 {
                    let tol = step_at(max_byte(&lk, c).max(max_byte(&prev, c)));
                    proptest::prop_assert!(
                        (mk[c] - mp[c]).abs() <= tol,
                        "{}x{} level {} ch {}: {} vs {} (tol {})",
                        w, h, k, c, mk[c], mp[c], tol
                    );
                }
                proptest::prop_assert!(
                    (mk[3] - mp[3]).abs() <= 1.0 / 255.0,
                    "{}x{} level {} alpha: {} vs {}",
                    w, h, k, mk[3], mp[3]
                );
                prev = lk;
            }
        }
    }
}
