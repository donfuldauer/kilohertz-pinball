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
    place(lo, hi, xl_lane, slots, meshes);
}

fn place(
    lo: Point,
    hi: Point,
    xl_lane: bool,
    slots: [Option<usize>; 2],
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
    let mut cards = Vec::new();
    for (index, image) in slots.into_iter().enumerate() {
        let Some(image) = image else { continue };
        let center = centers[index];
        // The card tray extends to 104.5 mm, including the 12 mm
        // lockdown offset. Leave a half millimetre at its back edge.
        for rail in out.iter_mut() {
            fit_return(rail, lo, center, scale);
        }
        kit.block(BLACK, [center, 59., 34.], [157., 67., 8.]);
        kit.block(STEEL, [center, 59., 42.], [155., 65., 1.]);
        kit.block(BLACK, [center, 59., 43.], [153., 63., 0.6]);
        for side in [-1., 1.] {
            let edge = center + side * 76.;
            kit.block(STEEL, [edge, 59., 43.6], [1.8, 62., 1.2]);
            for v in [34., 84.] {
                kit.block(STEEL, [edge, v, 44.8], [2.5, 7., 0.6]);
            }
        }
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
        card.material.roughness = 0.9;
        card.base_color_image = Some(image);
        card.uvs = vec![[0., 1.], [1., 1.], [1., 0.], [0., 0.]];
        cards.push(card);
    }
    let [mut metal, mut bezel, ..] = kit.parts;
    metal.name = "apron_clips".into();
    bezel.name = "apron_bezel".into();
    for mut mesh in [metal, bezel].into_iter().chain(cards) {
        for p in &mut mesh.positions {
            p[0] = x * 0.001 + p[0] * scale;
            // The lockdown bar covers the first 36 mm in the low camera.
            p[1] = y * 0.001 + (p[1] + 0.012) * scale;
            p[2] += z * 0.001;
        }
        out.push(mesh);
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
