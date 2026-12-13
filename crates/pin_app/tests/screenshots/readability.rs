//! Project physical art and raised surfaces from their actual render meshes.
//! The archive also contains the source-resolution apron prints for inspection.
use super::{CameraPreset, MachineFrame, RgbaImage, TableVisuals, regions};
use pin_render::pbr::PbrCamera;
use std::path::Path;

const CARDS: [&str; 2] = ["img_apron_score", "img_apron_instructions"];

// Project the vertical return guides straight down onto the printed stock.
// Clip each triangle edge against the card's XY rectangle above its face.
// Even a thin guide through a line of text can pass an average-contrast test.
fn check_rail_clearance(visuals: &TableVisuals, name: &str, lo: [f64; 3], hi: [f64; 3]) {
    let intersects = |a: [f64; 3], b: [f64; 3]| {
        let (mut near, mut far) = (0.0f64, 1.0f64);
        for i in 0..3 {
            let limit = if i == 2 { f64::INFINITY } else { hi[i] };
            let delta = b[i] - a[i];
            if delta == 0.0 {
                if a[i] < lo[i] || a[i] > limit {
                    return false;
                }
            } else {
                let u = (lo[i] - a[i]) / delta;
                let v = (limit - a[i]) / delta;
                near = near.max(u.min(v));
                far = far.min(u.max(v));
            }
        }
        near <= far
    };
    for rail in visuals
        .meshes
        .iter()
        .filter(|m| m.name.starts_with("visual:walls["))
    {
        for tri in rail.indices.chunks_exact(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| {
                regions::apply_point(&rail.model, rail.positions[i as usize].map(f64::from))
            });
            assert!(
                !intersects(a, b) && !intersects(b, c) && !intersects(c, a),
                "{} obscures {name}: {a:?} {b:?} {c:?}",
                rail.name
            );
        }
    }
}

pub(super) fn prints(visuals: &TableVisuals, out: &Path) {
    std::fs::create_dir_all(out).unwrap();
    let cards = CARDS.map(|name| {
        let mesh = visuals
            .meshes
            .iter()
            .find(|m| m.name == name)
            .expect("missing apron card");
        assert!(mesh.is_textured(), "{name} must have UVs");
        let corner = |i: usize| regions::apply_point(&mesh.model, mesh.positions[i].map(f64::from));
        check_rail_clearance(visuals, name, corner(0), corner(2));
        let im = &visuals.images[mesh.base_color_image.unwrap()];
        let mut luma: Vec<_> = im
            .rgba8
            .chunks_exact(4)
            .filter(|p| p[3] >= 128)
            .map(|p| regions::luma_lin(std::array::from_fn(|k| regions::srgb_to_linear(p[k]))))
            .collect();
        assert!(luma.len() >= 256, "empty print on {name}");
        luma.sort_unstable_by(f64::total_cmp);
        // Reject faint ink or a blank print even if a few outliers are black.
        let contrast = (luma[luma.len() * 99 / 100] + 0.05) / (luma[luma.len() / 100] + 0.05);
        eprintln!(
            "{name} {}x{} ink contrast p99/p01 {contrast:.2}, minimum 4.5",
            im.width, im.height
        );
        assert!(contrast >= 4.5, "{name} ink contrast {contrast:.2}");
        image::save_buffer(
            out.join(format!("{name}.png")),
            &im.rgba8,
            im.width,
            im.height,
            image::ColorType::Rgba8,
        )
        .unwrap();
        im
    });
    assert!(cards[0].rgba8 != cards[1].rgba8, "duplicated apron art");
}

pub(super) fn machine_details(
    visuals: &TableVisuals,
    frame: &MachineFrame,
    image: &RgbaImage,
    cam: &PbrCamera,
    preset: CameraPreset,
    sky_deck: bool,
) {
    let check_deck = sky_deck
        && matches!(
            preset,
            CameraPreset::Standard
                | CameraPreset::LeftThreeQuarter
                | CameraPreset::RightThreeQuarter
        );
    let check_prints = preset == CameraPreset::Standard;
    if !check_deck && !check_prints {
        return;
    }
    let mut nodes = Vec::new();
    let mut deck_name = None;
    for m in &visuals.meshes {
        let is_print = CARDS.contains(&m.name.as_str());
        if !(is_print && check_prints || check_deck && m.name.starts_with("decks[")) {
            continue;
        }
        let table: Vec<_> = m
            .positions
            .iter()
            .map(|p| regions::apply_point(&m.model, p.map(f64::from)))
            .collect();
        if !is_print {
            // REQ-TBL-001. Locate the upper right playfield, not the narrow transfer bridge.
            // Its rear edge extends left over the bridge. The front lip
            // still spans the right side above the lower playfield.
            if !table.iter().all(|p| p[2] >= 0.060)
                || !table.iter().any(|p| p[1] < 0.8 && p[0] >= 0.44)
                || !table.iter().any(|p| p[1] < 0.8 && p[0] <= 0.27)
                || !table.iter().any(|p| p[1] > 1.)
            {
                continue;
            }
            let front = table.iter().min_by(|a, b| a[1].total_cmp(&b[1])).unwrap();
            let project = |p| {
                regions::pixel(
                    cam,
                    regions::apply_point(&frame.room_from_table, p),
                    image.width,
                    image.height,
                )
                .unwrap()
            };
            let top = project(*front);
            let foot = project([front[0], front[1], 0.]);
            let rise = (top[0] - foot[0]).hypot(top[1] - foot[1]);
            eprintln!(
                "{} upper deck projected rise {rise:.1} px from {foot:?} to {top:?}, minimum 3 px",
                preset.name()
            );
            assert!(rise >= 3., "flattened upper playfield");
            deck_name = Some(m.name.as_str());
        }
        let points: Vec<_> = table
            .into_iter()
            .map(|p| regions::apply_point(&frame.room_from_table, p))
            .collect();
        let faces = m
            .indices
            .chunks_exact(3)
            .map(|t| {
                [
                    points[t[0] as usize],
                    points[t[1] as usize],
                    points[t[2] as usize],
                ]
            })
            .collect();
        nodes.push((m.name.clone(), faces));
    }
    let mask = regions::rasterise(&nodes, cam, image.width, image.height, &|_| false);
    let check = |name: &str| {
        let region = mask.region_of(name).erode(1);
        let sd = super::metrics::deviation(image, region.pixels());
        eprintln!(
            "{} {name}, {} pixels, SD {sd:.1}, minimum >5",
            preset.name(),
            region.count()
        );
        assert!(sd > 5., "flat {name}");
    };
    if check_deck {
        check(deck_name.expect("missing raised Sky Deck playfield"));
    }
    if check_prints {
        for name in CARDS {
            check(name);
        }
    }
}
