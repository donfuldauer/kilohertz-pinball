//! Surface tooling for the generated mechanism kit. Leave the moving
//! shoes, steel rings, bindings and contact faces in their local frame.
use super::{INK, Ink, VisualMesh};

// The stock up-kicker has an inward band (bottom/top pairs) and a
// separate disc fan. Project each directly so the opening, near wall and
// bottom occlude the descending ball at their actual depths.
pub(super) fn cup(m: &mut VisualMesh) -> bool {
    let n = m.positions.len() / 3;
    if !(12..=256).contains(&n)
        || m.model != super::super::IDENTITY
        || m.positions.len() != 3 * n + 1
        || m.indices.len() != 9 * n
    {
        return false;
    }
    let (band, base) = m.positions.split_at(2 * n);
    let [x, y, z] = base[0];
    let radius = (band[0][0] - x).hypot(band[0][1] - y);
    if !(0.011..=0.024).contains(&radius)
        || (z + (2. * radius).max(0.030)).abs() > 1e-6
        || !band.chunks_exact(2).zip(&base[1..]).all(|(pair, bottom)| {
            let [a, b, h] = *bottom;
            pair[0] == *bottom
                && h == z
                && pair[1] == [a, b, 0.]
                && ((a - x).hypot(b - y) - radius).abs() < 1e-6
        })
    {
        return false;
    }
    m.uvs = band
        .iter()
        .map(|p| [0.1, -p[2] / 0.05])
        .chain(base.iter().map(|p| {
            [
                0.60 + 0.36 * (p[0] - x) / radius,
                0.5 - 0.45 * (p[1] - y) / radius,
            ]
        }))
        .collect();
    m.material.base_color = [1.; 4];
    m.material.metallic = 0.65;
    m.material.roughness = 0.53;
    m.material.clearcoat = 0.;
    true
}

pub(super) fn cup_ink(x: f32, y: f32) -> Ink {
    if x < -0.60 {
        // Exposed laminations just below the lip. The board is the
        // same thickness on both the 28 mm and 36 mm openings.
        let mm = 25. * (1. + y);
        return if mm < 12.5 {
            let shade = (1. - 0.045 * mm) * (0.88 + 0.12 * (2.5 * mm).cos());
            [210., 163., 112.].map(|v| (v * shade) as u8)
        } else if mm < 13.5 {
            [54, 56, 65]
        } else {
            [8, 10, 16]
        };
    }
    // A split switch plate at the bottom of the dark liner. Keep its
    // edges straight and subdued next to the ball's moving highlights.
    let u = ((x - 0.20) / 0.72).abs();
    let v = (y / 0.90 + 0.34).abs();
    if !(0.06..0.72).contains(&u) || v > 0.26 {
        [5, 6, 10]
    } else if !(0.10..=0.68).contains(&u) || v > 0.21 {
        [107, 118, 127]
    } else {
        let t = (54. + 14. * (8. * u).cos() - 20. * y) as u8;
        [t, t + 5, t + 11]
    }
}

pub(super) fn seat_ink(metal: Ink, y: f32) -> Ink {
    if y.abs() > 0.76 { INK } else { metal }
}

// A countersunk trim washer on the board. At the outer edge a 27 mm
// ball tangent to the post still has over 5 mm of vertical clearance.
// Use the existing barrel's draw, with at most 24 triangles per post.
pub(super) fn seat(m: &mut VisualMesh, [x, y, r]: [f32; 3]) -> bool {
    if !(0.004..=0.010).contains(&r)
        || !(0.013..=0.501).contains(&x)
        || !(0.013..=1.057).contains(&y)
    {
        return false;
    }
    let start = m.positions.len() as u32;
    for i in 0..12 {
        let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_6).sin_cos();
        m.positions.extend([
            [x + r * c, y + r * s, 0.00045],
            [x + (r + 0.0025) * c, y + (r + 0.0025) * s, 0.00012],
        ]);
        m.normals.extend([[0., 0., 1.], [0.6 * c, 0.6 * s, 0.8]]);
        m.uvs.extend([[0.89, 0.], [0.89, 1.]]);
        let j = start + 2 * i;
        let k = start + (2 * i + 2) % 24;
        m.indices.extend([j, j + 1, k + 1, j, k + 1, k]);
    }
    true
}

// The shallow domed head sits 1.5 mm above the post. Roll the shading
// normal into the cap without changing the head's position or height.
pub(super) fn stud(m: &mut VisualMesh, [x, y, radius]: [f32; 3]) {
    let n = m.positions.len() / 3;
    for i in 0..n {
        let [a, b, _] = m.positions[2 * n + i];
        m.normals[2 * n + i] = [0.6 * (a - x) / radius, 0.6 * (b - y) / radius, 0.8];
    }
}

pub(super) fn bumper_ring(m: &mut VisualMesh) -> bool {
    // pin_tablegen::parts::mechs supplies an open sleeve of 88 radial
    // pairs at 8..32 mm. Roll the top inward. The entire original 30 mm
    // striking face stays put. The fixed cap, radius 27 mm, still clears
    // the lip throughout travel, including between adjacent facets.
    const N: usize = 88;
    if !matches!(
        m.name.as_str(),
        "mech:bumper_1.ring" | "mech:bumper_2.ring" | "mech:bumper_3.ring"
    ) || m.model != super::super::IDENTITY
        || m.positions.len() != N * 2
        || m.normals.len() != N * 2
        || m.indices.len() != N * 6
    {
        return false;
    }
    let [x0, y, _] = m.positions[0];
    let x = x0 - 0.030;
    let chord = 0.060 * (std::f32::consts::PI / N as f32).sin();
    for k in 0..N {
        let i = 2 * k;
        let j = (i + 2) % (2 * N);
        let [a, b, z] = m.positions[i];
        let [c, d, h] = m.positions[i + 1];
        let [s, t, _] = m.positions[j];
        if a != c
            || b != d
            || (z - 0.008).abs() > 1e-6
            || (h - 0.032).abs() > 1e-6
            || ((a - x).hypot(b - y) - 0.030).abs() > 1e-6
            || ((a - s).hypot(b - t) - chord).abs() > 1e-6
            || (a - x) * (t - y) <= (b - y) * (s - x)
            || m.indices[6 * k..6 * k + 6] != [i, j, j + 1, i, j + 1, i + 1].map(|n| n as u32)
        {
            return false;
        }
    }
    m.uvs = (0..N).flat_map(|_| [[0.5, 1.], [0.5, 0.]]).collect();
    let start = (2 * N) as u32;
    for k in 0..N {
        let [a, b, z] = m.positions[2 * k + 1];
        let (u, v) = ((a - x) / 0.030, (b - y) / 0.030);
        let i = start + 2 * k as u32;
        let j = start + 2 * ((k + 1) % N) as u32;
        m.positions
            .extend([[a, b, z], [x + 0.0274 * u, y + 0.0274 * v, z - 0.0002]]);
        m.normals
            .extend([[0.6 * u, 0.6 * v, 0.8], [-0.6 * u, -0.6 * v, 0.8]]);
        m.uvs.extend([[0.5, 0.], [0.5, 0.22]]);
        m.indices.extend([i, j, j + 1, i, j + 1, i + 1]);
    }
    m.material.base_color = [1.; 4];
    m.material.metallic = 0.76;
    m.material.roughness = 0.30;
    m.material.clearcoat = 0.14;
    true
}

pub(super) fn sling(m: &mut VisualMesh, material: &str) -> bool {
    // Local top-face order from parts::mechs::cuboid and plate.
    // Both fixed plates share one image. A diagonal projection would
    // shear the narrow return on the front of the plate at each end.
    let (start, width, length, z, v) = match (material, m.name.as_str()) {
        ("plastic_white", "visual:mech:sling_left#cover" | "visual:mech:sling_right#cover")
            if m.positions.len() == 24 =>
        {
            (16, 0.010, 0.100, 0.0253, 0.02)
        }
        ("plastic_black", "visual:mech:sling_left#base" | "visual:mech:sling_right#base")
            if m.positions.len() == 4 =>
        {
            (0, 0.028, 0.106, 0.0001, 0.52)
        }
        _ => return false,
    };
    if m.model != super::super::IDENTITY
        || m.indices.len() * 2 != m.positions.len() * 3
        || !m
            .indices
            .chunks_exact(6)
            .enumerate()
            .all(|(k, indices)| indices == [0, 1, 2, 0, 2, 3].map(|i| 4 * k as u32 + i))
    {
        return false;
    }
    let q = &m.positions[start..start + 4];
    let [x, y, _] = q[0];
    let (dx, dy) = (q[1][0] - x, q[1][1] - y);
    if (dx.hypot(dy) - width).abs() > 1e-6
        || (q[3][0] - x + dy * length / width).abs() > 1e-6
        || (q[3][1] - y - dx * length / width).abs() > 1e-6
        || (q[2][0] - q[3][0] - dx).abs() > 1e-6
        || (q[2][1] - q[3][1] - dy).abs() > 1e-6
        || q.iter().any(|p| (p[2] - z).abs() > 1e-6)
    {
        return false;
    }
    let project = |p: &[f32; 3]| {
        let (a, b) = (p[0] - x, p[1] - y);
        [
            (-a * dy + b * dx) / (width * length),
            (a * dx + b * dy) / (width * width),
        ]
    };
    if m.positions.iter().any(|p| {
        ((p[2] - z).abs() > 1e-6 && (start == 0 || (p[2] - 0.025).abs() > 1e-6))
            || project(p)
                .into_iter()
                .any(|d| d.abs().min((d - 1.).abs()) > 1e-4)
    }) {
        return false;
    }
    let mirror = m.name.contains(":sling_right#");
    m.uvs = m
        .positions
        .iter()
        .map(|p| {
            let [u, w] = project(p);
            let u = if mirror { 1. - u } else { u };
            [u.clamp(0., 1.), v + 0.46 * w]
        })
        .collect();
    m.material.base_color = [1.; 4];
    m.material.metallic = if start == 0 { 0.52 } else { 0.10 };
    m.material.roughness = 0.36;
    m.material.clearcoat = if start == 0 { 0. } else { 0.38 };
    m.material.clearcoat_roughness = 0.27;
    true
}

/// `inks`: the plastic, the printed outline and the plated metal.
pub(super) fn sling_ink(x: f32, y: f32, trim: Ink, [light, dark, metal]: [Ink; 3]) -> Ink {
    if y < 0. {
        // Fixed cover. The two dark grommets seat the standoffs of
        // the upper wing. Leave a white edge along the moving rubber.
        let u = x * 50.;
        let v = (y + 0.5) * (5. / 0.46);
        let seat = (u + 34.).abs().min((u - 38.).abs()).hypot(v + 2.);
        if seat < 3.1 || v < -4.4 || u.abs() > 49. || (2.4..3.3).contains(&v) {
            dark
        } else if seat < 4. || v < -3.3 {
            metal
        } else if v >= 3.3 || v.abs() < 0.55 {
            light
        } else {
            trim
        }
    } else {
        // The actuator runs in a recessed slot. The narrow faceplate
        // remains flush with the wood through the whole kick stroke.
        let u = x.abs() * 53.;
        let v = (y - 0.5) * (14. / 0.46) + 6.;
        let end = (u - 46.).abs().hypot(v - 16.);
        if end < 1.8 || u > 52.2 || v > 19.3 {
            dark
        } else if end < 3. || (18.2..19.3).contains(&v) {
            metal
        } else if v > 13. || u > 50. {
            [88, 101, 116]
        } else {
            [13, 16, 23]
        }
    }
}
