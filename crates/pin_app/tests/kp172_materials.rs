//! Material overrides are local to the validated bundle (REQ-BUILD-004,
//! REQ-VIS-004). Exercise the load boundary, including a malformed entry.
mod support;

use pin_app::orchestrator::{TableVisuals, validate_table};
use pin_render::pbr::MaterialKind;
use std::fs;
use support::{build_greybox_bundle, on_big_stack, scratch};

#[test]
fn overrides_replace_exported_finish_only_in_their_own_table() {
    on_big_stack(|| {
        let dir = scratch("kp172");
        build_greybox_bundle(&dir);
        let path = dir.join("table.toml");
        let source = fs::read_to_string(&path).unwrap();
        let original = validate_table(&dir).unwrap();
        let before = TableVisuals::of(&original);
        let index = original
            .scene
            .meshes
            .iter()
            .filter(|mesh| !mesh.positions.is_empty() && mesh.indices.len() >= 3)
            .position(|mesh| {
                mesh.material
                    .is_some_and(|i| original.scene.materials[i].name == "acrylic")
            })
            .expect("acrylic deck");
        assert!(before.meshes[index].transparent);
        let entry = |roughness: &str| {
            format!(
                "{source}\n[[materials]]\nid='acrylic'\nbase_color='#00ff00'\nphysical='rubber'\nroughness={roughness}\n"
            )
        };
        fs::write(&path, entry("0.85")).unwrap();
        let after = TableVisuals::of(&validate_table(&dir).unwrap());
        let deck = &after.meshes[index];
        assert_eq!(deck.name, before.meshes[index].name);
        assert!(!deck.transparent);
        assert_eq!(deck.material.roughness, 0.85);
        assert_eq!(deck.material.base_color, [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(
            deck.material.specular,
            MaterialKind::Rubber.params().specular
        );
        assert_eq!(deck.material.clearcoat, 0.0);
        assert_eq!(
            TableVisuals::of(&original).meshes[index],
            before.meshes[index]
        );
        for bad in ["nan", "-0.5", "1.01"] {
            fs::write(&path, entry(bad)).unwrap();
            assert!(validate_table(&dir).is_err(), "accepted {bad}");
        }
    });
}

mod apex_support;

#[test]
fn themed_hardware_reuses_prints_while_retaining_original_surfaces() {
    on_big_stack(|| {
        let table = validate_table(apex_support::apex_bundle()).unwrap();
        let view = TableVisuals::of(&table);
        let drawn = table
            .scene
            .meshes
            .iter()
            .filter(|mesh| !mesh.positions.is_empty() && mesh.indices.len() >= 3);
        assert!(view.meshes.len() >= drawn.clone().count());
        let mut caps = Vec::new();
        let mut bats = 0;
        let mut rails = 0;
        for (src, m) in drawn.zip(&view.meshes) {
            assert_eq!(m.name, src.name);
            if src.name == "floor" {
                // The generated floor is re-triangulated around the 14 mm
                // lock VUK. Only this opening may interrupt the print.
                let [w, h, _] = src.positions[2];
                assert_eq!(m.uvs.len(), m.positions.len());
                for (p, uv) in m.positions.iter().zip(&m.uvs) {
                    assert_eq!(p[2], 0.);
                    assert_eq!(*uv, [p[0] / w, 1. - p[1] / h]);
                }
                let mut area = 0.0f64;
                for tri in m.indices.chunks_exact(3) {
                    let [a, b, c] =
                        [tri[0], tri[1], tri[2]].map(|i| m.positions[i as usize].map(f64::from));
                    let cross = |p: [f64; 3], q: [f64; 3], r: [f64; 3]| {
                        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
                    };
                    let centre = [0.257, 0.600, 0.0];
                    assert!(
                        cross(a, b, centre) < 0.
                            || cross(b, c, centre) < 0.
                            || cross(c, a, centre) < 0.
                    );
                    area += cross(a, b, c) * 0.5;
                }
                let missing = f64::from(w) * f64::from(h) - area;
                assert!(
                    (missing - std::f64::consts::PI * 0.014f64.powi(2)).abs() < 0.00002,
                    "{missing}"
                );
                continue;
            }
            assert!(m.positions.starts_with(&src.positions));
            assert!(m.indices.starts_with(&src.indices));
            if m.positions.len() > src.positions.len() {
                rails += 1;
                assert!(m.is_textured() && m.material.metallic >= 0.7);
                assert_eq!(m.normals.len(), m.positions.len());
                assert!(m.indices.iter().all(|&i| (i as usize) < m.positions.len()));
                for normal in &m.normals[src.positions.len()..] {
                    let length = normal.iter().map(|v| v * v).sum::<f32>();
                    assert!((length - 1.0).abs() < 0.001);
                }
            }
            if m.name.starts_with("visual:mech:bumper") && m.name.ends_with("#cap") {
                caps.push(m.base_color_image.unwrap());
            } else if m.name.starts_with("visual:flipper:") && !m.name.contains('#') {
                bats += 1;
            } else {
                continue;
            }
            assert!(m.is_textured());
            assert!(m.uvs.iter().flatten().all(|v| (0.0..=1.0).contains(v)));
            assert!(m.material.clearcoat > 0.0);
        }
        assert!(caps.len() >= 2 && caps.iter().all(|c| *c == caps[0]));
        assert!(bats >= 2);
        assert!(rails >= 3);
        let image = &view.images[caps[0]];
        assert!(
            image
                .rgba8
                .chunks_exact(4)
                .any(|px| px == [255, 107, 53, 255])
        );
    })
}
