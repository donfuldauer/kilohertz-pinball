//! Cabinet room. All coordinates are metres and fixed in the room frame.
//! Group the joinery by finish so it costs one draw per material.

use super::*;

/// Append a cuboid with hard corners and outward winding.
fn block(mesh: &mut MeshGeometry, center: [f32; 3], size: [f32; 3]) {
    for axis in 0..3 {
        for sign in [-1., 1.] {
            let base = mesh.positions.len() as u32;
            let mut normal = [0.; 3];
            normal[axis] = sign;
            let u = (axis + 1) % 3;
            let v = (axis + 2) % 3;
            for (a, b) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
                let mut p = center;
                p[axis] += sign * size[axis] * 0.5;
                p[u] += a * sign * size[u] * 0.5;
                p[v] += b * size[v] * 0.5;
                mesh.positions.push(p);
                mesh.normals.push(normal);
            }
            mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
        }
    }
}

/// A piped cushion channel. Project a four-by-four grid on each face
/// onto the rounded box formed by sweeping a 19 mm sphere over its core.
fn cushion(mesh: &mut MeshGeometry, center: [f32; 3], size: [f32; 3]) {
    const EDGE: f32 = 0.019;
    let half = size.map(|n| n * 0.5);
    let inner = half.map(|r| r - EDGE);
    for axis in 0..3 {
        let u = (axis + 1) % 3;
        let v = (axis + 2) % 3;
        let corners = |i: usize| [-half[i], -inner[i], inner[i], half[i]];
        for sign in [-1.0, 1.0] {
            let first = mesh.positions.len() as u32;
            for b in corners(v) {
                for a in corners(u) {
                    let mut p = [0.; 3];
                    p[axis] = sign * half[axis];
                    p[u] = a * sign;
                    p[v] = b;
                    let core: [f32; 3] = std::array::from_fn(|i| p[i].clamp(-inner[i], inner[i]));
                    let d: [f32; 3] = std::array::from_fn(|i| p[i] - core[i]);
                    let norm = d.iter().map(|x| x * x).sum::<f32>().sqrt();
                    let normal = d.map(|x| x / norm);
                    mesh.positions.push(std::array::from_fn(|i| {
                        center[i] + core[i] + EDGE * normal[i]
                    }));
                    mesh.normals.push(normal);
                }
            }
            for j in 0..3 {
                for i in 0..3 {
                    let at = first + j * 4 + i;
                    mesh.indices.extend([0, 1, 5, 0, 5, 4].map(|k| at + k));
                }
            }
        }
    }
}

#[derive(Default)]
struct Joinery {
    walnut: MeshGeometry,
    dark: MeshGeometry,
    leather: MeshGeometry,
    brass: MeshGeometry,
    amber: MeshGeometry,
    cyan: MeshGeometry,
    lamps: Vec<PointLight>,
}

fn fixtures(cx: f32, wall: f32) -> Joinery {
    let mut room = Joinery::default();
    let width = ROOM_FLOOR_SIZE_M;
    // Stepped skirting with a shadow gap and fine metal edging.
    block(
        &mut room.dark,
        [cx, wall - 0.043, 0.076],
        [width, 0.084, 0.15],
    );
    block(
        &mut room.walnut,
        [cx, wall - 0.033, 0.225],
        [width, 0.064, 0.137],
    );
    for z in [0.148, 0.30, 1.62] {
        block(
            &mut room.brass,
            [cx, wall - 0.053, z],
            [width, 0.098, 0.009],
        );
    }
    for side in [-1., 1.] {
        let x = cx + side * 1.58;
        // Pair of ribbed brass sconces on dark walnut pilasters. The
        // lower bulb spills across the baseboard onto the floor.
        block(
            &mut room.walnut,
            [x, wall - 0.088, 1.68],
            [0.38, 0.15, 3.35],
        );
        for dx in [-0.17, -0.139, 0.139, 0.17] {
            block(
                &mut room.brass,
                [x + dx, wall - 0.17, 1.674],
                [0.008, 0.016, 3.34],
            );
        }
        block(&mut room.dark, [x, wall - 0.194, 0.83], [0.18, 0.06, 1.33]);
        let (glass, color) = if side < 0. {
            (&mut room.amber, [1., 0.37, 0.095])
        } else {
            (&mut room.cyan, [0.065, 0.53, 1.])
        };
        block(glass, [x, wall - 0.255, 0.83], [0.065, 0.062, 1.1]);
        for z in [0.252, 0.303, 1.35, 1.407] {
            block(&mut room.brass, [x, wall - 0.255, z], [0.095, 0.105, 0.023]);
        }
        // Sample the length of the diffuser. The bottom extends into
        // the skirting via a dim recessed foot light.
        for (z, power) in [
            (0.115, 0.08),
            (0.285, 0.19),
            (0.47, 0.27),
            (0.70, 0.31),
            (0.98, 0.31),
            (1.27, 0.28),
        ] {
            room.lamps
                .push(PointLight::new([x, wall - 0.31, z], color, power, 1.9));
        }
        // Alternating recessed acoustic battens behind the lamp.
        for i in 0..16 {
            let dx = 0.27 + i as f32 * 0.064;
            block(
                &mut room.dark,
                [x + side * dx, wall - 0.039, 0.958],
                [0.039, 0.074, 1.292],
            );
        }
        // A low upholstered banquette follows the side aisle. The end
        // and foot rail enter wider views without blocking the machine.
        let x = cx + side * 2.48;
        block(&mut room.dark, [x, wall - 1.60, 0.196], [0.65, 2.80, 0.39]);
        block(
            &mut room.walnut,
            [x, wall - 1.60, 0.36],
            [0.68, 2.83, 0.115],
        );
        block(
            &mut room.brass,
            [x - side * 0.35, wall - 1.60, 0.332],
            [0.019, 2.81, 0.018],
        );
        for i in 0..4 {
            let y = wall - 0.55 - i as f32 * 0.70;
            cushion(&mut room.leather, [x, y, 0.47], [0.66, 0.693, 0.10]);
            for k in 0..5 {
                cushion(
                    &mut room.leather,
                    [x + side * 0.25, y + (k as f32 - 2.) * 0.139, 0.714],
                    [0.14, 0.138, 0.38],
                );
            }
            block(
                &mut room.brass,
                [x - side * 0.33, y, 0.45],
                [0.004, 0.648, 0.004],
            );
        }
    }
    room
}

/// Dark housing and frosted lens of each recessed rail light. The
/// diffuser faces the point source and receives its live colour, so
/// cutting GI extinguishes both the pool and the lens.
pub(super) fn rail_fixtures(
    pbr: &mut PbrRenderer,
    draws: &mut Vec<DrawItem>,
    lamps: &mut LampLighting,
    plan: ([f32; 2], [f32; 2]),
    model: Mat4,
) -> Result<(), GpuError> {
    let mut housings = MeshGeometry::default();
    let mut lenses = MeshGeometry::default();
    lamps.fit_rails(plan, &model, |[x, y, z], inward| {
        block(
            &mut housings,
            [x - inward * 0.010, y, z],
            [0.009, 0.042, 0.015],
        );
        for side in [-1., 1.] {
            block(
                &mut housings,
                [x - inward * 0.007, y + side * 0.019, z],
                [0.010, 0.004, 0.015],
            );
        }
        block(
            &mut lenses,
            [x - inward * 0.005, y, z],
            [0.006, 0.033, 0.012],
        );
    });
    if housings.positions.is_empty() {
        return Ok(());
    }
    for (mesh, base_color, metallic) in [
        (housings, [0.058, 0.066, 0.092, 1.], 0.76),
        (lenses, [0.58, 0.64, 0.72, 1.], 0.0),
    ] {
        draws.push(DrawItem {
            mesh: pbr.upload_mesh(&mesh)?,
            model,
            material: MaterialParams {
                base_color,
                metallic,
                roughness: 0.28,
                ..room_material()
            },
            emission: 0.,
            transparent: false,
            double_sided: false,
        });
    }
    Ok(())
}

pub(super) fn furnish(
    pbr: &mut PbrRenderer,
    wall: &MeshGeometry,
    draws: &mut Vec<DrawItem>,
    lights: &mut Vec<PointLight>,
) -> Result<(), GpuError> {
    let cx = (wall.positions[0][0] + wall.positions[1][0]) * 0.5;
    let f = fixtures(cx, wall.positions[0][1]);
    lights.extend(f.lamps);
    for (mesh, base_color, roughness, metallic, emissive) in [
        (f.walnut, [0.095, 0.038, 0.025, 1.], 0.48, 0., [0.; 3]),
        (f.leather, [0.027, 0.047, 0.082, 1.], 0.43, 0., [0.; 3]),
        (f.dark, [0.019, 0.024, 0.042, 1.], 0.65, 0., [0.; 3]),
        (f.brass, [0.52, 0.3, 0.12, 1.], 0.36, 0.82, [0.; 3]),
        (
            f.amber,
            [0.15, 0.04, 0.02, 1.],
            0.5,
            0.,
            [1.25, 0.46, 0.115],
        ),
        (
            f.cyan,
            [0.014, 0.045, 0.14, 1.],
            0.5,
            0.,
            [0.06, 0.49, 0.91],
        ),
    ] {
        draws.push(DrawItem {
            mesh: pbr.upload_mesh(&mesh)?,
            model: IDENTITY,
            material: MaterialParams {
                base_color,
                roughness,
                metallic,
                emissive,
                ..room_material()
            },
            emission: 0.,
            transparent: false,
            double_sided: false,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn req_view_004_fixtures_are_clear_and_lamp_pools_are_local() {
        let f = fixtures(0., 2.);
        let again = fixtures(0., 2.);
        assert_eq!(f.dark, again.dark);
        for mesh in [&f.dark, &f.leather, &f.brass, &f.walnut, &f.cyan, &f.amber] {
            assert!(
                mesh.positions
                    .iter()
                    .all(|p| p[2] >= 0. && p[1] <= 2. && (p[0].abs() > 1. || p[1] > 1.8))
            );
            assert!(
                mesh.indices
                    .iter()
                    .all(|&i| (i as usize) < mesh.positions.len())
            );
        }
        assert_eq!(f.lamps.len(), 12);
        for p in f.lamps {
            assert!(p.position[0].hypot(p.position[1]) > p.range);
        }
    }
}
