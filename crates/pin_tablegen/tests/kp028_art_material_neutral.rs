//! REQ-VIS-003, REQ-CAB-002, SPEC Appendix F.3 (#109 KP-028, revised by
//! #427 KP-181): `generate_with_art` changes how exactly one node looks.
//! The floor references the `playfield_art` material (the last material,
//! white factor, textured, roughness 0.35) while its physics material stays
//! `wood`; every other node, decks included, keeps the glTF material (index,
//! name, base colour factor, metallic, roughness) that `generate` gives it
//! and decks stay untextured. The colliders (names, positions, transforms,
//! extras) are identical, so the replay digests are untouched.

use pin_assets::{GltfScene, Vfs, load_gltf};
use pin_core::schema::TableManifest;
use pin_tablegen::layout::{generate, generate_with_art, parse_layout};
use std::path::{Path, PathBuf};

/// The shipped tables.
const TABLES: [&str; 4] = ["greybox", "apex_circuit", "sky_deck", "feature_lab"];

fn scratch(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("kp028_art_material_neutral")
        .join(format!("{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("art")).unwrap();
    dir
}

/// Loads `glb` with the runtime loader. An art glb references
/// `art/playfield.png`, so a small placeholder image is written beside it
/// (the loader requires it; its content is irrelevant here).
fn load(glb: &[u8], tag: &str) -> GltfScene {
    let dir = scratch(tag);
    std::fs::write(dir.join("playfield.glb"), glb).unwrap();
    let img = pin_assetgen::art::Image::new(4, 4, pin_assetgen::art::ColorType::Rgb);
    std::fs::write(dir.join("art/playfield.png"), img.to_png().unwrap()).unwrap();
    let vfs = Vfs::open(&dir).unwrap();
    let scene = load_gltf(&vfs, "playfield.glb").unwrap_or_else(|e| panic!("{tag}: {e}"));
    let _ = std::fs::remove_dir_all(dir);
    scene
}

/// REQ-VIS-003 / Appendix F.3 (#427 KP-181): for every shipped table, the
/// floor of `generate_with_art` references the art material (last, white,
/// textured, metallic 0, roughness 0.35) and keeps `wood` as its physics
/// material; every other node keeps `generate`'s material index, name, base
/// colour factor, metallic and roughness, and is untextured; collider nodes
/// are identical in name, positions, transform and extras.
#[test]
fn req_vis_003_art_glb_floor_uses_art_other_nodes_and_colliders_unchanged() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables");
    for name in TABLES {
        let dir = root.join(name);
        let layout = parse_layout(&std::fs::read_to_string(dir.join("layout.toml")).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let table =
            TableManifest::from_toml_str(&std::fs::read_to_string(dir.join("table.toml")).unwrap())
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        let plain = generate(&layout, &table).unwrap_or_else(|e| panic!("{name}: {e}"));
        let art = generate_with_art(&layout, &table).unwrap_or_else(|e| panic!("{name}: {e}"));
        let ps = load(&plain.glb, &format!("plain_{name}"));
        let as_ = load(&art.glb, &format!("art_{name}"));

        // The art material is there, last, white and textured; the flat
        // materials before it are `generate`'s.
        assert_eq!(as_.materials.len(), ps.materials.len() + 1, "{name}");
        assert_eq!(
            &as_.materials[..ps.materials.len()],
            &ps.materials[..],
            "{name}"
        );
        let art_index = as_.materials.len() - 1;
        let pa = &as_.materials[art_index];
        assert_eq!(pa.name, "playfield_art", "{name}");
        assert_eq!(pa.base_color, [1.0, 1.0, 1.0, 1.0], "{name}");
        assert_eq!((pa.metallic, pa.roughness), (0.0, 0.35), "{name}");
        assert!(pa.base_color_image.is_some(), "{name}");

        assert_eq!(as_.meshes.len(), ps.meshes.len(), "{name}: node count");
        let mut floors = 0;
        let mut colliders = 0;
        for (a, p) in as_.meshes.iter().zip(&ps.meshes) {
            let n = &a.name;
            assert_eq!(a.name, p.name, "{name}: node order");
            if n == "floor" {
                floors += 1;
                assert_eq!(a.material, Some(art_index), "{name}: floor material");
                let mp = &ps.materials[p.material.expect("plain floor material")];
                assert_eq!(mp.name, "wood", "{name}: plain floor material");
                assert_eq!(
                    a.extras.material,
                    Some(pin_core::Material::Wood),
                    "{name}: floor physics material"
                );
                assert_eq!(a.extras, p.extras, "{name}: floor extras");
                assert_eq!(a.positions, p.positions, "{name}: floor positions");
                assert_eq!(a.transform, p.transform, "{name}: floor transform");
                if p.extras.collider || a.extras.collider {
                    colliders += 1;
                }
                continue;
            }
            assert_eq!(a.material, p.material, "{name}: {n} material index");
            assert_ne!(a.material, Some(art_index), "{name}: {n} uses the art");
            let (ma, mp) = match (a.material, p.material) {
                (Some(i), Some(j)) => (&as_.materials[i], &ps.materials[j]),
                (None, None) => continue,
                _ => panic!("{name}: {n} material presence differs"),
            };
            assert_eq!(
                (&ma.name, ma.base_color, ma.metallic, ma.roughness),
                (&mp.name, mp.base_color, mp.metallic, mp.roughness),
                "{name}: {n} material differs"
            );
            assert!(ma.base_color_image.is_none(), "{name}: {n} is textured");
            if p.extras.collider || a.extras.collider {
                colliders += 1;
                assert_eq!(a.positions, p.positions, "{name}: {n} positions");
                assert_eq!(a.transform, p.transform, "{name}: {n} transform");
                assert_eq!(a.extras, p.extras, "{name}: {n} extras");
            }
        }
        assert_eq!(floors, 1, "{name}: one floor node");
        assert!(colliders > 0, "{name}: no colliders compared");
    }
}
