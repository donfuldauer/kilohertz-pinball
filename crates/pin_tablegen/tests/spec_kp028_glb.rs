//! #109 (KP-028) Independent Tester spec tests, deliverable 2: the glb of
//! `generate_with_art` (REQ-VIS-003: the playfield carries its art as a
//! texture; D32: the image is `art/playfield.png`) and that `generate` and
//! the colliders are unchanged.

mod spec_kp028_support;

use pin_assetgen::art::playfield_from_layout;
use pin_assets::GltfScene;
use pin_core::schema::{LayoutManifest, TableManifest};
use pin_tablegen::layout::{generate, generate_with_art};
use spec_kp028_support::*;

const CLAMP_TO_EDGE: f64 = 33071.0;
const MIPMAP_MIN_FILTERS: [f64; 4] = [9984.0, 9985.0, 9986.0, 9987.0];

/// Every (name, table) case: the fixture variants and the shipped tables.
fn cases() -> Vec<(String, LayoutManifest, TableManifest)> {
    let mut v = Vec::new();
    let table = fixture_table(FIX_TITLE, &FIX_PALETTE, "geometric");
    for (i, ins) in insert_variants().iter().enumerate() {
        v.push((format!("fixture_v{i}"), fixture_layout(ins), table.clone()));
    }
    for name in SHIPPED {
        let (l, t, _) = shipped(name);
        v.push((name.to_owned(), l, t));
    }
    v
}

/// Writes `glb` (and, for an art glb, the layout's `art/playfield.png`) and
/// loads it with the existing loader.
fn write_and_load(
    glb: &[u8],
    tag: &str,
    art: Option<(&LayoutManifest, &TableManifest)>,
) -> GltfScene {
    let dir = tmp(tag);
    std::fs::write(dir.join("playfield.glb"), glb).unwrap();
    if let Some((layout, table)) = art {
        let image = playfield_from_layout(&meta_of(table), layout, table);
        std::fs::create_dir_all(dir.join("art")).unwrap();
        std::fs::write(dir.join("art/playfield.png"), image.to_png().unwrap()).unwrap();
    }
    let scene = load_scene(&dir);
    let _ = std::fs::remove_dir_all(dir);
    scene
}

/// Node name -> whether its primitives carry TEXCOORD_0 (from the JSON).
fn texcoord_nodes(json: &Json) -> Vec<(String, bool)> {
    let meshes = json.get("meshes").map(Json::arr).unwrap_or(&[]);
    json.get("nodes")
        .map(Json::arr)
        .unwrap_or(&[])
        .iter()
        .filter_map(|n| {
            let mi = n.idx("mesh")?;
            let name = n.get("name").and_then(Json::str).unwrap_or("").to_owned();
            let has = meshes[mi]
                .get("primitives")
                .map(Json::arr)
                .unwrap_or(&[])
                .iter()
                .any(|p| {
                    p.get("attributes")
                        .and_then(|a| a.get("TEXCOORD_0"))
                        .is_some()
                });
            Some((name, has))
        })
        .collect()
}

/// REQ-VIS-003 (brief 2): `floor` and every `decks[N]` node have TEXCOORD_0
/// with u = x / width, v = 1 - y / length (to 1e-5, every vertex; floor
/// corners (0,1) (1,1) (1,0) (0,0)); `visual:` and every other node have
/// none.
#[test]
fn req_vis_003_floor_and_decks_carry_planar_uvs_and_nothing_else_does() {
    for (name, layout, table) in cases() {
        let g = generate_with_art(&layout, &table).unwrap_or_else(|e| panic!("{name}: {e}"));
        let json = glb_json(&g.glb);
        let mut floors = 0;
        let mut decks = 0;
        for (node, has) in texcoord_nodes(&json) {
            let want = node == "floor" || is_deck(&node);
            assert_eq!(
                has, want,
                "{name}: node {node:?} TEXCOORD_0 present = {has}"
            );
            floors += usize::from(node == "floor");
            decks += usize::from(is_deck(&node));
        }
        assert_eq!(floors, 1, "{name}: one floor node");
        assert_eq!(decks, layout.decks.len(), "{name}: one node per deck");
        let scene = write_and_load(&g.glb, &format!("uv_{name}"), Some((&layout, &table)));
        let (w, l) = (
            f64::from(layout.playfield.width) / 1000.0,
            f64::from(layout.playfield.length) / 1000.0,
        );
        for m in &scene.meshes {
            if m.name == "floor" || is_deck(&m.name) {
                assert_eq!(m.uvs.len(), m.positions.len(), "{name}: {}", m.name);
                for (p, uv) in world_positions(m).iter().zip(&m.uvs) {
                    let (u, v) = (p[0] / w, 1.0 - p[1] / l);
                    assert!(
                        (f64::from(uv[0]) - u).abs() <= 1e-5
                            && (f64::from(uv[1]) - v).abs() <= 1e-5,
                        "{name}: {} vertex {p:?}: uv {uv:?}, expected ({u}, {v})",
                        m.name
                    );
                }
            } else {
                assert!(m.uvs.is_empty(), "{name}: {} has UVs", m.name);
            }
        }
        let floor = scene.meshes.iter().find(|m| m.name == "floor").unwrap();
        let pos = world_positions(floor);
        for (corner, want) in [
            ([0.0, 0.0], [0.0, 1.0]),
            ([w, 0.0], [1.0, 1.0]),
            ([w, l], [1.0, 0.0]),
            ([0.0, l], [0.0, 0.0]),
        ] {
            let k = pos
                .iter()
                .position(|p| (p[0] - corner[0]).abs() < 1e-6 && (p[1] - corner[1]).abs() < 1e-6)
                .unwrap_or_else(|| panic!("{name}: floor has no vertex at corner {corner:?}"));
            let uv = floor.uvs[k];
            assert!(
                (f64::from(uv[0]) - want[0]).abs() <= 1e-5
                    && (f64::from(uv[1]) - want[1]).abs() <= 1e-5,
                "{name}: corner {corner:?} uv {uv:?}, expected {want:?}"
            );
        }
    }
}

/// REQ-VIS-003 / D32 (brief 2): `playfield_art` is the last material, base
/// colour factor [1,1,1,1], base colour texture -> image `art/playfield.png`
/// with a clamp-to-edge, mipmapped sampler; earlier material indices are
/// unchanged; the floor references `playfield_art` (#427 KP-181) while its
/// physics material stays `wood`, and every other node, decks included,
/// keeps its own flat material.
#[test]
fn req_vis_003_playfield_art_material_texture_image_and_sampler() {
    for (name, layout, table) in cases() {
        let plain = generate(&layout, &table).unwrap_or_else(|e| panic!("{name}: {e}"));
        let art = generate_with_art(&layout, &table).unwrap_or_else(|e| panic!("{name}: {e}"));
        let json = glb_json(&art.glb);
        let mats = json.get("materials").map(Json::arr).expect("materials");
        let last = mats.last().unwrap();
        assert_eq!(
            last.get("name").and_then(Json::str),
            Some("playfield_art"),
            "{name}"
        );
        let pbr = last.get("pbrMetallicRoughness").expect("pbr");
        if let Some(f) = pbr.get("baseColorFactor") {
            let f: Vec<f64> = f.arr().iter().filter_map(Json::num).collect();
            assert_eq!(f, vec![1.0, 1.0, 1.0, 1.0], "{name}: base colour factor");
        }
        let ti = pbr
            .get("baseColorTexture")
            .and_then(|t| t.idx("index"))
            .expect("base colour texture");
        let tex = &json.get("textures").map(Json::arr).expect("textures")[ti];
        let src = tex.idx("source").expect("texture source");
        let image = &json.get("images").map(Json::arr).expect("images")[src];
        assert_eq!(
            image.get("uri").and_then(Json::str),
            Some("art/playfield.png"),
            "{name}"
        );
        assert_eq!(pin_tablegen::PLAYFIELD_ART_FILE, "art/playfield.png");
        assert_eq!(
            pin_tablegen::layout::PLAYFIELD_ART_FILE,
            "art/playfield.png"
        );
        let si = tex.idx("sampler").expect("texture sampler");
        let sampler = &json.get("samplers").map(Json::arr).expect("samplers")[si];
        assert_eq!(
            sampler.get("wrapS").and_then(Json::num),
            Some(CLAMP_TO_EDGE),
            "{name}"
        );
        assert_eq!(
            sampler.get("wrapT").and_then(Json::num),
            Some(CLAMP_TO_EDGE),
            "{name}"
        );
        let min = sampler
            .get("minFilter")
            .and_then(Json::num)
            .expect("minFilter");
        assert!(
            MIPMAP_MIN_FILTERS.contains(&min),
            "{name}: minFilter {min} is not mipmapped"
        );

        let ps = write_and_load(&plain.glb, &format!("mat_plain_{name}"), None);
        let as_ = write_and_load(
            &art.glb,
            &format!("mat_art_{name}"),
            Some((&layout, &table)),
        );
        assert_eq!(as_.materials.len(), ps.materials.len() + 1, "{name}");
        assert_eq!(
            &as_.materials[..ps.materials.len()],
            &ps.materials[..],
            "{name}"
        );
        let pa = as_.materials.last().unwrap();
        assert_eq!(pa.name, "playfield_art");
        assert_eq!(pa.base_color, [1.0, 1.0, 1.0, 1.0], "{name}");
        assert!(pa.base_color_image.is_some(), "{name}: art not textured");
        let last_index = as_.materials.len() - 1;
        assert_eq!((pa.metallic, pa.roughness), (0.0, 0.35), "{name}");
        let mut floors = 0;
        for (a, p) in as_.meshes.iter().zip(&ps.meshes) {
            if a.name == "floor" {
                floors += 1;
                assert_eq!(a.material, Some(last_index), "{name}: floor material");
                let m = &as_.materials[a.material.expect("floor material")];
                assert_eq!(m.name, "playfield_art", "{name}: floor material");
                // The floor's base colour image is the art at 1 px/mm
                // (the longer side capped at 2048 px).
                let img = &as_.images[m.base_color_image.expect("floor untextured")];
                let (w, l) = (layout.playfield.width, layout.playfield.length);
                if pin_core::fmath::max_f32(w, l) <= 2048.0 {
                    assert_eq!(
                        (img.width, img.height),
                        (w.round() as u32, l.round() as u32),
                        "{name}: floor image size"
                    );
                } else {
                    assert_eq!(img.width.max(img.height), 2048, "{name}: floor image size");
                }
                assert!(!a.uvs.is_empty(), "{name}: floor has no UVs");
                assert_eq!(
                    a.extras.material,
                    Some(pin_core::Material::Wood),
                    "{name}: floor physics material"
                );
                continue;
            }
            assert_eq!(
                a.material, p.material,
                "{name}: {} material changed",
                a.name
            );
            assert_ne!(
                a.material,
                Some(last_index),
                "{name}: {} uses playfield_art",
                a.name
            );
            if is_deck(&a.name) {
                let m = &as_.materials[a.material.expect("deck material")];
                assert!(
                    m.base_color_image.is_none(),
                    "{name}: {} is textured",
                    a.name
                );
            }
        }
        assert_eq!(floors, 1, "{name}: one floor node");
    }
}

/// REQ-VIS-003 (brief 2, "colliders unchanged"): `generate_with_art` has
/// `generate`'s node names, positions, normals, indices, transforms, extras,
/// `table` (splines), `table_toml` and warnings; only the appended art
/// material, the floor's glTF material index (#427 KP-181) and the
/// floor/deck UVs differ.
#[test]
fn req_vis_003_generate_with_art_matches_generate_except_floor_texture() {
    for (name, layout, table) in cases() {
        let plain = generate(&layout, &table).unwrap_or_else(|e| panic!("{name}: {e}"));
        let art = generate_with_art(&layout, &table).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(art.table_toml, plain.table_toml, "{name}: table_toml");
        assert_eq!(art.table, plain.table, "{name}: table (splines and all)");
        assert_eq!(art.warnings, plain.warnings, "{name}: warnings");
        let ps = write_and_load(&plain.glb, &format!("eq_plain_{name}"), None);
        let as_ = write_and_load(&art.glb, &format!("eq_art_{name}"), Some((&layout, &table)));
        let names = |s: &GltfScene| s.meshes.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&as_), names(&ps), "{name}: node names/order");
        let mut colliders = 0;
        for (a, p) in as_.meshes.iter().zip(&ps.meshes) {
            let n = &a.name;
            assert_eq!(a.positions, p.positions, "{name}: {n} positions");
            assert_eq!(a.normals, p.normals, "{name}: {n} normals");
            assert_eq!(a.indices, p.indices, "{name}: {n} indices");
            assert_eq!(a.transform, p.transform, "{name}: {n} transform");
            assert_eq!(a.extras, p.extras, "{name}: {n} extras");
            assert!(p.uvs.is_empty(), "{name}: generate gave {n} UVs");
            colliders += usize::from(p.extras.collider);
        }
        assert!(colliders > 0, "{name}: no colliders compared");
    }
}

/// REQ-VIS-003 (brief 2): `generate` itself is unchanged: no TEXCOORD_0, no
/// images, no textures, so every bundle without the kit still loads.
#[test]
fn req_vis_003_generate_has_no_texture_data_and_loads() {
    for (name, layout, table) in cases() {
        let plain = generate(&layout, &table).unwrap_or_else(|e| panic!("{name}: {e}"));
        let text = glb_json_text(&plain.glb);
        assert!(
            !text.contains("TEXCOORD_0"),
            "{name}: generate has TEXCOORD_0"
        );
        assert!(
            !text.contains("art/playfield.png"),
            "{name}: generate names the art"
        );
        let json = glb_json(&plain.glb);
        for key in ["images", "textures"] {
            assert!(
                json.get(key).is_none_or(|v| v.arr().is_empty()),
                "{name}: generate has {key}"
            );
        }
        let scene = write_and_load(&plain.glb, &format!("plain_{name}"), None);
        assert!(scene.images.is_empty(), "{name}");
        assert!(
            scene.materials.iter().all(|m| m.base_color_image.is_none()),
            "{name}"
        );
    }
}
