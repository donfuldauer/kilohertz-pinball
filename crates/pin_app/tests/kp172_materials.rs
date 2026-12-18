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

// A crease can have two shading normals at one physical point. Weld by
// position, disallow duplicated faces or crossed winding and return only
// singly incident edges. The mating edges to other parts must not move.
type Edge = ([u32; 3], [u32; 3]);
fn boundary(points: &[[f32; 3]], indices: &[u32]) -> std::collections::BTreeSet<Edge> {
    let mut edges = std::collections::BTreeSet::new();
    assert!(indices.len().is_multiple_of(3));
    for tri in indices.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|k| points[tri[k] as usize].map(f32::to_bits));
        for (u, v) in [(a, b), (b, c), (c, a)] {
            assert_ne!(u, v);
            assert!(edges.insert((u, v)), "non-manifold edge");
        }
    }
    edges
        .iter()
        .copied()
        .filter(|&(a, b)| !edges.contains(&(b, a)))
        .collect()
}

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
        // The kit supplies a second, concentric copy of this wireform.
        // The chrome rails must replace exactly one stock steel sleeve.
        let mut sleeves = drawn.clone().filter(|m| m.name == "ramps[0]");
        let sleeve = sleeves.next().unwrap();
        assert!(sleeves.next().is_none());
        assert!(!view.meshes.iter().any(|m| m.name == sleeve.name));
        let mut rails = view.meshes.iter().filter(|m| m.name == "visual:ramp_wire");
        let wire = rails.next().unwrap();
        assert!(rails.next().is_none());
        assert_eq!(wire.indices, sleeve.indices);
        assert_eq!(wire.positions.len(), sleeve.positions.len());
        assert_eq!(wire.normals.len(), wire.positions.len());
        let radius = wire.positions[0]
            .iter()
            .zip(sleeve.positions[0])
            .map(|(v, u)| (v - u).powi(2))
            .sum::<f32>()
            .sqrt();
        assert!(radius <= 0.000251);
        for (i, p) in wire.positions.iter().enumerate() {
            // Remove the tube radius difference along the surface normal
            // before comparing paths to within one micrometre.
            for (j, &v) in p.iter().enumerate() {
                let expected = v + radius * wire.normals[i][j];
                assert!((expected - sleeve.positions[i][j]).abs() <= 1e-6);
                assert!((wire.normals[i][j] - sleeve.normals[i][j]).abs() < 1e-5);
            }
        }
        let drawn = drawn.filter(|m| m.name != sleeve.name);
        assert!(view.meshes.len() >= drawn.clone().count());
        let mut caps = Vec::new();
        let mut bats = 0;
        let mut rails = 0;
        let mut gates = 0;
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
            if matches!(
                m.name.as_str(),
                "mech:walls[24].flap" | "visual:mech:walls[24]#bracket"
            ) {
                // The orbit gate hangs from a 64 mm pin. A slotted sheet
                // replaces the plain flap and the bearings extend the
                // bracket. Both stay bare steel and keep every original
                // corner. The fit is checked in `dressing::gates`.
                assert!(m.positions.len() > src.positions.len(), "{}", m.name);
                assert!(!m.is_textured() && m.material.metallic == 1., "{}", m.name);
                for want in &src.positions {
                    assert!(
                        m.positions
                            .iter()
                            .any(|got| (0..3).all(|k| (got[k] - want[k]).abs() < 1.0e-5)),
                        "{}: lost {want:?}",
                        m.name
                    );
                }
                assert_eq!(m.normals.len(), m.positions.len());
                assert!(m.indices.iter().all(|&i| (i as usize) < m.positions.len()));
                gates += 1;
                continue;
            }
            if matches!(m.name.as_str(), "visual:walls[5]" | "visual:walls[6]") {
                // Only the pivot ends move, along the same guide, before
                // the rolled edge is formed. Check all four ribbon corners.
                let mut expected = src.positions.clone();
                assert_eq!(expected.len(), 4);
                let [a, b] = [expected[0], expected[1]];
                let cut = if m.name == "visual:walls[5]" {
                    0.0204
                } else {
                    0.017
                };
                let length = (b[0] - a[0]).hypot(b[1] - a[1]);
                for j in [0, 3] {
                    for k in 0..2 {
                        expected[j][k] += cut * (b[k] - a[k]) / length;
                    }
                }
                for p in &mut expected[2..] {
                    p[2] = 0.032;
                }
                for (got, want) in m.positions.iter().zip(expected) {
                    for k in 0..3 {
                        assert!(
                            (got[k] - want[k]).abs() < 1.0e-7,
                            "{}: {got:?} vs {want:?}",
                            m.name
                        );
                    }
                }
                assert!(m.positions.len() > 4);
            } else {
                assert!(m.positions.starts_with(&src.positions), "{}", m.name);
            }
            if m.name.starts_with("visual:flipper:") {
                // The tyre joins the same two edges. On the bat and
                // pivot, only the upper fan's rim points are redirected
                // to the inner edge of the new moulding. No overdraw.
                let tyre = m.name.ends_with("#rubber");
                let shaft = m.name.ends_with("#shaft");
                let n = src.positions.len()
                    / if tyre {
                        4
                    } else if shaft {
                        5
                    } else {
                        10
                    };
                let extra = if shaft { 10 * n } else { 14 * n };
                assert_eq!(m.positions.len(), src.positions.len() + extra);
                assert_eq!(m.indices.len(), src.indices.len() + 3 * extra);
                if !tyre {
                    let cap = if shaft { 4 * n } else { 8 * n };
                    for (&old, &new) in src.indices.iter().zip(&m.indices) {
                        let i = old as usize;
                        let want = if (cap..cap + n).contains(&i) {
                            m.positions.len() - n + i - cap
                        } else {
                            i
                        };
                        assert_eq!(new as usize, want);
                    }
                }
                assert_eq!(
                    boundary(&src.positions, &src.indices),
                    boundary(&m.positions, &m.indices)
                );
            } else {
                assert!(m.indices.starts_with(&src.indices));
                if m.positions.len() > src.positions.len() {
                    assert!(m.is_textured(), "{}", m.name);
                    if m.name.starts_with("visual:posts[") && m.name.ends_with(']') {
                        // The 12-sided washer shares the rubber barrel's
                        // draw. The rubber must remain a dielectric.
                        assert_eq!(m.material.metallic, 0.);
                        assert_eq!(m.positions.len() - src.positions.len(), 24);
                        assert_eq!(m.indices.len() - src.indices.len(), 72);
                        for p in &m.positions[src.positions.len()..] {
                            assert!((0.00012..=0.00045).contains(&p[2]));
                        }
                    } else {
                        assert!(m.material.metallic >= 0.7, "{}", m.name);
                        rails += usize::from(m.name.starts_with("visual:walls["));
                    }
                }
            }
            if m.positions.len() > src.positions.len() {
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
        assert_eq!(gates, 2);
        let image = &view.images[caps[0]];
        assert!(
            image
                .rgba8
                .chunks_exact(4)
                .any(|px| px == [255, 107, 53, 255])
        );
    })
}
