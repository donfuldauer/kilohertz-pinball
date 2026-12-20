//! GPU side: the clustered forward renderer drawing into a linear HDR target.

use super::MAX_LIGHTS;
use super::cluster::{ClusterAssignment, ClusterGrids, DEFAULT_CLUSTER_DIMS, assign_lights};
use super::insert::InsertHotspot;
use super::light::{LightList, PointLight};
use super::material::{MaterialKind, MaterialParams};
use super::math::{Mat4, PbrCamera, mul, normal_matrix, transform_point};
use super::mesh::{MeshGeometry, generate_tangents, validate_mesh, validate_uv_mesh};
use super::shadow_gpu::{
    SHADOW_UNIFORM_BYTES, ShadowResources, add_focus, add_reflections, build_frame,
};
use super::shadows::{KeyLight, ShadowDetail, ShadowSettings, ShadowSphere};
use super::texture::{
    MAX_TEXTURE_SIDE, MaterialTextureSet, MaterialTexturesId, MipLevel, TextureImage, TextureWrap,
    generate_mips, validate_rgba8, validate_set_scalars,
};
use crate::gpu::{GpuContext, GpuError, pop_scope};
use wgpu::util::DeviceExt;

/// Format of the HDR colour target (linear radiance; 5.2 post-processes it).
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Format of the depth target.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Bytes per draw in the dynamic-offset uniform buffer.
const DRAW_STRIDE: u64 = 256;

/// The placeholder environment (ambient and mirror term) until 5.2's
/// probes: three linear RGB radiances, by world direction (z up).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Environment {
    /// Radiance from straight up.
    pub sky: [f32; 3],
    /// Radiance from the horizon band.
    pub horizon: [f32; 3],
    /// Radiance from straight down.
    pub ground: [f32; 3],
}

impl Environment {
    /// No ambient light at all (analytic tests).
    pub const BLACK: Environment = Environment {
        sky: [0.0; 3],
        horizon: [0.0; 3],
        ground: [0.0; 3],
    };

    /// A neutral studio: dim sky, bright horizon band, dark floor.
    pub const STUDIO: Environment = Environment {
        sky: [0.12, 0.12, 0.13],
        horizon: [0.9, 0.9, 0.9],
        ground: [0.02, 0.02, 0.02],
    };
}

impl Default for Environment {
    fn default() -> Self {
        Self::STUDIO
    }
}

/// `ReflectionBinding::draw_layers` entry of a draw without a probe (it uses
/// the placeholder [`Environment`]).
pub const NO_PROBE: u32 = u32::MAX;

/// What the main pass binds as its reflection source (bind group 2, 5.2):
/// a bind group made with [`PbrRenderer::reflection_layout`] and the atlas
/// layer each draw samples for its mirror term.
#[derive(Copy, Clone, Debug)]
pub struct ReflectionBinding<'a> {
    /// Group 2: binding 0 a `texture_2d_array<f32>` of octahedral maps,
    /// binding 1 a filtering sampler.
    pub bind_group: &'a wgpu::BindGroup,
    /// Atlas layer of draw `i` (index into [`FrameDesc::draws`]); [`NO_PROBE`]
    /// or a missing entry = placeholder environment.
    pub draw_layers: &'a [u32],
}

/// An external single-sample render target (probe faces, 5.2): an
/// [`HDR_FORMAT`] colour view and a [`DEPTH_FORMAT`] depth view, both
/// `width`×`height`.
#[derive(Copy, Clone, Debug)]
pub struct ExternalTarget<'a> {
    /// Colour attachment ([`HDR_FORMAT`], single sample).
    pub color: &'a wgpu::TextureView,
    /// Depth attachment ([`DEPTH_FORMAT`], single sample).
    pub depth: &'a wgpu::TextureView,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// A mesh uploaded with [`PbrRenderer::upload_mesh`],
/// [`PbrRenderer::upload_mesh_data`] or [`PbrRenderer::upload_mesh_data_uv`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct MeshId(u32);

/// One object to draw.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DrawItem {
    /// The mesh.
    pub mesh: MeshId,
    /// Object → world (affine).
    pub model: Mat4,
    /// Surface parameters.
    pub material: MaterialParams,
    /// Drawn in the blended pass (after all opaque draws, back to front,
    /// premultiplied colour, no depth writes).
    pub transparent: bool,
    /// Warmed-up lamp level `0..=1` driving `lamp_emissive` (light inserts;
    /// from [`LampBank`](super::LampBank)).
    pub emission: f32,
    /// Whether opaque draws render both front and back faces (`cull_mode: None`).
    /// Back faces are shaded with the flipped interpolated normal (`-n`).
    pub double_sided: bool,
}

impl DrawItem {
    /// `mesh` at `model` with the default parameters of `kind` (`double_sided: false`).
    pub fn new(mesh: MeshId, model: Mat4, kind: MaterialKind) -> DrawItem {
        DrawItem {
            mesh,
            model,
            material: kind.params(),
            transparent: kind.is_transparent(),
            emission: 0.0,
            double_sided: false,
        }
    }

    /// Sets [`double_sided`](Self::double_sided) (whether opaque draws disable
    /// back-face culling).
    pub fn with_double_sided(mut self, double_sided: bool) -> Self {
        self.double_sided = double_sided;
        self
    }

    /// Set the fraction of a ball's surface still above the lip of a
    /// capture cup. Below the equator the lining progressively conceals
    /// the ball. Only for meshes uploaded as ball spheres.
    pub fn set_ball_exposure(&mut self, fraction: f32) {
        let u = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.material.base_color[3] = u;
        self.transparent = u < 0.5;
    }

    /// Radius of the widest section of the ball above the entrance.
    /// For a cap of height h = 2ru below the equator this is √(2rh − h²).
    pub fn ball_shadow_radius(&self, radius: f32) -> f32 {
        let u = self.material.base_color[3].clamp(0.0, 0.5);
        radius * (4.0 * u * (1.0 - u)).sqrt()
    }
}

/// Everything one frame needs.
#[derive(Copy, Clone, Debug)]
pub struct FrameDesc<'a> {
    /// The camera.
    pub camera: &'a PbrCamera,
    /// Dynamic lights; only the first [`MAX_LIGHTS`] are used, the rest are
    /// counted in [`PbrStats::lights_rejected`].
    pub lights: &'a [PointLight],
    /// Objects.
    pub draws: &'a [DrawItem],
    /// Ambient / mirror environment.
    pub environment: Environment,
    /// GI tint `[r, g, b, intensity]` (the snapshot's `gi`).
    pub gi: [f32; 4],
    /// Background (linear RGBA).
    pub clear: [f32; 4],
}

impl<'a> FrameDesc<'a> {
    /// A frame with the [`Environment::STUDIO`] environment, full white GI
    /// and a black background.
    pub fn new(
        camera: &'a PbrCamera,
        lights: &'a [PointLight],
        draws: &'a [DrawItem],
    ) -> FrameDesc<'a> {
        FrameDesc {
            camera,
            lights,
            draws,
            environment: Environment::STUDIO,
            gi: [1.0, 1.0, 1.0, 1.0],
            clear: [0.0, 0.0, 0.0, 1.0],
        }
    }
}

/// Renderer counters.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PbrStats {
    /// Lights past [`MAX_LIGHTS`] dropped, over all frames.
    pub lights_rejected: u64,
    /// Lights past [`MAX_LIGHTS`] dropped in the last frame.
    pub frame_lights_rejected: u64,
    /// Lights used in the last frame.
    pub frame_lights: u32,
    /// Longest cluster light list in the last frame.
    pub max_cluster_lights: u32,
    /// Draws with an unknown mesh id skipped, over all frames.
    pub draws_skipped: u64,
    /// Frames encoded.
    pub frames: u64,
}

/// A linear HDR image read back from the GPU: `pixels[y · width + x]`,
/// row 0 at the top.
#[derive(Clone, Debug, PartialEq)]
pub struct HdrImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Linear RGBA.
    pub pixels: Vec<[f32; 4]>,
}

/// sRGB transfer function of a linear value clamped to `0..=1`.
fn srgb_encode(x: f32) -> u8 {
    let x = if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) };
    let s = if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

impl HdrImage {
    /// Pixel at column `x`, row `y` (row 0 = top).
    pub fn at(&self, x: u32, y: u32) -> [f32; 4] {
        self.pixels[(y * self.width + x) as usize]
    }

    /// Mean RGBA over columns `x0..x1` and rows `y0..y1` (clamped to the
    /// image; zero for an empty region).
    pub fn region_mean(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> [f32; 4] {
        let (x1, y1) = (x1.min(self.width), y1.min(self.height));
        let mut sum = [0.0f64; 4];
        let mut n = 0u64;
        for y in y0..y1 {
            for x in x0..x1 {
                for (s, v) in sum.iter_mut().zip(self.at(x, y)) {
                    *s += f64::from(v);
                }
                n += 1;
            }
        }
        if n == 0 {
            return [0.0; 4];
        }
        sum.map(|s| (s / n as f64) as f32)
    }

    /// Tightly packed RGBA8 with the sRGB transfer function (values clamped
    /// to `0..=1` first, alpha 255), for viewing and regression snapshots.
    pub fn to_srgb8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for p in &self.pixels {
            out.extend_from_slice(&[srgb_encode(p[0]), srgb_encode(p[1]), srgb_encode(p[2]), 255]);
        }
        out
    }
}

/// Frame inputs the shader multiplies with (GI tint, environment, clear
/// colour): NaN, infinities and negatives become 0, so a bad value cannot
/// turn into `inf · 0 = NaN` in every pixel (5.1 review N3). Large finite
/// values are kept (the shader clamps its output).
pub(crate) fn sanitize_non_negative(x: f32) -> f32 {
    if x.is_finite() { x.max(0.0) } else { 0.0 }
}

/// IEEE half → single.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0f32 } else { 1.0 };
    let exp = u32::from((h >> 10) & 0x1f);
    let frac = u32::from(h & 0x3ff);
    match exp {
        0 => sign * frac as f32 * (1.0 / 16_777_216.0),
        31 if frac == 0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => f32::from_bits((u32::from(h & 0x8000) << 16) | ((exp + 112) << 23) | (frac << 13)),
    }
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    view: Mat4,
    proj: Mat4,
    view_proj: Mat4,
    camera_pos: [f32; 4],
    env_sky: [f32; 4],
    env_horizon: [f32; 4],
    env_ground: [f32; 4],
    gi: [f32; 4],
    cluster_dims: [u32; 4],
    cluster_params: [f32; 4],
    screen: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawUniform {
    model: Mat4,
    normal_matrix: Mat4,
    material: MaterialParams,
    emission: [f32; 4],
    sphere: [f32; 4],
    /// Insert hotspot: world centre xyz and radius w; then gain x (0 = a
    /// uniform emission), yzw unused (`Draw.insert*` in `forward.wgsl`).
    insert: [[f32; 4]; 2],
}

const _: () = assert!(core::mem::size_of::<DrawUniform>() as u64 == DRAW_STRIDE);
const _: () = assert!(core::mem::size_of::<FrameUniform>() == 320);

/// The vertex format of an uploaded mesh; each has its own pipelines.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum VertexLayout {
    /// Position + normal, 24-byte stride, entry point `vs_main`
    /// ([`PbrRenderer::upload_mesh_data`]).
    PositionNormal,
    /// Position + normal + UV0 + tangent, 48-byte stride, entry point
    /// `vs_main_uv` ([`PbrRenderer::upload_mesh_data_uv`], #92 KP-012).
    PositionNormalUvTangent,
}

/// Floats per vertex of [`VertexLayout::PositionNormalUvTangent`].
const UV_VERTEX_FLOATS: usize = 3 + 3 + 2 + 4;

struct GpuMesh {
    /// None for ordinary geometry. A plain ball has zero mark variance.
    ball_mark_variance: Option<f32>,
    /// Radial lamp-emission profile of a lit insert (object space).
    insert: Option<InsertHotspot>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    layout: VertexLayout,
    /// Object-space bounding box `(min, max)` of the positions (fits the
    /// shadow map's depth range, #96 KP-016).
    bounds: ([f32; 3], [f32; 3]),
    /// The shadow fit skips nonfinite components. Such a partial box must
    /// never be used to discard a draw.
    finite_positions: bool,
    /// Transparent draws of this mesh cast tinted key-light shadows
    /// ([`PbrRenderer::set_mesh_casts_shadow`]).
    casts_shadow: bool,
}

/// Bound every vertex through the same three transforms as
/// vs_main, including w. A box outside one common side plane cannot cover
/// a sample. No division, near/far assumptions or corner visibility test.
fn outside_probe_face(
    bounds: &([f32; 3], [f32; 3]),
    model: &Mat4,
    view: &Mat4,
    proj: &Mat4,
) -> bool {
    // Even three successive four-term dot products stay below 4^3 * 1e32.
    // Leave extreme inputs and malformed boxes to the normal draw path.
    let safe = |v: f32| v.abs() <= 1e8;
    let ([x, y, z], [u, v, w]) = *bounds;
    let mut lo = [x, y, z, 1.0];
    let mut hi = [u, v, w, 1.0];
    if !(0..3).all(|i| safe(lo[i]) && safe(hi[i]) && lo[i] <= hi[i]) {
        return false;
    }
    for matrix in [model, view, proj] {
        let mut lower = [0.0; 4];
        let mut upper = [0.0; 4];
        let mut magnitude = [1.0; 4];
        for (col, coefficients) in matrix.iter().enumerate() {
            for (row, &k) in coefficients.iter().enumerate() {
                if !safe(k) {
                    return false;
                }
                let a = k * lo[col];
                let b = k * hi[col];
                lower[row] += a.min(b);
                upper[row] += a.max(b);
                magnitude[row] += a.abs().max(b.abs());
            }
        }
        // Inflate each stage by more than the rounding error of the CPU
        // and GPU dot products together. Sum magnitudes before cancellation.
        for i in 0..4 {
            let slack = 16.0 * f32::EPSILON * magnitude[i];
            lo[i] = lower[i] - slack;
            hi[i] = upper[i] + slack;
        }
    }
    (0..2).any(|axis| lo[axis] > hi[3] || hi[axis] < -hi[3])
}

fn mesh_bounds(vertices: &[f32], floats: usize) -> ([f32; 3], [f32; 3], bool) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    let mut finite = true;
    for v in vertices.chunks_exact(floats) {
        for a in 0..3 {
            if v[a].is_finite() {
                lo[a] = lo[a].min(v[a]);
                hi[a] = hi[a].max(v[a]);
            } else {
                finite = false;
            }
        }
    }
    (lo, hi, finite)
}

/// The world bounding box of `bounds` (object space) under the affine
/// `model`: the box of its eight transformed corners.
fn world_bounds(model: &Mat4, bounds: &([f32; 3], [f32; 3])) -> ([f32; 3], [f32; 3]) {
    let (lo, hi) = bounds;
    let mut out_lo = [f32::INFINITY; 3];
    let mut out_hi = [f32::NEG_INFINITY; 3];
    for k in 0..8 {
        let corner = [
            if k & 1 == 0 { lo[0] } else { hi[0] },
            if k & 2 == 0 { lo[1] } else { hi[1] },
            if k & 4 == 0 { lo[2] } else { hi[2] },
        ];
        let p = transform_point(model, corner);
        for a in 0..3 {
            out_lo[a] = out_lo[a].min(p[a]);
            out_hi[a] = out_hi[a].max(p[a]);
        }
    }
    (out_lo, out_hi)
}

struct Targets {
    width: u32,
    height: u32,
    hdr: wgpu::Texture,
    hdr_view: wgpu::TextureView,
    /// Depth with the renderer's sample count.
    depth_view: wgpu::TextureView,
    /// Multisampled colour resolved into `hdr` (MSAA only).
    msaa_view: Option<wgpu::TextureView>,
}

fn make_targets(device: &wgpu::Device, width: u32, height: u32, samples: u32) -> Targets {
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let msaa_view = (samples > 1).then(|| {
        device
            .create_texture(&wgpu::TextureDescriptor {
                texture_binding_view_dimension: None,
                label: Some("pbr hdr msaa"),
                size,
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default())
    });
    let hdr = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("pbr hdr"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("pbr depth"),
        size,
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    Targets {
        width,
        height,
        hdr_view: hdr.create_view(&wgpu::TextureViewDescriptor::default()),
        hdr,
        depth_view: depth.create_view(&wgpu::TextureViewDescriptor::default()),
        msaa_view,
    }
}

/// The pipelines of one sample count. Transparent draws use two passes per
/// draw (5.1 review note on acrylic): back faces first (`back`,
/// front faces culled), then front faces (`front`), so the far side
/// of a closed transparent mesh is always under its near side.
struct PipelineSet {
    opaque: Opaque,
    ball: Option<Opaque>,
    /// Opaque draws that cover only the samples their mask names
    /// ([`PbrRenderer::set_sample_masks`]); multisampled sets only.
    masked: Option<Opaque>,
    blended: Blended,
    over_motion: Blended,
}

struct Opaque {
    front: wgpu::RenderPipeline,
    double_sided: wgpu::RenderPipeline,
}

struct Blended {
    back: wgpu::RenderPipeline,
    front: wgpu::RenderPipeline,
}

/// Both windings of one sample count: a model matrix with a negative
/// determinant (a mirrored instance, as glTF allows) reverses the triangle
/// winding on screen, so such draws use the clockwise-front set.
struct Pipelines {
    ccw: PipelineSet,
    cw: PipelineSet,
}

impl Pipelines {
    fn for_model(&self, model: &Mat4) -> &PipelineSet {
        if is_mirrored(model) {
            &self.cw
        } else {
            &self.ccw
        }
    }
}

/// The multisampled pipelines of one MSAA count: position + normal, and
/// (built once needed) UV and textured.
struct MsaaPipelines {
    main: Pipelines,
    uv: Option<Pipelines>,
    tex: Option<Pipelines>,
}

/// Every sample of a 4× multisampled pixel.
const ALL_SAMPLES: u32 = 0xF;

/// The sample mask of draw `i` of the last uploaded frame (0: all
/// samples, an ordinary draw).
fn sample_mask(draws: &[DrawUniform], i: usize) -> u32 {
    draws.get(i).map_or(0, |d| d.sphere[2] as u32)
}

/// Whether draw `i` is drawn in a pass that cannot split samples (the
/// shadow maps): every ordinary draw, and of a swept draw's copies only
/// the one covering sample 0.
fn casts_once(draws: &[DrawUniform], i: usize) -> bool {
    let mask = sample_mask(draws, i);
    mask == 0 || mask & 1 != 0
}

/// `true` when the upper 3×3 block of `model` has a negative determinant.
pub(crate) fn is_mirrored(model: &Mat4) -> bool {
    determinant(model) < 0.0
}

fn determinant(m: &Mat4) -> f32 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[1][0] * (m[0][1] * m[2][2] - m[0][2] * m[2][1])
        + m[2][0] * (m[0][1] * m[1][2] - m[0][2] * m[1][1])
}

/// The fragment entry points of the forward module for one pipeline
/// family: single-sampled browser targets (`browser_depth`, which also
/// write depth into the colour alpha) or not, textured or not.
pub(crate) struct FragmentEntries {
    pub(crate) opaque: &'static str,
    pub(crate) blended: &'static str,
    /// Ball meshes (untextured families only).
    pub(crate) ball: Option<&'static str>,
    /// Swept draws covering only some samples. It writes the sample mask:
    /// built for multisampled families only, and only on devices that can
    /// ([`super::writes_sample_masks`]).
    pub(crate) masked: &'static str,
}

/// The vertex entry points of the forward module.
pub(crate) const VERTEX_ENTRIES: [&str; 3] = ["vs_main", "vs_main_uv", "vs_main_tex"];

/// The fragment entry points of the family of `browser_depth` and
/// `textured` (see [`FragmentEntries`]).
pub(crate) fn fragment_entries(browser_depth: bool, textured: bool) -> FragmentEntries {
    let (opaque, blended) = match (browser_depth, textured) {
        (true, true) => ("fs_browser_opaque_tex", "fs_browser_blended_tex"),
        (true, false) => ("fs_browser_opaque", "fs_browser_blended"),
        (false, true) => ("fs_opaque_tex", "fs_blended_tex"),
        (false, false) => ("fs_opaque", "fs_blended"),
    };
    let ball = match (browser_depth, textured) {
        (_, true) => None,
        (true, false) => Some("fs_browser_ball"),
        (false, false) => Some("fs_ball"),
    };
    let masked = if textured {
        "fs_opaque_tex_masked"
    } else {
        "fs_opaque_masked"
    };
    FragmentEntries {
        opaque,
        blended,
        ball,
        masked,
    }
}

/// One vertex layout and sample count. Specialize the opaque pass for
/// ball meshes only when uploaded. Ordinary scenes and reflection probes
/// without a ball never have to compile that entry point.
struct PipelineBuilder<'a> {
    device: &'a wgpu::Device,
    layout: &'a wgpu::PipelineLayout,
    module: &'a wgpu::ShaderModule,
    samples: u32,
    vertex: VertexLayout,
    textured: bool,
}

impl<'a> PipelineBuilder<'a> {
    fn plain(
        device: &'a wgpu::Device,
        layout: &'a wgpu::PipelineLayout,
        module: &'a wgpu::ShaderModule,
        samples: u32,
    ) -> Self {
        Self {
            device,
            layout,
            module,
            samples,
            vertex: VertexLayout::PositionNormal,
            textured: false,
        }
    }

    fn browser_depth(&self) -> bool {
        cfg!(target_arch = "wasm32") && self.samples == 1
    }

    fn make(
        &self,
        label: &str,
        entry: &str,
        front_face: wgpu::FrontFace,
        cull_mode: Option<wgpu::Face>,
        blend_mask: Option<wgpu::ColorWrites>,
    ) -> wgpu::RenderPipeline {
        const ATTRIBUTES: [wgpu::VertexAttribute; 2] =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        const UV_ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Float32x2,
            3 => Float32x4
        ];
        let (vs_entry, stride, attributes, prefix): (_, u64, &[wgpu::VertexAttribute], _) =
            match self.vertex {
                VertexLayout::PositionNormal => (VERTEX_ENTRIES[0], 24, &ATTRIBUTES, ""),
                VertexLayout::PositionNormalUvTangent => (
                    VERTEX_ENTRIES[1],
                    (UV_VERTEX_FLOATS * 4) as u64,
                    &UV_ATTRIBUTES,
                    "uv ",
                ),
            };
        let (vs_entry, prefix) = if self.textured {
            (VERTEX_ENTRIES[2], "tex ")
        } else {
            (vs_entry, prefix)
        };
        let blended = blend_mask.is_some();
        let label = format!("{prefix}{label}");
        self.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(&label),
                layout: Some(self.layout),
                vertex: wgpu::VertexState {
                    module: self.module,
                    entry_point: Some(vs_entry),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: stride,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face,
                    cull_mode,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(!blended),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: self.samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: self.module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: HDR_FORMAT,
                        blend: blended.then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: blend_mask.unwrap_or(wgpu::ColorWrites::ALL),
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
    }

    fn opaque(&self, front: wgpu::FrontFace, entry: &str) -> Opaque {
        Opaque {
            front: self.make("pbr opaque", entry, front, Some(wgpu::Face::Back), None),
            double_sided: self.make("pbr opaque double-sided", entry, front, None, None),
        }
    }

    fn ensure_balls(&self, pipelines: &mut Pipelines) {
        if pipelines.ccw.ball.is_some() {
            return;
        }
        let Some(entry) = fragment_entries(self.browser_depth(), false).ball else {
            return;
        };
        pipelines.ccw.ball = Some(self.opaque(wgpu::FrontFace::Ccw, entry));
        pipelines.cw.ball = Some(self.opaque(wgpu::FrontFace::Cw, entry));
    }

    /// Builds the sample-masked opaque pipelines of a multisampled set
    /// (once; a no-op for single-sampled sets). Returns `false`, leaving
    /// the set without them, when the device rejects them: the effect they
    /// serve is optional, so a failure degrades instead of reaching wgpu's
    /// (panicking) default error handler.
    fn ensure_masked(&self, pipelines: &mut Pipelines) -> bool {
        if pipelines.ccw.masked.is_some() || self.samples == 1 || self.browser_depth() {
            return true;
        }
        let entry = fragment_entries(false, self.textured).masked;
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let ccw = self.opaque(wgpu::FrontFace::Ccw, entry);
        let cw = self.opaque(wgpu::FrontFace::Cw, entry);
        let internal = pop_scope(internal, "pbr masked pipelines (internal)");
        let validation = pop_scope(validation, "pbr masked pipelines");
        if internal.is_some() || validation.is_some() {
            return false;
        }
        pipelines.ccw.masked = Some(ccw);
        pipelines.cw.masked = Some(cw);
        true
    }

    fn build(&self) -> Pipelines {
        let entries = fragment_entries(self.browser_depth(), self.textured);
        let (fs_opaque, fs_blended) = (entries.opaque, entries.blended);
        let blended = |front, mask| Blended {
            back: self.make(
                "pbr blended back",
                fs_blended,
                front,
                Some(wgpu::Face::Front),
                Some(mask),
            ),
            front: self.make(
                "pbr blended front",
                fs_blended,
                front,
                Some(wgpu::Face::Back),
                Some(mask),
            ),
        };
        let set = |front: wgpu::FrontFace| PipelineSet {
            opaque: self.opaque(front, fs_opaque),
            ball: None,
            masked: None,
            blended: blended(front, wgpu::ColorWrites::ALL),
            // Glass uses source alpha for colour blending, but the destination
            // alpha stores exact visibility tags/depth until the motion pass.
            over_motion: blended(front, wgpu::ColorWrites::COLOR),
        };
        Pipelines {
            ccw: set(wgpu::FrontFace::Ccw),
            cw: set(wgpu::FrontFace::Cw),
        }
    }
}

/// The bind group layout of the reflection source (group 2).
fn reflection_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("pbr reflections"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

fn clustered(device: &wgpu::Device) -> bool {
    device.limits().max_storage_buffers_per_shader_stage >= 2
}

/// Group 0 binds the focus map's float view at 9 for the blocker search
/// ([`super::uses_focus_texels`]).
fn focus_texels(device: &wgpu::Device) -> bool {
    super::uses_focus_texels(device.adapter_info().backend, clustered(device))
}

/// The placeholder is sampled as a array. Even a storage-capable GL
/// adapter treats a single layer, so reserve a second 1×1 layer.
fn empty_reflections(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> wgpu::BindGroup {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
        label: Some("pbr no probes"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("pbr no probes"),
        ..Default::default()
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pbr no probes"),
        layout,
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
    })
}

/// The bind group layout of the material textures (group 3, #93 KP-013,
/// #94 KP-014): binding 0 the base-colour texture, 1 its sampler, 2 the
/// emissive texture, 3 its sampler, 4 the [`MaterialTexUniform`], 5 the
/// normal map, 6 its sampler, 7 the metallic-roughness texture, 8 its
/// sampler, 9 the occlusion texture, 10 its sampler (all
/// fragment-visible; textures filterable float).
fn texture_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let texture = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let sampler = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("pbr material textures"),
        entries: &[
            texture(0),
            sampler(1),
            texture(2),
            sampler(3),
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        core::mem::size_of::<MaterialTexUniform>() as u64,
                    ),
                },
                count: None,
            },
            texture(5),
            sampler(6),
            texture(7),
            sampler(8),
            texture(9),
            sampler(10),
        ],
    })
}

/// Sampled textures the forward fragment stage binds: the shadow map, the
/// focus map and the transmittance map (group 0, #96 KP-016), the
/// reflection atlas (group 2) and the five material textures (group 3).
pub(crate) const FRAGMENT_SAMPLED_TEXTURES: u32 = 9;

/// Samplers the forward fragment stage binds: the shadow comparison
/// sampler (group 0, #96 KP-016), the reflection sampler (group 2) and
/// the five material samplers (group 3).
pub(crate) const FRAGMENT_SAMPLERS: u32 = 7;

/// Checks that the device's per-stage texture and sampler limits fit the
/// forward pass ([`FRAGMENT_SAMPLED_TEXTURES`], [`FRAGMENT_SAMPLERS`];
/// the downlevel defaults allow 16 of each).
pub(crate) fn check_stage_limits(limits: &wgpu::Limits) -> Result<(), GpuError> {
    if limits.max_sampled_textures_per_shader_stage < FRAGMENT_SAMPLED_TEXTURES {
        return Err(GpuError::InvalidArgument(format!(
            "the device allows {} sampled textures per shader stage; the PBR pass needs {}",
            limits.max_sampled_textures_per_shader_stage, FRAGMENT_SAMPLED_TEXTURES
        )));
    }
    if limits.max_samplers_per_shader_stage < FRAGMENT_SAMPLERS {
        return Err(GpuError::InvalidArgument(format!(
            "the device allows {} samplers per shader stage; the PBR pass needs {}",
            limits.max_samplers_per_shader_stage, FRAGMENT_SAMPLERS
        )));
    }
    Ok(())
}

/// The uniform of group 3: `scale[0]` = emissive scale, `scale[1]` =
/// normal scale, `scale[2]` = occlusion strength, `scale[3]` = use the two
/// colour slots for reflections of live panels in a transparent pane.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct MaterialTexUniform {
    scale: [f32; 4],
    // Per panel, a world-space plane equation and two UV rows.
    panels: [[[f32; 4]; 3]; 2],
}

/// The format of the colour material textures (base colour, emissive): an
/// sRGB view, so the shader samples linear RGB.
const MATERIAL_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// The format of the data material textures (normal, metallic-roughness,
/// occlusion; #94 KP-014): the stored values, no sRGB decode.
const DATA_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The 1×1 texel of a missing normal map: the tangent-space identity
/// `(0, 0, 1)`.
const FLAT_NORMAL_TEXEL: [u8; 4] = [128, 128, 255, 255];

/// Creates a material texture of `format` with every level of `levels`
/// (level 0 first) written.
fn create_mipped_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    levels: &[MipLevel],
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    let (width, height) = levels.first().map_or((1, 1), |l| (l.width, l.height));
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len().max(1) as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (k, level) in levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: k as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &level.rgba8,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(level.width * 4),
                rows_per_image: Some(level.height),
            },
            wgpu::Extent3d {
                width: level.width,
                height: level.height,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// A 1×1 material texture of one RGBA8 texel.
fn solid_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    texel: [u8; 4],
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    create_mipped_texture(
        device,
        queue,
        label,
        &[MipLevel {
            width: 1,
            height: 1,
            rgba8: texel.to_vec(),
        }],
        format,
    )
}

/// The draw uniform of an insert hotspot under `model`: the world centre
/// and radius (the object radius times the model's mean axis scale, exact
/// for rotations with uniform scale) and the gain.
pub(crate) fn insert_uniform(model: &Mat4, h: &InsertHotspot) -> [[f32; 4]; 2] {
    let c = transform_point(model, h.center);
    let scale = (0..3)
        .map(|k| {
            (model[k][0] * model[k][0] + model[k][1] * model[k][1] + model[k][2] * model[k][2])
                .sqrt()
        })
        .sum::<f32>()
        / 3.0;
    let radius = h.radius * scale;
    if !(radius > 0.0 && radius.is_finite() && c.iter().all(|v| v.is_finite())) {
        return [[0.0; 4]; 2];
    }
    [[c[0], c[1], c[2], radius], [h.gain, 0.0, 0.0, 0.0]]
}

/// Largest hardware anisotropy requested for material textures.
pub(crate) const MATERIAL_ANISOTROPY: u16 = 16;

/// The material anisotropy of an adapter: [`MATERIAL_ANISOTROPY`] on a GPU,
/// 1 on a CPU (software) adapter. A software rasteriser's anisotropic path
/// spreads its probes over at least a texel even when a texture is
/// magnified (measured on lavapipe: an 11 % error at the centre of a
/// magnified texel), and costs CPU time that the lean software preset
/// does not have.
pub fn adapter_anisotropy(info: &wgpu::AdapterInfo) -> u16 {
    if crate::gpu::is_cpu_adapter(info) {
        1
    } else {
        MATERIAL_ANISOTROPY
    }
}

/// The anisotropy clamp a sampler with these filters may use (`wanted`,
/// at least 1): wgpu rejects any clamp above 1 unless magnification,
/// minification and mip filters are all linear, so other combinations get
/// a clamp of 1. Adapters without anisotropic filtering (some WebGL2
/// contexts) silently use 1 in wgpu itself.
pub(crate) fn anisotropy_for(
    mag: wgpu::FilterMode,
    min: wgpu::FilterMode,
    mip: wgpu::MipmapFilterMode,
    wanted: u16,
) -> u16 {
    let linear = mag == wgpu::FilterMode::Linear
        && min == wgpu::FilterMode::Linear
        && mip == wgpu::MipmapFilterMode::Linear;
    if linear { wanted.max(1) } else { 1 }
}

/// The material sampler descriptor of `wrap`: linear magnification,
/// minification and mip filtering with hardware anisotropic filtering up
/// to `anisotropy` ([`adapter_anisotropy`]), which keeps oblique prints on
/// the playfield sharp along the view direction.
pub(crate) fn material_sampler_descriptor(
    wrap: TextureWrap,
    anisotropy: u16,
) -> wgpu::SamplerDescriptor<'static> {
    let mode = match wrap {
        TextureWrap::Repeat => wgpu::AddressMode::Repeat,
        TextureWrap::Clamp => wgpu::AddressMode::ClampToEdge,
    };
    let (mag, min, mip) = (
        wgpu::FilterMode::Linear,
        wgpu::FilterMode::Linear,
        wgpu::MipmapFilterMode::Linear,
    );
    wgpu::SamplerDescriptor {
        label: Some("pbr material sampler"),
        address_mode_u: mode,
        address_mode_v: mode,
        address_mode_w: mode,
        mag_filter: mag,
        min_filter: min,
        mipmap_filter: mip,
        anisotropy_clamp: anisotropy_for(mag, min, mip, anisotropy),
        ..Default::default()
    }
}

/// The material sampler of `wrap` ([`material_sampler_descriptor`]).
fn material_sampler(device: &wgpu::Device, wrap: TextureWrap, anisotropy: u16) -> wgpu::Sampler {
    device.create_sampler(&material_sampler_descriptor(wrap, anisotropy))
}

/// What one material's group 3 is made of (kept so the group can be
/// rebuilt with new samplers when the anisotropy changes, without
/// re-uploading the textures): the five views in group-3 order (base
/// colour, emissive, normal, metallic-roughness, occlusion; `None` = the
/// slot's 1×1 default), the wrap of each slot's sampler and the
/// [`MaterialTexUniform`] `scale` and optional reflected-panel projections.
pub(crate) struct MaterialSource {
    pub(crate) views: [Option<wgpu::TextureView>; 5],
    pub(crate) wraps: [TextureWrap; 5],
    pub(crate) scale: [f32; 4],
    pub(crate) panels: Option<[[[f32; 4]; 3]; 2]>,
}

/// What `PbrRenderer::materials` keeps of each [`MaterialSource`]: all of
/// it, except in the WebGL2 build, which keeps nothing (download size
/// budget; anisotropy changes there apply to material textures created
/// afterwards).
#[cfg(not(feature = "webgl"))]
pub(crate) type KeptSource = MaterialSource;
#[cfg(feature = "webgl")]
pub(crate) type KeptSource = ();

/// The shared resources of group 3: the default textures (white base
/// colour, black emissive; flat normal, white metallic-roughness and
/// white occlusion data textures), one sampler per [`TextureWrap`] and
/// the layout.
pub(crate) struct TextureDefaults {
    pub(crate) layout: wgpu::BindGroupLayout,
    pub(crate) white: wgpu::TextureView,
    black: wgpu::TextureView,
    pub(crate) flat_normal: wgpu::TextureView,
    pub(crate) white_data: wgpu::TextureView,
    repeat: wgpu::Sampler,
    pub(crate) clamp: wgpu::Sampler,
    /// Anisotropy clamp of both samplers (1, 2, 4, 8 or 16).
    pub(crate) anisotropy: u16,
    /// Group 3 of untextured draws: the default textures, emissive scale
    /// 0, normal scale 1, occlusion strength 1.
    none: wgpu::BindGroup,
}

impl TextureDefaults {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> TextureDefaults {
        let layout = texture_layout(device);
        let colour = MATERIAL_TEXTURE_FORMAT;
        let data = DATA_TEXTURE_FORMAT;
        let white = solid_texture(device, queue, "pbr default base colour", [255; 4], colour);
        let black = solid_texture(
            device,
            queue,
            "pbr default emissive",
            [0, 0, 0, 255],
            colour,
        );
        let flat_normal =
            solid_texture(device, queue, "pbr default normal", FLAT_NORMAL_TEXEL, data);
        let white_data = solid_texture(device, queue, "pbr default data", [255; 4], data);
        let repeat = material_sampler(device, TextureWrap::Repeat, 1);
        let clamp = material_sampler(device, TextureWrap::Clamp, 1);
        let none = Self::none_group(
            device,
            &layout,
            [&white, &black, &flat_normal, &white_data],
            &clamp,
        );
        TextureDefaults {
            layout,
            white,
            black,
            flat_normal,
            white_data,
            repeat,
            clamp,
            anisotropy: 1,
            none,
        }
    }

    /// Group 3 of untextured draws over `[white, black, flat normal, white
    /// data]`.
    fn none_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        [white, black, normal, data]: [&wgpu::TextureView; 4],
        clamp: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        material_bind_group(
            device,
            layout,
            [
                (white, clamp),
                (black, clamp),
                (normal, clamp),
                (data, clamp),
                (data, clamp),
            ],
            [0.0, 1.0, 1.0, 0.0],
            None,
        )
    }

    /// Recreates both samplers (and the untextured group 3) with anisotropy
    /// clamp `level`.
    pub(crate) fn set_anisotropy(&mut self, device: &wgpu::Device, level: u16) {
        self.repeat = material_sampler(device, TextureWrap::Repeat, level);
        self.clamp = material_sampler(device, TextureWrap::Clamp, level);
        self.anisotropy = level;
        self.none = Self::none_group(
            device,
            &self.layout,
            [
                &self.white,
                &self.black,
                &self.flat_normal,
                &self.white_data,
            ],
            &self.clamp,
        );
    }

    fn sampler(&self, wrap: TextureWrap) -> &wgpu::Sampler {
        match wrap {
            TextureWrap::Repeat => &self.repeat,
            TextureWrap::Clamp => &self.clamp,
        }
    }

    /// Group 3 of `source` with the current samplers.
    pub(crate) fn group(&self, device: &wgpu::Device, source: &MaterialSource) -> wgpu::BindGroup {
        let defaults = [
            &self.white,
            &self.black,
            &self.flat_normal,
            &self.white_data,
            &self.white_data,
        ];
        let slot = |i: usize| {
            (
                source.views[i].as_ref().unwrap_or(defaults[i]),
                self.sampler(source.wraps[i]),
            )
        };
        material_bind_group(
            device,
            &self.layout,
            [slot(0), slot(1), slot(2), slot(3), slot(4)],
            source.scale,
            source.panels,
        )
    }
}

/// One group 3: `[(view, sampler); 5]` in the order base colour,
/// emissive, normal, metallic-roughness, occlusion, and the
/// [`MaterialTexUniform`] factors and optional panel projections.
pub(crate) fn material_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    textures: [(&wgpu::TextureView, &wgpu::Sampler); 5],
    scale: [f32; 4],
    panels: Option<[[[f32; 4]; 3]; 2]>,
) -> wgpu::BindGroup {
    let uniform = MaterialTexUniform {
        scale,
        panels: panels.unwrap_or_default(),
    };
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("pbr material textures"),
        contents: bytemuck::bytes_of(&uniform),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let [
        (base, base_sampler),
        (emissive, emissive_sampler),
        (normal, normal_sampler),
        (mr, mr_sampler),
        (occlusion, occlusion_sampler),
    ] = textures;
    let tex = |binding, view| wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    };
    let smp = |binding, sampler| wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::Sampler(sampler),
    };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pbr material textures"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(base),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(base_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(emissive),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(emissive_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: buffer.as_entire_binding(),
            },
            tex(5, normal),
            smp(6, normal_sampler),
            tex(7, mr),
            smp(8, mr_sampler),
            tex(9, occlusion),
            smp(10, occlusion_sampler),
        ],
    })
}

// Only opt in on the native backends measured on Windows (#467).
fn compact_probes(native_windows: bool, backend: wgpu::Backend) -> bool {
    native_windows && matches!(backend, wgpu::Backend::Dx12 | wgpu::Backend::Vulkan)
}

/// Where [`PbrRenderer::encode_impl`] draws.
enum Dest<T> {
    Main,
    External(T),
    // A full-grid probe face (every backend without the compact path:
    // Metal, GL, WebGL2, browser WebGPU, native fallbacks) with
    // conservative side-plane rejection only. A draw is skipped only when
    // its whole inflated clip-space box lies beyond one common x/y side
    // plane, so it could not cover any sample of the face.
    CulledProbe(T),
    Probe {
        target: T,
        first: bool,
        slot: Option<usize>,
    },
}

impl<T> Dest<T> {
    fn probe_face(target: T, compact: bool, face: usize, batch: bool) -> Self {
        if compact {
            Self::Probe {
                target,
                first: face == 0,
                slot: batch.then_some(face),
            }
        } else {
            Self::CulledProbe(target)
        }
    }

    fn cull_probe_faces(&self) -> bool {
        matches!(self, Self::CulledProbe(_))
    }

    fn compact_grid(&self) -> bool {
        matches!(self, Self::Probe { .. })
    }

    fn reuse_probe_scene(&self) -> bool {
        matches!(self, Self::Probe { first: false, .. })
    }

    fn probe_clip(&self, camera: &PbrCamera) -> Option<ProbeClip> {
        match self {
            Self::Probe { .. } => ProbeClip::new(camera),
            Self::External(_) | Self::CulledProbe(_) | Self::Main => None,
        }
    }
}

/// –5.2, #467. Each cube view row selects one signed world
/// coordinate. Keep the actual WGSL projection coefficients, including
/// the rounded depth terms, instead of reconstructing planes from the FOV.
struct ProbeClip {
    axes: [(usize, f32); 3],
    translation: [f32; 4],
    focal: f32,
    depth: f32,
    offset: f32,
}

impl ProbeClip {
    fn new(camera: &PbrCamera) -> Option<Self> {
        let v = &camera.view;
        let p = &camera.proj;
        let (focal, depth, offset) = (p[0][0], -p[2][2], p[3][2]);
        // Only the centred square perspective used by face_camera.
        if !(0.5..=2.0).contains(&focal)
            || !(1.0 < depth && depth <= 2.0)
            || !(-1e10..0.0).contains(&offset)
            || *p
                != [
                    [focal, 0.0, 0.0, 0.0],
                    [0.0, focal, 0.0, 0.0],
                    [0.0, 0.0, -depth, -1.0],
                    [0.0, 0.0, offset, 0.0],
                ]
            || v[3][3] != 1.0
            || !v[3].iter().chain(&camera.eye).all(|x| x.abs() <= 1e10)
        {
            return None;
        }
        let mut axes = [(0, 0.0); 3];
        for (col, column) in v[..3].iter().enumerate() {
            let row = column[..3].iter().position(|x| x.abs() == 1.0)?;
            let mut expected = [0.0; 4];
            expected[row] = column[row];
            if *column != expected || axes[row].1 != 0.0 {
                return None;
            }
            axes[row] = (col, column[row]);
        }
        Some(Self {
            axes,
            translation: v[3],
            focal,
            depth,
            offset,
        })
    }

    fn outside(&self, model: &Mat4, bounds: &([f32; 3], [f32; 3])) -> bool {
        let (lo, hi) = bounds;
        if model[3][3] != 1.0
            || model[..3].iter().any(|c| c[3] != 0.0)
            || !(0..3).all(|i| lo[i] < hi[i] && lo[i] >= -1e10 && hi[i] <= 1e10)
        {
            return false;
        }

        // Interval image of the entire box under view * (model * position).
        // Each term takes its own extrema, including for shear and reflection.
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        let mut largest = 0.0_f32;
        let mut scale = 1.0 + self.offset.abs();
        for (row, &(axis, sign)) in self.axes.iter().enumerate() {
            let t = model[3][axis] * sign;
            min[row] = t + self.translation[row];
            max[row] = min[row];
            scale += t.abs() + self.translation[row].abs();
            for i in 0..3 {
                let m = model[i][axis] * sign;
                largest = largest.max(m.abs());
                let a = m * lo[i];
                let b = m * hi[i];
                min[row] += a.min(b);
                max[row] += a.max(b);
                scale += a.abs() + b.abs();
            }
        }
        // Also rejects NaNs, overflow, extreme coordinates and determinants
        // within the rounding error of the six signed triple products.
        if !(1.0..=1e10).contains(&scale)
            || largest > 1e10
            || determinant(model).abs()
                <= (32.0 * f32::EPSILON * largest * largest * largest).max(1e-20)
        {
            return false;
        }

        // Bound cancellation by the sum of absolute terms BEFORE translation.
        // Each CPU/GPU path has at most one product and four adds to view,
        // then projection (coefficients <= 2) and a plane difference. Allow
        // 64 eps for both paths, contraction, and rounding of scale itself.
        // The unit floor covers flushed subnormals with the input caps above.
        let margin = 64.0 * f32::EPSILON * scale;
        let w_min = -max[2];
        let w_max = -min[2];
        // wgpu: -w <= x,y <= w and 0 <= depth*w + offset <= w.
        // Reject only on a strict separating plane, even across w = 0.
        self.focal * min[0] > w_max + margin
            || self.focal * max[0] < -w_max - margin
            || self.focal * min[1] > w_max + margin
            || self.focal * max[1] < -w_max - margin
            || self.depth * w_max + self.offset < -margin
            || (self.depth - 1.0) * w_min + self.offset > margin
    }
}

fn storage_buffer(device: &wgpu::Device, label: &str, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.max(16),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

// Queue writes precede the whole submission. Every face in a batched
// cube therefore needs its own writable group-0 inputs.
struct ViewBuffers {
    frame: wgpu::Buffer,
    ranges: wgpu::Buffer,
    indices: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

enum CubeViews {
    Uninitialized,
    Disabled,
    Ready(Box<[ViewBuffers; 6]>),
}

const FRAME_BYTES: u64 = core::mem::size_of::<FrameUniform>() as u64;

fn cube_fits(limits: &wgpu::Limits, clusters: u64) -> bool {
    fn fits(bytes: u64, buffer: u64, binding: impl Into<u64>) -> bool {
        bytes <= buffer.min(binding.into())
    }
    // One [offset, count] and at most MAX_LIGHTS u32 indices per cluster.
    let storage = (clusters * 8).max(clusters * 4 * MAX_LIGHTS as u64);
    limits.max_storage_buffers_per_shader_stage >= 2
        && fits(
            FRAME_BYTES,
            limits.max_buffer_size,
            limits.max_uniform_buffer_binding_size,
        )
        && fits(
            storage,
            limits.max_buffer_size,
            limits.max_storage_buffer_binding_size,
        )
}

/// The clustered forward PBR renderer.
///
/// Owns an HDR colour target ([`HDR_FORMAT`]) and a depth target of the
/// size given at construction ([`resize`](Self::resize) changes it). Each
/// frame: [`encode`](Self::encode) into a command encoder and submit it, or
/// `render_to_image` for native readback
/// (tests, tools). Uploads use `queue.write_buffer`, which takes effect at
/// the next submit: encode at most one frame per submitted command buffer.
pub struct PbrRenderer {
    pub(crate) device: wgpu::Device,
    queue: wgpu::Queue,
    targets: Targets,
    module: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: Pipelines,
    /// The multisampled pipelines of one MSAA count (`msaa.0`: 2, 4 or 8;
    /// one shared code path), built when that count is set; a change of
    /// count replaces them (no stale count's pipelines are kept).
    msaa: Option<(u32, MsaaPipelines)>,
    /// Pipelines of the UV + tangent layout, built on the first
    /// [`upload_mesh_data_uv`](Self::upload_mesh_data_uv) (single sample)
    /// and when MSAA is enabled with UV meshes present (multisampled).
    uv_pipelines: Option<Pipelines>,
    /// Pipelines of textured draws (UV layout, group 3 read; #93 KP-013),
    /// built on the first
    /// [`create_material_textures`](Self::create_material_textures) and
    /// when MSAA is enabled with material textures present.
    tex_pipelines: Option<Pipelines>,
    /// Group 3 defaults and shared samplers.
    pub(crate) textures: TextureDefaults,
    /// Group 3 of each [`MaterialTexturesId`] (index = id) and what it is
    /// made of.
    pub(crate) materials: Vec<(wgpu::BindGroup, KeptSource)>,
    samples: u32,
    /// The device's anti-aliasing capabilities (KP-234).
    #[cfg(not(feature = "webgl"))]
    aa_caps: crate::post::AaCapabilities,
    reflection_layout: wgpu::BindGroupLayout,
    no_reflections: wgpu::BindGroup,
    frame_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    view: ViewBuffers,
    cube_views: CubeViews,
    light_buffer: wgpu::Buffer,
    draw_buffer: wgpu::Buffer,
    draw_capacity: u64,
    draw_bind: wgpu::BindGroup,
    meshes: Vec<GpuMesh>,
    grids: ClusterGrids,
    compact_probes: bool,
    assignment: ClusterAssignment,
    light_list: LightList,
    draw_data: Vec<DrawUniform>,
    motion_draws: Vec<(usize, f32)>,
    /// Draws that cover only some samples (draw index, sample mask), kept
    /// until replaced ([`PbrRenderer::set_sample_masks`]).
    sample_masks: Vec<(usize, u32)>,
    /// Whether the masked pipelines can be (and, while multisampled, are)
    /// built: the device writes sample masks and has not rejected them.
    masks_capable: bool,
    cabinet_lighting: bool,
    blend_order: Vec<(bool, f32, u32)>,
    stats: PbrStats,
    /// Key light, shadow map and contact spheres (#96 KP-016).
    shadows: ShadowResources,
}

fn check_size(device: &wgpu::Device, width: u32, height: u32) -> Result<(), GpuError> {
    let max = device.limits().max_texture_dimension_2d;
    if width == 0 || height == 0 || width > max || height > max {
        return Err(GpuError::InvalidArgument(format!(
            "image size {width}x{height} (each side must be 1..={max})"
        )));
    }
    Ok(())
}

impl PbrRenderer {
    /// A renderer with `width`×`height` HDR and depth targets.
    pub fn new(ctx: &GpuContext, width: u32, height: u32) -> Result<PbrRenderer, GpuError> {
        Self::build(
            ctx,
            width,
            height,
            super::forward_source_for(ctx.adapter_info().backend, clustered(ctx.device())),
        )
    }

    /// Like [`PbrRenderer::new`] but with `forward_source` as the forward
    /// shader module (the shadows-off byte-identity oracle).
    #[cfg(all(test, feature = "gpu-tests"))]
    pub(crate) fn with_forward_source(
        ctx: &GpuContext,
        width: u32,
        height: u32,
        forward_source: &str,
    ) -> Result<PbrRenderer, GpuError> {
        Self::build(ctx, width, height, forward_source)
    }

    fn build(
        ctx: &GpuContext,
        width: u32,
        height: u32,
        forward_source: &str,
    ) -> Result<PbrRenderer, GpuError> {
        let device = ctx.device();
        check_size(device, width, height)?;
        // Groups 0..=3 (frame, draw, reflections, material textures).
        let max_groups = device.limits().max_bind_groups;
        if max_groups < 4 {
            return Err(GpuError::InvalidArgument(format!(
                "the device allows {max_groups} bind groups; the PBR pass needs 4"
            )));
        }
        check_stage_limits(&device.limits())?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pbr_forward"),
            source: wgpu::ShaderSource::Wgsl(forward_source.into()),
        });
        let uniform = |binding, bytes| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(bytes),
            },
            count: None,
        };
        let storage = |binding, bytes| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(bytes),
            },
            count: None,
        };
        let light_bytes = (MAX_LIGHTS * core::mem::size_of::<PointLight>()) as u64;
        let focus_texels = focus_texels(device);
        if focus_texels
            && device.limits().max_sampled_textures_per_shader_stage < FRAGMENT_SAMPLED_TEXTURES + 1
        {
            return Err(GpuError::InvalidArgument(format!(
                "the device allows {} sampled textures per shader stage; the PBR pass needs {}",
                device.limits().max_sampled_textures_per_shader_stage,
                FRAGMENT_SAMPLED_TEXTURES + 1
            )));
        }
        let mut entries: arrayvec::ArrayVec<wgpu::BindGroupLayoutEntry, 10> = [
            uniform(0, core::mem::size_of::<FrameUniform>() as u64),
            uniform(1, light_bytes),
            storage(2, 8),
            storage(3, 4),
            // Shadows (#96 KP-016): uniform, map, comparison sampler.
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(SHADOW_UNIFORM_BYTES),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
            // The playfield focus map and the transmittance map.
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ]
        .into_iter()
        .collect();
        if focus_texels {
            // The focus map's float view for the GL blocker search.
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
        }
        if !clustered(device) {
            entries.retain(|e| !matches!(e.binding, 2 | 3));
        }
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr frame"),
            entries: &entries,
        });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr draw"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(DRAW_STRIDE),
                },
                count: None,
            }],
        });
        let reflection_layout = reflection_layout(device);
        let no_reflections = empty_reflections(device, &reflection_layout);
        let textures = TextureDefaults::new(device, ctx.queue());
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pbr"),
            bind_group_layouts: &[
                Some(&frame_layout),
                Some(&draw_layout),
                Some(&reflection_layout),
                Some(&textures.layout),
            ],
            immediate_size: 0,
        });
        let pipelines = PipelineBuilder::plain(device, &pipeline_layout, &module, 1).build();
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr frame"),
            size: core::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let light_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr lights"),
            size: light_bytes,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let clusters = DEFAULT_CLUSTER_DIMS.iter().product::<u32>() as u64;
        // In the GL layout neither handle is bound or written. Reuse existing
        // handles instead of creating unsupported storage buffers. The index
        // list has room for every light in every cluster, so no frame of
        // play has to grow it (and rebuild the frame bind group).
        let (ranges_buffer, indices_buffer) = if clustered(device) {
            (
                storage_buffer(device, "pbr cluster ranges", clusters * 8),
                storage_buffer(
                    device,
                    "pbr cluster indices",
                    clusters * 4 * MAX_LIGHTS as u64,
                ),
            )
        } else {
            (frame_buffer.clone(), light_buffer.clone())
        };
        let shadows = ShadowResources::new(device);
        let frame_bind = Self::frame_bind_group(
            device,
            &frame_layout,
            &frame_buffer,
            &light_buffer,
            &ranges_buffer,
            &indices_buffer,
            &shadows,
        );
        let draw_capacity = 16;
        let draw_buffer = Self::draw_buffer(device, draw_capacity);
        let draw_bind = Self::draw_bind_group(device, &draw_layout, &draw_buffer);
        let info = ctx.adapter_info();
        Ok(PbrRenderer {
            device: device.clone(),
            queue: ctx.queue().clone(),
            targets: make_targets(device, width, height, 1),
            module,
            pipeline_layout,
            pipelines,
            msaa: None,
            uv_pipelines: None,
            tex_pipelines: None,
            textures,
            materials: Vec::new(),
            samples: 1,
            #[cfg(not(feature = "webgl"))]
            aa_caps: crate::post::AaCapabilities::for_device(ctx.adapter(), device, &info.name),
            reflection_layout,
            no_reflections,
            frame_layout,
            draw_layout,
            view: ViewBuffers {
                frame: frame_buffer,
                ranges: ranges_buffer,
                indices: indices_buffer,
                bind: frame_bind,
            },
            cube_views: CubeViews::Uninitialized,
            light_buffer,
            draw_buffer,
            draw_capacity,
            draw_bind,
            meshes: Vec::new(),
            grids: ClusterGrids::default(),
            compact_probes: compact_probes(
                cfg!(all(target_os = "windows", not(target_arch = "wasm32"))),
                info.backend,
            ),
            assignment: ClusterAssignment::new(),
            light_list: LightList::new(),
            draw_data: Vec::new(),
            motion_draws: Vec::new(),
            sample_masks: Vec::new(),
            masks_capable: super::writes_sample_masks(
                ctx.adapter_info().backend,
                ctx.adapter().get_downlevel_capabilities().flags,
            ),
            cabinet_lighting: false,
            blend_order: Vec::new(),
            stats: PbrStats::default(),
            shadows,
        })
    }

    fn frame_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        frame: &wgpu::Buffer,
        lights: &wgpu::Buffer,
        ranges: &wgpu::Buffer,
        indices: &wgpu::Buffer,
        shadows: &ShadowResources,
    ) -> wgpu::BindGroup {
        let mut entries: arrayvec::ArrayVec<wgpu::BindGroupEntry<'_>, 10> = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: frame.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: lights.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: ranges.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: indices.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: shadows.buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(shadows.bound_view()),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Sampler(&shadows.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(shadows.bound_focus_view()),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: wgpu::BindingResource::TextureView(shadows.bound_transmit_view()),
            },
        ]
        .into_iter()
        .collect();
        if focus_texels(device) {
            entries.push(wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::TextureView(shadows.bound_focus_view()),
            });
        }
        if !clustered(device) {
            entries.retain(|e| !matches!(e.binding, 2 | 3));
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr frame"),
            layout,
            entries: &entries,
        })
    }

    /// Rebuilds group 0 (after a storage buffer grew or the shadow map
    /// changed).
    fn rebuild_frame_bind(&mut self) {
        self.view.bind = Self::frame_bind_group(
            &self.device,
            &self.frame_layout,
            &self.view.frame,
            &self.light_buffer,
            &self.view.ranges,
            &self.view.indices,
            &self.shadows,
        );
    }

    /// Include elongated room light reflections on metal and the diffuse
    /// spill of nearby bulbs. Disabled by default for neutral scenes.
    pub fn set_cabinet_lighting(&mut self, enabled: bool) {
        self.cabinet_lighting = enabled;
    }

    /// Sets the shadow quality knobs and the off switch (#96 KP-016). Stores
    /// `settings.`[`clamped`](ShadowSettings::clamped)`()`.
    /// Enabled, the renderer owns one square `Depth32Float` shadow map of
    /// [`effective_map_size`](ShadowSettings::effective_map_size) texels
    /// (at most the device's `max_texture_dimension_2d`, rounded down to a
    /// power of two), (re)created only when that size changes; disabled,
    /// the map is released and a 1×1 dummy is bound, no shadow pass runs
    /// and the contact shadows are off.
    pub fn set_shadow_settings(&mut self, settings: ShadowSettings) {
        self.apply_shadows(settings.clamped(), self.shadows.detail);
    }

    /// Sets the playfield shadow detail ([`ShadowDetail`], stored
    /// [`clamped`](ShadowDetail::clamped)): with shadows enabled, a key
    /// light and a focus box ([`set_shadow_focus`](Self::set_shadow_focus)),
    /// `focus` adds a second `Depth32Float` map of the room map's size
    /// fitted to the box, `soft` filters it with contact hardening, and
    /// `transmissive` adds an `Rgba16Float` transmittance map of the same
    /// size into which transparent draws cast tinted partial shadows.
    /// [`ShadowDetail::OFF`] (the default) leaves the shading exactly as
    /// without it.
    pub fn set_shadow_detail(&mut self, detail: ShadowDetail) {
        self.apply_shadows(self.shadows.settings, detail);
    }

    /// The current (clamped) playfield shadow detail.
    pub fn shadow_detail(&self) -> ShadowDetail {
        self.shadows.detail
    }

    /// Sets the world box (`(min, max)`) the focus map covers, usually the
    /// playfield and what stands on it; `None` (the default) disables the
    /// focus map. A box that is not finite or inverted is ignored the same
    /// way.
    pub fn set_shadow_focus(&mut self, focus: Option<([f32; 3], [f32; 3])>) {
        self.shadows.focus_box = focus;
    }

    /// Draws that cover only some samples of each pixel, as (index into
    /// [`FrameDesc::draws`], mask of samples 0..=3), kept until replaced;
    /// every other draw covers all samples. A part moving during the
    /// exposure is drawn once per instant of the exposure, each copy on
    /// its own sample, so the resolved pixel averages the instants with
    /// the depth test of each: motion blur that stays exact where the part
    /// passes in front of or behind other geometry. With 4× MSAA
    /// ([`sample_masks_supported`](Self::sample_masks_supported)) masked
    /// draws use pipelines that write their mask; otherwise (one sample,
    /// reflection probes) and in the shadow maps only the copy covering
    /// sample 0 is drawn, as an ordinary draw. A copy with mask 0 covers
    /// every sample. Copies of one draw at the same pose resolve to exactly
    /// the image of a single draw.
    /// The masked pipelines are built with the multisampled ones
    /// ([`set_msaa_samples`](Self::set_msaa_samples), mesh and material
    /// uploads), never here: setting masks during play compiles nothing.
    pub fn set_sample_masks(&mut self, masks: &[(usize, u32)]) {
        self.sample_masks.clear();
        self.sample_masks
            .extend(masks.iter().map(|&(i, m)| (i, m & ALL_SAMPLES)));
    }

    /// Whether masked draws ([`set_sample_masks`](Self::set_sample_masks))
    /// split samples: the main pass is 4× multisampled and the device can
    /// write a fragment's sample mask ([`super::writes_sample_masks`];
    /// WebGL2 cannot). Otherwise swept draws fall back to the copy
    /// covering sample 0.
    pub fn sample_masks_supported(&self) -> bool {
        self.samples == 4
            && self
                .msaa_current()
                .is_some_and(|p| p.main.ccw.masked.is_some())
    }

    /// The number of render pipelines of the main and probe passes built so
    /// far (every family and sample count, shadow passes excluded).
    #[cfg(all(test, feature = "gpu-tests"))]
    pub(crate) fn pipeline_count(&self) -> usize {
        fn set(s: &PipelineSet) -> usize {
            let opaque = |o: &Option<Opaque>| 2 * usize::from(o.is_some());
            2 + opaque(&s.ball) + opaque(&s.masked) + 4
        }
        let msaa = self.msaa.as_ref().map(|(_, m)| m);
        [
            Some(&self.pipelines),
            msaa.map(|m| &m.main),
            self.uv_pipelines.as_ref(),
            msaa.and_then(|m| m.uv.as_ref()),
            self.tex_pipelines.as_ref(),
            msaa.and_then(|m| m.tex.as_ref()),
        ]
        .into_iter()
        .flatten()
        .map(|p| set(&p.ccw) + set(&p.cw))
        .sum()
    }

    /// Builds the masked pipelines of every multisampled family present,
    /// when the device can write sample masks and the main pass is 4×
    /// multisampled (the masks name four samples; at 2× and 8× swept draws
    /// fall back to the copy covering sample 0). Called wherever a
    /// multisampled family is built, so that every pipeline a preset can
    /// use exists before play. If the device rejects them, masked draws are
    /// disabled for good.
    fn ensure_masked_pipelines(&mut self) {
        if !self.masks_capable || self.samples != 4 {
            return;
        }
        let Some((_, msaa)) = self.msaa.as_mut().filter(|(n, _)| *n == self.samples) else {
            return;
        };
        let builder = |vertex, textured| PipelineBuilder {
            vertex,
            textured,
            ..PipelineBuilder::plain(
                &self.device,
                &self.pipeline_layout,
                &self.module,
                self.samples,
            )
        };
        let families = [
            (Some(&mut msaa.main), VertexLayout::PositionNormal, false),
            (
                msaa.uv.as_mut(),
                VertexLayout::PositionNormalUvTangent,
                false,
            ),
            (
                msaa.tex.as_mut(),
                VertexLayout::PositionNormalUvTangent,
                true,
            ),
        ];
        let mut built = true;
        for (pipelines, vertex, textured) in families {
            if let Some(p) = pipelines {
                built &= builder(vertex, textured).ensure_masked(p);
            }
        }
        if !built {
            self.masks_capable = false;
            for p in [Some(&mut msaa.main), msaa.uv.as_mut(), msaa.tex.as_mut()]
                .into_iter()
                .flatten()
            {
                p.ccw.masked = None;
                p.cw.masked = None;
            }
        }
    }

    /// Whether glossy coats (clear-coated materials) mirror the balls:
    /// the contact spheres ([`set_contact_spheres`](Self::set_contact_spheres)),
    /// so only with contact shadows on and only in the main pass. Each
    /// coated fragment traces its reflected ray against the spheres and
    /// sees the nearest ball's steel, the room it reflects, instead of the
    /// environment, its rim spread over the ray's pixel footprint and the
    /// coat's lobe. Off by default (the shading is then unchanged).
    pub fn set_coat_reflections(&mut self, on: bool) {
        self.shadows.reflections = on;
    }

    /// Whether glossy coats mirror the balls
    /// ([`set_coat_reflections`](Self::set_coat_reflections)).
    pub fn coat_reflections(&self) -> bool {
        self.shadows.reflections
    }

    /// Whether transparent draws of `mesh` cast tinted key-light shadows
    /// (default `true`). A sheet whose attenuation is already part of the
    /// key light's calibration, such as the cover glass over the whole
    /// playfield, opts out. Unknown ids are ignored.
    pub fn set_mesh_casts_shadow(&mut self, mesh: MeshId, casts: bool) {
        if let Some(m) = self.meshes.get_mut(mesh.0 as usize) {
            m.casts_shadow = casts;
        }
    }

    fn apply_shadows(&mut self, settings: ShadowSettings, detail: ShadowDetail) {
        let max_side = self.device.limits().max_texture_dimension_2d;
        if self
            .shadows
            .apply(&self.device, &self.draw_layout, settings, detail, max_side)
        {
            self.rebuild_frame_bind();
            // Every cube bind group also references the old shadow view.
            if matches!(self.cube_views, CubeViews::Ready(_)) {
                self.cube_views = CubeViews::Uninitialized;
            }
        }
    }

    /// The current (clamped) shadow settings; [`ShadowSettings::OFF`]
    /// until [`set_shadow_settings`](Self::set_shadow_settings).
    pub fn shadow_settings(&self) -> ShadowSettings {
        self.shadows.settings
    }

    /// Sets the room key light: one
    /// directional light shaded through the same BRDF as the point lights
    /// for every material, with radiance `color · irradiance · visibility`.
    /// Visibility is 1 unless shadows are enabled (then the shadow map's
    /// PCF visibility, `min`-combined with the contact term). `None` (the
    /// default), or a light whose direction is zero or not finite: no key
    /// light. Probe faces ([`encode_to_target`](Self::encode_to_target))
    /// get the key light unshadowed.
    pub fn set_key_light(&mut self, light: Option<KeyLight>) {
        self.shadows.key_light = light;
    }

    /// The key light set with [`set_key_light`](Self::set_key_light).
    pub fn key_light(&self) -> Option<KeyLight> {
        self.shadows.key_light
    }

    /// Sets the balls that cast analytic contact shadows ("the ball casts a visible contact
    /// shadow"); only the first valid
    /// [`MAX_SHADOW_SPHERES`](super::MAX_SHADOW_SPHERES) are used, and
    /// spheres with a non-finite centre or a radius that is not finite and
    /// positive are skipped. Active only when shadows are enabled with
    /// `contact_shadows`. The list persists until the next call.
    pub fn set_contact_spheres(&mut self, spheres: &[ShadowSphere]) {
        self.shadows.set_spheres(spheres);
    }

    /// The contact spheres in use (at most
    /// [`MAX_SHADOW_SPHERES`](super::MAX_SHADOW_SPHERES)).
    pub fn contact_spheres(&self) -> &[ShadowSphere] {
        self.shadows.spheres()
    }

    /// The edge in texels of the allocated shadow map, or `None` while
    /// shadows are disabled (only the 1×1 dummy exists).
    pub fn shadow_map_size(&self) -> Option<u32> {
        self.shadows.map.as_ref().map(|m| m.size)
    }

    fn draw_buffer(device: &wgpu::Device, capacity: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr draws"),
            size: capacity * DRAW_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn draw_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr draws"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(DRAW_STRIDE),
                }),
            }],
        })
    }

    /// Makes room in the per-draw uniform buffer for frames of up to
    /// `draws` draws now, so that drawing them during play creates no
    /// buffer or bind group. Larger frames still grow it when drawn.
    pub fn reserve_draws(&mut self, draws: usize) {
        let needed = draws as u64;
        if needed > self.draw_capacity {
            self.draw_capacity = needed.next_power_of_two();
            self.draw_buffer = Self::draw_buffer(&self.device, self.draw_capacity);
            self.draw_bind =
                Self::draw_bind_group(&self.device, &self.draw_layout, &self.draw_buffer);
        }
    }

    /// Target size `(width, height)`.
    pub fn size(&self) -> (u32, u32) {
        (self.targets.width, self.targets.height)
    }

    /// Recreates the targets at `width`×`height` (no-op when unchanged).
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), GpuError> {
        check_size(&self.device, width, height)?;
        if (width, height) != self.size() {
            self.targets = make_targets(&self.device, width, height, self.samples);
        }
        Ok(())
    }

    /// Sets the MSAA sample count of the main pass: 1 (off, the default),
    /// 2, 4 or 8 (multisampled colour and depth, hardware-resolved into
    /// [`hdr_texture`](Self::hdr_texture)) when the device supports it
    /// ([`aa_capabilities`](Self::aa_capabilities); 4 is supported
    /// everywhere). Any other count, or a count the device does not support,
    /// is refused with [`GpuError::InvalidArgument`] carrying the reason, and
    /// nothing changes. The same count is a no-op. A change rebuilds the
    /// render targets and builds the pipelines of the new count (the
    /// previous count's multisampled pipelines are dropped, so at most one
    /// multisampled set exists); textures, meshes and bind groups are kept. External targets
    /// ([`encode_to_target`](Self::encode_to_target)) are always
    /// single-sampled.
    pub fn set_msaa_samples(&mut self, samples: u32) -> Result<(), GpuError> {
        #[cfg(not(feature = "webgl"))]
        {
            let Some(mode) = crate::post::AaMode::from_samples(samples) else {
                return Err(GpuError::InvalidArgument(format!(
                    "MSAA sample count {samples} (must be 1, 2, 4 or 8)"
                )));
            };
            self.aa_caps
                .check(mode)
                .map_err(GpuError::InvalidArgument)?;
        }
        // The WebGL2 build: 1 and 4 (`AaCapabilities` of that build).
        #[cfg(feature = "webgl")]
        if samples != 1 && samples != 4 {
            return Err(GpuError::InvalidArgument(format!(
                "MSAA sample count {samples} (supported: 1, 4)"
            )));
        }
        if samples == self.samples {
            return Ok(());
        }
        self.samples = samples;
        if samples > 1 && self.msaa_current().is_none() {
            let builder =
                PipelineBuilder::plain(&self.device, &self.pipeline_layout, &self.module, samples);
            let mut main = builder.build();
            if self.pipelines.ccw.ball.is_some() {
                builder.ensure_balls(&mut main);
            }
            self.msaa = Some((
                samples,
                MsaaPipelines {
                    main,
                    uv: None,
                    tex: None,
                },
            ));
        }
        self.ensure_uv_pipelines();
        self.ensure_tex_pipelines();
        self.ensure_masked_pipelines();
        let (w, h) = self.size();
        self.targets = make_targets(&self.device, w, h, samples);
        Ok(())
    }

    /// The current sample count's multisampled pipelines, if built.
    fn msaa_current(&self) -> Option<&MsaaPipelines> {
        self.msaa
            .as_ref()
            .filter(|(n, _)| *n == self.samples)
            .map(|(_, m)| m)
    }

    /// The device's anti-aliasing capabilities: which MSAA counts
    /// [`set_msaa_samples`](Self::set_msaa_samples) accepts and why not
    /// (KP-234).
    pub fn aa_capabilities(&self) -> &crate::post::AaCapabilities {
        #[cfg(not(feature = "webgl"))]
        return &self.aa_caps;
        #[cfg(feature = "webgl")]
        return &crate::post::aa::WEBGL_CAPABILITIES;
    }

    /// Builds the UV-layout pipelines the current sample count needs, once
    /// a UV mesh exists (renderers without UV meshes never build them).
    fn ensure_uv_pipelines(&mut self) {
        let has_uv = self
            .meshes
            .iter()
            .any(|m| m.layout == VertexLayout::PositionNormalUvTangent);
        if !has_uv {
            return;
        }
        let make = |samples| {
            PipelineBuilder {
                vertex: VertexLayout::PositionNormalUvTangent,
                textured: false,
                ..PipelineBuilder::plain(&self.device, &self.pipeline_layout, &self.module, samples)
            }
            .build()
        };
        if self.uv_pipelines.is_none() {
            self.uv_pipelines = Some(make(1));
        }
        if self.msaa_current().is_some_and(|m| m.uv.is_none()) {
            let p = make(self.samples);
            if let Some((_, m)) = &mut self.msaa {
                m.uv = Some(p);
            }
        }
        self.ensure_masked_pipelines();
    }

    /// Builds the textured pipelines the current sample count needs, once
    /// a material texture set exists (#93 KP-013).
    pub(crate) fn ensure_tex_pipelines(&mut self) {
        if self.materials.is_empty() {
            return;
        }
        let make = |samples| {
            PipelineBuilder {
                vertex: VertexLayout::PositionNormalUvTangent,
                textured: true,
                ..PipelineBuilder::plain(&self.device, &self.pipeline_layout, &self.module, samples)
            }
            .build()
        };
        if self.tex_pipelines.is_none() {
            self.tex_pipelines = Some(make(1));
        }
        if self.msaa_current().is_some_and(|m| m.tex.is_none()) {
            let p = make(self.samples);
            if let Some((_, m)) = &mut self.msaa {
                m.tex = Some(p);
            }
        }
        self.ensure_masked_pipelines();
    }

    /// Adds a material's group 3 (built from `source` with the current
    /// samplers) and returns its id.
    pub(crate) fn push_material(
        &mut self,
        source: MaterialSource,
    ) -> Result<MaterialTexturesId, GpuError> {
        let id = u32::try_from(self.materials.len())
            .map_err(|_| GpuError::InvalidArgument("too many material texture sets".into()))?;
        let group = self.textures.group(&self.device, &source);
        #[cfg(not(feature = "webgl"))]
        self.materials.push((group, source));
        #[cfg(feature = "webgl")]
        {
            drop(source);
            self.materials.push((group, ()));
        }
        self.ensure_tex_pipelines();
        Ok(MaterialTexturesId(id))
    }

    /// Rebuilds every material's group 3 with the current samplers (after
    /// an anisotropy change; no texture is re-uploaded).
    pub(crate) fn rebuild_material_groups(&mut self) {
        #[cfg(not(feature = "webgl"))]
        {
            let (device, textures) = (&self.device, &self.textures);
            for (group, source) in &mut self.materials {
                *group = textures.group(device, source);
            }
        }
    }

    /// Checks one [`TextureImage`]: [`generate_mips`]'s rules plus each
    /// side at most the device's `max_texture_dimension_2d`.
    fn check_texture_image(&self, image: &TextureImage<'_>) -> Result<(), GpuError> {
        validate_rgba8(image.rgba8, image.width, image.height)?;
        let max = self
            .device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_TEXTURE_SIDE);
        if image.width > max || image.height > max {
            return Err(GpuError::InvalidArgument(format!(
                "texture size {}x{} (the device allows at most {max} per side)",
                image.width, image.height
            )));
        }
        Ok(())
    }

    /// Creates the material textures of textured draws (#93 KP-013): an optional base-colour
    /// texture (its
    /// linear RGB multiplies the material's base colour: diffuse, metal F0
    /// and lamp emission), an optional emissive texture (its linear RGB ×
    /// `emissive_scale` is added to the material's emissive radiance) and
    /// the scale.
    ///
    /// Each present image is uploaded as `Rgba8UnormSrgb` (the shader
    /// samples linear RGB) with the full mip chain of
    /// [`generate_mips`]`(.., srgb = true)` and a trilinear sampler
    /// (linear magnification, minification and mip filter; anisotropy per
    /// [`set_anisotropy`](Self::set_anisotropy), default none)
    /// with the image's [`TextureWrap`] on both axes. A missing base colour
    /// is a 1×1 white texture, a missing emissive a 1×1 black one.
    ///
    /// The same as [`create_material_textures_pbr`](Self::create_material_textures_pbr)
    /// with a [`MaterialTextureSet`] holding only these three fields (no
    /// normal, metallic-roughness or occlusion texture).
    ///
    /// Errors ([`GpuError::InvalidArgument`]; nothing is created): an image
    /// [`generate_mips`] rejects, a side above the device's
    /// `max_texture_dimension_2d`, or an `emissive_scale` that is negative
    /// or not finite. Ids are never reused. Use the id in
    /// [`encode_textured`](Self::encode_textured).
    pub fn create_material_textures(
        &mut self,
        base_color: Option<TextureImage<'_>>,
        emissive: Option<TextureImage<'_>>,
        emissive_scale: f32,
    ) -> Result<MaterialTexturesId, GpuError> {
        self.create_material_textures_pbr(&MaterialTextureSet {
            base_color,
            emissive,
            emissive_scale,
            ..MaterialTextureSet::default()
        })
    }

    /// Creates the full material texture set of textured draws
    /// (#94 KP-014): base colour and emissive as in
    /// [`create_material_textures`](Self::create_material_textures), plus
    /// a tangent-space normal map, a glTF metallic-roughness texture
    /// (G = roughness, B = metallic) and an occlusion texture (R), with
    /// the conventions documented on [`MaterialTextureSet`].
    ///
    /// Formats: base colour and emissive are `Rgba8UnormSrgb` with the mip
    /// chain of [`generate_mips`]`(.., srgb = true)`; normal,
    /// metallic-roughness and occlusion are data textures, `Rgba8Unorm`
    /// with [`generate_mips`]`(.., srgb = false)` (normal-map mips are
    /// averaged in value space; the shader renormalises after sampling).
    /// Every texture has a trilinear sampler (anisotropy per
    /// [`set_anisotropy`](Self::set_anisotropy)) with its
    /// image's [`TextureWrap`]. Missing images are 1×1 defaults that leave
    /// the uniform material unchanged: white base colour, black emissive,
    /// normal `(128, 128, 255, 255)`, metallic-roughness and occlusion
    /// white.
    ///
    /// Shading (textured fragment path only): the normal map perturbs the
    /// shading normal in the world frame (tangent from the vertex, through
    /// the model matrix, Gram-Schmidt against the interpolated normal;
    /// bitangent `w · cross(n, t)`); metallic = material metallic × B and
    /// roughness = material roughness × G (before the shader's clamps);
    /// the ambient / environment light is multiplied by
    /// `1 + occlusion_strength · (R − 1)`, direct light and emission are
    /// not occluded. Constant textures reproduce the uniform-parameter
    /// result: an identity normal map, a white metallic-roughness texture
    /// and a white occlusion texture (or strength 0) render like none.
    ///
    /// Errors ([`GpuError::InvalidArgument`], checked before anything is
    /// created): an image [`generate_mips`] rejects, a side above the
    /// device's `max_texture_dimension_2d`, an `emissive_scale` or
    /// `normal_scale` that is negative or not finite, or an
    /// `occlusion_strength` that is not finite or outside `0..=1`. Ids are
    /// never reused. Use the id in [`encode_textured`](Self::encode_textured).
    pub fn create_material_textures_pbr(
        &mut self,
        set: &MaterialTextureSet<'_>,
    ) -> Result<MaterialTexturesId, GpuError> {
        validate_set_scalars(set)?;
        let images = [
            &set.base_color,
            &set.emissive,
            &set.normal,
            &set.metallic_roughness,
            &set.occlusion,
        ];
        for image in images.into_iter().flatten() {
            self.check_texture_image(image)?;
        }
        // Fail before uploading anything.
        u32::try_from(self.materials.len())
            .map_err(|_| GpuError::InvalidArgument("too many material texture sets".into()))?;
        let upload = |image: &Option<TextureImage<'_>>, label: &str, srgb: bool| {
            image
                .as_ref()
                .map(|i| {
                    let levels = generate_mips(i.rgba8, i.width, i.height, srgb)?;
                    let format = if srgb {
                        MATERIAL_TEXTURE_FORMAT
                    } else {
                        DATA_TEXTURE_FORMAT
                    };
                    Ok::<_, GpuError>(create_mipped_texture(
                        &self.device,
                        &self.queue,
                        label,
                        &levels,
                        format,
                    ))
                })
                .transpose()
        };
        let base_view = upload(&set.base_color, "pbr base colour texture", true)?;
        let emissive_view = upload(&set.emissive, "pbr emissive texture", true)?;
        let normal_view = upload(&set.normal, "pbr normal texture", false)?;
        let mr_view = upload(
            &set.metallic_roughness,
            "pbr metallic-roughness texture",
            false,
        )?;
        let occlusion_view = upload(&set.occlusion, "pbr occlusion texture", false)?;
        let wrap = |i: &Option<TextureImage<'_>>| i.map_or(TextureWrap::Clamp, |i| i.wrap);
        let source = MaterialSource {
            views: [
                base_view,
                emissive_view,
                normal_view,
                mr_view,
                occlusion_view,
            ],
            wraps: [
                wrap(&set.base_color),
                wrap(&set.emissive),
                wrap(&set.normal),
                wrap(&set.metallic_roughness),
                wrap(&set.occlusion),
            ],
            scale: [
                set.emissive_scale,
                set.normal_scale,
                set.occlusion_strength,
                0.0,
            ],
            panels: None,
        };
        self.push_material(source)
    }

    /// The MSAA sample count of the main pass (1 = off).
    pub fn msaa_samples(&self) -> u32 {
        self.samples
    }

    /// Layout of the reflection source bind group (group 2): binding 0 a
    /// `texture_2d_array<f32>` (filterable float) of octahedral maps,
    /// binding 1 a filtering sampler, both fragment-visible.
    pub fn reflection_layout(&self) -> &wgpu::BindGroupLayout {
        &self.reflection_layout
    }

    /// The HDR colour target (linear radiance, [`HDR_FORMAT`]; usages
    /// `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC`).
    pub fn hdr_texture(&self) -> &wgpu::Texture {
        &self.targets.hdr
    }

    /// A view of [`hdr_texture`](Self::hdr_texture).
    pub fn hdr_view(&self) -> &wgpu::TextureView {
        &self.targets.hdr_view
    }

    /// Counters.
    pub fn stats(&self) -> PbrStats {
        self.stats
    }

    /// The cluster lists of the last frame.
    pub fn cluster_assignment(&self) -> &ClusterAssignment {
        &self.assignment
    }

    /// Uploads `mesh`.
    pub fn upload_mesh(&mut self, mesh: &MeshGeometry) -> Result<MeshId, GpuError> {
        self.upload_mesh_data(&mesh.positions, &mesh.normals, &mesh.indices)
    }

    /// Uploads a ball sphere centred on its local origin. Its GI-driven
    /// fluorescence follows its optical thickness. Polished steel can
    /// reflect the cabinet key as a finite panel, filtered over a pixel.
    pub fn upload_ball_sphere(&mut self, mesh: &MeshGeometry) -> Result<MeshId, GpuError> {
        let id = self.upload_mesh(mesh)?;
        self.meshes[id.0 as usize].ball_mark_variance = Some(0.0);
        // As with UV layouts, compile once during upload, before drawing.
        // Single-sample pipelines also serve probes when MSAA is on.
        let build = |samples| {
            PipelineBuilder::plain(&self.device, &self.pipeline_layout, &self.module, samples)
        };
        build(1).ensure_balls(&mut self.pipelines);
        if let Some((samples, msaa)) = &mut self.msaa {
            build(*samples).ensure_balls(&mut msaa.main);
        }
        Ok(id)
    }

    /// The anisotropy of the material samplers (the same as
    /// [`anisotropy`](Self::anisotropy)): 1 until
    /// [`set_anisotropy`](Self::set_anisotropy); a table renderer sets
    /// [`adapter_anisotropy`] (16 on a GPU, 1 on a CPU adapter).
    pub fn material_anisotropy(&self) -> u16 {
        self.textures.anisotropy
    }

    /// Gives `mesh` a radial lamp-emission profile (see [`InsertHotspot`]):
    /// its lamp emission is brightest at the hotspot centre and dims toward
    /// the rim, with the same area mean as the uniform emission. `None`
    /// restores the uniform emission. Unknown ids are ignored.
    pub fn set_insert_hotspot(&mut self, mesh: MeshId, hotspot: Option<InsertHotspot>) {
        if let Some(m) = self.meshes.get_mut(mesh.0 as usize) {
            m.insert = hotspot;
        }
    }

    /// A ball with two visible rotation marks around its local Y axis.
    pub fn upload_marked_ball_sphere(&mut self, mesh: &MeshGeometry) -> Result<MeshId, GpuError> {
        let id = self.upload_ball_sphere(mesh)?;
        // At 0.2 rad from a pole the attenuation falls to 1/e.
        self.meshes[id.0 as usize].ball_mark_variance = Some(0.020);
        Ok(id)
    }

    /// Uploads a triangle mesh (`normals.len() == positions.len()`, indices
    /// a non-empty multiple of 3, each `< positions.len()`), e.g. from a
    /// `pin_assets` `MeshData`.
    pub fn upload_mesh_data(
        &mut self,
        positions: &[[f32; 3]],
        normals: &[[f32; 3]],
        indices: &[u32],
    ) -> Result<MeshId, GpuError> {
        validate_mesh(positions, normals, indices)?;
        let mut vertices = Vec::with_capacity(positions.len() * 6);
        for (p, n) in positions.iter().zip(normals) {
            vertices.extend_from_slice(p);
            vertices.extend_from_slice(n);
        }
        Ok(self.push_mesh(&vertices, indices, VertexLayout::PositionNormal))
    }

    /// Uploads a UV-mapped triangle mesh with per-vertex tangents computed
    /// on the CPU by [`generate_tangents`](super::generate_tangents)
    /// (the vertex data for textured and
    /// normal-mapped materials).
    ///
    /// Inputs are checked like [`upload_mesh_data`](Self::upload_mesh_data)
    /// plus `uvs.len() == positions.len()`; a violation is a
    /// [`GpuError::InvalidArgument`]. The vertex is position, normal, UV0
    /// and tangent `[x, y, z, w]` (48 bytes, shader locations 0..=3). The
    /// returned [`MeshId`] is used in a [`DrawItem`] like any other (opaque,
    /// double-sided, transparent, mirrored). Untextured, such a mesh
    /// renders exactly like the same mesh uploaded with
    /// [`upload_mesh_data`](Self::upload_mesh_data) (the tangent is not
    /// shaded yet); only these meshes can be textured
    /// ([`encode_textured`](Self::encode_textured), UV0 sampled, #93
    /// KP-013).
    pub fn upload_mesh_data_uv(
        &mut self,
        positions: &[[f32; 3]],
        normals: &[[f32; 3]],
        uvs: &[[f32; 2]],
        indices: &[u32],
    ) -> Result<MeshId, GpuError> {
        validate_uv_mesh(positions, normals, uvs, indices)?;
        let tangents = generate_tangents(positions, normals, uvs, indices)?;
        let mut vertices = Vec::with_capacity(positions.len() * UV_VERTEX_FLOATS);
        for (((p, n), uv), t) in positions.iter().zip(normals).zip(uvs).zip(&tangents) {
            vertices.extend_from_slice(p);
            vertices.extend_from_slice(n);
            vertices.extend_from_slice(uv);
            vertices.extend_from_slice(t);
        }
        let id = self.push_mesh(&vertices, indices, VertexLayout::PositionNormalUvTangent);
        self.ensure_uv_pipelines();
        Ok(id)
    }

    /// Creates the GPU buffers of a validated mesh and registers it.
    fn push_mesh(&mut self, vertices: &[f32], indices: &[u32], layout: VertexLayout) -> MeshId {
        let floats = match layout {
            VertexLayout::PositionNormal => 6,
            VertexLayout::PositionNormalUvTangent => UV_VERTEX_FLOATS,
        };
        let (lo, hi, finite_positions) = mesh_bounds(vertices, floats);
        let vertices = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("pbr mesh vertices"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
        let index_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("pbr mesh indices"),
                contents: bytemuck::cast_slice(indices),
                usage: wgpu::BufferUsages::INDEX,
            });
        let id = MeshId(self.meshes.len() as u32);
        self.meshes.push(GpuMesh {
            ball_mark_variance: None,
            insert: None,
            vertices,
            indices: index_buffer,
            index_count: indices.len() as u32,
            layout,
            bounds: (lo, hi),
            finite_positions,
            casts_shadow: true,
        });
        id
    }

    // Post uses the alpha lane of the main pass only. Keep probes and
    // standalone PBR draws on their original RGBA path.
    pub(crate) fn motion_draws(&mut self) -> &mut Vec<(usize, f32)> {
        &mut self.motion_draws
    }

    /// Records `frame` into the HDR target (cleared to `frame.clear`).
    pub fn encode(&mut self, encoder: &mut wgpu::CommandEncoder, frame: &FrameDesc<'_>) {
        self.encode_impl(encoder, frame, None, None, Dest::Main);
    }

    /// Checks the `materials` slice of a textured frame: one entry per
    /// draw, every `Some` a known id on a mesh from
    /// [`upload_mesh_data_uv`](Self::upload_mesh_data_uv).
    pub(crate) fn check_materials(
        &self,
        frame: &FrameDesc<'_>,
        materials: &[Option<MaterialTexturesId>],
    ) -> Result<(), GpuError> {
        if materials.len() != frame.draws.len() {
            return Err(GpuError::InvalidArgument(format!(
                "{} material entries for {} draws",
                materials.len(),
                frame.draws.len()
            )));
        }
        for (i, (d, m)) in frame.draws.iter().zip(materials).enumerate() {
            let Some(id) = m else { continue };
            if id.0 as usize >= self.materials.len() {
                return Err(GpuError::InvalidArgument(format!(
                    "draw {i}: unknown material textures {id:?}"
                )));
            }
            let uv = self
                .meshes
                .get(d.mesh.0 as usize)
                .is_some_and(|m| m.layout == VertexLayout::PositionNormalUvTangent);
            if !uv {
                return Err(GpuError::InvalidArgument(format!(
                    "draw {i}: textured draws need a mesh from upload_mesh_data_uv"
                )));
            }
        }
        Ok(())
    }

    /// [`encode`](Self::encode) with material textures (#93 KP-013): `materials[i]` applies to
    /// `frame.draws[i]` (`None` = untextured, rendered exactly as by
    /// [`encode`](Self::encode)).
    ///
    /// Errors ([`GpuError::InvalidArgument`], nothing recorded):
    /// `materials.len() != frame.draws.len()`, an unknown id, or a `Some`
    /// on a draw whose mesh is not from
    /// [`upload_mesh_data_uv`](Self::upload_mesh_data_uv) (only that
    /// vertex has UVs). Opaque, double-sided, mirrored, transparent and
    /// MSAA draws are all supported.
    pub fn encode_textured(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &FrameDesc<'_>,
        materials: &[Option<MaterialTexturesId>],
    ) -> Result<(), GpuError> {
        self.encode_textured_reflected(encoder, frame, materials, None)
    }

    /// Records a textured scene with an optional ball reflection atlas.
    /// Materials and probe layers both use indices into the same draw list.
    ///
    /// # Errors
    /// As for [`Self::encode_textured`]. No commands are recorded on error.
    pub fn encode_textured_reflected(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &FrameDesc<'_>,
        materials: &[Option<MaterialTexturesId>],
        reflections: Option<&ReflectionBinding<'_>>,
    ) -> Result<(), GpuError> {
        self.check_materials(frame, materials)?;
        self.encode_impl(encoder, frame, reflections, Some(materials), Dest::Main);
        Ok(())
    }

    /// [`encode`](Self::encode) with a reflection source bound (5.2):
    /// draws listed in `reflections.draw_layers` sample their probe layer
    /// for the mirror term; `None` = placeholder environment everywhere.
    pub fn encode_reflected(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &FrameDesc<'_>,
        reflections: Option<&ReflectionBinding<'_>>,
    ) {
        self.encode_impl(encoder, frame, reflections, None, Dest::Main);
    }

    /// Records `frame` into an external single-sample target using the
    /// default cluster grid and placeholder environment. Uploads take
    /// effect at the next submit, so submit each such frame on its own.
    pub fn encode_to_target(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &FrameDesc<'_>,
        target: &ExternalTarget<'_>,
    ) {
        self.encode_impl(encoder, frame, None, None, Dest::External(target));
    }

    /// Decide once before encoding any face. Only the application path
    /// requests these resources, and only when a cube was scheduled.
    pub(crate) fn prepare_cube_views(&mut self, camera: &PbrCamera) -> bool {
        if !self.compact_probes {
            return false;
        }
        match self.cube_views {
            CubeViews::Ready(_) => return true,
            CubeViews::Disabled => return false,
            CubeViews::Uninitialized => {}
        }
        // Compact dimensions are fixed across all projections.
        let clusters = self.grids.for_view(camera, true).cluster_count() as u64;
        if !cube_fits(&self.device.limits(), clusters) {
            self.cube_views = CubeViews::Disabled;
            return false;
        }
        let device = &self.device;
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let views = Box::new(std::array::from_fn(|_| {
            let frame = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("probe frame"),
                size: FRAME_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let ranges = storage_buffer(device, "probe ranges", clusters * 8);
            let indices = storage_buffer(device, "probe indices", clusters * 4 * MAX_LIGHTS as u64);
            let bind = Self::frame_bind_group(
                device,
                &self.frame_layout,
                &frame,
                &self.light_buffer,
                &ranges,
                &indices,
                &self.shadows,
            );
            ViewBuffers {
                frame,
                ranges,
                indices,
                bind,
            }
        }));

        // Pop all three in reverse order. Fall back permanently on this
        // renderer if allocation fails or validation would require waiting.
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        let mut ready = true;
        for scope in [internal, memory, validation] {
            ready &= matches!(
                std::pin::pin!(scope.pop()).poll(&mut context),
                std::task::Poll::Ready(None)
            );
        }
        self.cube_views = if ready {
            CubeViews::Ready(views)
        } else {
            CubeViews::Disabled
        };
        ready
    }

    fn view_buffers<T>(&self, dest: &Dest<T>) -> &ViewBuffers {
        match dest {
            Dest::Probe { slot: Some(i), .. } => {
                let CubeViews::Ready(views) = &self.cube_views else {
                    unreachable!("cube resources prepared before capture");
                };
                &views[*i]
            }
            _ => &self.view,
        }
    }

    /// One capture owns the renderer borrow and one validated scene. The
    /// submit hook gets a command buffer, never handles to the private light,
    /// draw or shadow buffers. Encoded passes only read them. Face zero's
    /// uploads precede all six passes in either submission mode.
    pub(crate) fn probe_capture<'a>(
        &'a mut self,
        frame: FrameDesc<'a>,
        materials: Option<&'a [Option<MaterialTexturesId>]>,
        batch: bool,
    ) -> impl FnMut(&mut wgpu::CommandEncoder, &PbrCamera, &ExternalTarget<'_>) + 'a {
        let mut index = 0;
        move |encoder, camera, target| {
            // Transparent black lets the remap fill uncovered texels.
            let face = FrameDesc {
                camera,
                clear: [0.0; 4],
                ..frame
            };
            let dest = Dest::probe_face(target, self.compact_probes, index, batch);
            self.encode_impl(encoder, &face, None, materials, dest);
            index += 1;
        }
    }

    fn encode_impl(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &FrameDesc<'_>,
        reflections: Option<&ReflectionBinding<'_>>,
        materials: Option<&[Option<MaterialTexturesId>]>,
        dest: Dest<&ExternalTarget<'_>>,
    ) {
        let camera = frame.camera;
        // World-space lights and the overflow count are common to the
        // capture. Charge the same overflow to every face as before.
        let reuse = dest.reuse_probe_scene();
        if !reuse {
            self.light_list.clear();
            for l in frame.lights {
                self.light_list.push(*l);
            }
        }
        let rejected = self.light_list.rejected();
        self.stats.lights_rejected = self.stats.lights_rejected.saturating_add(rejected);
        self.stats.frame_lights_rejected = rejected;
        self.stats.frame_lights = self.light_list.len() as u32;
        self.stats.frames += 1;

        // Clusters.
        let grid = self.grids.for_view(camera, dest.compact_grid());
        if clustered(&self.device) {
            assign_lights(
                grid,
                &camera.view,
                self.light_list.as_slice(),
                &mut self.assignment,
            );
        }
        let dims = grid.dims();
        let cluster_params = [grid.near(), grid.far(), grid.slice_scale(), 0.0];
        if clustered(&self.device) {
            self.stats.max_cluster_lights = self.assignment.max_count();
            self.upload_clusters(&dest);
        } else {
            self.stats.max_cluster_lights = self.stats.frame_lights;
        }

        let env = frame.environment;
        let v4 = |c: [f32; 3]| {
            let c = c.map(sanitize_non_negative);
            [c[0], c[1], c[2], 0.0]
        };
        let (w, h) = match dest {
            Dest::Main => self.size(),
            Dest::External(t) | Dest::CulledProbe(t) | Dest::Probe { target: t, .. } => {
                (t.width.max(1), t.height.max(1))
            }
        };
        let uniform = FrameUniform {
            view: camera.view,
            proj: camera.proj,
            view_proj: camera.view_proj(),
            camera_pos: [camera.eye[0], camera.eye[1], camera.eye[2], 1.0],
            env_sky: {
                let mut sky = v4(env.sky);
                sky[3] = f32::from(self.cabinet_lighting);
                sky
            },
            env_horizon: v4(env.horizon),
            env_ground: v4(env.ground),
            gi: frame.gi.map(sanitize_non_negative),
            cluster_dims: [dims[0], dims[1], dims[2], self.light_list.len() as u32],
            cluster_params,
            screen: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
        };
        self.queue.write_buffer(
            &self.view_buffers(&dest).frame,
            0,
            bytemuck::bytes_of(&uniform),
        );
        let main = matches!(dest, Dest::Main);
        let coverage = main && !self.motion_draws.is_empty();
        if !reuse {
            self.upload_scene(encoder, frame, reflections, main, coverage);
        }
        self.encode_forward(encoder, frame, reflections, materials, dest, coverage);
    }

    // Probes have no atlas slots or motion tags, and their shadow uniform
    // carries the same unshadowed key light for all six cameras.
    fn upload_scene(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &FrameDesc<'_>,
        reflections: Option<&ReflectionBinding<'_>>,
        main: bool,
        coverage: bool,
    ) {
        if !self.light_list.is_empty() {
            self.queue.write_buffer(
                &self.light_buffer,
                0,
                bytemuck::cast_slice(self.light_list.as_slice()),
            );
        }

        // Per-draw uniforms.
        self.draw_data.clear();
        for (i, d) in frame.draws.iter().enumerate() {
            // Probe slot: 0 = environment, k + 1 = atlas layer k.
            let slot = reflections
                .and_then(|r| r.draw_layers.get(i).copied())
                .filter(|&l| l != NO_PROBE)
                .map_or(0.0, |l| l as f32 + 1.0);
            let mesh = self.meshes.get(d.mesh.0 as usize);
            let ball = mesh.and_then(|m| m.ball_mark_variance);
            let insert = mesh
                .and_then(|m| m.insert)
                .map_or([[0.0; 4]; 2], |h| insert_uniform(&d.model, &h));
            self.draw_data.push(DrawUniform {
                model: d.model,
                normal_matrix: normal_matrix(&d.model),
                material: d.material,
                emission: [d.emission, slot, f32::from(coverage), 0.0],
                sphere: [f32::from(ball.is_some()), ball.unwrap_or(0.0), 0.0, 0.0],
                insert,
            });
        }
        for &(index, mask) in &self.sample_masks {
            if let Some(draw) = self.draw_data.get_mut(index) {
                draw.sphere[2] = (mask & ALL_SAMPLES) as f32;
            }
        }
        if coverage {
            for (index, tag) in self.motion_draws.drain(..) {
                if let Some(draw) = self.draw_data.get_mut(index) {
                    draw.emission[3] = tag;
                }
            }
        }
        self.reserve_draws(self.draw_data.len());
        if !self.draw_data.is_empty() {
            self.queue
                .write_buffer(&self.draw_buffer, 0, bytemuck::cast_slice(&self.draw_data));
        }

        // Shadows (#96 KP-016): the uniform, then the depth-only pass of
        // the opaque draws from the key light (camera passes only).
        let wants_map = main
            && self.shadows.settings.enabled
            && self.shadows.map.is_some()
            && self.shadows.key_light.is_some();
        let mut bounds: Option<([f32; 3], [f32; 3])> = None;
        if wants_map {
            for d in frame.draws.iter().filter(|d| !d.transparent) {
                let Some(mesh) = self.meshes.get(d.mesh.0 as usize) else {
                    continue;
                };
                // Never NaN; an empty box (no finite position) is inverted.
                if (0..3).any(|a| mesh.bounds.0[a] > mesh.bounds.1[a]) {
                    continue;
                }
                let (lo, hi) = world_bounds(&d.model, &mesh.bounds);
                if !lo.iter().chain(hi.iter()).all(|c| c.is_finite()) {
                    continue;
                }
                bounds = Some(match bounds {
                    None => (lo, hi),
                    Some((a, b)) => (
                        [a[0].min(lo[0]), a[1].min(lo[1]), a[2].min(lo[2])],
                        [b[0].max(hi[0]), b[1].max(hi[1]), b[2].max(hi[2])],
                    ),
                });
            }
        }
        let map_size = self.shadows.map.as_ref().map_or(0, |m| m.size);
        let mut shadow_frame = build_frame(
            &self.shadows.settings,
            self.shadows.key_light.as_ref(),
            self.shadows.spheres(),
            main,
            map_size,
            bounds,
        );
        let focus_size = self.shadows.focus_map.as_ref().map_or(0, |m| m.size);
        add_focus(
            &mut shadow_frame,
            &self.shadows.detail,
            self.shadows.focus_box,
            focus_size,
        );
        add_reflections(&mut shadow_frame, self.shadows.reflections);
        self.queue.write_buffer(
            &self.shadows.buffer,
            0,
            bytemuck::bytes_of(&shadow_frame.uniform),
        );
        if shadow_frame.pass.is_some() {
            self.encode_shadow_pass(encoder, frame);
        }
        if let Some(f) = shadow_frame.focus {
            self.queue.write_buffer(
                &self.shadows.focus_buffer,
                0,
                bytemuck::bytes_of(&f.view_proj),
            );
            self.encode_focus_passes(encoder, frame);
        }
    }

    fn encode_forward(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &FrameDesc<'_>,
        reflections: Option<&ReflectionBinding<'_>>,
        materials: Option<&[Option<MaterialTexturesId>]>,
        dest: Dest<&ExternalTarget<'_>>,
        coverage: bool,
    ) {
        let camera = frame.camera;
        // Resolve balls sinking into opaque cups before any glass over
        // them. A sheet can have its origin at the foot of the cabinet
        // even where the sheet itself is closer than the ball. Within
        // each group blend back to front by view depth as usual.
        self.blend_order.clear();
        for (i, d) in frame.draws.iter().enumerate() {
            if d.transparent {
                let p =
                    transform_point(&camera.view, [d.model[3][0], d.model[3][1], d.model[3][2]]);
                let sinking = d.material.base_color[3] < 0.5
                    && self
                        .meshes
                        .get(d.mesh.0 as usize)
                        .is_some_and(|mesh| mesh.ball_mark_variance.is_some());
                self.blend_order.push((sinking, -p[2], i as u32));
            }
        }
        self.blend_order
            .sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)));

        let [r, g, b, a] = frame.clear.map(|c| f64::from(sanitize_non_negative(c)));
        // No surface at the clear colour: a trail can cross it.
        let a = if coverage { 65504.0 } else { a };
        let (color_view, resolve, depth_view, pipelines, uv_pipelines, tex_pipelines) = match dest {
            Dest::External(t) | Dest::CulledProbe(t) | Dest::Probe { target: t, .. } => (
                t.color,
                None,
                t.depth,
                &self.pipelines,
                self.uv_pipelines.as_ref(),
                self.tex_pipelines.as_ref(),
            ),
            Dest::Main => match (&self.targets.msaa_view, self.msaa_current()) {
                (Some(ms), Some(p)) => (
                    ms,
                    Some(&self.targets.hdr_view),
                    &self.targets.depth_view,
                    &p.main,
                    p.uv.as_ref(),
                    p.tex.as_ref(),
                ),
                _ => (
                    &self.targets.hdr_view,
                    None,
                    &self.targets.depth_view,
                    &self.pipelines,
                    self.uv_pipelines.as_ref(),
                    self.tex_pipelines.as_ref(),
                ),
            },
        };
        // The material textures of draw `i` (`None`: untextured).
        let material_groups = &self.materials;
        let material_of = |i: usize| -> Option<usize> {
            let id = materials?.get(i).copied().flatten()?;
            let index = id.0 as usize;
            (index < material_groups.len()).then_some(index)
        };
        // The pipeline family of a draw: its mesh's vertex layout and
        // whether it is textured (`None`: unknown mesh, or no pipelines for
        // its layout; the draw is skipped).
        let meshes = &self.meshes;
        let draw_data = &self.draw_data;
        let family = |i: usize, d: &DrawItem| -> Option<&Pipelines> {
            let layout = meshes.get(d.mesh.0 as usize)?.layout;
            match (layout, material_of(i).is_some()) {
                (VertexLayout::PositionNormalUvTangent, true) => tex_pipelines,
                (_, true) => None,
                (VertexLayout::PositionNormal, false) => Some(pipelines),
                (VertexLayout::PositionNormalUvTangent, false) => uv_pipelines,
            }
        };
        // Check only after family selection so unknown meshes and missing
        // pipelines still count as skipped. Keep original draw indices.
        let clip = dest.probe_clip(camera);
        let culled = dest.cull_probe_faces();
        let outside_probe = |d: &DrawItem| {
            if !culled && clip.is_none() {
                return false;
            }
            let mesh = &meshes[d.mesh.0 as usize];
            mesh.finite_positions
                && match &clip {
                    Some(clip) => clip.outside(&d.model, &mesh.bounds),
                    None => outside_probe_face(&mesh.bounds, &d.model, &camera.view, &camera.proj),
                }
        };
        let reflection_group = match (&dest, reflections) {
            (Dest::Main, Some(r)) => r.bind_group,
            _ => &self.no_reflections,
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pbr forward"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                depth_slice: None,
                resolve_target: resolve,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                    store: if resolve.is_some() {
                        wgpu::StoreOp::Discard
                    } else {
                        wgpu::StoreOp::Store
                    },
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.view_buffers(&dest).bind, &[]);
        pass.set_bind_group(2, reflection_group, &[]);
        // Group 3: the untextured defaults (read only by textured
        // pipelines), replaced per textured draw.
        pass.set_bind_group(3, &self.textures.none, &[]);
        let mut bound_material: Option<usize> = None;
        let mut bind_material = |pass: &mut wgpu::RenderPass<'_>, i: usize| {
            if let Some(index) = material_of(i)
                && bound_material != Some(index)
            {
                bound_material = Some(index);
                pass.set_bind_group(3, &material_groups[index].0, &[]);
            }
        };
        let mut skipped = 0u64;
        // Draws skipped before binding a pipeline (unknown mesh).
        let mut unbound = 0u64;
        let mut draw = |pass: &mut wgpu::RenderPass<'_>, i: usize, d: &DrawItem| {
            let Some(mesh) = meshes.get(d.mesh.0 as usize) else {
                skipped += 1;
                return false;
            };
            pass.set_bind_group(1, &self.draw_bind, &[(i as u64 * DRAW_STRIDE) as u32]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, 0..1);
            true
        };
        // Track the selected pipeline itself. Successive meshes can
        // differ only in the ball finish, even with identical layouts.
        let mut bound = None;
        for (i, d) in frame.draws.iter().enumerate() {
            if !d.transparent {
                let Some(family) = family(i, d) else {
                    unbound += 1;
                    continue;
                };
                if outside_probe(d) {
                    continue;
                }
                let set = family.for_model(&d.model);
                let mask = sample_mask(draw_data, i);
                let opaque = if mask != 0 {
                    match &set.masked {
                        Some(masked) => masked,
                        // One copy stands for the swept draw where samples
                        // cannot be split (probes, one sample).
                        None if mask & 1 != 0 => &set.opaque,
                        None => continue,
                    }
                } else {
                    set.ball
                        .as_ref()
                        .filter(|_| meshes[d.mesh.0 as usize].ball_mark_variance.is_some())
                        .unwrap_or(&set.opaque)
                };
                let pipeline = if d.double_sided {
                    &opaque.double_sided
                } else {
                    &opaque.front
                };
                if bound != Some(pipeline) {
                    bound = Some(pipeline);
                    pass.set_pipeline(pipeline);
                }
                bind_material(&mut pass, i);
                draw(&mut pass, i, d);
            }
        }
        for &(_, _, i) in &self.blend_order {
            let d = &frame.draws[i as usize];
            let Some(family) = family(i as usize, d) else {
                unbound += 1;
                continue;
            };
            if outside_probe(d) {
                continue;
            }
            let set = family.for_model(&d.model);
            bind_material(&mut pass, i as usize);
            let blend = if coverage {
                &set.over_motion
            } else {
                &set.blended
            };
            pass.set_pipeline(&blend.back);
            if draw(&mut pass, i as usize, d) {
                pass.set_pipeline(&blend.front);
                draw(&mut pass, i as usize, d);
            }
        }
        drop(pass);
        self.stats.draws_skipped = self
            .stats
            .draws_skipped
            .saturating_add(skipped)
            .saturating_add(unbound);
    }

    /// Records the depth-only shadow pass of `frame`'s opaque draws into
    /// the shadow map (cleared to 1), with the light view-projection of
    /// the shadow uniform and each draw's model matrix (group 1, the
    /// forward pass's dynamic offsets).
    fn encode_shadow_pass(&self, encoder: &mut wgpu::CommandEncoder, frame: &FrameDesc<'_>) {
        let (Some(map), Some(pipelines)) = (&self.shadows.map, &self.shadows.pipelines) else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pbr shadow"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &map.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.shadows.pass_bind, &[]);
        let mut bound: Option<VertexLayout> = None;
        for (i, d) in frame.draws.iter().enumerate() {
            if d.transparent || !casts_once(&self.draw_data, i) {
                continue;
            }
            let Some(mesh) = self.meshes.get(d.mesh.0 as usize) else {
                continue;
            };
            if bound != Some(mesh.layout) {
                bound = Some(mesh.layout);
                pass.set_pipeline(match mesh.layout {
                    VertexLayout::PositionNormal => &pipelines.position_normal,
                    VertexLayout::PositionNormalUvTangent => &pipelines.uv_tangent,
                });
            }
            pass.set_bind_group(1, &self.draw_bind, &[(i as u64 * DRAW_STRIDE) as u32]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, 0..1);
        }
    }

    /// Records the focus map's depth-only pass (the opaque draws, as
    /// [`encode_shadow_pass`](Self::encode_shadow_pass)) and, with a
    /// transmittance map, the transmittance pass of the transparent draws
    /// whose mesh casts shadows (cleared to white at depth 0, tested
    /// against the focus map).
    fn encode_focus_passes(&self, encoder: &mut wgpu::CommandEncoder, frame: &FrameDesc<'_>) {
        let (Some(map), Some(pipelines)) = (&self.shadows.focus_map, &self.shadows.pipelines)
        else {
            return;
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pbr shadow focus"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &map.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.shadows.focus_pass_bind, &[]);
            self.record_shadow_draws(&mut pass, frame, pipelines, |d, _| !d.transparent);
        }
        let (Some(transmit), Some(tp)) = (&self.shadows.transmit, &self.shadows.transmit_pipelines)
        else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pbr shadow transmit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &transmit.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &map.view,
                depth_ops: None,
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.shadows.focus_pass_bind, &[]);
        self.record_shadow_draws(&mut pass, frame, tp, |d, m| d.transparent && m.casts_shadow);
    }

    /// Draws the `frame` draws `keep` selects with the shadow `pipelines`
    /// (group 1 at each draw's dynamic offset).
    fn record_shadow_draws(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        frame: &FrameDesc<'_>,
        pipelines: &super::shadow_gpu::ShadowPipelines,
        keep: impl Fn(&DrawItem, &GpuMesh) -> bool,
    ) {
        let mut bound: Option<VertexLayout> = None;
        for (i, d) in frame.draws.iter().enumerate() {
            let Some(mesh) = self.meshes.get(d.mesh.0 as usize) else {
                continue;
            };
            if !keep(d, mesh) || !casts_once(&self.draw_data, i) {
                continue;
            }
            if bound != Some(mesh.layout) {
                bound = Some(mesh.layout);
                pass.set_pipeline(match mesh.layout {
                    VertexLayout::PositionNormal => &pipelines.position_normal,
                    VertexLayout::PositionNormalUvTangent => &pipelines.uv_tangent,
                });
            }
            pass.set_bind_group(1, &self.draw_bind, &[(i as u64 * DRAW_STRIDE) as u32]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, 0..1);
        }
    }

    /// Grow the ordinary view only. Cube slots already fit the worst case.
    fn ensure_cluster_capacity(&mut self) {
        let ranges_bytes = core::mem::size_of_val(self.assignment.ranges()) as u64;
        let indices_bytes = (core::mem::size_of_val(self.assignment.indices()) as u64).max(4);
        let mut rebind = false;
        if ranges_bytes > self.view.ranges.size() {
            self.view.ranges = storage_buffer(
                &self.device,
                "pbr cluster ranges",
                ranges_bytes.next_power_of_two(),
            );
            rebind = true;
        }
        if indices_bytes > self.view.indices.size() {
            self.view.indices = storage_buffer(
                &self.device,
                "pbr cluster indices",
                indices_bytes.next_power_of_two(),
            );
            rebind = true;
        }
        if rebind {
            self.rebuild_frame_bind();
        }
    }

    fn upload_clusters<T>(&mut self, dest: &Dest<T>) {
        if !matches!(dest, Dest::Probe { slot: Some(_), .. }) {
            self.ensure_cluster_capacity();
        }
        let view = self.view_buffers(dest);
        let indices = self.assignment.indices();
        self.queue.write_buffer(
            &view.ranges,
            0,
            bytemuck::cast_slice(self.assignment.ranges()),
        );
        if !indices.is_empty() {
            self.queue
                .write_buffer(&view.indices, 0, bytemuck::cast_slice(indices));
        }
    }

    /// Renders `frame`, submits, waits (bounded) and reads the HDR target
    /// back as linear RGBA `f32` (row 0 = top). For tests and tools.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_to_image(
        &mut self,
        ctx: &GpuContext,
        frame: &FrameDesc<'_>,
    ) -> Result<HdrImage, GpuError> {
        self.render_reflected_to_image(ctx, frame, None)
    }

    /// `render_to_image` with a reflection source
    /// bound (see [`encode_reflected`](Self::encode_reflected)).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_reflected_to_image(
        &mut self,
        ctx: &GpuContext,
        frame: &FrameDesc<'_>,
        reflections: Option<&ReflectionBinding<'_>>,
    ) -> Result<HdrImage, GpuError> {
        let device = ctx.device();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pbr offscreen"),
        });
        self.encode_reflected(&mut encoder, frame, reflections);
        self.read_back(ctx, encoder)
    }

    /// `render_to_image` with material textures
    /// (see [`encode_textured`](Self::encode_textured); the same errors,
    /// checked before anything is recorded or submitted).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_textured_to_image(
        &mut self,
        ctx: &GpuContext,
        frame: &FrameDesc<'_>,
        materials: &[Option<MaterialTexturesId>],
    ) -> Result<HdrImage, GpuError> {
        self.check_materials(frame, materials)?;
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pbr offscreen"),
            });
        self.encode_textured(&mut encoder, frame, materials)?;
        self.read_back(ctx, encoder)
    }

    /// Copies the HDR target after the recorded frame, submits `encoder`,
    /// waits (bounded) and decodes the image.
    #[cfg(not(target_arch = "wasm32"))]
    fn read_back(
        &mut self,
        ctx: &GpuContext,
        mut encoder: wgpu::CommandEncoder,
    ) -> Result<HdrImage, GpuError> {
        let device = ctx.device();
        let (width, height) = self.size();
        let row = width as usize * 8;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let padded = row.div_ceil(align) * align;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr readback"),
            size: crate::gpu::readback_buffer_size(device, padded, height)?,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.targets.hdr,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded as u32),
                    rows_per_image: Some(height),
                },
            },
            self.targets.hdr.size(),
        );
        ctx.queue().submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        crate::gpu::finish_map(device, &readback, &rx, crate::gpu::READBACK_WAIT_TIMEOUT)?;
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        {
            let mapped = readback
                .get_mapped_range(..)
                .map_err(|e| GpuError::Readback(format!("get_mapped_range: {e:?}")))?;
            for y in 0..height as usize {
                let line = &mapped[y * padded..y * padded + row];
                for px in line.chunks_exact(8) {
                    let h = |k: usize| f16_to_f32(u16::from_le_bytes([px[2 * k], px[2 * k + 1]]));
                    pixels.push([h(0), h(1), h(2), h(3)]);
                }
            }
        }
        readback.unmap();
        Ok(HdrImage {
            width,
            height,
            pixels,
        })
    }
}

/// `camera.proj · camera.view · model`, for callers projecting points.
pub fn model_view_proj(camera: &PbrCamera, model: &Mat4) -> Mat4 {
    mul(&camera.view_proj(), model)
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::math::{IDENTITY, perspective, translation};

    /// Material samplers ask for 16x anisotropy on a GPU (1 on a software
    /// adapter), and only with all three filters linear (any other
    /// combination would be an invalid wgpu descriptor, also on WebGL2).
    #[test]
    fn material_sampler_anisotropy_only_with_linear_filters() {
        use wgpu::{FilterMode as F, MipmapFilterMode as M};
        let adapter = |device_type| wgpu::AdapterInfo::new(device_type, wgpu::Backend::Vulkan);
        assert_eq!(
            adapter_anisotropy(&adapter(wgpu::DeviceType::DiscreteGpu)),
            16
        );
        assert_eq!(
            adapter_anisotropy(&adapter(wgpu::DeviceType::IntegratedGpu)),
            16
        );
        assert_eq!(adapter_anisotropy(&adapter(wgpu::DeviceType::Cpu)), 1);
        for wrap in [TextureWrap::Repeat, TextureWrap::Clamp] {
            assert_eq!(material_sampler_descriptor(wrap, 1).anisotropy_clamp, 1);
            assert_eq!(material_sampler_descriptor(wrap, 0).anisotropy_clamp, 1);
            let d = material_sampler_descriptor(wrap, MATERIAL_ANISOTROPY);
            assert_eq!(d.anisotropy_clamp, 16);
            assert_eq!(
                (d.mag_filter, d.min_filter, d.mipmap_filter),
                (F::Linear, F::Linear, M::Linear)
            );
            assert!(d.compare.is_none());
            let mode = if wrap == TextureWrap::Repeat {
                wgpu::AddressMode::Repeat
            } else {
                wgpu::AddressMode::ClampToEdge
            };
            assert_eq!([d.address_mode_u, d.address_mode_v], [mode, mode]);
        }
        for mag in [F::Nearest, F::Linear] {
            for min in [F::Nearest, F::Linear] {
                for mip in [M::Nearest, M::Linear] {
                    let all = mag == F::Linear && min == F::Linear && mip == M::Linear;
                    assert_eq!(anisotropy_for(mag, min, mip, 16), if all { 16 } else { 1 });
                }
            }
        }
    }

    #[test]
    fn a_sinking_ball_shades_the_cup_only_as_far_as_it_protrudes() {
        let mut ball = DrawItem::new(MeshId(0), IDENTITY, MaterialKind::ChromeSteel);
        let r = 0.0135;
        for (u, expected, blended) in [
            (1.5, 1.0, false),
            (0.5, 1.0, false),
            (0.25, 0.75_f32.sqrt(), true),
            (0.1, 0.6, true),
            (-0.1, 0.0, true),
            (f32::NAN, 1.0, false),
        ] {
            ball.set_ball_exposure(u);
            assert!((ball.ball_shadow_radius(r) - r * expected).abs() < 1e-8);
            assert_eq!(ball.transparent, blended);
        }
    }

    /// Every non-compact probe face is culled, whatever the backend; a
    /// plain external target and the main view never are.
    #[test]
    fn full_grid_probe_faces_are_culled_on_every_backend() {
        for face in 0..6 {
            for batch in [false, true] {
                let dest = Dest::probe_face((), false, face, batch);
                assert!(dest.cull_probe_faces());
                assert!(matches!(dest, Dest::CulledProbe(())));
                assert!(!dest.compact_grid());
                assert!(!dest.reuse_probe_scene());
                let camera = crate::reflections::face_camera([0.0; 3], face, 0.01, 10.0);
                assert!(dest.probe_clip(&camera).is_none());
                // The compact path has its own exact clip instead.
                assert!(!Dest::probe_face((), true, face, batch).cull_probe_faces());
            }
        }
        assert!(!Dest::External(()).cull_probe_faces());
        assert!(!Dest::<()>::Main.cull_probe_faces());
    }

    /// The browser (WebGL2 and WebGPU) and native GL probe faces select
    /// the culled destination, as Metal on macOS always did. Before this
    /// rule they drew every item into all six faces (31 fps in Chrome).
    #[test]
    fn gl_and_browser_webgpu_probe_faces_select_the_culled_destination() {
        use wgpu::Backend::{BrowserWebGpu, Dx12, Gl, Metal, Vulkan};
        for (native_windows, backend, culled) in [
            (false, Gl, true),
            (false, BrowserWebGpu, true),
            (true, Gl, true),
            (false, Metal, true),
            (false, Vulkan, true),
            (false, Dx12, true),
            (true, Vulkan, false),
            (true, Dx12, false),
        ] {
            let compact = compact_probes(native_windows, backend);
            for face in 0..6 {
                let dest = Dest::probe_face((), compact, face, true);
                assert_eq!(
                    dest.cull_probe_faces(),
                    culled,
                    "{native_windows} {backend:?} face {face}"
                );
                // Compact faces cull through their exact clip instead.
                let camera = crate::reflections::face_camera([0.0; 3], face, 0.01, 10.0);
                assert!(dest.cull_probe_faces() || dest.probe_clip(&camera).is_some());
            }
        }
    }

    #[test]
    fn probe_sides_and_uncertain_boxes() {
        let small = ([-0.25; 3], [0.25; 3]);
        let reject = |bounds, model| outside_probe_face(&bounds, &model, &IDENTITY, &IDENTITY);
        for offset in [[2., 0., 0.], [-2., 0., 0.], [0., 2., 0.], [0., -2., 0.]] {
            assert!(reject(small, translation(offset)));
        }
        // Covers the face without any corners inside, or grazes the seam.
        assert!(!reject(([-2.; 3], [2.; 3]), IDENTITY));
        assert!(!reject(small, translation([1.25 + f32::EPSILON, 0., 0.])));
        let proj = perspective(core::f32::consts::FRAC_PI_2, 1., 0.1, 10.);
        assert!(!outside_probe_face(&small, &IDENTITY, &IDENTITY, &proj));
        let away = translation([2., 0., 0.]);
        assert!(!reject(([1.; 3], [-1.; 3]), away));
        for bad in [f32::NAN, f32::INFINITY, f32::MAX] {
            assert!(!reject(([bad; 3], [bad; 3]), away));
            assert!(!reject(small, translation([2., 0., bad])));
        }
        // Large cancellation leaves a nominally offscreen box with
        // insufficient precision to establish a safe rejection.
        assert!(!outside_probe_face(
            &small,
            &translation([1e6, 0., 0.]),
            &translation([-999998., 0., 0.]),
            &IDENTITY
        ));
    }

    proptest::proptest! {
        #[test]
        fn probe_rejection_has_common_plane(
            face in 0usize..6, position in proptest::array::uniform3(-5f32..5.),
            extent in proptest::array::uniform3(0f32..2.), shear in -2f32..2.,
        ) {
            let camera = crate::reflections::face_camera([0.1,-0.3,0.5],face,0.01,25.);
            let mut model = translation(position);
            model[0][0] = -1.;
            model[1][0] = shear;
            let bounds = (extent.map(|r| -r),extent);
            if outside_probe_face(&bounds,&model,&camera.view,&camera.proj) {
                let corners: [[f32;4];8] = core::array::from_fn(|k| {
                    let xyz = core::array::from_fn(|i| if k & (1<<i) == 0 { -extent[i] } else { extent[i] });
                    let [x,y,z] = transform_point(&camera.view,transform_point(&model,xyz));
                    core::array::from_fn(|i| camera.proj[0][i]*x + camera.proj[1][i]*y + camera.proj[2][i]*z + camera.proj[3][i])
                });
                let outside = (0..2).any(|i| corners.iter().all(|p| p[i] > p[3]) ||
                    corners.iter().all(|p| p[i] < -p[3]));
                proptest::prop_assert!(outside);
            }
        }
    }

    /// An external view is never a compact
    /// probe merely because it has the same dimensions as a cube face.
    #[test]
    fn compact_probe_destinations_are_native_windows_only() {
        use wgpu::Backend::{BrowserWebGpu, Dx12, Gl, Metal, Vulkan};

        for (native_windows, backend, expected) in [
            (true, Dx12, true),
            (true, Vulkan, true),
            (true, Gl, false),
            (true, Metal, false),
            (true, BrowserWebGpu, false),
            (false, Vulkan, false),
            (false, Dx12, false),
            (false, Metal, false),
            (false, BrowserWebGpu, false),
            (false, Gl, false),
        ] {
            let compact = compact_probes(native_windows, backend);
            let face = Dest::probe_face((), compact, 0, false);
            assert!(!face.reuse_probe_scene());
            let next = Dest::probe_face((), compact, 1, false);
            assert_eq!(next.reuse_probe_scene(), expected);
            assert_eq!(next.compact_grid(), expected);
            let camera = crate::reflections::face_camera([0.0; 3], 0, 0.01, 10.0);
            assert_eq!(face.probe_clip(&camera).is_some(), expected);
            assert_eq!(
                face.compact_grid(),
                expected,
                "{native_windows} {backend:?}"
            );
            assert_eq!(matches!(face, Dest::CulledProbe(_)), !expected);
            assert!(!matches!(face, Dest::External(_)));
        }
        assert!(!Dest::External(()).compact_grid());
        assert!(!Dest::<()>::Main.compact_grid());
        assert!(!Dest::External(()).reuse_probe_scene());
        assert!(!Dest::<()>::Main.reuse_probe_scene());
        let camera = crate::reflections::face_camera([0.0; 3], 0, 0.01, 10.0);
        assert!(Dest::External(()).probe_clip(&camera).is_none());
        assert!(Dest::<()>::Main.probe_clip(&camera).is_none());
    }

    /// All lights may touch every compact cluster.
    #[test]
    fn cube_views_require_six_distinct_slots_and_full_capacity() {
        let mut limits = wgpu::Limits {
            max_storage_buffer_binding_size: 98_304,
            ..wgpu::Limits::default()
        };
        assert!(cube_fits(&limits, 192));
        limits.max_storage_buffer_binding_size -= 1;
        assert!(!cube_fits(&limits, 192));
        for i in 0..6 {
            let dest = Dest::probe_face((), true, i, true);
            assert!(matches!(dest, Dest::Probe { slot: Some(s), .. } if s == i));
            assert_eq!(dest.reuse_probe_scene(), i != 0);
            assert!(matches!(
                Dest::probe_face((), true, i, false),
                Dest::Probe { slot: None, .. }
            ));
        }
    }

    /// –5.2. Face 5 looks down -Z with +Y up.
    #[test]
    fn probe_rejection_requires_a_common_separating_plane() {
        use super::super::math::translation;
        let camera = crate::reflections::face_camera([0.0; 3], 5, 0.25, 4.0);
        let clip = ProbeClip::new(&camera).unwrap();
        let bounds = ([-0.125; 3], [0.125; 3]);
        for t in [
            [1.5, 0.0, -1.0],
            [-1.5, 0.0, -1.0],
            [0.0, 1.5, -1.0],
            [0.0, -1.5, -1.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, -5.0],
            [0.0, 0.0, 1.0],
        ] {
            assert!(clip.outside(&translation(t), &bounds), "{t:?}");
        }
        for t in [
            [0.0, 0.0, -1.0],
            [1.25, 0.0, -1.0],
            [1.250_001, 0.0, -1.0],
            [0.0, 0.0, -0.125],
            [0.0, 0.0, -4.125],
        ] {
            assert!(!clip.outside(&translation(t), &bounds), "{t:?}");
        }
        // The face cuts the box even though every corner is out of view.
        assert!(!clip.outside(&translation([0.0; 3]), &([-8.0; 3], [8.0; 3])));
        let mut model = translation([2.0, 0.0, -1.0]);
        model[0][0] = -2.0;
        model[1][0] = 6.0;
        assert!(!clip.outside(&model, &bounds));
        model[3][0] = 3.0;
        assert!(clip.outside(&model, &bounds));
    }

    /// Incomplete shadow bounds, invalid transforms and cancellation.
    #[test]
    fn probe_retains_uncertain_draws() {
        use super::super::math::translation;
        let mut camera = crate::reflections::face_camera([0.0; 3], 5, 0.25, 4.0);
        let clip = ProbeClip::new(&camera).unwrap();
        let model = translation([3.0, 0.0, -1.0]);
        let bounds = ([-0.125; 3], [0.125; 3]);
        let (lo, hi, finite) =
            mesh_bounds(&[-1.0, -1.0, -1.0, 1.0, 1.0, 1.0, f32::NAN, 0.0, 0.0], 3);
        assert_eq!((lo, hi), ([-1.0; 3], [1.0; 3]));
        assert!(!finite);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::MAX] {
            assert!(!clip.outside(&model, &([0.0; 3], [bad, 1.0, 1.0])));
        }
        for (col, row, value) in [
            (0, 0, 0.0),
            (0, 0, 1e-12),
            (0, 3, 0.01),
            (3, 3, 0.0),
            (1, 1, f32::NAN),
            (3, 2, f32::INFINITY),
            (2, 0, f32::MAX),
        ] {
            let mut bad = model;
            bad[col][row] = value;
            assert!(!clip.outside(&bad, &bounds));
        }
        camera.view[0][3] = 0.5;
        assert!(ProbeClip::new(&camera).is_none());
        camera.view[0][3] = 0.0;
        camera.proj[2][0] = f32::NAN;
        assert!(ProbeClip::new(&camera).is_none());

        let eye = [1_000_000.0, 0.0, 0.0];
        let camera = crate::reflections::face_camera(eye, 5, 0.25, 4.0);
        let clip = ProbeClip::new(&camera).unwrap();
        assert!(!clip.outside(&translation([eye[0] + 1.5, 0.0, -1.0]), &bounds));
    }

    proptest::proptest! {
        /// –5.2: independently evaluate all corners with the shader's
        /// three matrix products. Every rejection needs one shared outside bit.
        #[test]
        fn probe_rejections_separate_all_corners(
            face in 0usize..6,
            coefficients in proptest::array::uniform12(-3.0_f32..3.0),
        ) {
            let camera = crate::reflections::face_camera([0.75, -0.25, 0.5], face, 0.1, 4.0);
            let clip = ProbeClip::new(&camera).unwrap();
            let mut model = super::super::math::IDENTITY;
            for (col, values) in model.iter_mut().zip(coefficients.chunks_exact(3)) {
                col[..3].copy_from_slice(values);
            }
            let bounds = ([-0.2, -0.1, 0.0], [0.3, 0.5, 0.1]);
            if clip.outside(&model, &bounds) {
                let mut common = [true; 6];
                for k in 0..8 {
                    let point = std::array::from_fn(|i| {
                        if k & (1 << i) == 0 { bounds.0[i] } else { bounds.1[i] }
                    });
                    let world = transform_point(&model, point);
                    let view = transform_point(&camera.view, world);
                    let [x, y, z] = transform_point(&camera.proj, view);
                    let w = -view[2];
                    for (outside, distance) in common.iter_mut().zip([w+x, w-x, w+y, w-y, z, w-z]) {
                        *outside &= distance < 0.0;
                    }
                }
                proptest::prop_assert!(common.into_iter().any(|outside| outside));
            }
        }
    }

    #[test]
    fn frame_inputs_are_sanitized() {
        assert_eq!(sanitize_non_negative(f32::INFINITY), 0.0);
        assert_eq!(sanitize_non_negative(f32::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_non_negative(f32::NAN), 0.0);
        assert_eq!(sanitize_non_negative(-2.0), 0.0);
        assert_eq!(sanitize_non_negative(3.5), 3.5);
    }

    #[test]
    fn half_floats_decode() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x7bff), 65504.0);
        assert_eq!(f16_to_f32(0x0001), 1.0 / 16_777_216.0);
        assert_eq!(f16_to_f32(0x7c00), f32::INFINITY);
        assert_eq!(f16_to_f32(0xfc00), f32::NEG_INFINITY);
        assert!(f16_to_f32(0x7e00).is_nan());
        assert_eq!(f16_to_f32(0x3555), 0.333_251_95);
    }

    #[test]
    fn hdr_image_helpers() {
        let img = HdrImage {
            width: 2,
            height: 1,
            pixels: vec![[0.0, 0.5, 2.0, 1.0], [1.0, f32::NAN, 0.001, 1.0]],
        };
        assert_eq!(img.at(1, 0)[0], 1.0);
        assert_eq!(img.region_mean(0, 0, 2, 1)[2], 1.0005);
        assert_eq!(img.region_mean(5, 5, 6, 6), [0.0; 4]);
        let b = img.to_srgb8();
        assert_eq!(&b[..4], &[0, 188, 255, 255]);
        assert_eq!(b[5], 0);
        assert_eq!(b[6], 3);
        assert_eq!(Environment::default(), Environment::STUDIO);
    }

    #[test]
    fn draw_item_double_sided_defaults_and_builder() {
        let d = DrawItem::new(
            MeshId(0),
            super::super::math::IDENTITY,
            MaterialKind::PlayfieldWood,
        );
        assert!(!d.double_sided);
        let d2 = d.with_double_sided(true);
        assert!(d2.double_sided);
        assert!(!d2.with_double_sided(false).double_sided);
    }
}

/// The probe-face cull on a real adapter: every cube face of a scene with
/// draws in front, behind, beside and straddling the face seams renders
/// byte-identically with the cull ([`Dest::CulledProbe`], the destination
/// every non-compact probe path selects: Metal, GL, WebGL2, browser
/// WebGPU) and without it ([`Dest::External`]). SKIP without an adapter
/// unless PIN_REQUIRE_GPU=1.
#[cfg(all(test, feature = "gpu-tests"))]
mod probe_cull_gpu_tests {
    use super::super::math::scale_translation;
    use super::*;
    use crate::gpu::shared_context_for_tests;

    const SIZE: u32 = 64;

    fn render_face(
        ctx: &GpuContext,
        pbr: &mut PbrRenderer,
        frame: &FrameDesc<'_>,
        culled: bool,
    ) -> Vec<u8> {
        let device = ctx.device();
        let texture = |label, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: SIZE,
                    height: SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let color = texture(
            "probe cull color",
            HDR_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(
            "probe cull depth",
            DEPTH_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let color_view = color.create_view(&Default::default());
        let depth_view = depth.create_view(&Default::default());
        let target = ExternalTarget {
            color: &color_view,
            depth: &depth_view,
            width: SIZE,
            height: SIZE,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        let dest = if culled {
            Dest::CulledProbe(&target)
        } else {
            Dest::External(&target)
        };
        pbr.encode_impl(&mut encoder, frame, None, None, dest);
        ctx.queue().submit([encoder.finish()]);
        crate::post::readback::read_layer(ctx, &color, 0, 8).unwrap()
    }

    #[test]
    fn culled_and_unculled_probe_faces_are_byte_identical() {
        let Some(ctx) = shared_context_for_tests("probe_cull_byte_identity") else {
            return;
        };
        let mut pbr = PbrRenderer::new(ctx, SIZE, SIZE).unwrap();
        let quad = pbr.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
        let sphere = pbr
            .upload_mesh(&MeshGeometry::uv_sphere(1.0, 24, 12))
            .unwrap();
        let eye = [0.1, -0.2, 0.3];
        let at = |p: [f32; 3]| [eye[0] + p[0], eye[1] + p[1], eye[2] + p[2]];
        let mut draws = Vec::new();
        let kinds = [
            MaterialKind::PlayfieldWood,
            MaterialKind::ChromeSteel,
            MaterialKind::LightInsert,
        ];
        // On every axis, on every seam diagonal, at cube corners and
        // close to the eye: each face sees some, and rejects others.
        let mut k = 0;
        for x in [-2.0f32, -0.7, 0.0, 0.7, 2.0] {
            for y in [-2.0f32, 0.0, 2.0] {
                for z in [-1.5f32, 0.0, 1.5] {
                    if x == 0.0 && y == 0.0 && z == 0.0 {
                        continue;
                    }
                    let (mesh, scale) = if k % 2 == 0 {
                        (sphere, 0.15 + 0.05 * (k % 3) as f32)
                    } else {
                        (quad, 0.6)
                    };
                    let mut item = DrawItem::new(
                        mesh,
                        scale_translation(scale, at([x, y, z])),
                        kinds[k % kinds.len()],
                    )
                    .with_double_sided(true);
                    item.material.base_color = [
                        0.2 + 0.1 * (k % 7) as f32,
                        0.3 + 0.1 * (k % 5) as f32,
                        0.4 + 0.1 * (k % 3) as f32,
                        1.0,
                    ];
                    item.transparent = k % 9 == 4;
                    if item.transparent {
                        item.material.base_color[3] = 0.5;
                    }
                    draws.push(item);
                    k += 1;
                }
            }
        }
        // A panel spanning a whole face with all corners outside it.
        draws.push(
            DrawItem::new(quad, scale_translation(6.0, at([0.0, 0.0, -1.0])), kinds[0])
                .with_double_sided(true),
        );
        let lights = [
            PointLight::new(at([0.5, 0.5, 0.5]), [1.0, 0.9, 0.8], 3.0, 6.0),
            PointLight::new(at([-1.0, 0.2, -0.4]), [0.3, 0.5, 1.0], 2.0, 6.0),
        ];
        let mut rejected = 0;
        for face in 0..6 {
            let camera = crate::reflections::face_camera(eye, face, 0.01, 10.0);
            let mut frame = FrameDesc::new(&camera, &lights, &draws);
            frame.clear = [0.0; 4];
            rejected += draws
                .iter()
                .filter(|d| {
                    let mesh = &pbr.meshes[d.mesh.0 as usize];
                    outside_probe_face(&mesh.bounds, &d.model, &camera.view, &camera.proj)
                })
                .count();
            let culled = render_face(ctx, &mut pbr, &frame, true);
            let unculled = render_face(ctx, &mut pbr, &frame, false);
            let differing = culled
                .chunks_exact(8)
                .zip(unculled.chunks_exact(8))
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(differing, 0, "face {face}: {differing} pixels differ");
            // The face is not empty: the comparison is not vacuous.
            assert!(culled.chunks_exact(8).any(|p| p.iter().any(|&b| b != 0)));
        }
        // The cull did skip draws, so the identity covers real rejections.
        assert!(rejected > 0, "no draw was rejected on any face");
    }
}
