//! A sealed playfield window with physically separate entry and return
//! ports. The layer-zero collider stays intact. The lower print follows
//! the opposite slope of the actual deck, under moving bats and balls.

use super::super::{ValidatedTable, apertures};
use super::{AMBER, BLACK, IDENTITY, Kit, LENS, MaterialKind, PAINT, STEEL, VisualMesh, normalize};
use crate::orchestrator::view::mechs::Hole;
use pin_assets::TransitionSi;
use pin_core::schema::layout::Deck;

type Rect = [f32; 4];
type Ring = Vec<[f32; 2]>;

struct Well {
    layer: u8,
    mesh: usize,
    bounds: Rect,
    z: f32,
    slope: f32,
}

impl Well {
    fn height(&self, y: f32) -> f32 {
        self.z + (y - self.bounds[1]) * self.slope
    }

    // Only open a stock floor over a matching generated rectangular panel.
    // The layout is optional in user bundles and never trusted on its own.
    fn resolve(d: &Deck, i: usize, meshes: &[VisualMesh]) -> Option<Self> {
        if !d.window
            || d.layer == 0
            || d.layer > 7
            || d.outline.len() != 4
            || !d.slope_y.is_finite()
        {
            return None;
        }
        let mut lo = [f32::INFINITY; 2];
        let mut hi = [f32::NEG_INFINITY; 2];
        for p in &d.outline {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        if hi[0] - lo[0] < 30. || hi[1] - lo[1] < 30. {
            return None;
        }
        let name = format!("decks[{i}]");
        let mesh = meshes
            .iter()
            .position(|m| m.name == name && m.model == IDENTITY)?;
        let surface = &meshes[mesh];
        if surface.indices.len() != 6 || !(4..=6).contains(&surface.positions.len()) {
            return None;
        }
        let well = Self {
            layer: d.layer,
            mesh,
            bounds: [lo[0], lo[1], hi[0], hi[1]],
            z: d.z,
            slope: d.slope_y,
        };
        for x in [lo[0], hi[0]] {
            for y in [lo[1], hi[1]] {
                let z = well.height(y);
                if !(-200.0..=-30.0).contains(&z)
                    || !d.outline.contains(&[x, y])
                    || !surface.positions.iter().any(|p| {
                        (p[0] * 1000. - x).abs() < 0.01
                            && (p[1] * 1000. - y).abs() < 0.01
                            && (p[2] * 1000. - z).abs() < 0.01
                    })
                {
                    return None;
                }
            }
        }
        Some(well)
    }

    fn contains(&self, [x, y]: [f32; 2], r: f32) -> bool {
        let [a, b, c, d] = self.bounds;
        x - r > a && x + r < c && y - r > b && y + r < d
    }

    fn cutouts(&self, transitions: &[TransitionSi], holes: &[Hole]) -> (Vec<Ring>, Vec<Ring>) {
        let mut ports = Vec::new();
        let mut cups = Vec::new();
        for t in transitions
            .iter()
            .filter(|t| t.from_layer == 0 && t.to_layer == self.layer)
            .take(8)
        {
            let [x, y, _] = t.zone_min_m;
            let [u, v, _] = t.zone_max_m;
            let centre = [(x + u) * 500., (y + v) * 500.];
            let radius = ((u - x).max(v - y) * 500. + 2.).clamp(18., 42.);
            if self.contains(centre, radius + 1.) {
                ports.push(circle(centre, radius));
            }
        }
        for h in holes.iter().filter(|h| h.layer == self.layer).take(8) {
            let [x, y, _] = h.floor_m;
            let centre = [x * 1000., y * 1000.];
            let radius = h.radius_m * 1000.;
            if self.contains(centre, radius + 3.) {
                ports.push(circle(centre, radius + 1.));
                cups.push(circle(centre, radius));
            }
        }
        (ports, cups)
    }

    fn trim_guides(&self, kit: &mut Kit, meshes: &[VisualMesh], splines: &[pin_assets::SplineSi]) {
        let mut budget = 512;
        for spline in splines.iter().filter(|s| {
            s.layer == self.layer && s.kind == pin_core::schema::table::SplineKind::Guide
        }) {
            let name = format!("visual:{}", spline.name);
            let Some(m) = meshes
                .iter()
                .find(|m| m.name == name && m.model == IDENTITY && !m.is_textured())
            else {
                continue;
            };
            for face in m.positions.chunks_exact(4) {
                let mut upper = face
                    .iter()
                    .map(|p| p.map(|x| x * 1000.))
                    .filter(|p| p[2] > self.height(p[1]) + 10. && p[2] < -1.);
                if let (Some(a), Some(b), None) = (upper.next(), upper.next(), upper.next())
                    && a != b
                {
                    kit.rod(STEEL, 1., a, b);
                    budget -= 1;
                    if budget == 0 {
                        return;
                    }
                }
            }
        }
    }

    fn dress(&self, kit: &mut Kit, ports: &[Ring]) {
        let [x0, y0, x1, y1] = self.bounds;
        let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        for (&[x, y], &[u, v]) in corners.iter().zip(corners.iter().cycle().skip(1)) {
            let z = self.height(y);
            let w = self.height(v);
            kit.face(PAINT, &[[x, y, z], [u, v, w], [u, v, 0.], [x, y, 0.]]);
            // Recessed edge, brushed trim and a narrow light pipe mounted
            // below the acrylic rather than on the rolling surface.
            kit.rod(BLACK, 4.2, [x, y, -3.8], [u, v, -3.8]);
            kit.rod(STEEL, 2.2, [x, y, -1.8], [u, v, -1.8]);
            kit.rod(LENS, 1.1, [x, y, -7.5], [u, v, -7.5]);
            kit.rod(STEEL, 1.6, [x, y, z + 3.], [u, v, w + 3.]);
            for t in [0.04, 0.5, 0.96] {
                let a = x + (u - x) * t;
                let b = y + (v - y) * t;
                kit.stud(a, b, -0.9);
                kit.rod(STEEL, 2.8, [a, b, self.height(b)], [a, b, -6.]);
                kit.rod(AMBER, 3., [a, b, -16.], [a, b, -11.]);
            }
        }
        for ring in ports {
            for (&[x, y], &[u, v]) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                kit.face(BLACK, &[[x, y, -5.], [u, v, -5.], [u, v, 0.], [x, y, 0.]]);
                kit.rod(STEEL, 1.0, [x, y, -0.5], [u, v, -0.5]);
            }
        }
    }
}

fn circle([x, y]: [f32; 2], r: f32) -> Ring {
    // Mirror a half-circle exactly so simultaneous scanline cuts agree
    // at the poles despite floating-point trigonometry.
    let side = |i: usize, sign: f32| {
        let (s, c) = (std::f32::consts::PI * i as f32 / 20.).sin_cos();
        [
            x + if i == 0 || i == 20 { 0. } else { r * sign * s },
            y - r * c,
        ]
    };
    (0..=20)
        .map(|i| side(i, 1.))
        .chain((1..20).rev().map(|i| side(i, -1.)))
        .collect()
}

fn layout(checked: &ValidatedTable) -> Option<pin_core::schema::LayoutManifest> {
    let size = pin_assets::validate::MAX_MANIFEST_BYTES;
    let bytes = checked
        .snapshot
        .vfs()
        .read_prefix("layout.toml", size as u64 + 1)
        .ok()?;
    if bytes.len() > size {
        return None;
    }
    pin_core::schema::LayoutManifest::from_toml_str(std::str::from_utf8(&bytes).ok()?).ok()
}

pub(in super::super) fn install(
    checked: &ValidatedTable,
    meshes: &mut Vec<VisualMesh>,
    holes: &[Hole],
    warnings: &mut Vec<String>,
) {
    let candidate = meshes
        .iter()
        .any(|m| m.name.starts_with("decks[") && m.positions.first().is_some_and(|p| p[2] < 0.));
    let Some(layout) = candidate.then(|| layout(checked)).flatten() else {
        apertures::open_cups(meshes, holes, &[]);
        return;
    };
    let wells: Vec<_> = layout
        .decks
        .iter()
        .enumerate()
        .filter(|(_, d)| d.window)
        .take(7)
        .filter_map(|(i, d)| Well::resolve(d, i, meshes))
        .collect();
    let openings: Vec<_> = wells.iter().map(|w| w.bounds.map(|x| x * 0.001)).collect();
    if !apertures::open_cups(meshes, holes, &openings) {
        if !wells.is_empty() {
            warnings
                .push("display window needs a matching stock floor and disjoint cutouts".into());
            apertures::open_cups(meshes, holes, &[]);
        }
        return;
    }
    let Some(floor) = meshes.iter().find(|m| m.name == "floor") else {
        return;
    };
    let print = floor.base_color_image;
    let material = floor.material;
    let [width, length] = [layout.playfield.width, layout.playfield.length];
    if ![width, length].iter().all(|v| v.is_finite() && *v > 0.) {
        return;
    }
    for well in wells {
        let (ports, cups) = well.cutouts(&checked.table.transitions, holes);
        let Some((positions, indices)) = apertures::panel(well.bounds, &ports) else {
            warnings.push("overlapping playfield window ports".into());
            continue;
        };
        let mut kit = Kit::new([0.026, 0.093, 0.13]);
        well.dress(&mut kit, &ports);
        well.trim_guides(&mut kit, meshes, &checked.table.splines);
        // Ribbed kicker sleeve. Leave a full ball diameter below the
        // sleeve for the incoming lower lane and the cup's capture zone.
        for ring in &cups {
            let top = ring[0];
            let bottom = ring[ring.len() / 2];
            let x = top[0];
            let y = (top[1] + bottom[1]) * 0.5;
            let low = well.height(y) + 36.;
            if low >= -12. {
                continue;
            }
            for (i, &[u, v]) in ring.iter().enumerate() {
                let [a, b] = ring[(i + 1) % ring.len()];
                kit.rod(STEEL, 1.4, [u, v, low], [a, b, low]);
                if i % 10 == 0 {
                    kit.rod(STEEL, 1.4, [u, v, low], [u, v, -4.]);
                }
            }
            kit.rod(AMBER, 1.7, [x, bottom[1], low], [x, bottom[1], -5.]);
        }
        let mut pane = kit.parts[PAINT].clone();
        pane.name = format!("window:{}:acrylic", well.layer);
        pane.material = MaterialKind::ClearAcrylic.params();
        pane.material.base_color = [0.06, 0.38, 0.56, 0.085];
        pane.material.transmission = 0.87;
        pane.material.roughness = 0.18;
        pane.transparent = true;
        pane.normals = vec![[0., 0., 1.]; positions.len()];
        pane.positions = positions.iter().map(|p| p.map(|x| x * 0.001)).collect();
        pane.indices = indices;

        let deck = &mut meshes[well.mesh];
        if !deck.is_textured()
            && let Some((positions, indices)) = apertures::panel(well.bounds, &cups)
        {
            deck.positions = positions
                .iter()
                .map(|&[x, y, _]| [x * 0.001, y * 0.001, well.height(y) * 0.001])
                .collect();
            deck.normals = vec![normalize([0., -well.slope, 1.]); deck.positions.len()];
            deck.indices = indices;
            if print.is_some() {
                deck.uvs = positions
                    .iter()
                    .map(|&[x, y, _]| [x / width, 1. - y / length])
                    .collect();
                deck.base_color_image = print;
                deck.material = material;
            }
        }
        meshes.push(pane);
        for (i, mut part) in kit.parts.into_iter().enumerate() {
            if part.indices.is_empty() {
                continue;
            }
            part.name = format!("window:{}:trim:{i}", well.layer);
            meshes.push(part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Deck, Vec<VisualMesh>) {
        let d = Deck {
            layer: 1,
            z: -44.,
            slope_y: -0.17,
            window: true,
            outline: vec![[82., 270.], [410., 270.], [410., 830.], [82., 830.]],
            material: pin_core::materials::Material::Wood,
        };
        let mut floor = Kit::new([0.2; 3]).parts[PAINT].clone();
        floor.name = "floor".into();
        floor.positions = vec![[0.; 3], [0.514, 0., 0.], [0.514, 1.07, 0.], [0., 1.07, 0.]];
        floor.normals = vec![[0., 0., 1.]; 4];
        floor.indices = vec![0, 1, 2, 0, 2, 3];
        floor.uvs = vec![[0., 1.], [1., 1.], [1., 0.], [0., 0.]];
        let mut deck = floor.clone();
        deck.name = "decks[0]".into();
        deck.positions = d
            .outline
            .iter()
            .map(|&[x, y]| [x * 0.001, y * 0.001, (d.z + d.slope_y * (y - 270.)) * 0.001])
            .collect();
        (d, vec![floor, deck])
    }

    fn covers(points: &[[f32; 3]], indices: &[u32], [x, y]: [f32; 2]) -> bool {
        indices.chunks_exact(3).any(|tri| {
            tri.iter().zip(tri.iter().cycle().skip(1)).all(|(&i, &j)| {
                let [a, b, _] = points[i as usize];
                let [c, d, _] = points[j as usize];
                (c - a) * (y - b) - (d - b) * (x - a) >= -1e-7
            })
        })
    }

    #[test]
    fn glazing_excludes_transfer_ports_and_the_lower_deck_keeps_the_entry() {
        let (d, mut meshes) = sample();
        let well = Well::resolve(&d, 0, &meshes).unwrap();
        assert!((well.height(790.) + 132.4).abs() < 1e-4);
        let opening = well.bounds.map(|x| x * 0.001);
        assert!(apertures::open_cups(&mut meshes, &[], &[opening]));
        let floor = &meshes[0];
        assert!(!covers(&floor.positions, &floor.indices, [0.22, 0.52]));
        assert!(covers(&floor.positions, &floor.indices, [0.422, 0.52]));
        assert!(
            floor
                .positions
                .iter()
                .zip(&floor.uvs)
                .all(|(p, uv)| (uv[1] - (1. - p[1] / 1.07)).abs() < 1e-5)
        );
        let (ports, cups) = well.cutouts(
            &[TransitionSi {
                name: "entry".into(),
                from_layer: 0,
                to_layer: 1,
                zone_min_m: [0.224, 0.302, 0.],
                zone_max_m: [0.268, 0.345, 0.035],
            }],
            &[Hole {
                floor_m: [0.246, 0.790, -0.1324],
                radius_m: 0.023,
                layer: 1,
            }],
        );
        let (glass, gi) = apertures::panel(well.bounds, &ports).unwrap();
        let (deck, di) = apertures::panel(well.bounds, &cups).unwrap();
        assert!(covers(&glass, &gi, [246., 501.]));
        assert!(!covers(&glass, &gi, [246., 315.]));
        assert!(!covers(&glass, &gi, [246., 790.]));
        assert!(covers(&deck, &di, [246., 315.]));
        assert!(!covers(&deck, &di, [246., 790.]));
        let mut kit = Kit::new([0.1; 3]);
        well.dress(&mut kit, &ports);
        well.trim_guides(&mut kit, meshes, &checked.table.splines);
        // Ribbed kicker sleeve. Leave a full ball diameter below the
        // sleeve for the incoming lower lane and the cup's capture zone.
        for ring in &cups {
            let top = ring[0];
            let bottom = ring[ring.len() / 2];
            let x = top[0];
            let y = (top[1] + bottom[1]) * 0.5;
            let low = well.height(y) + 36.;
            if low >= -12. {
                continue;
            }
            for (i, &[u, v]) in ring.iter().enumerate() {
                let [a, b] = ring[(i + 1) % ring.len()];
                kit.rod(STEEL, 1.4, [u, v, low], [a, b, low]);
                if i % 10 == 0 {
                    kit.rod(STEEL, 1.4, [u, v, low], [u, v, -4.]);
                }
            }
            kit.rod(AMBER, 1.7, [x, bottom[1], low], [x, bottom[1], -5.]);
        }
        assert!(kit.parts[STEEL].positions.iter().any(|p| p[2] < -0.115));
        assert!(
            kit.parts
                .iter()
                .flat_map(|m| m.positions.iter().chain(&m.normals))
                .flatten()
                .all(|x| x.is_finite())
        );
    }

    #[test]
    fn transformed_and_unmarked_surfaces_are_untouched() {
        let (mut d, mut meshes) = sample();
        d.window = false;
        assert!(Well::resolve(&d, 0, &meshes).is_none());
        d.window = true;
        meshes[1].positions[2][2] = 0.;
        assert!(Well::resolve(&d, 0, &meshes).is_none());
        meshes[0].model[3][0] = 0.1;
        assert!(!apertures::open_cups(
            &mut meshes,
            &[],
            &[[0.082, 0.27, 0.41, 0.83]]
        ));
        assert_eq!(meshes[0].indices.len(), 6);
    }
}
