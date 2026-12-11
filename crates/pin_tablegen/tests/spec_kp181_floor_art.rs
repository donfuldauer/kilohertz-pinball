//! KP-181 (#427): the playfield floor uses the `playfield_art` material.
//! REQ-VIS-003 (SPEC §7, D32, Appendix F.3). Black-box structural tests.

mod spec_kp181_support;

use pin_assets::GltfScene;
use pin_core::Material;
use pin_core::fmath::{max_f32, min_f32};
use spec_kp181_support::*;

/// (name, layout, table) of every source under test.
fn sources() -> Vec<(String, String, String)> {
    let mut v: Vec<_> = SHIPPED
        .iter()
        .map(|n| {
            let (l, t) = shipped_sources(n);
            (n.to_string(), l, t)
        })
        .collect();
    let (l, t) = synth_sources();
    v.push(("synthetic".to_string(), l, t));
    v
}

fn load_pair(tag: &str, layout: &str, table: &str) -> (GltfScene, GltfScene, Vec<u8>, Vec<u8>) {
    let (plain, art) = glbs(layout, table);
    let s = Scratch::new(tag);
    s.write_png();
    let sp = s.load(&plain).expect("plain glb loads");
    let sa = s.load(&art).expect("art glb loads");
    (sp, sa, plain, art)
}

fn art_index(scene: &GltfScene) -> usize {
    scene
        .materials
        .iter()
        .position(|m| m.name == "playfield_art")
        .expect("playfield_art material exists")
}

#[test]
fn req_vis_003_floor_uses_playfield_art_on_every_shipped_table() {
    for (name, l, t) in sources() {
        let (_, sa, _, _) = load_pair(&format!("c1_{name}"), &l, &t);
        let i = art_index(&sa);
        assert_eq!(i, sa.materials.len() - 1, "{name}: art material is last");
        let floor = sa.meshes.iter().find(|m| m.name == "floor").expect("floor");
        assert_eq!(floor.material, Some(i), "{name}: floor material");
        let m = &sa.materials[i];
        assert_eq!(m.base_color, [1.0, 1.0, 1.0, 1.0], "{name}");
        assert_eq!(m.metallic, 0.0, "{name}");
        assert_eq!(m.roughness, 0.35, "{name}");
        let k = m.base_color_image.expect("art material is textured");
        assert_eq!(sa.images[k].width, ART_W, "{name}");
        assert_eq!(sa.images[k].height, ART_H, "{name}");
    }
}

#[test]
fn req_vis_003_only_the_floor_references_art_and_rest_is_unchanged() {
    for (name, l, t) in sources() {
        let (sp, sa, _, _) = load_pair(&format!("c2_{name}"), &l, &t);
        let i = art_index(&sa);
        let users: Vec<&str> = sa
            .meshes
            .iter()
            .filter(|m| m.material == Some(i))
            .map(|m| m.name.as_str())
            .collect();
        assert_eq!(users, vec!["floor"], "{name}: art material users");
        assert_eq!(sp.meshes.len(), sa.meshes.len(), "{name}: mesh count");
        for m in sa.meshes.iter().filter(|m| m.name != "floor") {
            let p = sp
                .meshes
                .iter()
                .find(|p| p.name == m.name)
                .unwrap_or_else(|| panic!("{name}: mesh {} missing in no-art glb", m.name));
            assert_eq!(m.material, p.material, "{name}: material of {}", m.name);
            if let Some(mi) = m.material {
                assert!(
                    sa.materials[mi].base_color_image.is_none(),
                    "{name}: {} must not be textured",
                    m.name
                );
            }
        }
        assert_eq!(sa.materials.len(), sp.materials.len() + 1, "{name}");
        for (a, p) in sa.materials[..i].iter().zip(sp.materials.iter()) {
            assert_eq!(a.name, p.name, "{name}");
            assert_eq!(a.base_color, p.base_color, "{name}: {}", a.name);
            assert_eq!(a.metallic, p.metallic, "{name}: {}", a.name);
            assert_eq!(a.roughness, p.roughness, "{name}: {}", a.name);
            assert_eq!(a.base_color_image, p.base_color_image, "{name}: {}", a.name);
        }
    }
}

#[test]
fn req_vis_003_floor_is_physics_neutral_wood_collider() {
    for (name, l, t) in sources() {
        let (sp, sa, _, _) = load_pair(&format!("c3_{name}"), &l, &t);
        let floor = sa.meshes.iter().find(|m| m.name == "floor").unwrap();
        assert!(floor.extras.collider, "{name}: floor collider");
        assert_eq!(floor.extras.material, Some(Material::Wood), "{name}");
        let pc: Vec<_> = sp.meshes.iter().filter(|m| m.extras.collider).collect();
        let ac: Vec<_> = sa.meshes.iter().filter(|m| m.extras.collider).collect();
        assert_eq!(pc.len(), ac.len(), "{name}: collider count");
        for (p, a) in pc.iter().zip(ac.iter()) {
            assert_eq!(p.name, a.name, "{name}");
            assert_eq!(p.positions, a.positions, "{name}: {}", p.name);
            assert_eq!(
                format!("{:?}", p.transform),
                format!("{:?}", a.transform),
                "{name}: {}",
                p.name
            );
            assert_eq!(
                format!("{:?}", p.extras),
                format!("{:?}", a.extras),
                "{name}: {}",
                p.name
            );
        }
    }
}

#[test]
fn req_vis_003_floor_and_deck_uvs_are_planar() {
    for (name, l, t) in sources() {
        let (_, sa, _, _) = load_pair(&format!("c4_{name}"), &l, &t);
        let floor = sa.meshes.iter().find(|m| m.name == "floor").unwrap();
        assert_eq!(floor.uvs.len(), floor.positions.len(), "{name}: floor uvs");
        let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for p in &floor.positions {
            x0 = min_f32(x0, p[0]);
            x1 = max_f32(x1, p[0]);
            y0 = min_f32(y0, p[1]);
            y1 = max_f32(y1, p[1]);
        }
        assert!(x0.abs() < 1e-5 && y0.abs() < 1e-5, "{name}: floor origin");
        let (w, len) = (x1, y1);
        if name == "synthetic" {
            assert!(
                (w - 0.4).abs() < 1e-5 && (len - 0.9).abs() < 1e-5,
                "synthetic size"
            );
        }
        for (p, uv) in floor.positions.iter().zip(floor.uvs.iter()) {
            assert!((uv[0] - p[0] / w).abs() < 1e-5, "{name}: u");
            assert!((uv[1] - (1.0 - p[1] / len)).abs() < 1e-5, "{name}: v");
        }
        for m in &sa.meshes {
            if m.name.starts_with("deck") {
                assert_eq!(m.uvs.len(), m.positions.len(), "{name}: {} uvs", m.name);
            } else if m.name != "floor" {
                assert!(m.uvs.is_empty(), "{name}: {} must have no uvs", m.name);
            }
        }
    }
}

#[test]
fn req_vis_003_no_art_glb_is_unchanged_and_art_glb_is_deterministic() {
    for (name, l, t) in sources() {
        let (sp, _, _, _) = load_pair(&format!("c5_{name}"), &l, &t);
        let floor = sp.meshes.iter().find(|m| m.name == "floor").unwrap();
        let fm = floor.material.expect("floor has a material");
        assert_eq!(sp.materials[fm].name, "wood", "{name}");
        assert!(
            sp.materials.iter().all(|m| m.name != "playfield_art"),
            "{name}: no art material without art"
        );
        assert!(sp.meshes.iter().all(|m| m.uvs.is_empty()), "{name}: no uvs");
        let (_, a1) = glbs(&l, &t);
        let (_, a2) = glbs(&l, &t);
        assert_eq!(a1, a2, "{name}: art glb deterministic");
    }
}

#[test]
fn req_vis_003_glb_json_material_indices_are_valid() {
    for (name, l, t) in sources() {
        let (_, sa, _, art) = load_pair(&format!("c6_{name}"), &l, &t);
        let json = json_chunk(&art);
        assert!(
            json.contains("playfield_art"),
            "{name}: json names the material"
        );
        let idx = material_indices(&json);
        assert!(!idx.is_empty(), "{name}: primitives carry material indices");
        for i in &idx {
            assert!(
                *i < sa.materials.len(),
                "{name}: material index {i} out of range"
            );
        }
        let floor = sa.meshes.iter().find(|m| m.name == "floor").unwrap();
        assert_eq!(floor.material, Some(art_index(&sa)), "{name}");
    }
}

#[test]
fn req_vis_003_random_and_mutated_glb_never_panic() {
    let (l, t) = shipped_sources("greybox");
    let (_, art) = glbs(&l, &t);
    let s = Scratch::new("c7");
    s.write_png();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..200 {
        let n = (rng.next() % 512) as usize;
        let bytes: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        let _ = s.load(&bytes);
    }
    for i in 0..100u64 {
        let cut = (rng.next() as usize) % art.len();
        let _ = s.load(&art[..cut]);
        let mut m = art.clone();
        let pos = ((i * 7919 + rng.next()) as usize) % m.len();
        m[pos] ^= (rng.next() as u8) | 1;
        let _ = s.load(&m);
    }
    // Header-region flips explicitly.
    for pos in 0..40.min(art.len()) {
        let mut m = art.clone();
        m[pos] ^= 0xFF;
        let _ = s.load(&m);
    }
}
