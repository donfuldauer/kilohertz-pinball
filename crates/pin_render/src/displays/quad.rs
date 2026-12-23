//! Shared GPU pieces of the displays: an instanced 2D quad compositor
//! (solid, image, lamp-masked image and vector-font glyph quads; "over" and
//! additive blending), texture upload and offscreen readback.

use super::RgbaImage;
use crate::gpu::{GpuContext, GpuError};
use crate::topology::{Rect, RoleTransform, Rotation};
use pin_assetgen::fonts::{BitmapFont, FIRST_CHAR, FONT_5X7, FONT_8X16, LAST_CHAR};
use std::collections::BTreeMap;
use wgpu::util::DeviceExt;

/// Glyph slots in the font atlas: ASCII 32–126 then the fallback box.
pub(super) const GLYPH_SLOTS: u32 = LAST_CHAR - FIRST_CHAR + 2;

/// Atlas slot of `c`.
pub(super) fn glyph_slot(c: char) -> u32 {
    let code = c as u32;
    if (FIRST_CHAR..=LAST_CHAR).contains(&code) {
        code - FIRST_CHAR
    } else {
        GLYPH_SLOTS - 1
    }
}

/// WGSL shared by the display shaders: display-encoded → linear for `*Srgb`
/// targets.
pub(super) const OUTPUT_WGSL: &str = r#"
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn encode_output(c: vec4<f32>, srgb: f32) -> vec4<f32> {
    if (srgb > 0.5) {
        return vec4<f32>(srgb_to_linear(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0))), c.a);
    }
    return c;
}
"#;

const INSTRUMENT_WGSL: &str = include_str!("instrument.wgsl");
const QUAD_WGSL: &str = r#"
struct Globals {
    size: vec2<f32>,
    srgb: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var font: texture_2d<f32>;
@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var mask: texture_2d<f32>;
@group(1) @binding(2) var samp: sampler;

struct Inst {
    @location(0) rect: vec4<f32>,
    @location(1) uv: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) params: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) params: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Inst) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    let k = corners[vi];
    let p = mix(inst.rect.xy, inst.rect.zw, k);
    let ndc = vec2<f32>(p.x / globals.size.x * 2.0 - 1.0, 1.0 - p.y / globals.size.y * 2.0);
    var out: VsOut;
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = mix(inst.uv.xy, inst.uv.zw, k);
    out.color = inst.color;
    out.params = inst.params;
    return out;
}

fn lit(g: i32, q: vec2<i32>) -> bool {
    if (q.x < 0 || q.y < 0 || q.x >= 5 || q.y >= 7) {
        return false;
    }
    return textureLoad(font, vec2<i32>(g * 5 + q.x, q.y), 0).r > 0.5;
}

fn seg_dist(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / dot(ab, ab), 0.0, 1.0);
    return length(p - (a + ab * t));
}

// Distance (glyph units) from `p` to the strokes of glyph `g`: lit cells are
// dots joined to lit neighbours; diagonals only where both orthogonal
// neighbours are unlit.
fn glyph_dist(g: i32, p: vec2<f32>) -> f32 {
    let c = vec2<i32>(floor(p));
    var d = 1.0e9;
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let q = c + vec2<i32>(dx, dy);
            if (!lit(g, q)) {
                continue;
            }
            let qc = vec2<f32>(q) + vec2<f32>(0.5);
            d = min(d, length(p - qc));
            for (var ey = -1; ey <= 1; ey = ey + 1) {
                for (var ex = -1; ex <= 1; ex = ex + 1) {
                    if (ex == 0 && ey == 0) {
                        continue;
                    }
                    let n = q + vec2<i32>(ex, ey);
                    if (!lit(g, n)) {
                        continue;
                    }
                    if (ex != 0 && ey != 0 && (lit(g, vec2<i32>(n.x, q.y)) || lit(g, vec2<i32>(q.x, n.y)))) {
                        continue;
                    }
                    d = min(d, seg_dist(p, qc, qc + vec2<f32>(f32(ex), f32(ey))));
                }
            }
        }
    }
    return d;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    // Texture sampling stays in uniform control flow for every mode.
    let img = textureSample(image, samp, in.uv);
    let m = textureSample(mask, samp, in.uv).r;
    let mode = i32(in.params.x + 0.5);
    var c = in.color;
    let edge = clamp(fwidth(in.uv.y)*0.65,0.001,0.06);
    if (mode == 1) {
        c = img * in.color;
    } else if (mode == 2) {
        c = img * in.color * m;
    } else if (mode == 3) {
        let d = glyph_dist(i32(in.params.y + 0.5), in.uv);
        let cov = clamp(0.5 - (d - STROKE_HALF_WIDTH) * in.params.z, 0.0, 1.0);
        c = in.color * cov;
    } else if (mode >= 4) {
        let tint = in.color.rgb / max(0.00001, in.color.a);
        // Instrument code: kind in the low four bits, 16 added for a
        // customised cell whose look is in its style texture (`image`).
        // Without it the unchanged constant path below runs.
        let code = u32(max(in.params.x, 0.0) + 0.5);
        let kind = code & 15u;
        if (kind == 8u) {
            c = score_lamp(in.uv, in.color, in.params);
        } else {
            var rgb = vec3<f32>(0.0);
            if (code >= 16u) {
                rgb = custom_instrument(in.uv,tint,kind,in.params,edge);
            } else if (mode < 6) {
                rgb = mechanical(in.uv,tint,in.params,edge);
            } else {
                rgb = segmented(in.uv,tint,in.params);
            }
            c = vec4<f32>(rgb*in.color.a,in.color.a);
        }
    }
    return encode_output(c, globals.srgb);
}
"#;

/// One quad instance (64 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct QuadInstance {
    /// `x0, y0, x1, y1` in target pixels.
    pub rect: [f32; 4],
    /// `u0, v0, u1, v1` (texture uv, or glyph units for glyphs).
    pub uv: [f32; 4],
    /// Premultiplied colour multiplier.
    pub color: [f32; 4],
    /// `mode` (0 solid, 1 image, 2 masked image, 3 glyph), glyph slot,
    /// target pixels per glyph unit, unused.
    pub params: [f32; 4],
}

/// How a quad combines with what is below it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Blend {
    /// Premultiplied alpha-over.
    Over,
    /// Colour added, destination alpha kept.
    Add,
}

/// One quad and its texture binding (`(image, mask)` texture indices).
#[derive(Copy, Clone, Debug)]
pub(super) struct QuadDraw {
    pub inst: QuadInstance,
    pub tex: (usize, usize),
    pub blend: Blend,
}

impl QuadDraw {
    /// A solid premultiplied-colour rectangle.
    pub fn solid(rect: [f32; 4], premul: [f32; 4]) -> QuadDraw {
        QuadDraw {
            inst: QuadInstance {
                rect,
                uv: [0.0; 4],
                color: premul,
                params: [0.0; 4],
            },
            tex: (WHITE, WHITE),
            blend: Blend::Over,
        }
    }
}

/// Slots of a [`UniformPool`]: distinct uniform contents (viewports /
/// target sizes) one renderer can draw within one submit before the pool is
/// replaced by a fresh buffer.
pub(super) const UNIFORM_SLOTS: usize = 16;

/// Persistent uniform storage for one renderer: one buffer of
/// [`UNIFORM_SLOTS`] slots addressed by dynamic offsets, each slot keyed by
/// its content (`N` bytes).
///
/// A slot is written once (`queue.write_buffer`) when its content first
/// appears and never rewritten while it holds that content, so several
/// `encode`s between two submits, with different viewports, each read their
/// own slot (no last-write-wins). When a new content finds the pool full,
/// a fresh buffer replaces it (the old one stays alive while recorded
/// commands use it) and [`generation`](Self::generation) changes so the
/// owner rebuilds its bind group; in the steady state (a fixed set of at
/// most [`UNIFORM_SLOTS`] viewports) nothing is created or written.
pub(super) struct UniformPool<const N: usize> {
    device: wgpu::Device,
    queue: wgpu::Queue,
    label: &'static str,
    stride: u64,
    buffer: wgpu::Buffer,
    keys: Vec<[u8; N]>,
    generation: u64,
}

impl<const N: usize> UniformPool<N> {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, label: &'static str) -> Self {
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(16);
        let stride = (N as u64).div_ceil(align) * align;
        UniformPool {
            device: device.clone(),
            queue: queue.clone(),
            label,
            stride,
            buffer: Self::create(device, label, stride),
            keys: Vec::with_capacity(UNIFORM_SLOTS),
            generation: 0,
        }
    }

    fn create(device: &wgpu::Device, label: &str, stride: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: stride * UNIFORM_SLOTS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// A binding of one slot (use with a dynamic offset).
    pub(super) fn binding(&self) -> wgpu::BindingResource<'_> {
        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &self.buffer,
            offset: 0,
            size: wgpu::BufferSize::new(N as u64),
        })
    }

    /// Changes whenever the buffer is replaced.
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Slots in use.
    pub(super) fn len(&self) -> usize {
        self.keys.len()
    }

    /// The dynamic offset of the slot holding `data`, writing it into a free
    /// slot (or a fresh buffer when the pool is full) the first time.
    pub(super) fn slot(&mut self, data: [u8; N]) -> u32 {
        if let Some(i) = self.keys.iter().position(|k| *k == data) {
            return (i as u64 * self.stride) as u32;
        }
        if self.keys.len() == UNIFORM_SLOTS {
            self.buffer = Self::create(&self.device, self.label, self.stride);
            self.keys.clear();
            self.generation += 1;
        }
        let i = self.keys.len();
        let offset = i as u64 * self.stride;
        self.queue.write_buffer(&self.buffer, offset, &data);
        self.keys.push(data);
        offset as u32
    }
}

/// Initial instance capacity of an [`InstanceRing`].
pub(super) const RING_INITIAL: usize = 256;
/// Largest instance capacity of an [`InstanceRing`] (1 MiB of instances).
pub(super) const RING_MAX: usize = 16_384;

/// Fewest instances every instance-rate vertex binding of
/// [`QuadRenderer::encode`] holds: from the binding's offset to the end of
/// the bound range, and so to the end of its buffer, there are at least
/// this many initialised [`QuadInstance`]s (the real ones, then padding
/// that is never drawn).
///
/// Why (#312 / #430 KP-183): the
/// Khronos validation layer 1.3.275 (synchronization validation) sizes the
/// read of an instance-rate binding as `vertexCount × stride` from the
/// binding offset (here `6 ×` the instance stride, the quad's six
/// vertices) instead of the instance range. A draw of fewer than six
/// instances near the end of a buffer then "reads" past it into
/// neighbouring suballocations of the same `VkDeviceMemory`, whose earlier
/// copies and fills were never barriered for a vertex read, and the layer
/// reports a false `SYNC-HAZARD-READ-AFTER-WRITE`. Reserving and binding
/// `max(n, 6)` instances keeps that computed read inside the binding.
/// The draw ranges index only the real instances, so nothing drawn
/// changes.
pub(super) const MIN_BOUND_INSTANCES: usize = 6;

/// Instance slots reserved (written and bound) for a list of `n`
/// instances: `max(n, MIN_BOUND_INSTANCES)` ([`MIN_BOUND_INSTANCES`]).
pub(super) const fn reserved_slots(n: usize) -> usize {
    if n < MIN_BOUND_INSTANCES {
        MIN_BOUND_INSTANCES
    } else {
        n
    }
}

/// The bytes bound for `slots` instance slots starting at slot `at`.
pub(super) fn slot_bytes(at: usize, slots: usize) -> (u64, u64) {
    let size = core::mem::size_of::<QuadInstance>();
    ((at * size) as u64, ((at + slots) * size) as u64)
}

/// A list of fewer than [`MIN_BOUND_INSTANCES`] instances followed by
/// zeroed padding instances (never drawn), on the stack: what the ring
/// writes for a short list, so every reserved slot is initialised.
/// `None` when `instances` needs no padding.
pub(super) fn short_list_block(
    instances: &[QuadInstance],
) -> Option<[QuadInstance; MIN_BOUND_INSTANCES]> {
    if instances.len() >= MIN_BOUND_INSTANCES {
        return None;
    }
    let mut block = [<QuadInstance as bytemuck::Zeroable>::zeroed(); MIN_BOUND_INSTANCES];
    block[..instances.len()].copy_from_slice(instances);
    Some(block)
}

/// The contents of a per-encode ([`Placement::Owned`]) buffer: the
/// instances, zero-padded to [`reserved_slots`] (a no-op for the lists
/// that take this path today, which are longer than `RING_MAX / 4`; kept
/// so the invariant of [`MIN_BOUND_INSTANCES`] holds on both placements).
pub(super) fn owned_contents(instances: &[QuadInstance]) -> std::borrow::Cow<'_, [QuadInstance]> {
    match short_list_block(instances) {
        Some(block) => std::borrow::Cow::Owned(block.to_vec()),
        None => std::borrow::Cow::Borrowed(instances),
    }
}

/// Where an encode's instances are.
pub(super) enum Placement {
    /// In the ring buffer, at a byte range (the reserved slots, padding
    /// included, [`MIN_BOUND_INSTANCES`]).
    Ring(wgpu::Buffer, u64, u64),
    /// A per-encode buffer (content beyond the ring's bound), bound whole.
    Owned(wgpu::Buffer),
}

/// What [`RingCursor::plan`] decided for one instance list (CPU only).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum RingPlan {
    /// More than `RING_MAX / 4` instances: a per-encode buffer.
    Owned,
    /// Equal to the previous list: bind its slots again, no write.
    Reuse {
        /// First slot.
        at: usize,
        /// Reserved slots ([`reserved_slots`] of the list length).
        slots: usize,
    },
    /// Write the list (padded) at slot `at`; when `regrow`, into a fresh
    /// buffer of the cursor's new capacity first.
    Write {
        /// First slot.
        at: usize,
        /// Reserved slots ([`reserved_slots`] of the list length).
        slots: usize,
        /// The buffer must be recreated at [`RingCursor::capacity`].
        regrow: bool,
    },
}

/// The CPU-side bookkeeping of an [`InstanceRing`]: capacity, write head
/// and the last written list (for the reuse-without-write path). Every
/// list reserves [`reserved_slots`] slots, so each bound region holds at
/// least [`MIN_BOUND_INSTANCES`] initialised instances before the
/// buffer's end, including a reused one.
pub(super) struct RingCursor {
    capacity: usize,
    head: usize,
    last: Option<(usize, usize)>,
    last_content: Vec<QuadInstance>,
}

impl RingCursor {
    /// A cursor over a ring of [`RING_INITIAL`] instances.
    pub(super) fn new() -> RingCursor {
        RingCursor {
            capacity: RING_INITIAL,
            head: 0,
            last: None,
            last_content: Vec::new(),
        }
    }

    /// Instance capacity.
    pub(super) fn capacity(&self) -> usize {
        self.capacity
    }

    /// Plans where `instances` go and advances the cursor. The capacity
    /// grows (to `4 n` rounded up to a power of two, at most [`RING_MAX`])
    /// while it holds fewer than four lists of `n`; a list that does not
    /// fit before the end wraps to slot 0.
    pub(super) fn plan(&mut self, instances: &[QuadInstance]) -> RingPlan {
        let n = instances.len();
        if n > RING_MAX / 4 {
            return RingPlan::Owned;
        }
        let slots = reserved_slots(n);
        if let Some((at, len)) = self.last
            && self.last_content.as_slice() == instances
        {
            return RingPlan::Reuse {
                at,
                slots: reserved_slots(len),
            };
        }
        let mut regrow = false;
        if self.capacity < 4 * n {
            self.capacity = (4 * n).next_power_of_two().min(RING_MAX);
            self.head = 0;
            regrow = true;
        }
        if self.head + slots > self.capacity {
            // A previous encode may still reference slot zero. Start a
            // fresh buffer at the same capacity on wrap, just as on growth.
            self.head = 0;
            regrow = true;
        }
        let at = self.head;
        self.head += slots;
        self.last = Some((at, n));
        self.last_content.clear();
        self.last_content.extend_from_slice(instances);
        RingPlan::Write { at, slots, regrow }
    }
}

/// Persistent instance storage of a quad compositor: a ring buffer written
/// at increasing offsets (`queue.write_buffer`), so the encodes between two
/// submits each keep their own region. It grows (up to [`RING_MAX`]) until
/// it holds at least four encodes of the largest draw list seen; a list of
/// more than `RING_MAX / 4` instances (untrusted scene content) uses a
/// per-encode buffer. An encode whose instances equal the previous one's
/// reuses that region without writing. Every region (and an owned buffer)
/// holds at least [`MIN_BOUND_INSTANCES`] initialised instances.
pub(super) struct InstanceRing {
    buffer: wgpu::Buffer,
    cursor: RingCursor,
}

impl InstanceRing {
    fn create(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("display quads"),
            size: (capacity * core::mem::size_of::<QuadInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    pub(super) fn new(device: &wgpu::Device) -> InstanceRing {
        let cursor = RingCursor::new();
        InstanceRing {
            buffer: Self::create(device, cursor.capacity()),
            cursor,
        }
    }

    /// Instance capacity.
    pub(super) fn capacity(&self) -> usize {
        self.cursor.capacity()
    }

    pub(super) fn place(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instances: &[QuadInstance],
    ) -> Placement {
        match self.cursor.plan(instances) {
            RingPlan::Owned => Placement::Owned(device.create_buffer_init(
                &wgpu::util::BufferInitDescriptor {
                    label: Some("display quads (oversized)"),
                    contents: bytemuck::cast_slice(&owned_contents(instances)),
                    usage: wgpu::BufferUsages::VERTEX,
                },
            )),
            RingPlan::Reuse { at, slots } => {
                let (a, z) = slot_bytes(at, slots);
                Placement::Ring(self.buffer.clone(), a, z)
            }
            RingPlan::Write { at, slots, regrow } => {
                if regrow {
                    self.buffer = Self::create(device, self.cursor.capacity());
                }
                let (a, z) = slot_bytes(at, slots);
                match short_list_block(instances) {
                    Some(block) => {
                        queue.write_buffer(&self.buffer, a, bytemuck::cast_slice(&block));
                    }
                    None => queue.write_buffer(&self.buffer, a, bytemuck::cast_slice(instances)),
                }
                Placement::Ring(self.buffer.clone(), a, z)
            }
        }
    }
}

/// Texture index of the built-in 1×1 white texture.
pub(super) const WHITE: usize = 0;

/// Stroke half-width of the vector font, glyph units.
pub(super) const STROKE_HALF_WIDTH: f32 = 0.42;

/// Instanced quad compositor. Its textures live on the device of the
/// context it was created with, and every upload goes through that
/// context's queue (stored here), never a caller's (#163 round 12, finding
/// 21): a queue of another device would panic wgpu or lose the write.
pub(super) struct QuadRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    over: wgpu::RenderPipeline,
    add: wgpu::RenderPipeline,
    globals_layout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    font_view: wgpu::TextureView,
    textures: Vec<wgpu::TextureView>,
    groups: BTreeMap<(usize, usize), wgpu::BindGroup>,
    srgb: bool,
    globals: UniformPool<16>,
    /// Bind group of the globals pool and the font atlas, and the pool
    /// generation it was built for.
    globals_group: (wgpu::BindGroup, u64),
    instances: InstanceRing,
    scratch: Vec<QuadInstance>,
}

/// First atlas row of the 8×16 reel numerals.
pub(super) const DIGITS_8X16_ROW: u32 = 7;

/// The vector-font atlas of `font`'s glyph bits: `(width, height, RGBA8)`,
/// one 5 × 7 slot per glyph (ASCII 32–126, then the fallback) in rows 0..7,
/// then the digits `0`–`9` of `digits` as 8 × 16 cells from row
/// [`DIGITS_8X16_ROW`] (score reels with `number_font = "8x16"`). Pixels
/// outside a font's cell read as unlit, so any cell size is safe.
pub(super) fn font_atlas(font: &BitmapFont, digits: &BitmapFont) -> (u32, u32, Vec<u8>) {
    let (aw, ah) = (GLYPH_SLOTS * 5, DIGITS_8X16_ROW + 16);
    let mut atlas = vec![0u8; (aw * ah * 4) as usize];
    for d in 0..10u32 {
        let g = digits.glyph_or_fallback(char::from_digit(d, 10).unwrap_or('0'));
        for y in 0..16 {
            for x in 0..8 {
                if g.pixel(x, y) {
                    let o = (((DIGITS_8X16_ROW + y) * aw + d * 8 + x) * 4) as usize;
                    atlas[o..o + 4].copy_from_slice(&[255; 4]);
                }
            }
        }
    }
    for slot in 0..GLYPH_SLOTS {
        let g = if slot == GLYPH_SLOTS - 1 {
            font.fallback()
        } else {
            font.glyph_or_fallback(char::from_u32(FIRST_CHAR + slot).unwrap_or(' '))
        };
        for y in 0..7 {
            for x in 0..5 {
                if g.pixel(x, y) {
                    let o = ((y * aw + slot * 5 + x) * 4) as usize;
                    atlas[o..o + 4].copy_from_slice(&[255; 4]);
                }
            }
        }
    }
    (aw, ah, atlas)
}

fn texture_entry(binding: u32, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// Uploads `data` (`w·h·4` bytes) as an `Rgba8Unorm` texture.
pub(super) fn upload_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    w: u32,
    h: u32,
    data: &[u8],
) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    write_rgba8(queue, &texture, data);
    texture
}

/// Rewrites the whole of an `Rgba8Unorm` `texture` with `data`.
pub(super) fn write_rgba8(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8]) {
    let size = texture.size();
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size.width * 4),
            rows_per_image: Some(size.height),
        },
        size,
    );
}

/// `viewport` clipped to a `target` of the given size, as a scissor
/// rectangle `(x, y, w, h)`; `None` when nothing is left.
pub(super) fn scissor(viewport: Rect, target: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    let x0 = i64::from(viewport.x).clamp(0, i64::from(target.0));
    let y0 = i64::from(viewport.y).clamp(0, i64::from(target.1));
    let x1 = viewport.right().clamp(0, i64::from(target.0));
    let y1 = viewport.bottom().clamp(0, i64::from(target.1));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
}

/// A render pass that loads `view` and keeps the result.
pub(super) fn load_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    label: &str,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Renders into a fresh `width × height` `Rgba8Unorm` texture (cleared to
/// transparent black) with `draw` and reads it back.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn render_offscreen(
    ctx: &GpuContext,
    width: u32,
    height: u32,
    draw: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::TextureView),
) -> Result<RgbaImage, GpuError> {
    let max = ctx.device().limits().max_texture_dimension_2d;
    if width == 0 || height == 0 || width > max || height > max {
        return Err(GpuError::InvalidArgument(format!(
            "image size {width}x{height} (each side must be 1..={max})"
        )));
    }
    let texture = ctx.device().create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("display offscreen"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("display offscreen"),
        });
    {
        let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("display offscreen clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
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
    draw(&mut encoder, &view);
    let pixels = read_texture(ctx, encoder, &texture)?;
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

/// Submits `encoder` after copying the RGBA8 `texture` into a buffer and
/// returns its tightly packed rows (bounded waits, as 1.4's debug readback).
#[cfg(not(target_arch = "wasm32"))]
fn read_texture(
    ctx: &GpuContext,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
) -> Result<Vec<u8>, GpuError> {
    let device = ctx.device();
    let size = texture.size();
    let (width, height) = (size.width, size.height);
    let row = width as usize * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    let padded = row.div_ceil(align) * align;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("display readback"),
        size: crate::gpu::readback_buffer_size(device, padded, height)?,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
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
        size,
    );
    ctx.queue().submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    crate::gpu::finish_map(device, &readback, &rx, crate::gpu::READBACK_WAIT_TIMEOUT)?;
    let mut out = Vec::with_capacity(row * height as usize);
    {
        let mapped = readback
            .get_mapped_range(..)
            .map_err(|e| GpuError::Readback(format!("get_mapped_range: {e:?}")))?;
        for y in 0..height as usize {
            out.extend_from_slice(&mapped[y * padded..y * padded + row]);
        }
    }
    readback.unmap();
    Ok(out)
}

impl QuadRenderer {
    pub(super) fn new(ctx: &GpuContext, format: wgpu::TextureFormat) -> QuadRenderer {
        let device = ctx.device();
        let source = quad_shader_source();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("display quads"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("display quad globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
                texture_entry(1, false),
            ],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("display quad textures"),
            entries: &[
                texture_entry(0, true),
                texture_entry(1, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("display quads"),
            bind_group_layouts: &[Some(&globals_layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        const ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
        ];
        let make = |label: &str, blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: core::mem::size_of::<QuadInstance>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &ATTRIBUTES,
                    })],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let over = make(
            "display quads over",
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let add = make(
            "display quads add",
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            },
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("display linear clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // Font atlas: the 5×7 glyph bits, one 5-column slot per glyph.
        let (aw, ah, atlas) = font_atlas(FONT_5X7, FONT_8X16);
        let font = upload_rgba8(device, ctx.queue(), "display font atlas", aw, ah, &atlas);
        let font_view = font.create_view(&Default::default());
        let white = upload_rgba8(device, ctx.queue(), "display white", 1, 1, &[255; 4]);
        let globals = UniformPool::new(device, ctx.queue(), "display quad globals");
        let globals_group = (
            Self::globals_group(device, &globals_layout, &globals, &font_view),
            globals.generation(),
        );
        QuadRenderer {
            device: device.clone(),
            queue: ctx.queue().clone(),
            over,
            add,
            globals_layout,
            tex_layout,
            sampler,
            font_view,
            textures: vec![white.create_view(&Default::default())],
            groups: BTreeMap::new(),
            srgb: format.has_srgb_suffix(),
            globals,
            globals_group,
            instances: InstanceRing::new(device),
            scratch: Vec::new(),
        }
    }

    fn globals_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &UniformPool<16>,
        font_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("display quad globals"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(font_view),
                },
            ],
        })
    }

    /// Replaces the vector-font atlas with the glyphs of `font` (the
    /// table's 5×7 font) and the reel digits of `digits` (its 8×16 font).
    /// The upload uses the renderer's own queue.
    pub(super) fn set_fonts(&mut self, font: &BitmapFont, digits: &BitmapFont) {
        let (aw, ah, atlas) = font_atlas(font, digits);
        let tex = upload_rgba8(
            &self.device,
            &self.queue,
            "display font atlas",
            aw,
            ah,
            &atlas,
        );
        self.font_view = tex.create_view(&Default::default());
        self.globals_group = (
            Self::globals_group(
                &self.device,
                &self.globals_layout,
                &self.globals,
                &self.font_view,
            ),
            self.globals.generation(),
        );
    }

    /// `(uniform slots in use, instance ring capacity)`, for tests of the
    /// persistent buffers.
    pub(super) fn buffer_stats(&self) -> (usize, usize) {
        (self.globals.len(), self.instances.capacity())
    }

    /// Checks that `image` can be uploaded: valid ([`RgbaImage::is_valid`])
    /// and each side within the device's `max_texture_dimension_2d`.
    pub(super) fn check_image(&self, image: &RgbaImage) -> Result<(), GpuError> {
        let max = self.device.limits().max_texture_dimension_2d;
        if !image.is_valid() || image.width > max || image.height > max {
            return Err(GpuError::InvalidArgument(format!(
                "display image {}x{} with {} bytes (each side 1..={max}, 4 bytes per pixel)",
                image.width,
                image.height,
                image.pixels.len()
            )));
        }
        Ok(())
    }

    /// Uploads `image` and returns its texture index. Colour is
    /// premultiplied by alpha on upload (lamp masks too: a mask's value is
    /// its red channel times its alpha). Invalid or oversized images are
    /// refused with [`GpuError::InvalidArgument`], never a wgpu panic. The
    /// upload uses the renderer's own queue.
    pub(super) fn add_image(&mut self, image: &RgbaImage) -> Result<usize, GpuError> {
        let view = self.upload(image)?;
        self.textures.push(view);
        Ok(self.textures.len() - 1)
    }

    /// Replaces texture `index` (from [`add_image`](Self::add_image)) with
    /// `image`; the old texture is released and cached bind groups that
    /// used it are dropped. Nothing changes when `image` is refused. The
    /// upload uses the renderer's own queue.
    pub(super) fn replace_image(
        &mut self,
        index: usize,
        image: &RgbaImage,
    ) -> Result<(), GpuError> {
        if index == WHITE || index >= self.textures.len() {
            return Err(GpuError::InvalidArgument(format!(
                "no display texture {index}"
            )));
        }
        let view = self.upload(image)?;
        self.textures[index] = view;
        self.groups.retain(|k, _| k.0 != index && k.1 != index);
        Ok(())
    }

    /// Number of textures held (the built-in white one included).
    pub(super) fn texture_count(&self) -> usize {
        self.textures.len()
    }

    fn upload(&self, image: &RgbaImage) -> Result<wgpu::TextureView, GpuError> {
        self.check_image(image)?;
        // Opaque video frames are already premultiplied.
        let premultiplied;
        let pixels = if image.pixels.chunks_exact(4).all(|p| p[3] == 255) {
            &image.pixels
        } else {
            premultiplied = image.premultiplied();
            &premultiplied
        };
        let tex = upload_rgba8(
            &self.device,
            &self.queue,
            "display image",
            image.width,
            image.height,
            pixels,
        );
        Ok(tex.create_view(&Default::default()))
    }

    fn group(&mut self, key: (usize, usize)) -> &wgpu::BindGroup {
        let (device, layout, sampler, textures) = (
            &self.device,
            &self.tex_layout,
            &self.sampler,
            &self.textures,
        );
        self.groups.entry(key).or_insert_with(|| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("display quad textures"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&textures[key.0]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&textures[key.1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        })
    }

    /// Records `draws` in order into `view` (a `target`-sized texture),
    /// clipped to `viewport`.
    pub(super) fn encode(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        target: (u32, u32),
        viewport: Rect,
        draws: &[QuadDraw],
    ) {
        let Some((sx, sy, sw, sh)) = scissor(viewport, target) else {
            return;
        };
        if draws.is_empty() {
            return;
        }
        for d in draws {
            self.group(d.tex);
        }
        let globals: [f32; 4] = [
            target.0 as f32,
            target.1 as f32,
            if self.srgb { 1.0 } else { 0.0 },
            0.0,
        ];
        let offset = self.globals.slot(bytemuck::cast(globals));
        if self.globals_group.1 != self.globals.generation() {
            self.globals_group = (
                Self::globals_group(
                    &self.device,
                    &self.globals_layout,
                    &self.globals,
                    &self.font_view,
                ),
                self.globals.generation(),
            );
        }
        self.scratch.clear();
        self.scratch.extend(draws.iter().map(|d| d.inst));
        let placement = self
            .instances
            .place(&self.device, &self.queue, &self.scratch);
        let (inst_buf, range) = match &placement {
            Placement::Ring(b, a, z) => (b, *a..*z),
            Placement::Owned(b) => (b, 0..b.size()),
        };
        let mut pass = load_pass(encoder, view, "display quads");
        pass.set_scissor_rect(sx, sy, sw, sh);
        pass.set_bind_group(0, &self.globals_group.0, &[offset]);
        pass.set_vertex_buffer(0, inst_buf.slice(range));
        let mut start = 0;
        while start < draws.len() {
            let (tex, blend) = (draws[start].tex, draws[start].blend);
            let mut end = start + 1;
            while end < draws.len() && draws[end].tex == tex && draws[end].blend == blend {
                end += 1;
            }
            pass.set_pipeline(match blend {
                Blend::Over => &self.over,
                Blend::Add => &self.add,
            });
            pass.set_bind_group(1, &self.groups[&tex], &[]);
            pass.draw(0..6, start as u32..end as u32);
            start = end;
        }
    }
}

/// WGSL of [`TransformBlit`]: a full-screen triangle; each target pixel
/// loads the source pixel [`RoleTransform::source_pixel`] names (integer
/// coordinates, no filtering, so a rotation or mirror moves pixels
/// exactly).
const TRANSFORM_BLIT_WGSL: &str = r#"
struct Params {
    rotation: u32,
    mirror: u32,
    width: u32,
    height: u32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var source: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let w = max(params.width, 1u);
    let h = max(params.height, 1u);
    var x = min(u32(pos.x), w - 1u);
    let y = min(u32(pos.y), h - 1u);
    if (params.mirror != 0u) {
        x = w - 1u - x;
    }
    var s = vec2<u32>(x, y);
    switch params.rotation {
        case 1u: { s = vec2<u32>(y, w - 1u - x); }
        case 2u: { s = vec2<u32>(w - 1u - x, h - 1u - y); }
        case 3u: { s = vec2<u32>(h - 1u - y, x); }
        default: {}
    }
    return textureLoad(source, vec2<i32>(s), 0);
}
"#;

/// The role-transform seam of a dedicated backglass or score window (#539
/// KP-242), and of a mirrored Cabinet playfield: the role is drawn into a
/// layout texture of [`RoleTransform::layout_size`] (width and height
/// swapped for 90° and 270°), then this blit copies it onto the window
/// rotated and mirrored ([`RoleTransform::source_pixel`] per pixel). The
/// identity transform never needs it (the role draws straight into the
/// window, unchanged). Encoding allocates nothing: the uniform is written
/// only when the transform or the target size changes, and the bind group
/// only when the source changes ([`set_source`](Self::set_source)).
pub struct TransformBlit {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    group: Option<wgpu::BindGroup>,
    written: Option<[u32; 4]>,
}

impl TransformBlit {
    /// A blit drawing into targets of `format`.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> TransformBlit {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("role transform blit"),
            source: wgpu::ShaderSource::Wgsl(TRANSFORM_BLIT_WGSL.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("role transform blit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
                texture_entry(1, false),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("role transform blit"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("role transform blit"),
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
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("role transform blit params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        TransformBlit {
            pipeline,
            layout,
            params,
            group: None,
            written: None,
        }
    }

    /// Reads from `source` (a view of the layout texture, sampled with
    /// `textureLoad`; a float format) from now on.
    pub fn set_source(&mut self, device: &wgpu::Device, source: &wgpu::TextureView) {
        self.group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("role transform blit"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(source),
                },
            ],
        }));
    }

    /// Whether a source is set.
    pub fn has_source(&self) -> bool {
        self.group.is_some()
    }

    /// Records the blit of the source onto `target` (`size` pixels, the
    /// window), every target pixel overwritten. Nothing is recorded
    /// without a source or for a zero size.
    pub fn encode(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
        transform: RoleTransform,
    ) {
        let Some(group) = &self.group else {
            return;
        };
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        let rotation = match transform.rotation {
            Rotation::Deg0 => 0,
            Rotation::Deg90 => 1,
            Rotation::Deg180 => 2,
            Rotation::Deg270 => 3,
        };
        let params = [rotation, u32::from(transform.mirror), size.0, size.1];
        if self.written != Some(params) {
            queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&params));
            self.written = Some(params);
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("role transform blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// `source` (the content laid out at [`RoleTransform::layout_size`] of
/// `window`) turned onto a `window`-sized image by [`TransformBlit`]: the
/// seam's GPU path end to end, for tests and tools (#539 KP-242).
///
/// # Errors
/// An invalid source image or a zero / oversized window.
#[cfg(not(target_arch = "wasm32"))]
pub fn render_transformed_to_image(
    ctx: &GpuContext,
    source: &RgbaImage,
    window: (u32, u32),
    transform: RoleTransform,
) -> Result<RgbaImage, GpuError> {
    if !source.is_valid() {
        return Err(GpuError::InvalidArgument("invalid source image".to_owned()));
    }
    let device = ctx.device();
    let tex = upload_rgba8(
        device,
        ctx.queue(),
        "role transform source",
        source.width,
        source.height,
        &source.pixels,
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let mut blit = TransformBlit::new(device, wgpu::TextureFormat::Rgba8Unorm);
    blit.set_source(device, &view);
    let queue = ctx.queue().clone();
    render_offscreen(ctx, window.0, window.1, |encoder, target| {
        blit.encode(&queue, encoder, target, window, transform);
    })
}

/// WGSL source of [`TransformBlit`] (for naga validation in tests).
pub(super) fn transform_blit_shader_source() -> &'static str {
    TRANSFORM_BLIT_WGSL
}

/// WGSL sources of the display shaders (for naga validation in tests).
pub(super) fn quad_shader_source() -> String {
    format!(
        "const STROKE_HALF_WIDTH: f32 = {STROKE_HALF_WIDTH:?};\n{OUTPUT_WGSL}\n{INSTRUMENT_WGSL}\n{QUAD_WGSL}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: u64 = core::mem::size_of::<QuadInstance>() as u64;

    fn inst(k: usize) -> QuadInstance {
        let v = k as f32 + 1.0;
        QuadInstance {
            rect: [v, v, v + 1.0, v + 1.0],
            uv: [0.0; 4],
            color: [1.0; 4],
            params: [0.0; 4],
        }
    }

    fn list(n: usize) -> Vec<QuadInstance> {
        (0..n).map(inst).collect()
    }

    /// The bound region of a ring plan: `(at, slots)`.
    fn region(p: RingPlan) -> (usize, usize) {
        match p {
            RingPlan::Reuse { at, slots } | RingPlan::Write { at, slots, .. } => (at, slots),
            RingPlan::Owned => panic!("a ring placement"),
        }
    }

    /// Asserts the #430 binding invariant for a ring region: at least six
    /// slots from its offset to the end of the bound range and of the
    /// buffer.
    fn assert_bound_six(c: &RingCursor, (at, slots): (usize, usize), n: usize) {
        assert!(
            slots >= MIN_BOUND_INSTANCES && slots >= n,
            "{slots} slots for {n}"
        );
        assert!(at + slots <= c.capacity(), "region inside the buffer");
        let (a, z) = slot_bytes(at, slots);
        assert!(z - a >= 6 * SIZE);
        assert!(c.capacity() as u64 * SIZE - a >= 6 * SIZE);
    }

    /// #430: every list reserves
    /// `max(n, 6)` slots: 0, 1, 5 → 6; 6 → 6; 7 → 7.
    #[test]
    fn reserved_slots_pad_short_lists_to_six() {
        assert_eq!(MIN_BOUND_INSTANCES, 6);
        for (n, want) in [(0, 6), (1, 6), (5, 6), (6, 6), (7, 7), (4096, 4096)] {
            assert_eq!(reserved_slots(n), want, "n = {n}");
        }
    }

    /// #430: slot byte ranges
    /// are whole instances from the slot offset.
    #[test]
    fn slot_bytes_are_instance_strides() {
        assert_eq!(SIZE, 64);
        assert_eq!(slot_bytes(0, 6), (0, 6 * 64));
        assert_eq!(slot_bytes(10, 7), (640, 17 * 64));
    }

    /// #430: a short list is
    /// written as six instances, the real ones first and zeroed padding
    /// after; a list of six or more needs no block.
    #[test]
    fn short_lists_are_zero_padded_to_six() {
        let zero = <QuadInstance as bytemuck::Zeroable>::zeroed();
        for n in [0, 1, 5] {
            let l = list(n);
            let block = short_list_block(&l).expect("padded");
            assert_eq!(&block[..n], l.as_slice());
            assert!(block[n..].iter().all(|i| *i == zero), "n = {n}");
        }
        assert!(short_list_block(&list(6)).is_none());
        assert!(short_list_block(&list(7)).is_none());
    }

    /// #430: an owned buffer's
    /// contents hold at least six instances (the real ones unchanged, then
    /// zeroes); a long list is used as it is, without a copy.
    #[test]
    fn owned_contents_hold_at_least_six_instances() {
        for n in [0, 1, 5, 6, 7] {
            let l = list(n);
            let c = owned_contents(&l);
            assert_eq!(c.len(), reserved_slots(n), "n = {n}");
            assert_eq!(&c[..n], l.as_slice());
        }
        let long = list(RING_MAX / 4 + 1);
        assert!(matches!(
            owned_contents(&long),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    /// #430: consecutive writes
    /// of 0/1/5/6/7 instances reserve `max(n, 6)` slots each, back to back
    /// from slot 0, every region binding at least six instances.
    #[test]
    fn ring_writes_reserve_six_slots_back_to_back() {
        let mut c = RingCursor::new();
        let mut want_at = 0;
        for n in [1, 5, 6, 7, 0, 2] {
            let p = c.plan(&list(n));
            assert!(matches!(p, RingPlan::Write { regrow: false, .. }), "{p:?}");
            let (at, slots) = region(p);
            assert_eq!(at, want_at, "n = {n}");
            assert_eq!(slots, reserved_slots(n));
            assert_bound_six(&c, (at, slots), n);
            want_at += slots;
        }
        assert_eq!(c.capacity(), RING_INITIAL, "capacity unchanged");
    }

    /// #430: a list that would
    /// leave fewer than six slots before the buffer's end wraps to slot 0,
    /// so no region (short or long) ends past the buffer.
    #[test]
    fn ring_wraps_before_the_end_for_short_lists() {
        let mut c = RingCursor::new();
        // Fill with distinct 7-instance lists: 36 × 7 = 252, 4 slots left.
        let mut used = 0;
        let mut k = 0;
        while used + 7 <= RING_INITIAL - 3 {
            let l: Vec<_> = (0..7).map(|i| inst(k * 7 + i)).collect();
            used += region(c.plan(&l)).1;
            k += 1;
        }
        assert_eq!(used, RING_INITIAL - 4);
        // 4 slots left: a 1-instance list needs 6, so it wraps.
        let wrap = c.plan(&list(1));
        assert!(matches!(wrap, RingPlan::Write { regrow: true, .. }));
        assert_eq!(c.capacity(), RING_INITIAL);
        let (at, slots) = region(wrap);
        assert_eq!((at, slots), (0, 6));
        assert_bound_six(&c, (at, slots), 1);
    }

    /// #430: the same list again
    /// reuses its region without a write, still binding six slots, for
    /// every length 0/1/5/6/7, including a region that ends at the buffer's
    /// end.
    #[test]
    fn reused_regions_still_bind_six_slots() {
        for n in [0, 1, 5, 6, 7] {
            let mut c = RingCursor::new();
            let l = list(n);
            let w = region(c.plan(&l));
            let p = c.plan(&l);
            assert_eq!(
                p,
                RingPlan::Reuse {
                    at: w.0,
                    slots: w.1
                },
                "n = {n}"
            );
            assert_bound_six(&c, region(p), n);
        }
        // A short list written into the last six slots, then reused.
        let mut c = RingCursor::new();
        let mut k = 0;
        loop {
            let l: Vec<_> = (0..10).map(|i| inst(k * 10 + i)).collect();
            if region(c.plan(&l)).0 + 10 + 10 > RING_INITIAL - 6 {
                break;
            }
            k += 1;
        }
        // The last 10-list was written at 240; the head is at 250, so a
        // short list takes the last six slots, ending at the buffer's end.
        let l = list(2);
        let (at, slots) = region(c.plan(&l));
        assert_eq!((at, slots), (RING_INITIAL - 6, 6));
        assert_eq!(c.plan(&l), RingPlan::Reuse { at, slots });
        assert_bound_six(&c, (at, slots), 2);
        // A different list after it is written, not reused.
        assert!(matches!(c.plan(&list(3)), RingPlan::Write { .. }));
    }

    /// #430: capacity grows as
    /// before (four lists of `n`, power of two, at most `RING_MAX`),
    /// restarting at slot 0 in a fresh buffer; more than `RING_MAX / 4`
    /// instances take an owned buffer and leave the ring unchanged.
    #[test]
    fn ring_growth_and_owned_threshold_are_unchanged() {
        let mut c = RingCursor::new();
        c.plan(&list(3));
        let p = c.plan(&list(100));
        assert_eq!(
            p,
            RingPlan::Write {
                at: 0,
                slots: 100,
                regrow: true
            }
        );
        assert_eq!(c.capacity(), 512);
        assert_eq!(
            c.plan(&list(RING_MAX / 4)),
            RingPlan::Write {
                at: 0,
                slots: RING_MAX / 4,
                regrow: true
            }
        );
        assert_eq!(c.capacity(), RING_MAX);
        assert_eq!(c.plan(&list(RING_MAX / 4 + 1)), RingPlan::Owned);
        assert_eq!(c.capacity(), RING_MAX);
        // The owned list did not replace the last written one.
        assert!(matches!(
            c.plan(&list(RING_MAX / 4)),
            RingPlan::Reuse { at: 0, .. }
        ));
    }
}
