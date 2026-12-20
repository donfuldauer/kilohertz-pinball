//! Period trim for the generated standard cabinet. The score instrument,
//! never a table name, selects the treatment. Authored GLBs and custom
//! cabinet designs stay untouched.
use super::super::{
    BACKBOX_DISPLAY_NODE, BACKBOX_TRANSLITE_NODE, CabinetGeometry, DisplayAssets, ImageData,
    VisualMesh, cabinet,
};
use super::{BLACK, IVORY, Kit, MaterialKind, PAINT, STEEL};
use pin_render::displays::{Instrument, LayerKind, SCORE_SCENE, ScoreDisplayConfig};

pub(in super::super) fn style(assets: Option<&DisplayAssets>) -> Option<Instrument> {
    let a = assets?;
    if !matches!(a.score, ScoreDisplayConfig::Lcd(_)) {
        return None;
    }
    let score = a.scenes.get(a.scenes.id_of(SCORE_SCENE)?)?;
    score.layers.iter().find_map(|layer| match layer.kind {
        LayerKind::Instrument { kind, .. } => Some(kind),
        _ => None,
    })
}

pub(in super::super) fn active(meshes: &[VisualMesh]) -> bool {
    meshes.iter().any(|m| m.name == "period:frame:0")
}

pub(in super::super) fn meter_geometry(g: &CabinetGeometry) -> CabinetGeometry {
    let mut meter = g.clone();
    meter.backbox.score_display.height = 180.;
    meter
}

fn veneer(images: &mut Vec<ImageData>) -> usize {
    let mut pixels = Vec::with_capacity(256 * 64 * 4);
    for y in 0..64 {
        for x in 0..256 {
            let u = x as f32 * std::f32::consts::TAU / 256.;
            let v = y as f32 * std::f32::consts::TAU / 64.;
            let ring = v * 7. + 0.8 * (u + v).sin() + 0.28 * (2. * u).cos();
            let grain =
                218. + 16. * ring.sin() + 7. * (2. * ring).cos() + 9. * (v * 27. + u * 2.).cos();
            pixels.extend([grain as u8, grain as u8, grain as u8, 255]);
        }
    }
    images.push(ImageData {
        width: 256,
        height: 64,
        rgba8: pixels,
    });
    images.len() - 1
}

fn finish(m: &mut VisualMesh, color: [f32; 3], metal: bool) {
    m.material = if metal {
        MaterialKind::BrushedSteel
    } else {
        MaterialKind::PaintedWood
    }
    .params();
    m.material.base_color[..3].copy_from_slice(&color);
    m.material.roughness = if metal { 0.28 } else { 0.39 };
    m.material.clearcoat = 0.18;
    m.base_color_image = None;
    m.emissive_image = None;
    m.uvs.clear();
}

fn wood(m: &mut VisualMesh, index: usize, tint: [f32; 3]) {
    finish(m, tint, false);
    m.base_color_image = Some(index);
    m.uvs = m
        .positions
        .iter()
        .zip(&m.normals)
        .map(|(p, n)| {
            if n[2].abs() > 0.5 {
                if m.name.starts_with("cabinet.rail") {
                    [p[1] * 2., p[0] * 7.]
                } else {
                    [p[0] * 2., p[1] * 7.]
                }
            } else {
                [(p[0] + p[1]) * 2., p[2] * 7.]
            }
        })
        .collect();
}

fn meter_frame(kind: Instrument, y: f32, z: f32, width: f32) -> Kit {
    let paint = match kind {
        Instrument::Tally => [0.36, 0.105, 0.028],
        Instrument::Reels => [0.019, 0.19, 0.10],
        Instrument::SevenSegment => [0.34, 0.012, 0.029],
        Instrument::Alphanumeric => [0.038, 0.037, 0.054],
        Instrument::ScoreLamps => [0.11, 0.16, 0.30],
    };
    let mut kit = Kit::new(paint);
    // Continuous fascia behind the lit panel. The two side sections are
    // painted fan ornaments on the early games, grille slots on later ones.
    kit.block(PAINT, [0., y + 8., z - 100.], [width, 16., 200.]);
    for s in [-1., 1.] {
        kit.block(STEEL, [0., y - 3., z + 93. * s - 3.], [332., 6., 6.]);
        kit.block(STEEL, [163. * s, y - 3., z - 90.], [6., 6., 180.]);
        kit.block(
            STEEL,
            [s * (width * 0.5 - 11.), y - 1., z - 100.],
            [6., 3., 200.],
        );
        let x = s * (width * 0.25 + 78.);
        match kind {
            Instrument::Tally | Instrument::Reels | Instrument::ScoreLamps => {
                let r = if kind == Instrument::Tally { 54. } else { 42. };
                for j in 0..12 {
                    let a = j as f32 * std::f32::consts::TAU / 12.;
                    let (sn, cs) = a.sin_cos();
                    let at = |d: f32| [x + cs * d, y - 2., z + sn * d];
                    kit.rod(IVORY, 2., at(r * 0.77), at(r * 1.23));
                }
                kit.prism::<32>(STEEL, r * 0.68, [x, y - 0.4, z], [x, y - 4., z]);
                kit.prism::<32>(PAINT, r * 0.59, [x, y - 4., z], [x, y - 5., z]);
                kit.prism::<12>(IVORY, r * 0.24, [x, y - 5., z], [x, y - 6., z]);
                for dy in [-1., 1.] {
                    kit.block(IVORY, [x, y - 0.65, z + dy * 79. - 1.5], [135., 2., 3.]);
                }
            }
            Instrument::SevenSegment | Instrument::Alphanumeric => {
                for j in -5..=5 {
                    let w = 125. - 1.8 * (j * j) as f32;
                    let z = z + 12. * j as f32;
                    kit.block(BLACK, [x, y - 1., z], [w, 3., 7.]);
                    kit.block(STEEL, [x, y - 2., z], [w, 1.5, 1.25]);
                }
            }
        }
    }
    kit
}

// A freestanding square oak base with brass ferrules and stretcher rails.
fn legs(kit: &mut Kit, g: &CabinetGeometry) {
    let floor = -cabinet::room_from_cabinet(g)[3][2] * 1000.;
    let end = g.body.length;
    for s in [-1., 1.] {
        let x = s * (g.body.width * 0.5 - 24.);
        for y in [24., end - 24.] {
            let top = g.body_bottom_height_mm(f64::from(x), f64::from(y)) as f32 + 14.;
            kit.block(PAINT, [x, y, floor + 14.], [46., 46., top - floor - 14.]);
            kit.block(STEEL, [x, y, floor], [48., 48., 26.]);
            kit.block(STEEL, [x, y, top - 57.], [49., 49., 10.]);
        }
        kit.block(PAINT, [x, end * 0.5, floor + 128.], [25., end - 48., 38.]);
    }
    for y in [24., end - 24.] {
        kit.block(PAINT, [0., y, floor + 176.], [g.body.width - 50., 25., 38.]);
    }
}

pub(in super::super) fn fit(
    kind: Instrument,
    g: &CabinetGeometry,
    meshes: &mut Vec<VisualMesh>,
    images: &mut Vec<ImageData>,
) {
    let b = &g.backbox;
    let size = &b.score_display;
    if !g.art.is_empty()
        || size.width != 320.
        || size.height != 80.
        || size.centre_v != 100.
        || b.speaker_panel_height != 200.
        || b.width != 730.
        || b.translite_opening.width != 656.
        || b.translite_opening.height != 449.
        || g.body.width != 560.
        || g.body.length != 1315.
        || !meshes
            .iter()
            .any(|m| m.name == BACKBOX_DISPLAY_NODE && m.positions.len() == 4)
    {
        return;
    }
    // Light-box score lamps predate reels: the same early wood and brass.
    let early = matches!(
        kind,
        Instrument::Tally | Instrument::Reels | Instrument::ScoreLamps
    );
    let oak = match kind {
        Instrument::Tally => [0.55, 0.186, 0.049],
        Instrument::Reels => [0.47, 0.215, 0.062],
        Instrument::SevenSegment => [0.19, 0.061, 0.025],
        Instrument::Alphanumeric => [0.054, 0.059, 0.076],
        Instrument::ScoreLamps => [0.52, 0.20, 0.055],
    };
    let trim = if early {
        [0.91, 0.57, 0.19]
    } else {
        [0.71, 0.73, 0.75]
    };
    let grain = veneer(images);
    let y = b.front_y;
    let z = g.floor_height_mm(0., f64::from(y), f64::from(b.bottom_z + size.centre_v)) as f32;
    let mut kit = meter_frame(kind, y, z, b.width);
    if kind == Instrument::Tally {
        legs(&mut kit, g);
    }
    meshes.retain_mut(|m| {
        let name = m.name.as_str();
        if matches!(
            name,
            "cabinet.button.action"
                | "cabinet.backbox.grilles"
                | "cabinet.backbox.hinge"
                | "cabinet.backbox.speaker_panel"
        ) || (kind == Instrument::Tally
            && (name.starts_with("cabinet.leg.") || name.ends_with("_flipper")))
        {
            return false;
        }
        match name {
            BACKBOX_DISPLAY_NODE => {
                for p in &mut m.positions {
                    p[2] = z * 0.001 + (p[2] - z * 0.001) * 2.25;
                    p[1] = (y - 1.) * 0.001;
                }
            }
            BACKBOX_TRANSLITE_NODE => {
                let centre = (z + 339.5) * 0.001;
                for p in &mut m.positions {
                    p[0] *= 0.948;
                    p[2] = centre + 0.946 * (p[2] - centre);
                    p[1] -= 0.016;
                }
            }
            "cabinet.backbox.shell" | "cabinet.backbox.translite_frame" | "cabinet.body.rear" => {
                wood(m, grain, oak)
            }
            "cabinet.lockdown_bar" | "cabinet.rail.left" | "cabinet.rail.right" => {
                if early {
                    wood(m, grain, oak)
                } else {
                    let color = if kind == Instrument::Alphanumeric {
                        [0.10, 0.13, 0.18]
                    } else {
                        trim
                    };
                    finish(m, color, true);
                }
            }
            "cabinet.blade.left" | "cabinet.blade.right" if early => wood(m, grain, oak),
            "cabinet.button.start"
            | "cabinet.button.left_flipper"
            | "cabinet.button.right_flipper" => {
                finish(
                    m,
                    if early {
                        [0.94, 0.80, 0.54]
                    } else {
                        [0.82, 0.055, 0.012]
                    },
                    false,
                );
                for p in &mut m.positions {
                    for x in p {
                        *x *= 0.78;
                    }
                }
            }
            "cabinet.plunger.housing" => finish(m, trim, true),
            "cabinet.plunger.rod" if early => wood(m, grain, oak),
            _ => {}
        }
        true
    });
    for (i, mut m) in kit.parts.into_iter().enumerate() {
        if m.indices.is_empty() {
            continue;
        }
        m.name = format!("period:frame:{i}");
        if i == STEEL {
            finish(&mut m, trim, true)
        }
        if i == PAINT && kind == Instrument::Tally {
            wood(&mut m, grain, oak)
        }
        meshes.push(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<VisualMesh> {
        let mut kit = Kit::new([0.3; 3]);
        kit.block(PAINT, [0.; 3], [20.; 3]);
        let part = kit.parts[PAINT].clone();
        let mut display = part.clone();
        display.name = BACKBOX_DISPLAY_NODE.into();
        display.positions = vec![
            [-0.16, 0., 1.26],
            [0.16, 0., 1.26],
            [0.16, 0., 1.34],
            [-0.16, 0., 1.34],
        ];
        let mut meshes = vec![display];
        for name in [
            "cabinet.leg.front_left",
            "cabinet.rail.left",
            "cabinet.button.left_flipper",
            "cabinet.button.action",
            "cabinet.button.start",
        ] {
            let mut m = part.clone();
            m.name = name.into();
            meshes.push(m);
        }
        meshes
    }

    #[test]
    fn period_controls_wood_and_meter_match_the_instrument() {
        let g = CabinetGeometry::default_preset().unwrap();
        for kind in [
            Instrument::Tally,
            Instrument::Reels,
            Instrument::SevenSegment,
            Instrument::Alphanumeric,
            Instrument::ScoreLamps,
        ] {
            let mut meshes = fixture();
            let mut images = vec![];
            fit(kind, &g, &mut meshes, &mut images);
            assert!(active(&meshes));
            let has = |name: &str| meshes.iter().any(|m| m.name == name);
            assert!(has("cabinet.button.start") && !has("cabinet.button.action"));
            assert_eq!(
                has("cabinet.button.left_flipper"),
                kind != Instrument::Tally
            );
            assert_eq!(has("cabinet.leg.front_left"), kind != Instrument::Tally);
            let rail = meshes
                .iter()
                .find(|m| m.name == "cabinet.rail.left")
                .unwrap();
            assert_eq!(
                rail.is_textured(),
                matches!(
                    kind,
                    Instrument::Tally | Instrument::Reels | Instrument::ScoreLamps
                )
            );
            assert!(rail.uvs.iter().flatten().all(|v| v.is_finite()));
            let p = &meshes[0].positions;
            assert!(((p[1][0] - p[0][0]) / (p[2][2] - p[1][2]) - 16. / 9.).abs() < 1e-5);
        }
    }

    #[test]
    fn custom_opening_is_not_resized() {
        let mut g = CabinetGeometry::default_preset().unwrap();
        g.backbox.score_display.width = 330.;
        let mut meshes = fixture();
        let mut images = vec![];
        fit(Instrument::Reels, &g, &mut meshes, &mut images);
        assert_eq!(meshes, fixture());
        assert!(images.is_empty());
    }
}
