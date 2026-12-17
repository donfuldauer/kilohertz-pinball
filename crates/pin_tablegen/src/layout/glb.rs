//! A minimal, deterministic binary glTF 2.0 writer: one scene of meshes
//! with node `extras`, flat-colour metallic-roughness materials, one buffer
//! in the GLB `BIN` chunk. The JSON is written by hand in a fixed key order,
//! so the same nodes always give the same bytes.
//!
//! [`write_with_art`] adds the playfield art (#109 KP-028, REQ-VIS-003):
//! planar `TEXCOORD_0` on the floor and the decks, and a `playfield_art`
//! material whose base colour texture is the art image, referenced by its
//! bundle path.

use super::mesh::Mesh;
use core::fmt::Write as _;
use pin_core::fmath::{max_f32, min_f32};

/// A flat-colour PBR material.
#[derive(Clone, Debug, PartialEq)]
pub struct FlatMaterial {
    /// Name (the physics material name for colliders, e.g. `wood`).
    pub name: String,
    /// Linear RGBA.
    pub base_color: [f32; 4],
    /// Metallic factor.
    pub metallic: f32,
    /// Roughness factor.
    pub roughness: f32,
}

/// Node `extras` (the Blender custom properties `pin_assets` reads).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extras {
    /// Owner and attachment shared by the visual and collider nodes.
    pub mount: Option<(String, pin_assets::validate::Mount)>,
    /// `collider`.
    pub collider: bool,
    /// `collision_layer`.
    pub collision_layer: u8,
    /// `lamp`.
    pub lamp: Option<String>,
    /// Extra properties, in order. Restitution is serialized as a JSON number.
    pub strings: Vec<(&'static str, String)>,
}

/// One node with its own mesh (a single primitive).
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// Node and mesh name.
    pub name: String,
    /// Geometry, metres.
    pub mesh: Mesh,
    /// Index into the material list.
    pub material: usize,
    /// Extras.
    pub extras: Extras,
}

/// JSON string literal.
fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// JSON number for a finite `f32` (shortest round-trip form).
fn json_f32(out: &mut String, v: f32) {
    let v = if v == 0.0 { 0.0 } else { v }; // no "-0"
    let _ = write!(out, "{v:?}");
}

fn json_f32s(out: &mut String, vs: &[f32]) {
    out.push('[');
    for (i, &v) in vs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_f32(out, v);
    }
    out.push(']');
}

fn bounds(points: &[[f32; 3]]) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in points {
        for k in 0..3 {
            lo[k] = min_f32(lo[k], p[k]);
            hi[k] = max_f32(hi[k], p[k]);
        }
    }
    (lo, hi)
}

fn pad4(buf: &mut Vec<u8>, fill: u8) {
    while !buf.len().is_multiple_of(4) {
        buf.push(fill);
    }
}

/// The playfield art a glb maps onto its floor: planar UVs on the floor and
/// decks plus an appended `playfield_art` material, which the floor uses
/// (#427 KP-181). Decks keep their own flat material.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayfieldArt {
    /// Bundle-relative path of the art image (the glTF image `uri`).
    pub image_uri: String,
    /// Playfield width, m (u = x / width).
    pub width_m: f32,
    /// Playfield length, m (v = 1 - y / length).
    pub length_m: f32,
}

/// Name of the floor node, the node whose UVs span the whole art image.
pub(crate) const FLOOR_NODE: &str = "floor";
/// Name of the art material, appended after every other material.
pub(crate) const ART_MATERIAL: &str = "playfield_art";
/// Metallic factor of the art material.
const ART_METALLIC: f32 = 0.0;
/// Roughness factor of the art material (the clear coat over the art).
const ART_ROUGHNESS: f32 = 0.35;

/// Whether `name` gets planar UVs: the floor and every deck.
pub(crate) fn takes_art_uvs(name: &str) -> bool {
    name == FLOOR_NODE || name.starts_with("decks[")
}

/// Planar UVs of `positions` (m): `u = x / width`, `v = 1 - y / length`
/// (glTF image row 0, the back of the table, is at `v = 0`), as
/// little-endian `f32` pairs.
fn planar_uvs(positions: &[[f32; 3]], art: &PlayfieldArt) -> Vec<u8> {
    let (w, l) = (f64::from(art.width_m), f64::from(art.length_m));
    let mut out = Vec::with_capacity(positions.len() * 8);
    for p in positions {
        let u = f64::from(p[0]) / w;
        let v = 1.0 - f64::from(p[1]) / l;
        let clean = |x: f64| {
            let x = x as f32;
            if x.is_finite() { x } else { 0.0 }
        };
        out.extend_from_slice(&clean(u).to_le_bytes());
        out.extend_from_slice(&clean(v).to_le_bytes());
    }
    out
}

/// Serialises `nodes` (meshes with at least one triangle) and `materials`
/// to GLB bytes. Every float must be finite.
pub fn write(nodes: &[Node], materials: &[FlatMaterial]) -> Vec<u8> {
    write_with_art(nodes, materials, None)
}

/// [`write`], and with `Some(art)` the playfield art: `TEXCOORD_0` (planar,
/// [`planar_uvs`]) on the node named `floor` and every `decks[..]` node, a
/// textured material `playfield_art` appended after `materials` (so every
/// other material index is unchanged), and one texture, image (`uri` =
/// `art.image_uri`) and clamped, mipmapped sampler. With `None` the bytes
/// are exactly [`write`]'s.
///
/// The floor references the art material (index `materials.len()`), so the
/// art shows on the floor through the base colour texture (#427 KP-181,
/// REQ-VIS-003). Every other node, decks included, keeps the material index
/// [`write`] gives it: a deck is clear or tinted plastic over the playfield
/// and keeps its flat material (its UVs stay for a later consumer). The
/// floor's physics material is its node `extras` (`wood`), so the re-point
/// is physics-neutral.
pub(crate) fn write_with_art(
    nodes: &[Node],
    materials: &[FlatMaterial],
    art: Option<&PlayfieldArt>,
) -> Vec<u8> {
    write_textured(nodes, materials, art, &ModelTextures::default())
}

/// Embedded model images by material index and little-endian UVs by node.
#[derive(Default)]
pub(super) struct ModelTextures {
    pub images: std::collections::BTreeMap<usize, Vec<u8>>,
    pub uvs: std::collections::BTreeMap<String, Vec<u8>>,
}

pub(super) fn write_textured(
    nodes: &[Node],
    materials: &[FlatMaterial],
    art: Option<&PlayfieldArt>,
    models: &ModelTextures,
) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let mut views = String::new();
    let mut accessors = String::new();
    let mut meshes = String::new();
    let mut json_nodes = String::new();
    let mut view_count = 0usize;
    let mut add_view = |bin: &mut Vec<u8>, bytes: &[u8], target: u32, views: &mut String| {
        pad4(bin, 0);
        if view_count > 0 {
            views.push(',');
        }
        let _ = write!(
            views,
            "{{\"buffer\":0,\"byteOffset\":{},\"byteLength\":{},\"target\":{target}}}",
            bin.len(),
            bytes.len()
        );
        bin.extend_from_slice(bytes);
        view_count += 1;
        view_count - 1
    };
    let mut accessor_base = 0usize;
    for (i, node) in nodes.iter().enumerate() {
        let m = &node.mesh;
        let uv_art = art.filter(|_| takes_art_uvs(&node.name));
        let mut pos = Vec::with_capacity(m.positions.len() * 12);
        for p in &m.positions {
            for v in p {
                pos.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut nrm = Vec::with_capacity(m.normals.len() * 12);
        for n in &m.normals {
            for v in n {
                nrm.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut idx = Vec::with_capacity(m.indices.len() * 4);
        for &k in &m.indices {
            idx.extend_from_slice(&k.to_le_bytes());
        }
        let vp = add_view(&mut bin, &pos, 34962, &mut views);
        let vn = add_view(&mut bin, &nrm, 34962, &mut views);
        let vi = add_view(&mut bin, &idx, 34963, &mut views);
        let vt = uv_art
            .map(|a| add_view(&mut bin, &planar_uvs(&m.positions, a), 34962, &mut views))
            .or_else(|| {
                models
                    .uvs
                    .get(&node.name)
                    .map(|bytes| add_view(&mut bin, bytes, 34962, &mut views))
            });
        let (lo, hi) = bounds(&m.positions);
        if i > 0 {
            accessors.push(',');
            meshes.push(',');
            json_nodes.push(',');
        }
        let count = m.positions.len();
        let _ = write!(
            accessors,
            "{{\"bufferView\":{vp},\"componentType\":5126,\"count\":{count},\"type\":\"VEC3\",\"min\":"
        );
        json_f32s(&mut accessors, &lo);
        accessors.push_str(",\"max\":");
        json_f32s(&mut accessors, &hi);
        let _ = write!(
            accessors,
            "}},{{\"bufferView\":{vn},\"componentType\":5126,\"count\":{count},\"type\":\"VEC3\"}},\
             {{\"bufferView\":{vi},\"componentType\":5125,\"count\":{},\"type\":\"SCALAR\"}}",
            m.indices.len()
        );
        if let Some(vt) = vt {
            let _ = write!(
                accessors,
                ",{{\"bufferView\":{vt},\"componentType\":5126,\"count\":{count},\"type\":\"VEC2\"}}"
            );
        }
        let a = accessor_base;
        accessor_base += if vt.is_some() { 4 } else { 3 };
        // With the art, the floor uses the art material (appended last, so
        // its index is `materials.len()`); every other node, decks
        // included, keeps its own flat material.
        let material = if art.is_some() && node.name == FLOOR_NODE {
            materials.len()
        } else {
            node.material
        };
        meshes.push_str("{\"name\":");
        json_str(&mut meshes, &node.name);
        let _ = write!(
            meshes,
            ",\"primitives\":[{{\"attributes\":{{\"POSITION\":{},\"NORMAL\":{}",
            a,
            a + 1
        );
        if vt.is_some() {
            let _ = write!(meshes, ",\"TEXCOORD_0\":{}", a + 3);
        }
        let _ = write!(
            meshes,
            "}},\"indices\":{},\"material\":{material},\"mode\":4}}]}}",
            a + 2
        );
        json_nodes.push_str("{\"name\":");
        json_str(&mut json_nodes, &node.name);
        let _ = write!(
            json_nodes,
            ",\"mesh\":{i},\"extras\":{{\"collider\":{}",
            node.extras.collider
        );
        let _ = write!(
            json_nodes,
            ",\"collision_layer\":{}",
            node.extras.collision_layer
        );
        if let Some(lamp) = &node.extras.lamp {
            json_nodes.push_str(",\"lamp\":");
            json_str(&mut json_nodes, lamp);
        }
        if let Some((owner, mount)) = &node.extras.mount {
            json_nodes.push_str(r#","mount_owner":"#);
            json_str(&mut json_nodes, owner);
            json_nodes.push_str(r#","mount":"#);
            json_nodes.push_str(&mount.gltf_json());
        }
        for (k, v) in &node.extras.strings {
            json_nodes.push(',');
            json_str(&mut json_nodes, k);
            json_nodes.push(':');
            if *k == "restitution"
                && let Ok(value) = v.parse::<f32>()
                && value.is_finite()
            {
                json_f32(&mut json_nodes, value);
            } else {
                json_str(&mut json_nodes, v);
            }
        }
        json_nodes.push_str("}}");
    }
    let mut mats = String::new();
    // Finishes on a moving part can share a paint sheet but have different
    // metal and roughness factors. Intern validated PNGs by exact bytes,
    // keeping first material order and the optional floor texture at zero.
    let mut shared = std::collections::BTreeMap::new();
    let mut sheets = Vec::new();
    let first = usize::from(art.is_some());
    for (i, mat) in materials.iter().enumerate() {
        if i > 0 {
            mats.push(',');
        }
        mats.push_str("{\"name\":");
        json_str(&mut mats, &mat.name);
        mats.push_str(",\"pbrMetallicRoughness\":{\"baseColorFactor\":");
        json_f32s(&mut mats, &mat.base_color);
        if let Some(bytes) = models.images.get(&i) {
            let texture_index = shared.entry(bytes).or_insert_with(|| {
                let index = first + sheets.len();
                sheets.push(bytes);
                index
            });
            let _ = write!(mats, r#","baseColorTexture":{{"index":{texture_index}}}"#);
        }
        mats.push_str(",\"metallicFactor\":");
        json_f32(&mut mats, mat.metallic);
        mats.push_str(",\"roughnessFactor\":");
        json_f32(&mut mats, mat.roughness);
        mats.push('}');
        if mat.base_color[3] < 1.0 {
            mats.push_str(",\"alphaMode\":\"BLEND\"");
        }
        mats.push_str(",\"doubleSided\":true}");
    }
    let mut textures = String::new();
    if art.is_some() {
        if !materials.is_empty() {
            mats.push(',');
        }
        mats.push_str("{\"name\":");
        json_str(&mut mats, ART_MATERIAL);
        mats.push_str(",\"pbrMetallicRoughness\":{\"baseColorFactor\":");
        json_f32s(&mut mats, &[1.0; 4]);
        mats.push_str(",\"baseColorTexture\":{\"index\":0},\"metallicFactor\":");
        json_f32(&mut mats, ART_METALLIC);
        mats.push_str(",\"roughnessFactor\":");
        json_f32(&mut mats, ART_ROUGHNESS);
        mats.push_str("},\"doubleSided\":true}");
    }
    let count = first + sheets.len();
    if count > 0 {
        textures.push_str(r#""textures":["#);
        for index in 0..count {
            if index > 0 {
                textures.push(',');
            }
            let _ = write!(textures, r#"{{"sampler":0,"source":{index}}}"#);
        }
        textures.push_str(r#"],"images":["#);
        if let Some(art) = art {
            textures.push_str(r#"{"uri":"#);
            json_str(&mut textures, &art.image_uri);
            textures.push('}');
        }
        for (i, bytes) in sheets.into_iter().enumerate() {
            if art.is_some() || i > 0 {
                textures.push(',');
            }
            pad4(&mut bin, 0);
            let _ = write!(
                textures,
                r#"{{"bufferView":{},"mimeType":"image/png"}}"#,
                view_count + i
            );
            let _ = write!(
                views,
                r#",{{"buffer":0,"byteOffset":{},"byteLength":{}}}"#,
                bin.len(),
                bytes.len()
            );
            bin.extend_from_slice(bytes);
        }
        textures.push_str(
            r#"],"samplers":[{"magFilter":9729,"minFilter":9987,"wrapS":33071,"wrapT":33071}],"#,
        );
    }
    pad4(&mut bin, 0);
    let scene_nodes: Vec<String> = (0..nodes.len()).map(|i| i.to_string()).collect();
    let mut json = String::new();
    json.push_str(
        "{\"asset\":{\"version\":\"2.0\",\"generator\":\"pin_tablegen (Kilohertz Pinball)\"},\"scene\":0,",
    );
    let _ = write!(
        json,
        "\"scenes\":[{{\"name\":\"playfield\",\"nodes\":[{}]}}],\"nodes\":[{json_nodes}],\"meshes\":[{meshes}],\
         \"materials\":[{mats}],{textures}\"accessors\":[{accessors}],\"bufferViews\":[{views}],\
         \"buffers\":[{{\"byteLength\":{}}}]}}",
        scene_nodes.join(","),
        bin.len()
    );
    let mut json = json.into_bytes();
    pad4(&mut json, b' ');
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed node set: the floor, a deck, a wall and a lamp insert.
    pub(crate) fn fixture() -> (Vec<Node>, Vec<FlatMaterial>) {
        let mut floor = Mesh::default();
        floor.flat(
            &[[0.0, 0.0], [0.514, 0.0], [0.514, 1.07], [0.0, 1.07]],
            &[[0, 1, 2], [0, 2, 3]],
            0.0,
        );
        let mut deck = Mesh::default();
        deck.flat(&[[0.1, 0.5], [0.3, 0.5], [0.2, 0.8]], &[[0, 1, 2]], 0.03);
        let mut wall = Mesh::default();
        wall.quad(
            [0.05, 0.2, 0.0],
            [0.05, 0.6, 0.0],
            [0.05, 0.6, 0.028],
            [0.05, 0.2, 0.028],
        );
        let mut insert = Mesh::default();
        insert.flat(
            &[[0.25, 0.25], [0.26, 0.25], [0.26, 0.26]],
            &[[0, 1, 2]],
            0.0001,
        );
        let col = |layer, m: &str| Extras {
            collider: true,
            collision_layer: layer,
            lamp: None,
            mount: None,
            strings: vec![("material", m.into())],
        };
        let nodes = vec![
            Node {
                name: "floor".into(),
                mesh: floor,
                material: 0,
                extras: col(0, "wood"),
            },
            Node {
                name: "decks[0]".into(),
                mesh: deck,
                material: 1,
                extras: col(2, "plastic"),
            },
            Node {
                name: "walls[0]".into(),
                mesh: wall,
                material: 0,
                extras: col(0, "wood"),
            },
            Node {
                name: "inserts[0]".into(),
                mesh: insert,
                material: 2,
                extras: Extras {
                    collider: false,
                    collision_layer: 0,
                    lamp: Some("l\"1".into()),
                    mount: None,
                    strings: vec![],
                },
            },
        ];
        let mats = vec![
            FlatMaterial {
                name: "wood".into(),
                base_color: [0.5, 0.3, 0.1, 1.0],
                metallic: 0.0,
                roughness: 0.6,
            },
            FlatMaterial {
                name: "plastic".into(),
                base_color: [0.9, 0.9, 0.9, 0.4],
                metallic: 0.0,
                roughness: 0.2,
            },
            FlatMaterial {
                name: "insert".into(),
                base_color: [1.0, 0.0, -0.0, 1.0],
                metallic: 0.1,
                roughness: 0.3,
            },
        ];
        (nodes, mats)
    }

    /// SHA-256 and length of `write(fixture())` from the writer before
    /// #109 (origin/main 18d6ef8), recorded before the art was added.
    const PRE_ART_FIXTURE: (&str, usize) = (
        "ff3332e2cd52cf0d14a85b05f72e9f7be775e43651e65dacc47678bb27ae6c0b",
        3588,
    );

    fn art() -> PlayfieldArt {
        PlayfieldArt {
            image_uri: "art/playfield.png".into(),
            width_m: 0.514,
            length_m: 1.07,
        }
    }

    fn json_of(glb: &[u8]) -> String {
        let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        String::from_utf8(glb[20..20 + n].to_vec()).unwrap()
    }

    fn check_layout(glb: &[u8]) {
        assert_eq!(&glb[..4], b"glTF");
        assert_eq!(glb.len() % 4, 0);
        assert_eq!(
            u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize,
            glb.len()
        );
        let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        assert_eq!(n % 4, 0);
        let bin = u32::from_le_bytes(glb[20 + n..24 + n].try_into().unwrap()) as usize;
        assert_eq!(bin % 4, 0);
        assert_eq!(20 + n + 8 + bin, glb.len());
    }

    /// #109 KP-028: `write` (and `write_with_art(.., None)`) is byte-for-byte
    /// the writer before the art was added.
    #[test]
    fn write_without_art_is_unchanged() {
        let (n, m) = fixture();
        let g = write(&n, &m);
        assert_eq!(
            (pin_assetgen::sha256_hex(&g).as_str(), g.len()),
            PRE_ART_FIXTURE
        );
        assert_eq!(write_with_art(&n, &m, None), g);
        assert!(!json_of(&g).contains("TEXCOORD_0"));
        check_layout(&g);
    }

    /// REQ-VIS-003: with the art, the floor and decks get planar UVs, the
    /// `playfield_art` material is appended last, the texture, image and
    /// sampler are written, the floor references the art material (index =
    /// number of flat materials, #427 KP-181), and every other node (decks
    /// included) keeps the material index `write` gives it.
    #[test]
    fn req_vis_003_art_json() {
        let (n, m) = fixture();
        let g = write_with_art(&n, &m, Some(&art()));
        check_layout(&g);
        let json = json_of(&g);
        assert_eq!(json.matches("\"TEXCOORD_0\"").count(), 2, "{json}");
        assert!(json.contains(
            "{\"name\":\"playfield_art\",\"pbrMetallicRoughness\":{\"baseColorFactor\":[1.0,1.0,1.0,1.0],\
             \"baseColorTexture\":{\"index\":0},\"metallicFactor\":0.0,\"roughnessFactor\":0.35},\
             \"doubleSided\":true}],\"textures\":[{\"sampler\":0,\"source\":0}],\
             \"images\":[{\"uri\":\"art/playfield.png\"}],\"samplers\":[{\"magFilter\":9729,\
             \"minFilter\":9987,\"wrapS\":33071,\"wrapT\":33071}],\"accessors\":["
        ));
        // Floor: accessors 0, 1, 3 (UV after the indices), material 3 (the
        // art material, after the three flat ones); the deck's accessors
        // follow at 4.
        assert!(json.contains(
            "{\"name\":\"floor\",\"primitives\":[{\"attributes\":{\"POSITION\":0,\"NORMAL\":1,\
             \"TEXCOORD_0\":3},\"indices\":2,\"material\":3,\"mode\":4}]}"
        ));
        // Only the floor references the art material (index 3).
        assert_eq!(json.matches("\"material\":3").count(), 1, "{json}");
        // Every mesh but the floor (mesh 0) has the no-art glb's index.
        let plain = json_of(&write(&n, &m));
        let idx = |j: &str| -> Vec<String> {
            let meshes = &j[j.find("\"meshes\":[").unwrap()..j.find("\"materials\":[").unwrap()];
            meshes
                .split("\"material\":")
                .skip(1)
                .map(|t| t.split(',').next().unwrap().to_owned())
                .collect()
        };
        let (with, without) = (idx(&json), idx(&plain));
        assert_eq!(with.len(), n.len());
        assert_eq!((with[0].as_str(), without[0].as_str()), ("3", "0"));
        assert_eq!(with[1..], without[1..]);
        assert!(json.contains(
            "{\"name\":\"decks[0]\",\"primitives\":[{\"attributes\":{\"POSITION\":4,\"NORMAL\":5,\
             \"TEXCOORD_0\":7},\"indices\":6,\"material\":1,\"mode\":4}]}"
        ));
        assert!(json.contains(
            "{\"name\":\"walls[0]\",\"primitives\":[{\"attributes\":{\"POSITION\":8,\"NORMAL\":9},\
             \"indices\":10,\"material\":0,\"mode\":4}]}"
        ));
        assert!(json.contains("\"indices\":13,\"material\":2"));
        assert!(json.contains("\"type\":\"VEC2\""));
        // Deterministic.
        assert_eq!(g, write_with_art(&n, &m, Some(&art())));
        // An empty material list still gets the art material at index 0,
        // and the floor references it.
        let g = write_with_art(&n[..1], &[], Some(&art()));
        let j = json_of(&g);
        assert!(j.contains("\"materials\":[{\"name\":\"playfield_art\""));
        assert!(j.contains("\"TEXCOORD_0\":3},\"indices\":2,\"material\":0,"));
        // A glb without a floor node references no art material.
        let g = write_with_art(&n[1..], &m, Some(&art()));
        assert!(!json_of(&g).contains("\"material\":3"));
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pin_tablegen_glb_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("art")).unwrap();
        d
    }

    /// REQ-VIS-003 through the runtime loader: the floor's UVs at its four
    /// corners are (0,1) (1,1) (1,0) (0,0) in position order, a deck vertex
    /// has planar UVs, other nodes have none, physics extras are unchanged,
    /// the `playfield_art` material's base colour image is the art, the
    /// floor uses it while its physics material stays `wood` (#427 KP-181),
    /// and the deck keeps its flat material. Without the image file the glb
    /// does not load (why the art is opt-in).
    #[test]
    fn req_vis_003_loads_with_the_art() {
        let (n, m) = fixture();
        let dir = scratch("load");
        std::fs::write(
            dir.join("playfield.glb"),
            write_with_art(&n, &m, Some(&art())),
        )
        .unwrap();
        let vfs = pin_assets::Vfs::open(&dir).unwrap();
        assert!(pin_assets::load_gltf(&vfs, "playfield.glb").is_err());
        let img = pin_assetgen::art::Image::new(514, 1070, pin_assetgen::art::ColorType::Rgb);
        std::fs::write(dir.join("art/playfield.png"), img.to_png().unwrap()).unwrap();
        let vfs = pin_assets::Vfs::open(&dir).unwrap();
        let scene = pin_assets::load_gltf(&vfs, "playfield.glb").unwrap();
        let floor = &scene.meshes[0];
        assert_eq!(floor.name, "floor");
        assert_eq!(
            floor.uvs,
            vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]
        );
        let mat = scene
            .materials
            .iter()
            .find(|m| m.name == ART_MATERIAL)
            .unwrap();
        assert_eq!((mat.metallic, mat.roughness), (0.0, 0.35));
        let image = &scene.images[mat.base_color_image.unwrap()];
        assert_eq!((image.width, image.height), (514, 1070));
        assert_eq!(floor.material, Some(3));
        let floor_mat = &scene.materials[3];
        assert_eq!(floor_mat.name, ART_MATERIAL);
        assert_eq!(floor_mat.base_color, [1.0; 4]);
        assert!(floor_mat.base_color_image.is_some());
        assert!(floor.extras.collider);
        assert_eq!(floor.extras.material, Some(pin_core::Material::Wood));
        let deck = &scene.meshes[1];
        assert_eq!(deck.material, Some(1));
        assert!(scene.materials[1].base_color_image.is_none());
        assert_eq!(scene.meshes[2].material, Some(0));
        assert_eq!(scene.meshes[3].material, Some(2));
        for (p, uv) in deck.positions.iter().zip(&deck.uvs) {
            assert!((uv[0] - p[0] / 0.514).abs() < 1e-6, "{p:?} {uv:?}");
            assert!((uv[1] - (1.0 - p[1] / 1.07)).abs() < 1e-6, "{p:?} {uv:?}");
        }
        assert_eq!(deck.uvs.len(), deck.positions.len());
        assert!(scene.meshes[2].uvs.is_empty());
        assert!(scene.meshes[3].uvs.is_empty());
        assert_eq!(scene.materials.len(), 4);
        let plain = write(&n, &m);
        std::fs::write(dir.join("plain.glb"), &plain).unwrap();
        let vfs = pin_assets::Vfs::open(&dir).unwrap();
        let p = pin_assets::load_gltf(&vfs, "plain.glb").unwrap();
        for (a, b) in p.meshes.iter().zip(&scene.meshes) {
            assert_eq!(
                (&a.name, &a.positions, &a.indices, &a.extras),
                (&b.name, &b.positions, &b.indices, &b.extras)
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn planar_uvs_are_finite() {
        let bad = PlayfieldArt {
            image_uri: "x".into(),
            width_m: 0.0,
            length_m: 0.0,
        };
        let b = planar_uvs(&[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]], &bad);
        assert!(
            b.chunks_exact(4)
                .all(|c| f32::from_le_bytes(c.try_into().unwrap()).is_finite())
        );
        assert!(takes_art_uvs("floor") && takes_art_uvs("decks[12]"));
        assert!(!takes_art_uvs("visual:decks[0]") && !takes_art_uvs("floor2"));
    }

    #[test]
    fn json_escapes() {
        let mut s = String::new();
        json_str(&mut s, "a\"b\\c\n");
        assert_eq!(s, "\"a\\\"b\\\\c\\u000a\"");
        let mut s = String::new();
        json_f32(&mut s, -0.0);
        json_f32(&mut s, 0.25);
        assert_eq!(s, "0.00.25");
    }

    #[test]
    fn header_and_alignment() {
        let mut mesh = Mesh::default();
        mesh.quad(
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        );
        let node = Node {
            name: "q".into(),
            mesh,
            material: 0,
            extras: Extras {
                collider: true,
                collision_layer: 3,
                lamp: Some("l".into()),
                mount: None,
                strings: vec![("material", "wood".into())],
            },
        };
        let mat = FlatMaterial {
            name: "wood".into(),
            base_color: [1.0, 1.0, 1.0, 0.5],
            metallic: 0.0,
            roughness: 0.5,
        };
        let glb = write(&[node], &[mat]);
        assert_eq!(&glb[..4], b"glTF");
        assert_eq!(glb.len() % 4, 0);
        assert_eq!(
            u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize,
            glb.len()
        );
        let text = String::from_utf8_lossy(&glb);
        assert!(text.contains("\"collision_layer\":3"));
        assert!(text.contains("\"alphaMode\":\"BLEND\""));
    }
}
