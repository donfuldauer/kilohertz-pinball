//! Cabinet room. All coordinates are metres and fixed in the room frame.
//! Group the joinery by finish so it costs one draw per material.

use super::*;
mod surface;
pub(super) use surface::finish;
const BENCH: f32 = 2.48;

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
                    if axis == 2
                        && sign > 0.
                        && i == 1
                        && j == 1
                        && size[0] > 0.60
                        && size[1] > 0.60
                    {
                        tuft(mesh, [center[0], center[1], center[2] + half[2]], inner);
                        continue;
                    }
                    let at = first + j * 4 + i;
                    mesh.indices.extend([0, 1, 5, 0, 5, 4].map(|k| at + k));
                }
            }
        }
    }
}

// Four pulled dimples. Profile and normals flatten at the stitched rim.
fn tuft(mesh: &mut MeshGeometry, c: [f32; 3], half: [f32; 3]) {
    let first = mesh.positions.len() as u32;
    let profile = [
        -1., -0.64, -0.55, -0.50, -0.45, -0.33, 0., 0.33, 0.45, 0.50, 0.55, 0.64, 1.,
    ];
    for (j, &v) in profile.iter().enumerate() {
        for (i, &u) in profile.iter().enumerate() {
            let x = (u - 0.5 * f32::signum(u)) * half[0];
            let y = (v - 0.5 * f32::signum(v)) * half[1];
            let scale = 1. / (1. + (x * x + y * y) / 0.00044);
            let z = if i == 0 || i == 12 || j == 0 || j == 12 {
                0.
            } else {
                0.017 * scale
            };
            mesh.positions
                .push([c[0] + u * half[0], c[1] + v * half[1], c[2] - z]);
            let slope = -2. * z * scale / 0.00044;
            let len = (1. + slope * slope * (x * x + y * y)).sqrt();
            mesh.normals
                .push([slope * x / len, slope * y / len, 1. / len]);
            if i < 12 && j < 12 {
                let at = first + (j * 13 + i) as u32;
                mesh.indices.extend([0, 1, 14, 0, 14, 13].map(|k| at + k));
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

// The far end of one banquette has a recessed walnut equipment bay
// with a twelve-inch record on a turntable. All parts share room batches.
fn turntable(room: &mut Joinery, x: f32, y: f32) {
    cushion(&mut room.walnut, [x, y, 0.52], [0.65, 0.679, 0.205]);
    cushion(&mut room.leather, [x, y, 0.651], [0.445, 0.511, 0.063]);
    for (mesh, r, z) in [
        (&mut room.brass, 0.161, 0.683),
        (&mut room.dark, 0.152, 0.685),
        (&mut room.walnut, 0.050, 0.686),
    ] {
        let at = mesh.positions.len() as u32;
        mesh.positions.push([x, y + 0.044, z]);
        mesh.normals.push([0., 0., 1.]);
        for i in 0..32 {
            let (s, c) = (i as f32 * std::f32::consts::TAU / 32.).sin_cos();
            mesh.positions.push([x + c * r, y + 0.044 + s * r, z]);
            mesh.normals.push([0., 0., 1.]);
            mesh.indices.extend([at, at + 1 + i, at + 1 + (i + 1) % 32]);
        }
    }
    block(&mut room.brass, [x, y + 0.044, 0.69], [0.006, 0.006, 0.01]);
    block(
        &mut room.dark,
        [x + 0.147, y - 0.166, 0.698],
        [0.056, 0.056, 0.036],
    );
    block(
        &mut room.brass,
        [x + 0.012, y - 0.166, 0.720],
        [0.308, 0.011, 0.010],
    );
    block(
        &mut room.dark,
        [x - 0.142, y - 0.166, 0.709],
        [0.044, 0.028, 0.021],
    );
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
    // Rebated felt panels with a stepped picture rail. Shallow ribs
    // catch light at grazing angles without bright outlines on the wall.
    for i in -4..=4 {
        let x = cx + i as f32 * 0.316;
        block(
            &mut room.dark,
            [x, wall - 0.015, 1.807],
            [0.027, 0.026, 2.986],
        );
        block(
            &mut room.walnut,
            [x, wall - 0.036, 0.650],
            [0.016, 0.018, 0.67],
        );
    }
    for (z, d) in [(0.99, 0.065), (1.03, 0.041), (2.24, 0.08)] {
        block(&mut room.walnut, [cx, wall - d * 0.5, z], [2.8, d, 0.031]);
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
        for dx in [-0.16, 0.16] {
            block(
                &mut room.brass,
                [x + dx, wall - 0.17, 1.674],
                [0.006, 0.016, 3.34],
            );
        }
        // Short opal diffuser, metal end caps, dark reveal and two
        // protective rods. Light exits through the front and underneath.
        block(
            &mut room.dark,
            [x, wall - 0.194, 0.883],
            [0.155, 0.06, 0.754],
        );
        let (glass, color) = if side < 0. {
            (&mut room.amber, [1., 0.52, 0.21])
        } else {
            (&mut room.cyan, [0.32, 0.67, 1.])
        };
        block(glass, [x, wall - 0.25, 0.883], [0.082, 0.059, 0.542]);
        for dx in [-0.035, 0.035] {
            block(
                &mut room.brass,
                [x + dx, wall - 0.287, 0.883],
                [0.006, 0.007, 0.546],
            );
        }
        for sign in [-1., 1.] {
            block(
                &mut room.dark,
                [x, wall - 0.263, 0.883 + sign * 0.30],
                [0.122, 0.082, 0.064],
            );
            block(
                &mut room.brass,
                [x, wall - 0.267, 0.883 + sign * 0.269],
                [0.126, 0.085, 0.010],
            );
        }
        // Sample a continuous emitter inside the trim and the toe light
        // under the pilaster. Keep the diffuser itself out of the hot spot.
        block(glass, [x, wall - 0.173, 0.110], [0.116, 0.023, 0.013]);
        for (z, power) in [(0.11, 0.036), (0.65, 0.074), (0.88, 0.082), (1.11, 0.074)] {
            room.lamps
                .push(PointLight::new([x, wall - 0.405, z], color, power, 1.45));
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
        let x = cx + side * BENCH;
        // Recessed toe kick. Two small downlights pick out the lip
        // and nearby floor without adding any playfield illumination.
        block(&mut room.dark, [x, wall - 1.60, 0.153], [0.55, 2.78, 0.304]);
        for dy in [0.88, 2.32] {
            let lx = x - side * 0.346;
            block(
                &mut room.amber,
                [lx, wall - dy, 0.304],
                [0.024, 0.102, 0.008],
            );
            room.lamps.push(PointLight::new(
                [lx - side * 0.078, wall - dy, 0.235],
                [1., 0.64, 0.36],
                0.038,
                0.77,
            ));
        }
        cushion(
            &mut room.walnut,
            [x, wall - 1.60, 0.362],
            [0.72, 2.83, 0.115],
        );
        for i in 0..4 {
            let y = wall - 0.55 - i as f32 * 0.70;
            cushion(
                &mut room.leather,
                [x - side * 0.268, y, 0.187],
                [0.066, 0.684, 0.223],
            );
            block(
                &mut room.brass,
                [x - side * 0.308, y, 0.223],
                [0.016, 0.116, 0.013],
            );
            if i == 0 && side > 0. {
                turntable(&mut room, x, y);
                continue;
            }
            cushion(&mut room.leather, [x, y, 0.47], [0.66, 0.693, 0.10]);
            for k in 0..5 {
                cushion(
                    &mut room.leather,
                    [x + side * 0.25, y + (k as f32 - 2.) * 0.139, 0.714],
                    [0.14, 0.138, 0.38],
                );
            }
            // Rolled leather welt around the cushion and sunk stitches
            // along the front seam. Top-facing thread uses single quads.
            for dy in [-0.320, 0.320] {
                block(
                    &mut room.dark,
                    [x - side * 0.062, y + dy, 0.520],
                    [0.466, 0.004, 0.003],
                );
            }
            let welt = x - side * 0.296;
            block(&mut room.dark, [welt, y, 0.520], [0.005, 0.644, 0.003]);
            for n in 0..40 {
                let sy = y + (n as f32 - 19.5) * 0.016;
                let tx = welt + side * 0.009;
                let base = room.walnut.positions.len() as u32;
                for (a, b) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
                    room.walnut
                        .positions
                        .push([tx + a * 0.0009, sy + b * 0.005, 0.5208]);
                    room.walnut.normals.push([0., 0., 1.]);
                }
                room.walnut
                    .indices
                    .extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
            }
        }
        // Small cantilever drinks shelf above the end cushion, with
        // cupboard support, raised lip and a pair of inset coasters.
        let y = wall - if side < 0. { 0.39 } else { 2.80 };
        block(
            &mut room.walnut,
            [x - side * 0.076, y, 0.621],
            [0.473, 0.338, 0.036],
        );
        block(
            &mut room.dark,
            [x + side * 0.130, y, 0.564],
            [0.044, 0.330, 0.088],
        );
        for dy in [-0.16, 0.16] {
            block(
                &mut room.brass,
                [x - side * 0.076, y + dy, 0.640],
                [0.469, 0.004, 0.006],
            );
        }
        for dx in [-0.175, 0.035] {
            block(
                &mut room.dark,
                [x + side * dx, y, 0.642],
                [0.114, 0.114, 0.006],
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
        (f.walnut, [0.057, 0.025, 0.016, 1.], 0.48, 0., [0.; 3]),
        (f.leather, [0.018, 0.030, 0.042, 1.], 0.56, 0., [0.; 3]),
        (f.dark, [0.012, 0.016, 0.022, 1.], 0.65, 0., [0.; 3]),
        (f.brass, [0.26, 0.148, 0.065, 1.], 0.45, 0.82, [0.; 3]),
        (
            f.amber,
            [0.15, 0.04, 0.02, 1.],
            0.5,
            0.,
            [0.43, 0.20, 0.061],
        ),
        (
            f.cyan,
            [0.014, 0.045, 0.14, 1.],
            0.5,
            0.,
            [0.076, 0.22, 0.362],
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
        let batches = [&f.dark, &f.leather, &f.brass, &f.walnut, &f.cyan, &f.amber];
        let vertices: usize = batches.iter().map(|m| m.positions.len()).sum();
        let triangles: usize = batches.iter().map(|m| m.indices.len() / 3).sum();
        assert!(
            vertices <= 13_000 && triangles <= 12_000,
            "{vertices} vertices, {triangles} triangles"
        );
        for mesh in batches {
            assert_eq!(mesh.positions.len(), mesh.normals.len());
            assert!(
                mesh.normals
                    .iter()
                    .all(|n| (n.iter().map(|t| t * t).sum::<f32>() - 1.).abs() < 1e-4)
            );
            assert!(
                mesh.positions
                    .iter()
                    .all(|p| (0.0..=ROOM_WALL_HEIGHT_M).contains(&p[2])
                        && p[0].abs() <= ROOM_FLOOR_SIZE_M * 0.5
                        && (-1.1..=2.).contains(&p[1])
                        && (p[0].abs() > 1. || p[1] > 1.8))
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
