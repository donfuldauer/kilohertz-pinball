//! Procedural motor hardware, bound to the same rigid body snapshots as
//! the colliders. All measurements below are in the manifest's mm.
use super::{AMBER, BLACK, IVORY, Kit, LENS, PAINT, STEEL, VisualMesh};
use crate::orchestrator::view::mechs::{PartBinding, PartMotion, SlotMotion, TableParts};
use pin_core::schema::motors::{Disc, IndexedTarget, MotorManifest};
use std::f32::consts::TAU;

pub(in super::super) fn attach(
    motors: &MotorManifest,
    first: usize,
    parts: &mut TableParts,
    meshes: &mut Vec<VisualMesh>,
) {
    let discs = motors.discs.iter().map(|d| (&d.id, plate(d)));
    let targets = motors.indexed_targets.iter().map(|t| (&t.id, bank(t)));
    for (index, (name, kit)) in discs.chain(targets).enumerate() {
        for (finish, mut mesh) in kit.parts.into_iter().enumerate() {
            if mesh.indices.is_empty() {
                continue;
            }
            mesh.name = format!("motor:{name}#{finish}");
            parts.bindings.push(PartBinding {
                mesh: meshes.len(),
                motion: PartMotion::Mech {
                    slot: first + index,
                    motion: SlotMotion::Hinge,
                },
            });
            meshes.push(mesh);
        }
    }
}

fn plate(d: &Disc) -> Kit {
    let mut kit = Kit::new([0.025, 0.27, 0.42]);
    let [x, y, z] = d.position;
    let r = d.radius;
    kit.prism::<64>(STEEL, r, [x, y, z - 2.], [x, y, z + 0.12]);
    kit.prism::<64>(BLACK, r * 0.95, [x, y, z + 0.12], [x, y, z + 0.18]);
    let point = |f: f32, a: f32| [x + r * f * a.cos(), y + r * f * a.sin(), z + 0.29];
    // A single brass sector indexes the rotation even at half turns.
    for i in 0..12 {
        let a = TAU * i as f32 / 12.;
        let ink = match i {
            0 => AMBER,
            1 | 4 | 7 | 10 => IVORY,
            _ => PAINT,
        };
        kit.face(
            ink,
            &[
                point(0.25, a),
                point(0.89, a + 0.35),
                point(0.89, a + 0.66),
                point(0.25, a + 0.22),
            ],
        );
    }
    kit.prism::<24>(STEEL, r * 0.19, [x, y, z + 0.18], [x, y, z + 0.3]);
    kit
}

fn bank(t: &IndexedTarget) -> Kit {
    let mut kit = Kit::new([0.68, 0.038, 0.016]);
    let [x, y, z] = t.position;
    let (w, h) = (t.width, t.height);
    kit.block(STEEL, [x, y, z], [w, w, h]);
    for (i, color) in [PAINT, LENS, AMBER, IVORY].into_iter().enumerate() {
        // Face 0 points toward +X before applying the snapshot's absolute
        // orientation. The following detents bring -Y, -X and +Y into play.
        let angle = -(i as f32) * TAU / 4.;
        let (s, c) = angle.sin_cos();
        let panel =
            |kit: &mut Kit, finish, offset: f32, lo: f32, hi: f32, top: f32, bottom: f32| {
                let point = |t: f32, v: f32| {
                    [
                        x + c * offset - s * w * t,
                        y + s * offset + c * w * t,
                        z + v * h,
                    ]
                };
                kit.face(
                    finish,
                    &[
                        point(lo, bottom),
                        point(hi, bottom),
                        point(hi, top),
                        point(lo, top),
                    ],
                );
            };
        panel(&mut kit, BLACK, w * 0.5 + 0.08, -0.45, 0.45, 0.95, 0.05);
        panel(&mut kit, color, w * 0.5 + 0.15, -0.39, 0.39, 0.88, 0.12);
        // Matching count on the live face and its top edge, legible from
        // the player side as well as the near-orthogonal cabinet camera.
        for j in 0..=i {
            let u = (j as f32 - i as f32 * 0.5) * 0.165;
            panel(
                &mut kit,
                BLACK,
                w * 0.5 + 0.22,
                u - 0.05,
                u + 0.05,
                0.73,
                0.27,
            );
            let px = x + w * (0.37 * c - s * u);
            let py = y + w * (0.37 * s + c * u);
            kit.prism::<8>(color, w * 0.064, [px, py, z + h], [px, py, z + h + 0.15]);
        }
    }
    kit.prism::<24>(BLACK, w * 0.21, [x, y, z + h], [x, y, z + h + 0.12]);
    kit.prism::<8>(STEEL, w * 0.11, [x, y, z + h + 0.12], [x, y, z + h + 0.3]);
    kit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::view::mechs::{slot_pose, transform};
    use pin_core::snapshot::MeshTransform;

    #[test]
    fn plate_and_bank_share_the_published_pivots_and_detent_order() {
        let position = [163., 425., 0.];
        let manifest = MotorManifest {
            schema_version: 1,
            discs: vec![Disc {
                id: "wheel".into(),
                coil: "spin".into(),
                position,
                layer: 0,
                radius: 46.,
                rpm: 112.,
                spin_up_ms: 300,
            }],
            indexed_targets: vec![IndexedTarget {
                id: "bank".into(),
                coil: "turn".into(),
                position,
                layer: 0,
                width: 56.,
                height: 43.,
                angle_deg: 0.,
                step_ms: 250,
                switches: ["a", "b", "c", "d"].map(String::from),
            }],
        };
        let mut meshes = Vec::new();
        let mut parts = TableParts::default();
        attach(&manifest, 2, &mut parts, &mut meshes);
        let mut slots = [MeshTransform::default(); 4];
        let v = std::f32::consts::FRAC_1_SQRT_2;
        slots[3].position_m = [0.163, 0.425, 0.];
        slots[3].orientation = [0., 0., v, v];
        let face = meshes
            .iter()
            .position(|m| m.name == "motor:bank#4")
            .unwrap();
        assert_eq!(parts.bindings[face].motion.slot(), Some(3));
        assert_eq!(parts.bindings[0].motion.slot(), Some(2));
        let pose = slot_pose(SlotMotion::Hinge, 3, &slots);
        let p = transform(&pose, meshes[face].positions[0]);
        assert!((p[0] - 0.19115).abs() < 1e-5);
        assert!((p[1] - 0.425).abs() < 0.028);
        let zmax = meshes
            .iter()
            .filter(|m| m.name.starts_with("motor:wheel"))
            .flat_map(|m| &m.positions)
            .map(|p| p[2])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!((zmax - 0.0003).abs() < 1e-8);
    }
}
