//! Measure the actual support triangles against the two running lines.
use super::*;

fn deck() -> TableManifest {
    TableManifest::from_toml_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tables/sky_deck/table.toml"
    )))
    .unwrap()
}

#[test]
fn stock_fixtures_follow_the_installed_track() {
    let table = deck();
    let fits = |t: &TableManifest| stock_wire(t, 1, &hardware::DECK_WIRE);
    assert!(fits(&table));
    for change in 0..4 {
        let mut custom = table.clone();
        let rail = custom
            .splines
            .iter_mut()
            .find(|s| s.id == "ramp_wire")
            .unwrap();
        match change {
            0 => rail.points[7][2] -= 2.,
            1 => rail.roll_deg = Some(vec![5.; rail.points.len()]),
            2 => rail.gauge = Some(15.),
            _ => rail.layer = 2,
        }
        assert!(!fits(&custom));
    }

    let mut table = TableManifest::from_toml_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tables/apex_circuit/table.toml"
    )))
    .unwrap();
    assert!(circuit::fitted(&table));
    let arch = table
        .splines
        .iter()
        .position(|s| s.id == "ramp_entry_arch")
        .unwrap();
    table.splines[arch].points[1][2] -= 1.;
    assert!(!circuit::fitted(&table));
    table.splines[arch].points[1][2] += 1.;
    table
        .part_styles
        .iter_mut()
        .find(|s| s.id == "apex_ramp_wall")
        .unwrap()
        .height = Some(35.);
    assert!(!circuit::fitted(&table));
}

#[test]
fn slotted_slide_requires_the_matching_actuator_and_both_rails() {
    let table = deck();
    assert!(bridge::fitted(&table));
    for name in ["landing_left", "landing_crown"] {
        let mut altered = table.clone();
        let rail = altered.splines.iter_mut().find(|s| s.id == name).unwrap();
        rail.points[1][0] += 1.;
        assert!(!bridge::fitted(&altered));
        let mut missing = table.clone();
        missing
            .parts
            .retain(|p| p.bind.as_deref().and_then(|b| b.strip_prefix("splines:")) != Some(name));
        assert!(!bridge::fitted(&missing));
    }
    let mut longer = table;
    let blade = longer
        .mechs
        .iter_mut()
        .find(|m| m.id == "bridge_blade")
        .unwrap();
    blade.stroke = Some(40.);
    assert!(!bridge::fitted(&longer));
}

#[test]
fn outlet_clears_the_scattered_exit_and_both_running_surfaces() {
    let mut table = deck();
    let mut kit = Kit::new([1.; 3]);
    kit.outlet(&table);
    let r = pin_core::builtin_profile("standard_steel")
        .unwrap()
        .radius_m();
    let clearance = r + 0.003; // maximum lateral VUK scatter in the stock game
    for material in [STEEL, BLACK] {
        let m = &kit.parts[material];
        assert!(!m.indices.is_empty());
        for tri in m.indices.chunks_exact(3) {
            let pts = [0, 1, 2].map(|i| {
                let [x, y, z] = m.positions[tri[i] as usize];
                assert!(z < 0.065 && z > 2. * r);
                [x - 0.450, y - 0.960]
            });
            // The radial direction through the diagonal separates the
            // whole triangle from the swept disc, including the chord.
            let x = pts[0][0] + pts[2][0];
            let y = pts[0][1] + pts[2][1];
            let length = x.hypot(y);
            assert!(pts.iter().all(|p| p[0] * x + p[1] * y > clearance * length));
        }
    }
    table
        .mechs
        .iter_mut()
        .find(|m| m.id == "vuk")
        .unwrap()
        .exit_layer = Some(0);
    let mut kit = Kit::new([1.; 3]);
    kit.outlet(&table);
    assert!(kit.parts.iter().all(|m| m.indices.is_empty()));
}

#[test]
fn entry_cap_leaves_the_rolling_aperture_open() {
    let mut kit = Kit::new([1.; 3]);
    kit.enclosure();
    let mut sill = f32::INFINITY;
    for part in &kit.parts {
        for tri in part.indices.chunks_exact(3) {
            let p = [0, 1, 2].map(|i| part.positions[tri[i] as usize]);
            // All trims spanning the entry plane, excluding the floor print.
            if p.iter().any(|v| v[1] >= 0.592)
                && p.iter().any(|v| v[1] <= 0.597)
                && p.iter().any(|v| v[2] > 0.001)
            {
                for v in p {
                    sill = sill.min(v[2]);
                }
            }
        }
    }
    assert!((sill - 0.031).abs() < 1e-6, "arch underside {sill} m");
}

#[test]
fn folded_saddles_clear_the_ball_across_the_grade() {
    let mut kit = Kit::new([1.; 3]);
    kit.saddles();
    let m = &kit.parts[STEEL];
    let r = pin_core::builtin_profile("standard_steel")
        .unwrap()
        .radius_m()
        * 1000.;
    let centre = (r * r - 6.5_f32.powi(2)).sqrt();
    for span in hardware::DECK_WIRE[3..].windows(3) {
        let [x, y, z] = span[1];
        let grade = (span[2][2] - span[0][2]) / (span[2][1] - span[0][1]);
        // Project down the track. Each folded strip projects to a
        // segment, so the nearest point can be between two vertices.
        let project = |i: u32| {
            let [a, b, c] = m.positions[i as usize].map(|k| k * 1000.);
            [a - x, (c - z - (b - y) * grade) / grade.hypot(1.) - centre]
        };
        let mut gap = f32::INFINITY;
        for tri in m.indices.chunks_exact(3) {
            if (m.positions[tri[0] as usize][1] * 1000. - y).abs() > 4. {
                continue;
            }
            for i in 0..3 {
                let [u, v] = project(tri[i]);
                let [a, b] = project(tri[(i + 1) % 3]);
                let (du, dv) = (a - u, b - v);
                let t = (-(u * du + v * dv) / (du * du + dv * dv).max(1e-9)).clamp(0., 1.);
                gap = gap.min((u + t * du).hypot(v + t * dv) - r);
            }
        }
        // The outer tabs meet the 1.25 mm radius wires. A missing or
        // arbitrarily low mounting bracket must also fail this check.
        assert!(
            (0.85..1.12).contains(&gap),
            "saddle at {y} mm, gap {gap} mm"
        );
    }
}
