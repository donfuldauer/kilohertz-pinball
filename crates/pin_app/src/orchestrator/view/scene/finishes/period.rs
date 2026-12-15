//! Through-coloured lane dividers and turned posts for the stock period kits.
//! Use the existing material slots, with one shared print per surface type.
use super::{Finishes, INK, IVORY, ImageData, Ink, Print, SILVER, VisualMesh};
use pin_assets::gltf::PbrMaterial;

#[derive(Clone, Copy, PartialEq)]
pub(in super::super) enum Era {
    Brass,
    Enamel,
    Marine,
}

impl Era {
    pub(in super::super) fn of(id: &str, motif: Option<&str>) -> Option<Self> {
        if motif != Some(id) {
            return None;
        }
        match id {
            "penny_fair" | "bell_garden" => Some(Self::Brass),
            "night_post" | "solar_relay" => Some(Self::Enamel),
            "deep_current" => Some(Self::Marine),
            _ => None,
        }
    }

    pub(in super::super) fn finish(
        self,
        kit: &mut Finishes,
        m: &mut VisualMesh,
        g: &PbrMaterial,
        images: &mut Vec<ImageData>,
    ) -> bool {
        if m.model != super::super::IDENTITY
            || !g.double_sided
            || m.lamp.is_some()
            || !m.uvs.is_empty()
            || g.base_color_image.is_some()
            || g.emissive_image.is_some()
            || g.normal_image.is_some()
            || g.metallic_roughness_image.is_some()
            || g.emissive != [0.; 3]
        {
            return false;
        }
        let stock = |prefix: &str| {
            m.name
                .strip_prefix(prefix)
                .and_then(|s| s.strip_suffix(']'))
                .is_some_and(|s| s.parse::<u16>().is_ok())
        };
        let factors = (g.base_color, g.metallic, g.roughness);
        if stock("visual:walls[")
            && g.name == "wood"
            && factors == ([0.58, 0.37, 0.18, 1.], 0., 0.55)
            && ribbon(m, kit.remaining_lips)
        {
            trim(m, &mut kit.remaining_lips, false);
            kit.bind(m, images, Print::Guide(self));
        } else if stock("visual:posts[")
            && ((g.name == "steel" && factors == ([0.62, 0.62, 0.64, 1.], 1., 0.25))
                || (g.name == "rubber" && factors == ([0.02, 0.02, 0.02, 1.], 0., 0.9)))
            && cylinder(m)
        {
            // The cap is its own chrome screw. Shade its shoulder and the
            // ferrules on the barrel without enlarging the contact cylinder.
            let height = m.positions[1][2];
            m.uvs = m
                .positions
                .iter()
                .map(|p| [0.5, 1. - p[2] / height])
                .collect();
            for n in m
                .normals
                .iter_mut()
                .take(m.positions.len() / 3 * 2)
                .skip(1)
                .step_by(2)
            {
                *n = super::super::normalize([n[0], n[1], 0.065]);
            }
            kit.bind(m, images, Print::Pillar(self));
        } else {
            return false;
        }
        m.material.base_color = [1.; 4];
        m.material.metallic = if g.name == "steel" { 0.62 } else { 0.24 };
        m.material.roughness = 0.33;
        m.material.clearcoat = 0.38;
        m.material.clearcoat_roughness = 0.23;
        true
    }

    fn metal(self) -> Ink {
        if self == Self::Brass {
            [240, 188, 107]
        } else {
            SILVER
        }
    }

    pub(super) fn guide(self, x: f32, y: f32) -> Ink {
        // Right-hand strip of the atlas runs round the rolled upper seam
        // and into the floor mounting channel.
        let z = (1. - y) * 0.5;
        if x > 0.56 {
            return self.metal().map(|v| (v as f32 * (0.28 + 0.72 * z)) as u8);
        }
        let grain = (18. * x + 12. * (y * 7.).sin()).sin() + (y * 190. + x * 4.).cos();
        let base = match self {
            Self::Brass => [150, 82, 43],
            Self::Enamel => [51, 69, 100],
            Self::Marine => [29, 89, 108],
        };
        if !(0.055..0.90).contains(&z) || (0.785..0.805).contains(&z) {
            return INK;
        }
        if (0.826..0.87).contains(&z) || (0.1..0.128).contains(&z) {
            return match self {
                Self::Brass => self.metal(),
                Self::Enamel => [239, 169, 74],
                Self::Marine => [122, 210, 216],
            };
        }
        let depth = if self == Self::Brass { 6. } else { 2. };
        base.map(|v| (v as f32 * (0.62 + z * 0.52) + grain * depth) as u8)
    }

    pub(super) fn pillar(self, y: f32) -> Ink {
        let z = (1. - y) * 0.5;
        if (0.09..0.25).contains(&z) || (0.8..0.84).contains(&z) || (0.93..0.96).contains(&z) {
            [29, 29, 33]
        } else if !(0.07..=0.86).contains(&z) || (0.28..0.33).contains(&z) {
            self.metal()
        } else if self == Self::Brass {
            [172, 112, 58]
        } else if (0.63..0.685).contains(&z) {
            IVORY
        } else if self == Self::Enamel {
            [170, 49, 33]
        } else {
            [31, 129, 145]
        }
    }
}

// Validate the generated ribbon and lathed mesh topology before changing
// either the material or geometry. Hand-modelled replacements pass through.
pub(super) fn ribbon(m: &VisualMesh, remaining: usize) -> bool {
    let n = m.positions.len() / 4;
    let fitted = m.positions.len() % 4 == 2;
    if n == 0
        || n > remaining
        || !m.positions.len().is_multiple_of(2)
        || m.indices.len() != n * 6 + if fitted { 6 } else { 0 }
    {
        return false;
    }
    m.positions.chunks_exact(4).enumerate().all(|(k, p)| {
        let i = (4 * k) as u32;
        let [a, b, c, d] = [p[0], p[1], p[2], p[3]];
        let indices = &m.indices[k * 6..];
        let top = if fitted && k + 1 == n {
            // Exact notch produced by apron::fit_return, including the
            // unmodified lower triangle on the trough side.
            let [lo, hi] = [m.positions[4 * n], m.positions[4 * n + 1]];
            lo[..2] == hi[..2]
                && hi[2] == d[2]
                && lo[2] == c[2]
                && c[2] < d[2]
                && (b[1]..a[1]).contains(&hi[1])
                && indices == [0, 1, 2, 0, 2, 4, 0, 4, 5, 0, 5, 3].map(|j| i + j)
        } else {
            c[2] == d[2] && indices[..6] == [i, i + 1, i + 2, i, i + 2, i + 3]
        };
        top && a[2] == 0.
            && b[2] == 0.
            && a[..2] == d[..2]
            && b[..2] == c[..2]
            && (0.032..=0.1).contains(&d[2])
            && (0.012..=3.).contains(&(b[0] - a[0]).hypot(b[1] - a[1]))
    })
}

fn cylinder(m: &VisualMesh) -> bool {
    let n = m.positions.len() / 3;
    if !(16..=128).contains(&n)
        || !n.is_multiple_of(4)
        || n * 3 != m.positions.len()
        || n * 9 - 6 != m.indices.len()
        || !(0.032..=0.1).contains(&m.positions[1][2])
    {
        return false;
    }
    let h = m.positions[1][2];
    let [x0, y, _] = m.positions[0];
    let radius = (x0 - m.positions[n][0]) * 0.5;
    let x = x0 - radius;
    (0..n).all(|k| {
        let i = k as u32 * 2;
        let j = (i + 2) % (n as u32 * 2);
        let a = m.positions[k * 2];
        let b = m.positions[k * 2 + 1];
        a[2] == 0.
            && ((a[0] - x).hypot(a[1] - y) - radius).abs() < 1e-6
            && b[2] == h
            && a[..2] == b[..2]
            && b == m.positions[2 * n + k]
            && m.indices[k * 6..k * 6 + 6] == [i, j, j + 1, i, j + 1, i + 1]
    })
}

pub(super) fn trim(m: &mut VisualMesh, remaining: &mut usize, narrow: bool) {
    let n = m.positions.len();
    for _ in 0..n / 4 {
        m.uvs
            .extend([[0.03, 0.99], [0.71, 0.99], [0.71, 0.01], [0.03, 0.01]]);
    }
    let fitted = n % 4 == 2;
    if fitted {
        let v = 1. - m.positions[n - 2][2] / m.positions[n - 1][2];
        m.uvs[n - 4][1] = v;
        m.uvs.extend([[0.4, v], [0.4, 0.01]]);
    }
    super::roll_lips(m, remaining, 0.1, fitted, narrow);
    for uv in &mut m.uvs[n..] {
        uv[0] = 0.89;
    }
    // A returned hem closes each exposed edge. The fold tapers to the
    // original face within 5 mm and projects at most 0.65 mm on each side.
    if !fitted && m.positions[0] == m.positions[n - 3] {
        return;
    }
    let last = if fitted {
        (n - 1, n - 6, m.positions[n - 2][2])
    } else {
        (n - 3, n - 4, 0.0014)
    };
    for (end, next, base) in [(0, 1, 0.0014), last] {
        let [x, y, _] = m.positions[end];
        let height = m.positions[next / 4 * 4 + 3][2];
        let [dx, dy, _] =
            super::super::normalize([m.positions[next][0] - x, m.positions[next][1] - y, 0.]);
        let start = m.positions.len() as u32;
        for (i, (u, w, nx, ny, t)) in [
            (5., 0., 0., -1., 0.72),
            (0.65, -0.65, 0., -1., 0.22),
            (0., 0., -1., 0., 0.07),
            (0.65, 0.65, 0., 1., 0.22),
            (5., 0., 0., 1., 0.72),
        ]
        .into_iter()
        .enumerate()
        {
            for z in [base, height - 0.005] {
                m.positions.push([
                    x + (u * dx - w * dy) * 0.001,
                    y + (u * dy + w * dx) * 0.001,
                    z,
                ]);
                m.normals.push([dx * nx - dy * ny, dy * nx + dx * ny, 0.]);
                m.uvs.push([0.89, t]);
            }
            if i > 0 {
                let k = start + (i as u32 - 1) * 2;
                m.indices.extend([k, k + 1, k + 2, k + 2, k + 1, k + 3]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_render::pbr::{MaterialKind, math::IDENTITY};

    fn guide() -> (VisualMesh, PbrMaterial) {
        (
            VisualMesh {
                name: "visual:walls[8]".into(),
                positions: vec![
                    [0., 0., 0.],
                    [0.08, 0., 0.],
                    [0.08, 0., 0.09],
                    [0., 0., 0.09],
                ],
                indices: vec![0, 1, 2, 0, 2, 3],
                normals: vec![[0., -1., 0.]; 4],
                model: IDENTITY,
                material: MaterialKind::PlayfieldWood.params(),
                transparent: false,
                double_sided: true,
                lamp: None,
                uvs: Vec::new(),
                base_color_image: None,
                emissive_image: None,
            },
            PbrMaterial {
                name: "wood".into(),
                base_color: [0.58, 0.37, 0.18, 1.],
                metallic: 0.,
                roughness: 0.55,
                emissive: [0.; 3],
                base_color_image: None,
                normal_image: None,
                metallic_roughness_image: None,
                emissive_image: None,
                double_sided: true,
            },
        )
    }

    fn stock_guard(id: &str, index: usize, height: f32) -> (pin_core::TableManifest, VisualMesh) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tables")
            .join(id);
        let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
        let table = pin_core::TableManifest::from_toml_str(&read("table.toml")).unwrap();
        let layout = pin_core::schema::LayoutManifest::from_toml_str(&read("layout.toml")).unwrap();
        let mut m = guide().0;
        m.name = format!("visual:walls[{index}]");
        m.positions.clear();
        m.indices.clear();
        for pair in layout.walls[index].points.windows(2) {
            let pos = |i: usize, z| [pair[i][0] * 0.001, pair[i][1] * 0.001, z];
            let start = m.positions.len() as u32;
            m.positions
                .extend([pos(0, 0.), pos(1, 0.), pos(1, height), pos(0, height)]);
            m.indices.extend([0, 1, 2, 0, 2, 3].map(|j| start + j));
        }
        m.normals.resize(m.positions.len(), [0., -1., 0.]);
        (table, m)
    }

    #[test]
    fn folded_launch_guard_clears_raised_deck_and_glass() {
        let (mut table, src) = stock_guard("sky_deck", 2, 0.100);
        let mut kit = Finishes::new(&[]);
        let mut images = Vec::new();
        let mut m = src.clone();
        assert!(kit.guard(&mut m, &table, &mut images));
        assert!(m.positions.starts_with(&src.positions) && m.indices.starts_with(&src.indices));
        let (_, mut wing) = stock_guard("sky_deck", 14, 0.100);
        assert!(!kit.guard(&mut wing, &table, &mut images));
        assert_eq!(kit.remaining_lips, 1022);
        assert_eq!(m.uvs.len(), m.positions.len());
        assert_eq!(m.normals.len(), m.positions.len());
        for &[x, y, z] in &m.positions {
            assert!((0.465249..=0.514001).contains(&x) && y <= 1.070001 && z <= 0.100);
        }
        // The crown really exists on the diagonal as well as on the straight.
        assert!(
            m.positions
                .iter()
                .any(|&[x, _, z]| x > 0.512 && z > 0.098 && z < 0.100)
        );
        for variant in 0..5 {
            let mut other = src.clone();
            match variant {
                0 => other.name = "visual:walls[0]".into(),
                1 => other.indices.swap(1, 2),
                2 => table.theme.as_mut().unwrap().motif = None,
                3 => {
                    table.theme.as_mut().unwrap().motif = Some("dots".into());
                    table.meta.id = "custom".into();
                }
                _ => {
                    table.meta.id = "sky_deck".into();
                    kit.remaining_lips = 1;
                }
            }
            assert!(!kit.guard(&mut other, &table, &mut images));
            assert_eq!(other.positions, src.positions);
        }
    }

    #[test]
    fn lab_vuk_keeps_clearance_around_a_27_mm_ball() {
        let mut kit = Finishes::new(&[]);
        let mut images = Vec::new();
        for i in [7, 8, 9] {
            let (table, mut m) = stock_guard("feature_lab", i, 0.092);
            let n = m.positions.len();
            assert!(kit.guard(&mut m, &table, &mut images));
            assert!(m.positions.len() > n);
            assert!(m.material.metallic >= 0.7);
            assert!(m.positions.iter().all(|p| p[2] <= 0.092));
            // Keep the entire projected triangle outside the vertical
            // path plus a 1.5 mm margin on every side. Vertex-only checks
            // can miss a long face over the cup.
            for tri in m.indices.chunks_exact(3) {
                let p = [0, 1, 2].map(|k| m.positions[tri[k] as usize]);
                assert!((0..2).any(|axis| {
                    let c = [0.425, 0.622][axis];
                    [-1., 1.]
                        .iter()
                        .any(|sign| p.iter().all(|v| (v[axis] - c) * sign >= 0.015))
                }));
            }
        }
        assert_eq!(images.len(), 1);
    }

    #[test]
    fn rolled_edges_leave_the_contact_face_and_height_intact() {
        let (src, g) = guide();
        let mut kit = Finishes::new(&[]);
        let mut images = Vec::new();
        for _ in 0..2 {
            let mut m = src.clone();
            assert!(Era::Enamel.finish(&mut kit, &mut m, &g, &mut images));
            assert_eq!(images.len(), 1);
            assert!(m.positions.starts_with(&src.positions));
            assert!(m.indices.starts_with(&src.indices));
            assert_eq!(m.indices.len() / 3, 56);
            assert_eq!(m.uvs.len(), m.positions.len());
            assert_eq!(m.normals.len(), m.positions.len());
            for &[x, y, z] in &m.positions {
                assert!((0.0..=0.08).contains(&x) && (0.0..=0.09).contains(&z));
                assert!(y.abs() <= 0.003);
                if (0.002..0.083).contains(&z) {
                    assert!(y.abs() <= 0.00066);
                }
            }
            for tri in m.indices.chunks_exact(3) {
                let [p, q, r] = [0, 1, 2].map(|i| m.positions[tri[i] as usize]);
                let d = |a: [f32; 3]| [a[0] - p[0], a[1] - p[1], a[2] - p[2]];
                let ([a, b, c], [x, y, z]) = (d(q), d(r));
                let [u, v, w] = m.normals[tri[0] as usize];
                assert!(
                    (b * z - c * y) * u + (c * x - a * z) * v + (a * y - b * x) * w > 0.,
                    "{tri:?}"
                );
            }
        }
    }

    #[test]
    fn return_trim_stops_at_the_apron_notch() {
        let (mut m, g) = guide();
        m.positions = vec![
            [0., 0.15, 0.],
            [0., 0.01, 0.],
            [0., 0.01, 0.029],
            [0., 0.15, 0.09],
            [0., 0.105, 0.029],
            [0., 0.105, 0.09],
        ];
        m.indices = vec![0, 1, 2, 0, 2, 4, 0, 4, 5, 0, 5, 3];
        m.normals = vec![[1., 0., 0.]; 6];
        let before = m.clone();
        assert!(Era::Brass.finish(&mut Finishes::new(&[]), &mut m, &g, &mut Vec::new()));
        assert!(m.positions.starts_with(&before.positions));
        assert!(m.indices.starts_with(&before.indices));
        assert!(m.positions[6..].iter().all(|p| p[1] >= 0.105));
        assert_eq!(m.uvs.len(), m.positions.len());
    }

    #[test]
    fn custom_surfaces_and_partial_quads_pass_through() {
        for k in 0..5 {
            let (mut m, mut g) = guide();
            match k {
                0 => m.uvs = vec![[0., 1.]; 4],
                1 => g.base_color[0] = 0.3,
                2 => g.normal_image = Some(1),
                3 => m.positions[2][2] = 0.029,
                _ => m.name = "visual:walls[8]#custom".into(),
            }
            let before = m.clone();
            assert!(!Era::Brass.finish(&mut Finishes::new(&[]), &mut m, &g, &mut Vec::new()));
            assert_eq!(m, before);
        }
        assert!(Era::of("night_post", None).is_none());
        assert!(Era::of("night_post", Some("custom")).is_none());
        assert!(Era::of("custom", Some("night_post")).is_none());
        assert!(Era::of("night_post", Some("night_post")).is_some());
    }
}
