//! Rolled sheet and hinge pins for the overhead gates. The original
//! collider still defines the striking face. The hanging links move
//! in the same slot, while the pin and its bearings stay on the rails.

use super::{IDENTITY, Kit, Point, STEEL, TableManifest, VisualMesh};
use pin_core::schema::table::MechKind;

pub(super) fn plain(m: &VisualMesh) -> bool {
    m.model == IDENTITY
        && !m.is_textured()
        && !m.transparent
        && m.lamp.is_none()
        && m.uvs.is_empty()
        && m.material.metallic == 1.
}

// Reject other layouts, angled or textured replacements, and older
// bundles hinged at the foot of the flap. Return the moving mesh index.
pub(in super::super) fn hang(table: &TableManifest, meshes: &mut [VisualMesh]) -> Option<usize> {
    let (id, height) = match table.meta.id.as_str() {
        "apex_circuit" => ("walls[24]", 35.),
        "feature_lab" => ("walls[16]", 35.),
        "deep_current" => ("walls[8]", 36.),
        _ => return None,
    };
    let gate = table
        .mechs
        .iter()
        .find(|g| g.id == id && g.kind == MechKind::Gate)?;
    let [x, y, z] = gate.position?;
    let w = gate.length? * 0.5;
    let (s, c) = gate.angle_deg?.to_radians().sin_cos();
    if z != 64. || !(23.0..=35.).contains(&w) {
        return None;
    }
    let at = |offset: f32, h| [x + s * offset, y - c * offset, h];
    let index = |name: String, n| {
        meshes.iter().position(|m| {
            m.name == name && m.indices.len() == n && m.positions.len() <= n && plain(m)
        })
    };
    let flap = index(format!("mech:{id}.flap"), 6)?;
    let bracket = index(format!("visual:mech:{id}#bracket"), 12)?;
    let includes = |i: usize, point: Point| {
        meshes[i]
            .positions
            .iter()
            .any(|p| (0..3).all(|k| (p[k] * 1000. - point[k]).abs() < 0.01))
    };
    for side in [-1., 1.] {
        let end = side * w;
        if !includes(flap, at(end, 0.)) || !includes(flap, at(end, height)) {
            return None;
        }
        for d in [-2., 2.] {
            for u in [end, end + side * 4.] {
                let [a, b, h] = at(u, 0.2);
                if !includes(bracket, [a + c * d, b + s * d, h]) {
                    return None;
                }
            }
        }
    }
    let mut kit = Kit::new([0.; 3]);
    // Punch two slots into the sheet. Keep the contact strip at the
    // centre of the rolling ball on the original plane, even on the
    // raked orbit gate. Neither slot can pass a 27 mm sphere.
    std::mem::swap(&mut kit.parts[STEEL], &mut meshes[flap]);
    kit.parts[STEEL].indices.clear();
    kit.parts[STEEL].positions.clear();
    kit.parts[STEEL].normals.clear();
    for (l, r, lo, hi) in [
        (-w, -w + 4., 0., height),
        (w - 4., w, 0., height),
        (-w + 4., w - 4., 0., 2.),
        (-w + 4., w - 4., 11., 16.),
        (-w + 4., w - 4., height - 3., height),
    ] {
        kit.face(STEEL, &[at(l, lo), at(r, lo), at(r, hi), at(l, hi)]);
    }
    // Roll the exposed hem and rivet the straps to the moving panel.
    kit.rod(STEEL, 0.9, at(-w, 1.), at(w, 1.));
    kit.rod(STEEL, 1.2, at(-w, height), at(w, height));
    for side in [-1., 1.] {
        let arm = side * (w - 5.);
        kit.rod(STEEL, 1.5, at(arm, height - 3.), at(arm, z));
        kit.rod(STEEL, 2.6, at(arm - 2.8, z), at(arm + 2.8, z));
    }
    std::mem::swap(&mut kit.parts[STEEL], &mut meshes[flap]);
    std::mem::swap(&mut kit.parts[STEEL], &mut meshes[bracket]);
    kit.rod(STEEL, 1.4, at(-w - 4., z), at(w + 4., z));
    for side in [-1., 1.] {
        let end = side * w;
        kit.rod(STEEL, 2., at(end, height - 1.), at(end, z));
        kit.rod(STEEL, 3., at(end, z), at(end + side * 3., z));
    }
    std::mem::swap(&mut kit.parts[STEEL], &mut meshes[bracket]);
    Some(flap)
}

#[cfg(test)]
mod tests {
    use super::super::{cross, sub};
    use super::*;
    use pin_core::schema::physics::PhysicsDefaults;
    use pin_tablegen::parts::{BoundCollider, mech_visual};

    #[test]
    fn open_gates_clear_the_rolling_ball_across_the_whole_span() {
        for (name, wall, height) in [
            ("apex_circuit", 24, 35.),
            ("feature_lab", 16, 35.),
            ("generations/deep_current", 8, 36.),
        ] {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tables")
                .join(name);
            let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
            let table = TableManifest::from_toml_str(&read("table.toml")).unwrap();
            let layout = pin_tablegen::layout::parse_layout(&read("layout.toml")).unwrap();
            let gate = table
                .mechs
                .iter()
                .find(|m| m.kind == MechKind::Gate)
                .unwrap();
            assert_eq!(gate.id, format!("walls[{wall}]"));
            let &[[a, b], [u, v]] = layout.walls[wall].points.as_slice() else {
                panic!("{name} gate")
            };
            let vertices = [[a, b, 0.], [u, v, 0.], [u, v, height], [a, b, height]]
                .map(|p| p.map(|x| x * 0.001));
            let bound = BoundCollider {
                name: &gate.id,
                positions: &vertices,
                normals: &[],
                indices: &[0, 1, 2, 0, 2, 3],
            };
            let mut meshes: Vec<_> =
                mech_visual(gate, &PhysicsDefaults::builtin().mechs, &[], &[bound])
                    .unwrap()
                    .into_iter()
                    .map(|part| {
                        let mut m = Kit::new([0.; 3]).parts[STEEL].clone();
                        m.name = part.name;
                        m.positions = part.mesh.positions;
                        m.indices = part.mesh.indices;
                        m.normals = part.mesh.normals;
                        m
                    })
                    .collect();
            let feet = meshes
                .iter()
                .find(|m| m.name.ends_with("#bracket"))
                .unwrap();
            assert_eq!(feet.positions.len(), 8);
            for p in &feet.positions {
                assert!((p[2] * 1000. - 0.2).abs() < 0.001, "{name} {p:?}");
            }
            let mut custom = meshes.clone();
            custom[0].model[3][0] = 0.001;
            assert!(hang(&table, &mut custom).is_none());
            assert_eq!(custom[0].positions, meshes[0].positions);
            let i = hang(&table, &mut meshes).expect("stock gate");
            let [x, y, z] = gate.position.unwrap();
            let (dy, dx) = gate.angle_deg.unwrap().to_radians().sin_cos();
            let (sin, cos) = pin_sim::tick::GATE_OPEN_ANGLE_RAD.sin_cos();
            let flap = &meshes[i];
            // Two apertures separated by the full-width contact band.
            let span = gate.length.unwrap();
            let mut strip = 0.;
            for tri in flap.indices.chunks_exact(3) {
                let pts = [0, 1, 2].map(|j| flap.positions[tri[j] as usize].map(|k| k * 1000.));
                if pts.iter().all(|p| (10.99..=16.01).contains(&p[2])) {
                    let [a, b, c] = pts;
                    let n = cross(sub(b, a), sub(c, a));
                    strip += 0.5 * (n[0] * dx + n[1] * dy).abs();
                }
            }
            assert!((strip - 5. * (span - 8.)).abs() < 0.01, "{name} {strip}");
            for p in &flap.positions {
                let [a, b, h] = p.map(|k| k * 1000.);
                let open = z + (h - z) * cos + ((a - x) * dx + (b - y) * dy) * sin;
                assert!(open > 30., "{name} gate at {open} mm");
            }
        }
    }
}
