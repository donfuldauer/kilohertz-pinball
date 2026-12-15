//! REQ-VIS-002/007: check the actual shipped plan lines against moving
//! tapered and curved rubber. Use independent circular sections of each bat.
use super::super::{Kit, TableManifest};
use super::{VisualMesh, relieve};
use pin_core::schema::table::{FlipperDef, FlipperShapeDef};
use std::{fs, path::Path};

fn sweep(f: &FlipperDef, m: &VisualMesh) -> f32 {
    let [a, b] = [0, 1].map(|i| m.positions[i].map(|x| x * 1000.));
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let mut gap = f32::INFINITY;
    for i in 0..=100 {
        let (s, c) = (f.rest_angle_deg + f.sweep_angle_deg * i as f32 / 100.)
            .to_radians()
            .sin_cos();
        for j in 0..=200 {
            let t = j as f32 / 200.;
            let (u, v, r) = match f.shape {
                FlipperShapeDef::StraightCapsule {
                    length,
                    base_radius,
                    tip_radius,
                } => (length * t, 0., base_radius + (tip_radius - base_radius) * t),
                FlipperShapeDef::CurvedBanana {
                    arc_radius,
                    arc_sweep_deg,
                    tube_radius,
                    ..
                } => {
                    let (sin, cos) = (arc_sweep_deg * t).to_radians().sin_cos();
                    (arc_radius * sin, arc_radius * (1. - cos), tube_radius)
                }
            };
            let x = f.base_position[0] + c * u - s * v - a[0];
            let y = f.base_position[1] + s * u + c * v - a[1];
            let along = ((dx * x + dy * y) / (dx * dx + dy * dy)).clamp(0., 1.);
            gap = gap.min((x - dx * along).hypot(y - dy * along) - r);
        }
    }
    gap
}

#[test]
fn stock_pivots_are_clear_through_the_stroke() {
    for (dir, indices) in [
        ("greybox", &[5][..]),
        ("apex_circuit", &[5, 6]),
        ("sky_deck", &[4]),
        ("feature_lab", &[5, 6]),
        ("generations/bell_garden", &[6, 7]),
        ("generations/deep_current", &[6, 7]),
        ("generations/night_post", &[6, 7]),
        ("generations/solar_relay", &[6, 7]),
        ("generations/penny_fair", &[]),
    ] {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tables")
            .join(dir);
        let mut src = fs::read_to_string(p.join("table.toml")).unwrap();
        if p.join("geometry.toml").is_file() {
            src.push_str(&fs::read_to_string(p.join("geometry.toml")).unwrap());
        }
        let t = TableManifest::from_toml_str(&src).unwrap();
        let layout =
            pin_tablegen::layout::parse_layout(&fs::read_to_string(p.join("layout.toml")).unwrap())
                .unwrap();
        let mut changed = Vec::new();
        for (i, wall) in layout.walls.iter().enumerate() {
            let [a, b] = wall.points.as_slice() else {
                continue;
            };
            let mut kit = Kit::new([1.; 3]);
            let h = layout.playfield.wall_height;
            kit.face(
                0,
                &[
                    [a[0], a[1], 0.],
                    [b[0], b[1], 0.],
                    [b[0], b[1], h],
                    [a[0], a[1], h],
                ],
            );
            let mut m = kit.parts[0].clone();
            m.name = format!("visual:walls[{i}]");
            let original = m.clone();
            relieve(&mut m, &t, dir.starts_with("generations/"));
            if m == original {
                continue;
            }
            changed.push(i);
            // Pick the bat by the side of the playfield, independently
            // of the order in which the author numbered the guides.
            let f = &t.flippers[usize::from(a[0] > layout.playfield.width * 0.5)];
            let gap = sweep(f, &m);
            assert!(
                sweep(f, &original) < 0. && gap > 0.5,
                "{dir} wall {i}: {gap}"
            );
            // The cut must not move the contact plane or hide any point
            // accessible to a rolling 27 mm ball.
            for j in 0..2 {
                let dx = m.positions[j][0] * 1000. - a[0];
                let dy = m.positions[j][1] * 1000. - a[1];
                assert!((dx * (b[1] - a[1]) - dy * (b[0] - a[0])).abs() < 0.01);
                let x = m.positions[j][0] - original.positions[j][0];
                let y = m.positions[j][1] - original.positions[j][1];
                let radius = match f.shape {
                    FlipperShapeDef::StraightCapsule { base_radius, .. } => base_radius,
                    FlipperShapeDef::CurvedBanana { tube_radius, .. } => tube_radius,
                };
                // At the most distant cut point, even a ball tangent to
                // the wall must still overlap the bat's heel.
                if x != 0. || y != 0. {
                    let p = m.positions[j];
                    let rx = p[0] * 1000. - f.base_position[0];
                    let ry = p[1] * 1000. - f.base_position[1];
                    let nx = a[1] - b[1];
                    let ny = b[0] - a[0];
                    for k in [-13.5, 13.5] {
                        let offset = k / nx.hypot(ny);
                        assert!((rx + nx * offset).hypot(ry + ny * offset) < radius + 13.5);
                    }
                }
            }
            let mut custom = t.clone();
            custom.meta.id = "custom".into();
            let mut copy = original.clone();
            relieve(&mut copy, &custom, false);
            assert_eq!(copy, original);
        }
        assert_eq!(changed, indices, "{dir}");
    }
}
