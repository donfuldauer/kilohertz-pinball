//! glTF 2.0 loader and extras binding.
//!
//! Owner: Subphase 4.1.
//!
//! glTF files come from untrusted bundles. The `gltf` crate is used
//! only to deserialize and index-validate the JSON document (its `import`
//! feature is off: it would read the real filesystem). The GLB container,
//! buffers (GLB `BIN`, `data:` URIs, or bundle files resolved through the
//! [`Vfs`]), accessors and images are read here with explicit bounds checks,
//! so a hostile file yields [`AssetError::Gltf`], never a panic or an
//! out-of-bundle read. Images are decoded to RGBA8 with the `image` crate
//! under explicit size and allocation limits.

mod check;
mod data;

use crate::validate::{IdKind, TableIds, ValidationError};
use crate::{AssetError, Vfs};
use ::gltf::json;
use ::gltf::mesh::Mode;
use ::gltf::{Document, Semantic};
use data::{Buffers, SourceKey, read_f32s, read_indices};
use std::borrow::Cow;

/// Resource budgets for one [`load_gltf_with_limits`] call. Every budget is
/// checked before the memory it bounds is allocated; exceeding one is an
/// [`AssetError::Gltf`] whose message contains "budget".
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct GltfLimits {
    /// Per-scene image budget: sum of the decoded RGBA8 bytes of all images
    /// (default 256 MiB).
    pub max_image_bytes: u64,
    /// Per-image decode budget (default 256 MiB): the decoder's own output
    /// buffer at the file's native colour type and bit depth (a 16-bit RGBA
    /// PNG is 8 bytes per pixel), plus the RGBA8 copy when the native type is
    /// not RGBA8. Computed from the header before any pixel is allocated, so
    /// an image over it is refused at header cost. An image file of the
    /// bundle is read whole only when it is at most this image's own decode
    /// bytes plus 1 MiB (its header is read from the first 1 MiB). 8192² RGBA8 fits exactly;
    /// 8192² 16-bit (768 MiB) or 8192² RGB8 (448 MiB) does not.
    pub max_image_decode_bytes: u64,
    /// Largest image width or height, pixels (default 8192).
    pub max_image_side: u32,
    /// Sum of the vertex counts of every [`MeshData`] (default 8 M).
    pub max_vertices: u64,
    /// Sum of the index counts of every [`MeshData`] (default 24 M). A strip
    /// or fan is charged for the triangle list it expands to.
    pub max_indices: u64,
    /// `nodes` entries (default 65 536).
    pub max_nodes: usize,
    /// `meshes` entries (default 16 384).
    pub max_meshes: usize,
    /// `images` entries (default 1024).
    pub max_images: usize,
    /// Sum of the bytes of the distinct buffers (default 256 MiB).
    pub max_buffer_bytes: u64,
    /// Bytes of glTF JSON (a `.gltf` file, or a GLB's JSON chunk), `data:`
    /// URIs included (default 16 MiB). Checked from the file size or the GLB
    /// header before the file is read; while a document loads, its JSON, the
    /// parsed strings and one decoded `data:` URI are held at once, so this
    /// bounds that peak to about 2.75 × the cap. Large payloads belong in a
    /// GLB `BIN` chunk or in separate bundle files. The same cap bounds the
    /// sum of the [`MeshData`] entries themselves (about 0.5 kB each, so the
    /// default allows about 33 000) and the name and extras string bytes
    /// copied into each (one mesh placed by many nodes is charged once per
    /// placed primitive) and, separately, the sum of the mesh extras string
    /// bytes copied for every node that places a mesh.
    pub max_json_bytes: u64,
}

impl Default for GltfLimits {
    fn default() -> Self {
        GltfLimits {
            max_image_bytes: 256 << 20,
            max_image_decode_bytes: 256 << 20,
            max_image_side: 8192,
            max_vertices: 8_000_000,
            max_indices: 24_000_000,
            max_nodes: 65_536,
            max_meshes: 16_384,
            max_images: 1024,
            max_buffer_bytes: 256 << 20,
            max_json_bytes: 16 << 20,
        }
    }
}

/// Advice appended to a glTF JSON size error.
const JSON_ADVICE: &str = "export a binary .glb (geometry and textures go in its BIN chunk) \
     or keep buffers and images as separate files in the bundle instead of data: URIs";

/// [`budget`] for JSON sizes, with [`JSON_ADVICE`].
fn json_budget(what: &str, value: u64, max: u64) -> Result<(), AssetError> {
    budget(what, value, max).map_err(|e| match e {
        AssetError::Gltf(m) => gerr(format!("{m}; {JSON_ADVICE}")),
        other => other,
    })
}

fn budget(what: &str, value: u64, max: u64) -> Result<(), AssetError> {
    if value > max {
        Err(gerr(format!("{what} {value} exceeds the budget of {max}")))
    } else {
        Ok(())
    }
}

fn finite(values: &[f32], what: impl FnOnce() -> String) -> Result<(), AssetError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(gerr(format!("{}: non-finite value", what())))
    }
}
/// Node hierarchy depth limit.
const MAX_NODE_DEPTH: usize = 256;
/// Highest collision layer an extras tag may name.
const MAX_LAYER: u8 = 7;

/// Everything loaded from one glTF file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GltfScene {
    /// One entry per (node, triangle primitive) of the default scene.
    pub meshes: Vec<MeshData>,
    /// Materials, indexed by [`MeshData::material`].
    pub materials: Vec<PbrMaterial>,
    /// Decoded images, indexed by the `*_image` fields of [`PbrMaterial`].
    pub images: Vec<ImageData>,
}

/// One triangle primitive placed by its node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshData {
    /// Node name, else mesh name, else `node<index>`.
    pub name: String,
    /// Object-space positions.
    pub positions: Vec<[f32; 3]>,
    /// Object-space normals (computed from the triangles when absent).
    pub normals: Vec<[f32; 3]>,
    /// The UV set the material's textures name with `texCoord`, else
    /// `TEXCOORD_0` (empty when absent).
    pub uvs: Vec<[f32; 2]>,
    /// Triangle list indices (generated when the primitive is not indexed;
    /// strips and fans are expanded).
    pub indices: Vec<u32>,
    /// Index into [`GltfScene::materials`].
    pub material: Option<usize>,
    /// Node world transform, column-major.
    pub transform: [[f32; 4]; 4],
    /// Blender custom properties.
    pub extras: NodeExtras,
}

/// Blender custom properties from node (or mesh) `extras`. Node keys take
/// precedence over mesh keys; unknown keys are ignored.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeExtras {
    /// Explicit attachment shared by the owner's visible and contact meshes.
    pub mount: Option<crate::validate::Mount>,
    /// Canonical model or static part name shared by all pieces.
    pub mount_owner: Option<String>,
    /// `collision_layer` (0..=7).
    pub collision_layer: Option<u8>,
    /// `switch`: switch name from `table.toml`.
    pub switch: Option<String>,
    /// Dedicated target switch pulsed by a physical impact, without a sensor volume.
    pub hit_switch: Option<String>,
    /// Per-collider normal coefficient, before low-speed attenuation.
    pub restitution: Option<f32>,
    /// `lamp`: lamp name from `table.toml` (lamp insert).
    pub lamp: Option<String>,
    /// `collider` (bool, or 0/1 as Blender exports booleans).
    pub collider: bool,
    /// `material`: a snake_case [`pin_core::Material`] name (for example
    /// `"rubber"`). Overrides the rule that derives a collider's physics
    /// material from its glTF PBR material name. `None` when absent.
    pub material: Option<pin_core::Material>,
}

/// Metallic-roughness PBR material.
#[derive(Clone, Debug, PartialEq)]
pub struct PbrMaterial {
    /// Name (may be empty).
    pub name: String,
    /// Linear RGBA factor.
    pub base_color: [f32; 4],
    /// Metallic factor.
    pub metallic: f32,
    /// Roughness factor.
    pub roughness: f32,
    /// Emissive factor.
    pub emissive: [f32; 3],
    /// Base colour texture image.
    pub base_color_image: Option<usize>,
    /// Metallic-roughness texture image.
    pub metallic_roughness_image: Option<usize>,
    /// Normal map image.
    pub normal_image: Option<usize>,
    /// Emissive texture image.
    pub emissive_image: Option<usize>,
    /// Whether back-face culling is disabled (glTF `material.doubleSided`,
    /// defaulting to `false` when omitted).
    pub double_sided: bool,
}

/// A decoded image (0 x 0 and empty when no material uses it, or when it
/// repeats the source of an earlier image).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageData {
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
    /// `width * height * 4` bytes, row-major, top row first.
    pub rgba8: Vec<u8>,
}

fn gerr(m: impl Into<String>) -> AssetError {
    AssetError::Gltf(m.into())
}

const IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// Column-major `a * b`.
fn mat_mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    for (c, col) in out.iter_mut().enumerate() {
        for (r, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

/// Splits a GLB container into its JSON chunk and optional BIN chunk.
fn split_glb(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), AssetError> {
    let u32_at = |off: usize| -> Result<u32, AssetError> {
        bytes
            .get(off..off + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| gerr("truncated GLB"))
    };
    if u32_at(4)? != 2 {
        return Err(gerr(format!("unsupported GLB version {}", u32_at(4)?)));
    }
    let total = u32_at(8)? as usize;
    if total < 12 || total > bytes.len() {
        return Err(gerr(format!(
            "GLB length {total} does not match the file ({} bytes)",
            bytes.len()
        )));
    }
    let bytes = &bytes[..total];
    let chunk = |off: usize| -> Result<(u32, &[u8], usize), AssetError> {
        let len = u32_at(off)? as usize;
        let ty = u32_at(off + 4)?;
        let start = off + 8;
        let end = start
            .checked_add(len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| gerr("GLB chunk runs past the end of the file"))?;
        Ok((ty, &bytes[start..end], end))
    };
    const JSON: u32 = 0x4E4F_534A;
    const BIN: u32 = 0x004E_4942;
    let (ty, json_chunk, next) = chunk(12)?;
    if ty != JSON {
        return Err(gerr("first GLB chunk is not JSON"));
    }
    let bin = if next + 8 <= bytes.len() {
        let (ty, bin, _) = chunk(next)?;
        (ty == BIN).then_some(bin)
    } else {
        None
    };
    Ok((json_chunk, bin))
}

/// Parses the document and returns it with the GLB `BIN` chunk, cut out of
/// `bytes` in place (no copy); the JSON text is dropped once parsed.
fn parse_document(
    bytes: Vec<u8>,
    limits: &GltfLimits,
) -> Result<(Document, Option<Vec<u8>>), AssetError> {
    let base = bytes.as_ptr() as usize;
    let (json_bytes, bin) = if bytes.starts_with(b"glTF") {
        split_glb(&bytes)?
    } else {
        (bytes.as_slice(), None)
    };
    json_budget(
        "glTF JSON bytes",
        json_bytes.len() as u64,
        limits.max_json_bytes,
    )?;
    let bin_range = bin.map(|b| {
        let start = b.as_ptr() as usize - base;
        start..start + b.len()
    });
    let root: json::Root =
        json::deserialize::from_slice(json_bytes).map_err(|e| gerr(e.to_string()))?;
    for (what, n, max) in [
        ("node count", root.nodes.len(), limits.max_nodes),
        ("mesh count", root.meshes.len(), limits.max_meshes),
        ("image count", root.images.len(), limits.max_images),
    ] {
        budget(what, n as u64, max as u64)?;
    }
    check::prevalidate(&root)?;
    let document = Document::from_json(root).map_err(|e| gerr(e.to_string()))?;
    let bin = bin_range.map(|range| {
        let mut bytes = bytes;
        bytes.truncate(range.end);
        bytes.drain(..range.start);
        bytes
    });
    Ok((document, bin))
}

/// Reads one extras object into `out`, overriding keys that are present.
fn apply_extras(
    extras: &json::Extras,
    owner: impl std::fmt::Display,
    out: &mut NodeExtras,
) -> Result<(), AssetError> {
    let Some(raw) = extras else {
        return Ok(());
    };
    let value: serde_json::Value =
        serde_json::from_str(raw.get()).map_err(|e| gerr(format!("{owner}: extras: {e}")))?;
    let Some(map) = value.as_object() else {
        return Ok(()); // non-object extras carry no tags
    };
    if map.contains_key("mount") || map.contains_key("mount_owner") {
        let id = map
            .get("mount_owner")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or_else(|| gerr(format!("{owner}: expected mount_owner string")))?;
        let value = map
            .get("mount")
            .ok_or_else(|| gerr(format!("{owner}: missing mount")))?;
        let mount: crate::validate::Mount = serde::Deserialize::deserialize(value)
            .map_err(|e| gerr(format!("{owner}: invalid mount: {e}")))?;
        if out.mount.is_some()
            && (out.mount != Some(mount) || out.mount_owner.as_deref() != Some(id))
        {
            return Err(gerr(format!("{owner}: conflicting mesh and node mounts")));
        }
        out.mount = Some(mount);
        out.mount_owner = Some(id.to_owned());
    }
    if let Some(v) = map.get("collision_layer") {
        let layer = v
            .as_u64()
            .or_else(|| {
                v.as_f64()
                    .filter(|f| f.fract() == 0.0 && *f >= 0.0)
                    .map(|f| f as u64)
            })
            .filter(|&l| l <= u64::from(MAX_LAYER))
            .ok_or_else(|| {
                gerr(format!(
                    "{owner}: extras.collision_layer must be an integer 0..={MAX_LAYER}, got {v}"
                ))
            })?;
        out.collision_layer = Some(layer as u8);
    }
    for (key, slot) in [
        ("switch", &mut out.switch),
        ("hit_switch", &mut out.hit_switch),
        ("lamp", &mut out.lamp),
    ] {
        if let Some(v) = map.get(key) {
            let s = v
                .as_str()
                .ok_or_else(|| gerr(format!("{owner}: extras.{key} must be a string, got {v}")))?;
            *slot = Some(s.to_owned());
        }
    }
    if let Some(v) = map.get("collider") {
        out.collider = match v {
            serde_json::Value::Bool(b) => *b,
            serde_json::Value::Number(n) if n.as_f64() == Some(0.0) => false,
            serde_json::Value::Number(n) if n.as_f64() == Some(1.0) => true,
            _ => {
                return Err(gerr(format!(
                    "{owner}: extras.collider must be a boolean, got {v}"
                )));
            }
        };
    }
    if let Some(v) = map.get("restitution") {
        out.restitution = Some(
            v.as_f64()
                .filter(|x| (0.0..=1.0).contains(x))
                .ok_or_else(|| {
                    gerr(format!(
                        "{owner}: extras.restitution must be in 0..=1, got {v}"
                    ))
                })? as f32,
        );
    }
    if let Some(v) = map.get("material") {
        let material = v.as_str().and_then(pin_core::Material::from_name);
        out.material = Some(material.ok_or_else(|| {
            let mut expected = String::new();
            for (i, m) in pin_core::Material::ALL.iter().enumerate() {
                if i > 0 {
                    expected.push_str(", ");
                }
                expected.push_str(m.name());
            }
            gerr(format!(
                "{owner}: extras.material must be one of {expected}, got {v}"
            ))
        })?);
    }
    Ok(())
}

/// What the node walk needs of one mesh, read once however many nodes place
/// it, so the work does not grow as nodes x mesh size.
struct MeshParts<'a> {
    /// The mesh's own extras; a node's keys are applied to a copy.
    extras: NodeExtras,
    /// Triangle list, strip and fan primitives.
    triangles: Vec<::gltf::Primitive<'a>>,
    /// Whether the mesh also has point or line primitives.
    other_modes: bool,
}

impl<'a> MeshParts<'a> {
    /// `name` is the name of the node being read, for errors.
    fn read(mesh: &::gltf::Mesh<'a>, name: &str) -> Result<Self, AssetError> {
        let mut parts = MeshParts {
            extras: NodeExtras::default(),
            triangles: Vec::new(),
            other_modes: false,
        };
        apply_extras(
            mesh.extras(),
            format_args!("mesh {name:?}"),
            &mut parts.extras,
        )?;
        for prim in mesh.primitives() {
            #[cfg(test)]
            tests::PRIMITIVES_SCANNED.with(|n| n.set(n.get() + 1));
            match prim.mode() {
                Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan => {
                    parts.triangles.push(prim);
                }
                Mode::Points | Mode::Lines | Mode::LineLoop | Mode::LineStrip => {
                    parts.other_modes = true;
                }
            }
        }
        Ok(parts)
    }
}

/// Indices of the triangle list that `count` indices drawn as `mode` expand
/// to, before degenerate triangles are dropped. Fewer than three indices of a
/// strip or fan make no triangle.
fn triangle_list_len(mode: Mode, count: u64) -> u64 {
    match mode {
        Mode::TriangleStrip | Mode::TriangleFan => count.saturating_sub(2).saturating_mul(3),
        _ => count,
    }
}

/// Rewrites the indices of a strip or fan as a triangle list, with the vertex
/// order of glTF 2.0 section 3.7.2.1 (every second strip triangle is
/// flipped, so all face the same way). Triangles that repeat an index, which
/// strips use to join separate runs, are dropped. A list is returned as is.
fn to_triangle_list(mode: Mode, indices: Vec<u32>) -> Vec<u32> {
    if !matches!(mode, Mode::TriangleStrip | Mode::TriangleFan) {
        return indices;
    }
    let len = triangle_list_len(mode, indices.len() as u64);
    let mut list = Vec::with_capacity(len as usize);
    for (i, w) in indices.windows(3).enumerate() {
        let tri = match mode {
            Mode::TriangleFan => [w[1], w[2], indices[0]],
            _ if i % 2 == 0 => [w[0], w[1], w[2]],
            _ => [w[0], w[2], w[1]],
        };
        if tri[0] != tri[1] && tri[1] != tri[2] && tri[2] != tri[0] {
            list.extend(tri);
        }
    }
    list
}

/// The UV set (`TEXCOORD_<n>`) that every loaded texture of `material` names,
/// or `None` for a material without textures. [`MeshData`] holds one UV set,
/// so textures that name different sets are an error.
fn material_uv_set(material: &::gltf::Material<'_>) -> Result<Option<u32>, AssetError> {
    let pbr = material.pbr_metallic_roughness();
    let mut sets = [
        pbr.base_color_texture().map(|t| t.tex_coord()),
        pbr.metallic_roughness_texture().map(|t| t.tex_coord()),
        material.normal_texture().map(|t| t.tex_coord()),
        material.emissive_texture().map(|t| t.tex_coord()),
    ]
    .into_iter()
    .flatten();
    let first = sets.next();
    if let (Some(a), Some(b)) = (first, sets.find(|&s| Some(s) != first)) {
        return Err(gerr(format!(
            "{}: its textures use both TEXCOORD_{a} and TEXCOORD_{b}; \
             all textures of a material must use the same UV set",
            material_label(material)
        )));
    }
    Ok(first)
}

/// `material <index> "<name>"`, for errors.
fn material_label(material: &::gltf::Material<'_>) -> String {
    format!(
        "material {} {:?}",
        material.index().unwrap_or(0),
        material.name().unwrap_or_default()
    )
}

/// Bytes of the strings a clone of `extras` copies.
fn extras_bytes(extras: &NodeExtras) -> u64 {
    [
        &extras.switch,
        &extras.hit_switch,
        &extras.mount_owner,
        &extras.lamp,
    ]
    .into_iter()
    .flatten()
    .fold(0, |acc, s| acc.saturating_add(s.len() as u64))
}

/// Smooth normals accumulated from triangle faces.
fn compute_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut normals = vec![[0.0f32; 3]; positions.len()];
    for tri in indices.chunks_exact(3) {
        let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        let (pa, pb, pc) = (positions[a], positions[b], positions[c]);
        let u = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let v = [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        for i in [a, b, c] {
            for k in 0..3 {
                normals[i][k] += n[k];
            }
        }
    }
    for n in &mut normals {
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len > 0.0 && len.is_finite() {
            for v in n.iter_mut() {
                *v /= len;
            }
        } else {
            *n = [0.0, 0.0, 1.0];
        }
    }
    normals
}

/// Allocation allowance of an image decoder's own buffers while the header
/// and ancillary chunks are read (a PNG `iCCP` or text chunk counts against
/// it; the pixel buffer does not). Pixel buffers are bounded by
/// [`GltfLimits::max_image_decode_bytes`] from the header.
pub const IMAGE_HEADER_ALLOC: u64 = 4 << 20;

/// Bytes of an image file read to find its header before the whole file is
/// read (N-c): ancillary data in front of the pixels must fit in it.
pub const IMAGE_HEADER_PREFIX: u64 = 1 << 20;

/// An image decoder positioned after the header, with what it will cost.
struct Header<D> {
    decoder: D,
    width: u32,
    height: u32,
    /// RGBA8 bytes of the result.
    rgba: u64,
    /// Decoder buffer plus any RGBA8 copy.
    peak: u64,
}

/// Reads an image header with [`IMAGE_HEADER_ALLOC`] for the decoder's own
/// buffers and checks the side limit and the per-image decode budget.
fn read_header<'b>(
    bytes: &'b [u8],
    what: &str,
    limits: &GltfLimits,
) -> Result<Header<impl image::ImageDecoder + 'b>, AssetError> {
    use image::ImageDecoder as _;
    let mut header_limits = image::Limits::default();
    header_limits.max_image_width = Some(limits.max_image_side);
    header_limits.max_image_height = Some(limits.max_image_side);
    header_limits.max_alloc = Some(IMAGE_HEADER_ALLOC);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| gerr(format!("{what}: {e}")))?;
    reader.limits(header_limits);
    let decoder = reader.into_decoder().map_err(|e| match e {
        image::ImageError::Limits(_) => gerr(format!(
            "{what}: exceeds the image side budget of {} or the header allocation budget of {}",
            limits.max_image_side, IMAGE_HEADER_ALLOC
        )),
        e => gerr(format!("{what}: {e}")),
    })?;
    let (w, h) = decoder.dimensions();
    if w.max(h) > limits.max_image_side {
        return Err(gerr(format!(
            "{what}: {w}x{h} exceeds the image side budget of {}",
            limits.max_image_side
        )));
    }
    let rgba = u64::from(w) * u64::from(h) * 4;
    let native = decoder.total_bytes();
    let peak = if decoder.color_type() == image::ColorType::Rgba8 {
        native
    } else {
        native.saturating_add(rgba)
    };
    budget(
        &format!("{what}: {w}x{h} {:?} decode bytes", decoder.color_type()),
        peak,
        limits.max_image_decode_bytes,
    )?;
    Ok(Header {
        decoder,
        width: w,
        height: h,
        rgba,
        peak,
    })
}

/// Decodes to RGBA8. The header is read first ([`read_header`]): the side
/// limit, the per-image decode budget (native decoder buffer plus any RGBA8
/// copy, see [`GltfLimits::max_image_decode_bytes`]) and the per-scene RGBA8
/// budget (charged to `spent`) are checked before any pixel is allocated;
/// the decoder's own buffers stay within [`IMAGE_HEADER_ALLOC`].
fn decode_image(
    bytes: &[u8],
    what: &str,
    limits: &GltfLimits,
    spent: &mut u64,
) -> Result<ImageData, AssetError> {
    use image::ImageDecoder as _;
    let fail = |e: image::ImageError| gerr(format!("{what}: {e}"));
    let header = read_header(bytes, what, limits)?;
    *spent = spent.saturating_add(header.rgba);
    budget("decoded image bytes", *spent, limits.max_image_bytes)?;
    let least = least_encoded_bytes(bytes, header.width, header.height);
    if (bytes.len() as u64) < least {
        return Err(gerr(format!(
            "{what}: {} encoded bytes are too few for a {}x{} image (at least {least}): \
             truncated or hostile",
            bytes.len(),
            header.width,
            header.height
        )));
    }
    let mut decoder = header.decoder;
    let mut decoder_limits = image::Limits::default();
    decoder_limits.max_image_width = Some(limits.max_image_side);
    decoder_limits.max_image_height = Some(limits.max_image_side);
    decoder_limits.max_alloc = Some(header.peak.saturating_add(1 << 20));
    decoder.set_limits(decoder_limits).map_err(fail)?;
    let decoded = image::DynamicImage::from_decoder(decoder)
        .map_err(fail)?
        .into_rgba8();
    debug_assert_eq!(
        (decoded.width(), decoded.height()),
        (header.width, header.height)
    );
    Ok(ImageData {
        width: decoded.width(),
        height: decoded.height(),
        rgba8: decoded.into_raw(),
    })
}

/// A lower bound on the encoded size of a complete `w` x `h` image, so that a
/// truncated file cannot make the decoder allocate its full pixel buffer
/// (hundreds of times its own size) before failing. PNG: the filtered
/// scanlines from the IHDR (bit depth and colour type) over 1200, deflate's
/// best ratio being about 1032:1. JPEG: every 8x8 luma block costs at least
/// one bit (its DC code), so `w·h / 512` bytes; halved for margin.
fn least_encoded_bytes(bytes: &[u8], w: u32, h: u32) -> u64 {
    let (w, h) = (u64::from(w), u64::from(h));
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 29 {
        let depth = u64::from(bytes[24]);
        let channels = match bytes[25] {
            0 | 3 => 1,
            4 => 2,
            2 => 3,
            _ => 4,
        };
        let row = 1 + (w * depth * channels).div_ceil(8);
        h * row / 1200
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        w * h / 1024
    } else {
        0
    }
}

/// Reads an image file of the bundle. Its header is read from at most the
/// first [`IMAGE_HEADER_PREFIX`] bytes and checked first; the whole file is
/// read only when it is no larger than the decode it announces needs plus
/// 1 MiB (an encoded image is never much larger than its pixels).
fn read_image_file(
    vfs: &Vfs,
    path: &str,
    what: &str,
    limits: &GltfLimits,
) -> Result<Vec<u8>, AssetError> {
    let size = vfs.file_size(path)?;
    if size <= IMAGE_HEADER_PREFIX {
        return vfs.read(path);
    }
    let prefix = vfs.read_prefix(path, IMAGE_HEADER_PREFIX)?;
    let peak = read_header(&prefix, what, limits)
        .map_err(|e| match e {
            AssetError::Gltf(m) if !m.contains("budget") => gerr(format!(
                "{m} (the image header must fit in the first {IMAGE_HEADER_PREFIX} bytes: \
                 strip embedded metadata such as large text, EXIF or colour-profile chunks, \
                 e.g. by re-exporting the image without metadata)"
            )),
            other => other,
        })?
        .peak;
    budget(
        &format!("{what}: encoded file bytes"),
        size,
        peak.saturating_add(1 << 20),
    )?;
    vfs.read(path)
}

/// Loads meshes, PBR materials, images and Blender extras from a `.glb` or
/// `.gltf` in the bundle. External buffers and images are resolved relative to
/// `path` through `vfs` only; `data:` URIs are decoded inline.
///
/// Hostile input is rejected by explicit checks; as defence in depth, a panic
/// inside the pinned `gltf` crate is also caught and reported as
/// [`AssetError::Gltf`] (4.1).
pub fn load_gltf(vfs: &Vfs, path: &str) -> Result<GltfScene, AssetError> {
    load_gltf_with_limits(vfs, path, &GltfLimits::default())
}

/// [`load_gltf`] with explicit resource budgets. The returned scene holds
/// only finite floats.
pub fn load_gltf_with_limits(
    vfs: &Vfs,
    path: &str,
    limits: &GltfLimits,
) -> Result<GltfScene, AssetError> {
    let size = vfs.file_size(path)?;
    let head = vfs.read_prefix(path, 20)?;
    if head.starts_with(b"glTF") {
        // GLB: the JSON chunk's length is in the header; the rest is BIN.
        let json = head.get(12..16).map_or(0, |b| {
            u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        });
        json_budget("GLB JSON chunk bytes", json, limits.max_json_bytes)?;
        let cap = limits
            .max_json_bytes
            .saturating_add(limits.max_buffer_bytes)
            .saturating_add(64);
        budget("GLB file bytes", size, cap)?;
    } else {
        json_budget("glTF JSON bytes", size, limits.max_json_bytes)?;
    }
    let bytes = vfs.read(path)?;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        load_bytes(vfs, path, bytes, limits)
    }))
    .unwrap_or_else(|_| Err(gerr(format!("{path}: malformed glTF (loader panicked)"))))
}

fn load_bytes(
    vfs: &Vfs,
    path: &str,
    bytes: Vec<u8>,
    limits: &GltfLimits,
) -> Result<GltfScene, AssetError> {
    let (document, bin) = parse_document(bytes, limits)?;
    let path = crate::zip::normalize_path(path)?;
    let base = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let buffers = Buffers::load(&document, bin, vfs, base, limits.max_buffer_bytes)?;

    // Images: only those a material's texture uses are decoded; images with
    // the same source (URI or bufferView) are decoded once and materials point
    // at the first. The others stay empty (0 x 0).
    let mut used = vec![false; document.images().len()];
    let material_textures = |m: &::gltf::Material<'_>| {
        let pbr = m.pbr_metallic_roughness();
        [
            pbr.base_color_texture()
                .map(|i| i.texture().source().index()),
            pbr.metallic_roughness_texture()
                .map(|i| i.texture().source().index()),
            m.normal_texture().map(|i| i.texture().source().index()),
            m.emissive_texture().map(|i| i.texture().source().index()),
        ]
    };
    for m in document.materials() {
        for i in material_textures(&m).into_iter().flatten() {
            used[i] = true;
        }
    }
    let mut remap: Vec<usize> = (0..document.images().len()).collect();
    // Views and URIs are looked up apart: no file name can alias a view.
    let mut first_by_view = std::collections::HashMap::new();
    let mut first_by_uri = std::collections::HashMap::new();
    let mut images = Vec::with_capacity(document.images().len());
    let mut spent: u64 = 0;
    for image in document.images() {
        let i = image.index();
        if !used[i] {
            images.push(ImageData::default());
            continue;
        }
        let what = format!("image {i}");
        let (first, encoded) = match image.source() {
            ::gltf::image::Source::View { view, .. } => {
                let first = *first_by_view.entry(view.index()).or_insert(i);
                if first == i {
                    (i, Cow::Borrowed(buffers.view(&view)?))
                } else {
                    (first, Cow::default())
                }
            }
            ::gltf::image::Source::Uri { uri, .. } => {
                let source = data::source_key(uri, base)?;
                let first = *first_by_uri.entry(source.clone()).or_insert(i);
                let encoded = match &source {
                    _ if first != i => Vec::new(),
                    SourceKey::Data(uri) => data::decode_data_uri(uri)?,
                    SourceKey::File(path) => read_image_file(vfs, path, &what, limits)?,
                };
                (first, Cow::Owned(encoded))
            }
        };
        if first != i {
            remap[i] = first;
            images.push(ImageData::default());
            continue;
        }
        let decoded = decode_image(&encoded, &what, limits, &mut spent)?;
        images.push(decoded);
    }

    let mut materials = Vec::with_capacity(document.materials().len());
    for m in document.materials() {
        let pbr = m.pbr_metallic_roughness();
        let [base_tex, mr_tex, normal_tex, emissive_tex] =
            material_textures(&m).map(|t| t.map(|i| remap[i]));
        let material = PbrMaterial {
            name: m.name().unwrap_or_default().to_owned(),
            base_color: pbr.base_color_factor(),
            metallic: pbr.metallic_factor(),
            roughness: pbr.roughness_factor(),
            emissive: m.emissive_factor(),
            base_color_image: base_tex,
            metallic_roughness_image: mr_tex,
            normal_image: normal_tex,
            emissive_image: emissive_tex,
            double_sided: m.double_sided(),
        };
        let factors = [
            material.base_color.as_slice(),
            &[material.metallic, material.roughness],
            &material.emissive,
        ]
        .concat();
        finite(&factors, || {
            format!("material {} factors", m.index().unwrap_or(0))
        })?;
        materials.push(material);
    }

    // Nodes of the default scene (else the first scene, else every root node).
    let roots: Vec<::gltf::Node<'_>> = match document
        .default_scene()
        .or_else(|| document.scenes().next())
    {
        Some(scene) => scene.nodes().collect(),
        None => {
            let mut is_child = vec![false; document.nodes().len()];
            for n in document.nodes() {
                for c in n.children() {
                    is_child[c.index()] = true;
                }
            }
            document.nodes().filter(|n| !is_child[n.index()]).collect()
        }
    };
    let mut meshes = Vec::new();
    let (mut vertices, mut index_total, mut meta_bytes) = (0u64, 0u64, 0u64);
    let mut node_tag_bytes = 0u64;
    let mut mesh_parts: Vec<Option<MeshParts<'_>>> = document.meshes().map(|_| None).collect();
    let mut visited = vec![false; document.nodes().len()];
    let mut stack: Vec<(::gltf::Node<'_>, [[f32; 4]; 4], usize)> =
        roots.into_iter().rev().map(|n| (n, IDENTITY, 0)).collect();
    while let Some((node, parent, depth)) = stack.pop() {
        if depth > MAX_NODE_DEPTH {
            return Err(gerr("node hierarchy is too deep"));
        }
        if std::mem::replace(&mut visited[node.index()], true) {
            return Err(gerr(format!(
                "node {} appears more than once in the scene graph",
                node.index()
            )));
        }
        let local = node.transform().matrix();
        if local.iter().flatten().any(|v| !v.is_finite()) {
            return Err(gerr(format!("node {}: non-finite transform", node.index())));
        }
        let world = mat_mul(&parent, &local);
        finite(world.as_flattened(), || {
            format!("node {}: world transform", node.index())
        })?;
        if let Some(mesh) = node.mesh() {
            // Borrowed: many nodes may take the name of one mesh.
            let name = node.name().or(mesh.name()).map_or_else(
                || Cow::Owned(format!("node{}", node.index())),
                Cow::Borrowed,
            );
            let parts = match &mut mesh_parts[mesh.index()] {
                Some(parts) => parts,
                slot @ None => slot.insert(MeshParts::read(&mesh, &name)?),
            };
            // The mesh's tags are copied for every node, triangles or not.
            node_tag_bytes = node_tag_bytes.saturating_add(extras_bytes(&parts.extras));
            budget(
                "mesh extras bytes copied to nodes",
                node_tag_bytes,
                limits.max_json_bytes,
            )?;
            let mut extras = parts.extras.clone();
            apply_extras(node.extras(), format_args!("node {name:?}"), &mut extras)?;
            if !extras.collider && (extras.hit_switch.is_some() || extras.restitution.is_some()) {
                return Err(gerr(format!(
                    "node {name:?}: hit_switch and restitution require collider=true"
                )));
            }
            if parts.other_modes && extras.mount.is_some() {
                return Err(gerr(format!(
                    "node {name:?}: mounts require triangle primitives"
                )));
            }
            for prim in &parts.triangles {
                // Name and extras are copied into every placed primitive:
                // charge them before cloning, so one long string on a mesh
                // that many nodes place cannot multiply past the JSON size.
                // The entry itself is charged too: a primitive without
                // vertices or a name still costs one.
                let copied = (size_of::<MeshData>() as u64)
                    .saturating_add(extras_bytes(&extras))
                    .saturating_add(name.len() as u64);
                meta_bytes = meta_bytes.saturating_add(copied);
                budget(
                    "mesh entry, mesh name and extras bytes",
                    meta_bytes,
                    limits.max_json_bytes,
                )?;
                let what = format!("mesh {name:?} primitive {}", prim.index());
                let Some(pos) = prim.get(&Semantic::Positions) else {
                    return Err(gerr(format!("{what}: no POSITION attribute")));
                };
                // Budgets are charged from accessor counts before reading.
                let count = pos.count();
                vertices = vertices.saturating_add(count as u64);
                budget("vertex count", vertices, limits.max_vertices)?;
                let index_count = prim.indices().map_or(count, |a| a.count());
                let mode = prim.mode();
                if mode != Mode::Triangles && matches!(index_count, 1 | 2) {
                    return Err(gerr(format!(
                        "{what}: a triangle strip or fan needs at least 3 indices, \
                         got {index_count}"
                    )));
                }
                let list_len = triangle_list_len(mode, index_count as u64);
                index_total = index_total.saturating_add(list_len);
                budget("index count", index_total, limits.max_indices)?;
                let named_set = material_uv_set(&prim.material())?;
                let uv_set = named_set.unwrap_or(0);
                let uv_accessor = prim.get(&Semantic::TexCoords(uv_set));
                // A primitive without any UVs loads with none; one that has
                // only other sets would be mapped wrongly.
                let has_uvs = || {
                    prim.attributes()
                        .any(|(semantic, _)| matches!(semantic, Semantic::TexCoords(_)))
                };
                if named_set.is_some() && uv_accessor.is_none() && has_uvs() {
                    return Err(gerr(format!(
                        "{what}: {} has a texture on TEXCOORD_{uv_set}, \
                         which the primitive lacks",
                        material_label(&prim.material())
                    )));
                }
                for (accessor, label) in [
                    (prim.get(&Semantic::Normals), "NORMAL".to_owned()),
                    (uv_accessor.clone(), format!("TEXCOORD_{uv_set}")),
                ] {
                    if let Some(acc) = accessor
                        && acc.count() != count
                    {
                        return Err(gerr(format!(
                            "{what}: {label} count differs from POSITION ({count})"
                        )));
                    }
                }
                let positions: Vec<[f32; 3]> = read_f32s::<3>(&buffers, &pos, &what)?;
                let indices = match prim.indices() {
                    Some(acc) => read_indices(&buffers, &acc, &what)?,
                    None => (0..count as u32).collect(),
                };
                if mode == Mode::Triangles && indices.len() % 3 != 0 {
                    return Err(gerr(format!("{what}: index count is not a multiple of 3")));
                }
                if let Some(&bad) = indices.iter().find(|&&i| i as usize >= count) {
                    return Err(gerr(format!(
                        "{what}: index {bad} out of range ({count} vertices)"
                    )));
                }
                let indices = to_triangle_list(mode, indices);
                let normals = match prim.get(&Semantic::Normals) {
                    Some(acc) => read_f32s::<3>(&buffers, &acc, &what)?,
                    None => compute_normals(&positions, &indices),
                };
                let uvs = match uv_accessor {
                    Some(acc) => read_f32s::<2>(&buffers, &acc, &what)?,
                    None => Vec::new(),
                };
                if normals.len() != count || !(uvs.is_empty() || uvs.len() == count) {
                    return Err(gerr(format!(
                        "{what}: attribute counts differ from POSITION ({count})"
                    )));
                }
                meshes.push(MeshData {
                    name: name.to_string(),
                    positions,
                    normals,
                    uvs,
                    indices,
                    material: prim.material().index(),
                    transform: world,
                    extras: extras.clone(),
                });
            }
        } else if let Some(raw) = node.extras() {
            let v: serde_json::Value =
                serde_json::from_str(raw.get()).map_err(|e| gerr(format!("node extras: {e}")))?;
            if v.get("mount").is_some() || v.get("mount_owner").is_some() {
                return Err(gerr(format!(
                    "node {}: a mount requires a mesh",
                    node.index()
                )));
            }
        }
        for child in node.children().collect::<Vec<_>>().into_iter().rev() {
            stack.push((child, world, depth + 1));
        }
    }
    let scene = GltfScene {
        meshes,
        materials,
        images,
    };
    if scene.meshes.iter().any(|m| m.extras.mount.is_some()) {
        crate::validate::spring_mounts(&scene).map_err(gerr)?;
    }
    Ok(scene)
}

/// [`validate_gltf_bindings_in`] with the file reported as `"glTF"`.
pub fn validate_gltf_bindings(scene: &GltfScene, ids: &TableIds) -> Vec<ValidationError> {
    validate_gltf_bindings_in(scene, ids, "glTF")
}

/// Checks that every `switch` / `lamp` named in extras exists in the table.
/// Errors are reported against `file` at `meshes[i].extras.switch` (or `.lamp`).
pub fn validate_gltf_bindings_in(
    scene: &GltfScene,
    ids: &TableIds,
    file: &str,
) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let mut budget = crate::validate::SUGGEST_WORK_BUDGET;
    for (i, mesh) in scene.meshes.iter().enumerate() {
        for (key, kind, name) in [
            ("switch", IdKind::Switch, &mesh.extras.switch),
            ("hit_switch", IdKind::Switch, &mesh.extras.hit_switch),
            ("lamp", IdKind::Lamp, &mesh.extras.lamp),
        ] {
            let Some(name) = name else { continue };
            if ids.get(kind, name).is_some() {
                continue;
            }
            let hint = crate::validate::suggest_name(ids, kind, name, &mut budget)
                .map(|s| format!(" (did you mean {s:?}?)"))
                .unwrap_or_default();
            errors.push(ValidationError::new(
                file,
                format!("meshes[{i}].extras.{key}"),
                format!(
                    "mesh {:?}: unknown {} {name:?}{hint}",
                    mesh.name,
                    kind.label()
                ),
            ));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Mesh primitives the node walk has looked at on this thread.
        pub(super) static PRIMITIVES_SCANNED: std::cell::Cell<usize> =
            const { std::cell::Cell::new(0) };
    }

    /// Security (work amplification): primitives that are not triangles are
    /// looked at once per mesh, not once per node that places the mesh.
    #[test]
    fn non_triangle_primitives_are_scanned_once_per_mesh() {
        let point = serde_json::json!({"attributes": {"POSITION": 0}, "mode": 0});
        let doc = serde_json::json!({
            "asset": {"version": "2.0"},
            "nodes": vec![serde_json::json!({"mesh": 0}); 40],
            "meshes": [{"primitives": vec![point; 50]}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 1, "type": "VEC3",
                "min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0]}],
            "bufferViews": [{"buffer": 0, "byteLength": 12}],
            "buffers": [{"byteLength": 12, "uri": "data:;base64,AAAAAAAAAAAAAAAA"}],
        });
        // An empty archive: the end-of-central-directory record alone.
        let mut zip = b"PK\x05\x06".to_vec();
        zip.resize(22, 0);
        let vfs = Vfs::from_zip_bytes(zip, crate::ZipLimits::default()).unwrap();
        let bytes = serde_json::to_vec(&doc).unwrap();
        PRIMITIVES_SCANNED.with(|n| n.set(0));
        let scene = load_bytes(&vfs, "t.gltf", bytes, &GltfLimits::default()).unwrap();
        assert!(scene.meshes.is_empty());
        assert_eq!(PRIMITIVES_SCANNED.with(std::cell::Cell::get), 50);
    }

    #[test]
    fn matrix_product() {
        let mut t = IDENTITY;
        t[3] = [1.0, 2.0, 3.0, 1.0];
        let mut s = IDENTITY;
        s[0][0] = 2.0;
        let m = mat_mul(&t, &s);
        assert_eq!(m[0][0], 2.0);
        assert_eq!(m[3], [1.0, 2.0, 3.0, 1.0]);
        assert_eq!(mat_mul(&IDENTITY, &t), t);
    }

    #[test]
    fn glb_split_rejects_garbage() {
        assert!(split_glb(b"glTF").is_err());
        let mut v = b"glTF".to_vec();
        v.extend(3u32.to_le_bytes());
        v.extend(12u32.to_le_bytes());
        assert!(split_glb(&v).is_err());
        let mut v = b"glTF".to_vec();
        v.extend(2u32.to_le_bytes());
        v.extend(4u32.to_le_bytes());
        assert!(split_glb(&v).is_err());
        let mut v = b"glTF".to_vec();
        v.extend(2u32.to_le_bytes());
        v.extend(20u32.to_le_bytes());
        v.extend(100u32.to_le_bytes());
        v.extend(0x4E4F_534Au32.to_le_bytes());
        assert!(split_glb(&v).is_err());
        let mut v = b"glTF".to_vec();
        v.extend(2u32.to_le_bytes());
        v.extend(20u32.to_le_bytes());
        v.extend(0u32.to_le_bytes());
        v.extend(7u32.to_le_bytes());
        assert!(split_glb(&v).is_err());
    }

    #[test]
    fn extras_parsing() {
        let raw = |s: &str| -> json::Extras {
            Some(serde_json::value::RawValue::from_string(s.to_owned()).unwrap())
        };
        let mut e = NodeExtras::default();
        apply_extras(
            &raw(r#"{"collision_layer":2,"switch":"s","lamp":"l","collider":1,"x":5,"hit_switch":"test","restitution":0.45}"#),
            "n",
            &mut e,
        )
        .unwrap();
        assert_eq!(
            e,
            NodeExtras {
                collision_layer: Some(2),
                switch: Some("s".into()),
                hit_switch: Some("test".into()),
                restitution: Some(0.45),
                mount: None,
                mount_owner: None,
                lamp: Some("l".into()),
                collider: true,
                material: None,
            }
        );
        apply_extras(
            &raw(r#"{"collider":false,"collision_layer":3.0}"#),
            "n",
            &mut e,
        )
        .unwrap();
        assert!(!e.collider);
        assert_eq!(e.collision_layer, Some(3));
        apply_extras(&raw("[1,2]"), "n", &mut e).unwrap();
        apply_extras(&None, "n", &mut e).unwrap();
        for bad in [
            r#"{"mount":{"kind":"spring"}}"#,
            r#"{"mount_owner":"walls[0]"}"#,
            r#"{"mount_owner":"walls[0]","mount":{"kind":"other"}}"#,
            r#"{"mount_owner":"walls[0]","mount":{"kind":"surface","mass_kg":3}}"#,
            r#"{"mount_owner":"walls[0]","mount":{"kind":"spring","axis":[1,2]}}"#,
            r#"{"collision_layer":8}"#,
            r#"{"collision_layer":-1}"#,
            r#"{"collision_layer":"1"}"#,
            r#"{"switch":3}"#,
            r#"{"hit_switch":3}"#,
            r#"{"restitution":"0.3"}"#,
            r#"{"restitution":-0.1}"#,
            r#"{"restitution":1.000001}"#,
            r#"{"lamp":null}"#,
            r#"{"collider":"yes"}"#,
            r#"{"collider":2}"#,
            r#"{"material":3}"#,
            r#"{"material":null}"#,
            r#"{"material":"granite"}"#,
            r#"{"material":"Rubber"}"#,
            r#"{"material":""}"#,
        ] {
            assert!(
                matches!(
                    apply_extras(&raw(bad), "n", &mut e),
                    Err(AssetError::Gltf(_))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn material_extra() {
        use pin_core::Material;
        let raw = |s: &str| -> json::Extras {
            Some(serde_json::value::RawValue::from_string(s.to_owned()).unwrap())
        };
        for m in Material::ALL {
            let mut e = NodeExtras::default();
            assert_eq!(e.material, None);
            let text = format!(r#"{{"material":"{}"}}"#, m.name());
            apply_extras(&raw(&text), "n", &mut e).unwrap();
            assert_eq!(e.material, Some(m));
        }
        // Node keys override mesh keys; absent key keeps the mesh value.
        let mut e = NodeExtras::default();
        apply_extras(&raw(r#"{"material":"steel"}"#), "mesh", &mut e).unwrap();
        apply_extras(&raw(r#"{"collider":true}"#), "node", &mut e).unwrap();
        assert_eq!(e.material, Some(Material::Steel));
        apply_extras(&raw(r#"{"material":"rubber"}"#), "node", &mut e).unwrap();
        assert_eq!(e.material, Some(Material::Rubber));
        // The error names the owner, the key and the value, and lists names.
        let err = apply_extras(
            &raw(r#"{"material":"Rubber"}"#),
            "node \"Rail\"",
            &mut NodeExtras::default(),
        )
        .unwrap_err()
        .to_string();
        for want in ["node \"Rail\"", "extras.material", "\"Rubber\"", "acrylic"] {
            assert!(err.contains(want), "{err}");
        }
        let err = apply_extras(&raw(r#"{"material":7}"#), "n", &mut e)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("extras.material") && err.contains('7'),
            "{err}"
        );
    }

    #[test]
    fn normals_from_faces() {
        let p = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [5.0, 5.0, 5.0],
        ];
        let n = compute_normals(&p, &[0, 1, 2]);
        assert_eq!(n[0], [0.0, 0.0, 1.0]);
        assert_eq!(n[3], [0.0, 0.0, 1.0]);
    }

    #[test]
    fn bad_images_are_errors() {
        let mut spent = 0;
        assert!(decode_image(b"nope", "i", &GltfLimits::default(), &mut spent).is_err());
    }
}
