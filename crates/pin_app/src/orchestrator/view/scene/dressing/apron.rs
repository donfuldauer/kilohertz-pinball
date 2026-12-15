//! Printed cards, player-facing on the table frame. Both slots are
//! independent of the optional reference scenery and of one another.
use super::super::{CabinetGeometry, ImageData, ValidatedTable, cabinet::ArtCache, transform};
use super::{BLACK, IVORY, Kit, Point, STEEL, VisualMesh};

const SLOTS: [(&str, &str); 2] = [
    ("img_apron_score", "art/apron/score.png"),
    ("img_apron_instructions", "art/apron/instructions.png"),
];

pub(in super::super) fn mount(
    checked: &ValidatedTable,
    geometry: Option<&CabinetGeometry>,
    bounds: (Point, Point),
    meshes: &mut Vec<VisualMesh>,
    images: &mut Vec<ImageData>,
    warnings: &mut Vec<String>,
) {
    // Use the actual floor. Overhanging rails and mechanisms on the
    // backbox should never change the size of a printed card.
    let (lo, hi) = meshes
        .iter()
        .find(|m| m.name == "floor")
        .map_or(bounds, |floor| {
            let mut lo = [f32::INFINITY; 3];
            let mut hi = [f32::NEG_INFINITY; 3];
            for p in &floor.positions {
                let xyz = transform(&floor.model, *p);
                for i in 0..3 {
                    lo[i] = lo[i].min(xyz[i]);
                    hi[i] = hi[i].max(xyz[i]);
                }
            }
            (lo, hi)
        });
    let mut cache = ArtCache::new(images);
    let slots = SLOTS.map(|(name, default)| {
        let file = geometry
            .and_then(|g| g.art.get(name))
            .map(String::as_str)
            .or_else(|| checked.snapshot.vfs().exists(default).then_some(default))?;
        cache.get(
            file,
            &|f| checked.snapshot.read(f).map_err(|e| e.to_string()),
            warnings,
        )
    });
    let xl_lane = checked
        .table
        .manifest
        .part_styles
        .iter()
        .any(|s| s.id == "scenery_feature_lab");
    let custom = SLOTS.map(|(key, _)| geometry.is_some_and(|g| g.art.contains_key(key)));
    let tray_return = matches!(
        checked.table.manifest.meta.id.as_str(),
        "greybox" | "penny_fair" | "bell_garden" | "solar_relay" | "night_post" | "deep_current"
    );
    place(lo, hi, xl_lane, slots, custom, tray_return, meshes);
}

fn place(
    lo: Point,
    hi: Point,
    xl_lane: bool,
    slots: [Option<usize>; 2],
    custom: [bool; 2],
    tray_return: bool,
    out: &mut Vec<VisualMesh>,
) {
    let [x, y, z] = lo.map(|v| v * 1000.);
    let width = hi[0] * 1000. - x;
    // Scale down on small custom tables. Keep the right-hand shooter
    // channel free and stay behind the bats. Stock sits below the clips.
    let scale = (width / 514.).min((hi[1] * 1000. - y) / 1070.).min(1.);
    if !scale.is_finite() || scale <= 0. || slots == [None, None] {
        return;
    }
    let mut kit = Kit::new([0.; 3]);
    let centers = if xl_lane {
        [226., 427.]
    } else {
        [99., width / scale - 129.]
    };
    if tray_return && (width - 514.).abs() < 0.1 && scale == 1. && slots.iter().all(Option::is_some)
    {
        kit.tray_return();
    }
    let mut cards = Vec::new();
    for (index, image) in slots.into_iter().enumerate() {
        let Some(image) = image else { continue };
        let center = centers[index];
        // The card tray extends to 104.5 mm, including the 12 mm
        // lockdown offset. Leave a half millimetre at its back edge.
        for rail in out.iter_mut() {
            fit_return(rail, lo, center, scale);
        }
        sleeve(&mut kit, center, custom[index]);
        kit.face(
            IVORY,
            &[
                [center - 75., 29., 44.],
                [center + 75., 29., 44.],
                [center + 75., 89., 44.],
                [center - 75., 89., 44.],
            ],
        );
        let mut card = kit.parts[IVORY].clone();
        kit.parts[IVORY].positions.clear();
        kit.parts[IVORY].normals.clear();
        kit.parts[IVORY].indices.clear();
        card.name = SLOTS[index].0.into();
        card.material.base_color = [1.; 4];
        // A satin cellulose cover on matte paper. Keep the bright
        // player-side reflection spread low enough to preserve ink.
        card.material.roughness = 0.88;
        card.material.clearcoat = 0.12;
        card.material.clearcoat_roughness = 0.46;
        card.base_color_image = Some(image);
        card.uvs = vec![[0., 1.], [1., 1.], [1., 0.], [0., 0.]];
        cards.push(card);
    }
    let [mut metal, mut bezel, ..] = kit.parts;
    metal.name = "apron_clips".into();
    bezel.name = "apron_bezel".into();
    bezel.material.base_color = [0.009, 0.013, 0.019, 1.];
    bezel.material.metallic = 0.35;
    bezel.material.roughness = 0.51;
    bezel.material.clearcoat = 0.;
    metal.material.roughness = 0.32;
    for mut mesh in [metal, bezel].into_iter().chain(cards) {
        for p in &mut mesh.positions {
            p[0] = x * 0.001 + p[0] * scale;
            // The lockdown bar covers the first 36 mm in the low camera.
            p[1] = y * 0.001 + (p[1] + 0.012) * scale;
            // Keep the tray underside clear of the return and the paper
            // on its unscaled plane. Only the proud part follows the
            // print scale, preserving sight lines on narrow custom decks.
            if p[2] > 0.044 {
                p[2] = 0.044 + (p[2] - 0.044) * scale;
            }
            p[2] += z * 0.001;
        }
        out.push(mesh);
    }
}

/// Folded return tray. All sections run counter-clockwise around the
/// same 150 × 60 mm print. Widths are half-extents in mm from the centre.
fn edge(x: f32, w: f32, h: f32, cut: f32) -> [[f32; 2]; 8] {
    let y = 59.;
    [
        [x - w + cut, y - h],
        [x + w - cut, y - h],
        [x + w, y - h + cut],
        [x + w, y + h - cut],
        [x + w - cut, y + h],
        [x - w + cut, y + h],
        [x - w, y + h - cut],
        [x - w, y - h + cut],
    ]
}

fn sleeve(kit: &mut Kit, center: f32, custom: bool) {
    // A full-width base supports the print, including the corners
    // under the diagonal lip. Author overrides keep the entire image.
    let cut = if custom { 0.7 } else { 4. };
    kit.slab(BLACK, 34., 9.7, &edge(center, 78.3, 33.5, cut + 2.));
    let section = |[w, h, z, corner]: [f32; 4]| edge(center, w, h, corner).map(|[x, y]| [x, y, z]);
    let rings = [
        [78.3, 33.5, 43.7, cut + 2.],
        [78.1, 33.1, 44.8, cut + 1.8],
        [77.5, 32.5, 45.3, cut + 1.5],
        [76.1, 31.1, 45.3, cut + 0.7],
        [75.5, 30.5, 44.7, cut],
        [75.5, 30.5, 44.1, cut],
    ]
    .map(section);
    for pair in rings.windows(2) {
        for i in 0..8 {
            let j = (i + 1) % 8;
            kit.face(BLACK, &[pair[0][i], pair[0][j], pair[1][j], pair[1][i]]);
        }
    }
    // Spring clips wrap over the rolled edge. A narrow bright crease
    // and two shallow pressed ribs break up the stamped black reveal.
    for side in [-1., 1.] {
        let x = center + side * 76.8;
        for y in [42., 76.] {
            let profile = [
                [78., 41.5],
                [78.5, 42.],
                [78.5, 45.1],
                [77.6, 45.9],
                [76.2, 45.9],
                [75.3, 45.2],
                [75.3, 44.5],
            ];
            for pair in profile.windows(2) {
                let at = |[r, z]: [f32; 2], d: f32| [center + r * side, y + d * side, z];
                kit.face(
                    STEEL,
                    &[
                        at(pair[0], -3.),
                        at(pair[0], 3.),
                        at(pair[1], 3.),
                        at(pair[1], -3.),
                    ],
                );
            }
            kit.block(BLACK, [x, y, 45.85], [1.1, 1.1, 0.12]);
        }
        for offset in [-1., 1.] {
            let y = 59. + 31.8 * side;
            kit.block(STEEL, [center + offset * 52., y, 45.28], [16., 0.45, 0.22]);
        }
    }
}

/// A long drain guide can pass under the card holder. Step down the
/// straight return beneath the tray, retaining its full height from the
/// tray to the outlane. Only handle plain generated vertical quads with
/// the drain end at the foot of the playfield. Leave custom meshes,
/// the collision wall and the visible ball path intact.
fn fit_return(rail: &mut VisualMesh, origin: Point, center: f32, scale: f32) {
    if !rail.name.starts_with("visual:walls[")
        || !rail.uvs.is_empty()
        || rail.normals.len() != rail.positions.len()
    {
        return;
    }
    // A return can be the final segment of a longer generated wall.
    // All preceding quads must retain their original vertices and indices.
    let Some(&[a, b, c, d]) = rail.positions.last_chunk::<4>() else {
        return;
    };
    let start = rail.positions.len() - 4;
    let quad = [0, 1, 2, 0, 2, 3].map(|i| start as u32 + i);
    if !start.is_multiple_of(4) || !rail.indices.ends_with(&quad) {
        return;
    }
    let edge = origin[1] + 0.105 * scale;
    let clearance = origin[2] + 0.029;
    if a[..2] != d[..2]
        || b[..2] != c[..2]
        || a[2] != b[2]
        || c[2] != d[2]
        || b[1] < origin[1]
        || b[1] > origin[1] + 0.038 * scale
        || b[2] != origin[2]
        || a[1] <= edge
        || c[2] <= clearance
        || [a, b, c, d].iter().any(|&p| transform(&rail.model, p) != p)
    {
        return;
    }
    let x = b[0] + (a[0] - b[0]) * ((edge - b[1]) / (a[1] - b[1]));
    let mid = origin[0] + center * 0.001 * scale;
    // A guide can enter the tray from the inner edge and end just
    // outside it under the lockdown bar. Test the whole horizontal span.
    let half = 0.0785 * scale;
    if x.min(b[0]) < mid + half && x.max(b[0]) > mid - half {
        rail.positions[start + 2][2] = clearance;
        rail.positions
            .extend([[x, edge, clearance], [x, edge, c[2]]]);
        rail.normals.extend([rail.normals[start]; 2]);
        rail.indices.truncate(rail.indices.len() - 3);
        rail.indices
            .extend([0, 2, 4, 0, 4, 5, 0, 5, 3].map(|i| start as u32 + i));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeves_clear_returns_and_do_not_obscure_print() {
        for (width, xl) in [(514., false), (560., true), (257., false)] {
            for custom in [true, false] {
                let mut meshes = Vec::new();
                place(
                    [0.; 3],
                    [width * 0.001, 1.07, 0.],
                    xl,
                    [Some(0), Some(1)],
                    [custom; 2],
                    true,
                    &mut meshes,
                );
                assert_eq!(meshes.len(), 4);
                let scale = (width / 514.).min(1.);
                let mut triangles = 0;
                for holder in &meshes[..2] {
                    assert!(!holder.is_textured());
                    triangles += holder.indices.len() / 3;
                    for &[_, y, z] in &holder.positions {
                        assert!(y <= 0.10451 * scale);
                        assert!((0.03399..0.0461).contains(&z));
                    }
                    for tri in holder.indices.chunks_exact(3) {
                        let pts = [tri[0], tri[1], tri[2]].map(|i| holder.positions[i as usize]);
                        for card in &meshes[2..] {
                            let [x, y, z] = card.positions[0];
                            let [right, back, _] = card.positions[2];
                            if pts.iter().all(|p| p[2] < z) {
                                continue;
                            }
                            // Test the entire face for custom art viewed head-on.
                            // Also guard the text-safe area against the raised
                            // lip and clips at player and three-quarter angles.
                            for (sx, sy) in [(0., 0.), (0.55, 0.8), (-0.55, 0.8)] {
                                let inset = if custom && sy == 0. {
                                    0.
                                } else {
                                    0.003 * scale
                                };
                                let face = pts.map(|p| {
                                    let height = (p[2] - z).max(0.);
                                    [p[0] - height * sx, p[1] + height * sy]
                                });
                                // Separating axes of the aperture: its four
                                // sides and its four diagonal corner cuts.
                                let outside = [-1., 0., 1.].iter().any(|&a| {
                                    [-1., 0., 1.].iter().any(|&b| {
                                        if a == 0. && b == 0. {
                                            return false;
                                        }
                                        let edge = |v: f32, lo: f32, hi: f32| {
                                            if v > 0. { hi - inset } else { lo + inset }
                                        };
                                        let bound = a * edge(a, x, right) + b * edge(b, y, back);
                                        face.iter().all(|p| a * p[0] + b * p[1] >= bound - 1e-6)
                                    })
                                });
                                assert!(
                                    outside,
                                    "{width} mm custom={custom}, {face:?} crosses ink"
                                );
                            }
                        }
                    }
                }
                assert!(triangles < 600);
            }
        }
    }
}
