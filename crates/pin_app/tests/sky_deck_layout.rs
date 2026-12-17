//! KP-039, Sky Deck. Apply the reference cabinet, art and physical checks to the built table.
mod sky_deck_support;

use pin_assets::{Vfs, load_gltf};
use pin_core::schema::LayoutManifest;
use pin_core::schema::cabinet::{CabinetManifest, TableEnvelope, playfield_attitude};
use pin_core::schema::table::{FlipperShapeDef, TableManifest};
use sky_deck_support::{sky_deck_bundle, sky_deck_src};

/// Ball diameter, mm.
const D: f32 = 27.0;

/// Count the complete installation. The carrier, stays and rolled
/// backs need the exported moving blade and guide geometry to appear.
#[test]
fn req_tbl_001_scenery_budget_includes_the_fitted_bridge() {
    use pin_app::orchestrator::{TableVisuals, validate_table};
    sky_deck_support::on_big_stack(|| {
        let checked = validate_table(sky_deck_bundle()).unwrap();
        let view = TableVisuals::of(&checked);
        let meshes = &view.meshes;
        let arm = meshes
            .iter()
            .find(|m| m.name == "mech:bridge_blade.arm")
            .unwrap();
        // The rectangular blade has 12 triangles. A working slide
        // carries a shaft in the same moving draw.
        assert!(arm.indices.len() / 3 > 12);
        let scenery = meshes.iter().filter(|m| m.name.starts_with("scenery_"));
        assert_eq!(scenery.clone().count(), 6);
        let triangles = scenery.map(|m| m.indices.len() / 3).sum::<usize>();
        assert!(triangles < 8000, "{triangles} scenic triangles");
    });
}

fn layout() -> LayoutManifest {
    let text = std::fs::read_to_string(sky_deck_src().join("layout.toml")).unwrap();
    LayoutManifest::from_toml_str(&text).unwrap()
}

fn table() -> TableManifest {
    let text = std::fs::read_to_string(sky_deck_src().join("table.toml")).unwrap();
    TableManifest::from_toml_str(&text).unwrap()
}

fn glass_mm() -> f32 {
    let text = std::fs::read_to_string(sky_deck_bundle().join("glass.toml")).unwrap();
    let g: toml::Value = toml::from_str(&text).unwrap();
    g["height"].as_float().unwrap() as f32
}

/// Highest z (mm) of each glb node whose name passes `keep`.
fn node_tops(keep: impl Fn(&str) -> bool) -> Vec<(String, f32)> {
    let vfs = Vfs::open(sky_deck_bundle()).unwrap();
    let scene = load_gltf(&vfs, "playfield.glb").unwrap();
    scene
        .meshes
        .iter()
        .filter(|m| keep(&m.name))
        .map(|m| {
            let top = m
                .positions
                .iter()
                .map(|p| {
                    let t = m.transform;
                    t[0][2] * p[0] + t[1][2] * p[1] + t[2][2] * p[2] + t[3][2]
                })
                .fold(f32::NEG_INFINITY, f32::max);
            (m.name.clone(), top * 1.0e3)
        })
        .collect()
}

/// REQ-VIS-001, REQ-VIS-006: both validators `pin_tablegen validate` runs
/// are clean on the built bundle (no clearance error or warning, no
/// undrawn collider, collider/visual mismatch or drawn pass-through).
#[test]
fn req_vis_001_006_validator_clean() {
    let vfs = Vfs::open(sky_deck_bundle()).unwrap();
    let clearance = pin_tablegen::clearance::validate_bundle(&vfs).unwrap();
    assert!(clearance.errors.is_empty(), "{:?}", clearance.errors);
    assert!(clearance.warnings.is_empty(), "{:?}", clearance.warnings);
    let visuals = pin_tablegen::parts::validate_bundle(&vfs).unwrap();
    assert!(visuals.errors.is_empty(), "{:?}", visuals.errors);
    assert!(visuals.warnings.is_empty(), "{:?}", visuals.warnings);
    // And the CLI says so.
    let (out, _) =
        pin_tablegen::clearance::validate_cli_output(&[sky_deck_bundle().display().to_string()])
            .unwrap();
    assert!(out.contains("clearance ok (0 warnings)"), "{out}");
}

/// REQ-CAB-006, REQ-CAB-008, REQ-CAB-005: the modern_standard cabinet with
/// nothing overridden, the derived pitch equal to `meta.pitch_deg`, the
/// playfield size of the body style, and the table inside the cabinet.
#[test]
fn req_cab_006_modern_standard_cabinet() {
    let text = std::fs::read_to_string(sky_deck_bundle().join("cabinet.toml")).expect("in bundle");
    assert_eq!(
        text,
        std::fs::read_to_string(sky_deck_src().join("cabinet.toml")).unwrap()
    );
    let cab = CabinetManifest::from_toml_str(&text).unwrap();
    assert_eq!(cab.preset.as_deref(), Some("modern_standard"));
    let o = cab.overrides();
    assert!(
        o.body.is_none() && o.legs.is_none() && o.mount.is_none() && o.backbox.is_none(),
        "no overrides"
    );
    let geom = cab.resolve().unwrap();
    let att = playfield_attitude(&geom);
    let t = table();
    let pitch = t.meta.pitch_deg;
    assert!((att.pitch_deg() - 6.5).abs() < 0.05, "{}", att.pitch_deg());
    assert!((att.pitch_deg() - f64::from(pitch)).abs() < 0.05);
    assert!(att.roll_deg().abs() < 1e-9);
    let l = layout();
    assert_eq!((l.playfield.width, l.playfield.length), (514.0, 1070.0));
    let tallest = node_tops(|n| !n.starts_with("walls[0]"))
        .into_iter()
        .map(|(_, z)| z)
        .fold(0.0f32, f32::max);
    geom.validate(&TableEnvelope {
        playfield_width_mm: l.playfield.width,
        playfield_length_mm: l.playfield.length,
        glass_height_mm: glass_mm(),
        max_part_height_mm: tallest,
        pitch_deg: Some(pitch),
    })
    .unwrap();
}

/// SPEC A.5, Appendix F.3: the art theme (title, palette, motif), and
/// `build.sh` passes the same title and palette to `pin_assetgen`.
#[test]
fn table_has_a_theme() {
    let t = table();
    let theme = t.theme.clone().expect("[theme]");
    assert_eq!(theme.title.as_deref(), Some("Sky Deck"));
    let palette = theme.palette.clone().expect("theme.palette");
    assert!(!palette.is_empty());
    assert_eq!(theme.motif.as_deref(), Some("dots"));
    let build = std::fs::read_to_string(sky_deck_src().join("build.sh")).unwrap();
    assert!(build.contains("--title \"Sky Deck\""));
    assert!(build.contains(&format!("--palette \"{}\"", palette.join(","))));
    assert!(build.contains("\"$src/cabinet.toml\""));
}

/// REQ-VIS-006. Rolling guides and posts are 35 mm. Four screens
/// keep airborne balls out of the closed corners without touching the
/// glass. Only the outer wall reaches the glass.
#[test]
fn req_vis_006_real_wall_heights() {
    let l = layout();
    assert_eq!(l.playfield.wall_height, 35.0);
    let glass = glass_mm();
    let parts = node_tops(|n| {
        (n.starts_with("walls[") || n.starts_with("posts["))
            && !n.contains('#')
            && !n.starts_with("visual:")
    });
    assert_eq!(parts.len(), l.walls.len() + l.posts.len(), "{parts:?}");
    for (name, top) in &parts {
        if name == "walls[0]" {
            assert!((top - glass).abs() < 0.01, "outer wall to the glass: {top}");
        } else if matches!(
            name.as_str(),
            "walls[1]" | "walls[2]" | "walls[14]" | "walls[15]" | "walls[20]"
        ) {
            assert!((*top - 100.).abs() < 0.01, "{name}: {top} mm");
            assert!(glass > *top && glass - top < D, "{name}: top clearance");
        } else {
            assert!(
                *top >= 1.2 * D - 0.01 && *top <= 35.01,
                "{name}: {top} mm (35 mm style height)"
            );
        }
    }
    // Drawn as tall as collided.
    for (name, top) in node_tops(|n| n.starts_with("visual:walls[")) {
        let collider = parts
            .iter()
            .find(|(n, _)| format!("visual:{n}") == name)
            .unwrap_or_else(|| panic!("{name}"));
        assert!(
            (top - collider.1).abs() < 0.5,
            "{name}: {top} vs {}",
            collider.1
        );
    }
    // The glass clears every node (colliders and visuals).
    let highest = node_tops(|_| true)
        .into_iter()
        .map(|(_, z)| z)
        .fold(0.0f32, f32::max);
    assert!(
        highest <= glass + 0.01,
        "tallest {highest} mm, glass {glass}"
    );
    eprintln!("glass {glass} mm, tallest part {highest:.1} mm");
}

#[test]
fn f1_flippers_lanes_and_entrances() {
    let t = table();
    let l = layout();
    let lower: Vec<_> = t
        .flippers
        .iter()
        .filter(|f| f.id == "lower_left" || f.id == "lower_right")
        .collect();
    assert_eq!(lower.len(), 2);
    assert_eq!(l.posts.len(), 3, "two lane posts and a centre post");
    let centre = &l.posts[2];
    assert!(centre.rubber);
    let distance = |p: [f32; 2], wall: usize| {
        l.walls[wall]
            .points
            .windows(2)
            .map(|seg| {
                let [a, b] = seg[0];
                let [x, y] = [p[0] - a, p[1] - b];
                let [dx, dy] = [seg[1][0] - a, seg[1][1] - b];
                let t = ((x * dx + y * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
                (x - t * dx).hypot(y - t * dy)
            })
            .fold(f32::INFINITY, f32::min)
    };
    for f in &lower {
        let FlipperShapeDef::StraightCapsule {
            length,
            base_radius,
            tip_radius,
        } = f.shape
        else {
            panic!("{} must be a straight bat", f.id);
        };
        assert_eq!(length, 76.0);
        // The entire swept bat fits within this radius around its pivot.
        let [x, y, _] = f.base_position;
        let floor = if f.id == "lower_left" { 8 } else { 9 };
        let drain = distance([x, y], floor) - base_radius;
        assert!(drain >= D + 1.0, "{} outlane floor {drain}", f.id);
        let gap = (x - centre.position[0]).hypot(y - centre.position[1])
            - length
            - tip_radius
            - centre.radius;
        assert!(gap >= D + 1.0, "{} centre drain {gap}", f.id);
    }
    // Minimum distance to the angled guard, not just to its endpoint.
    for (divider, guard, sling) in [(5, 7, 10), (6, 17, 19)] {
        let gap = distance(l.walls[divider].points[1], guard);
        assert!(gap >= D + 1.0, "guard {guard} outlane opening {gap}");
        for &point in &l.walls[sling].points {
            let gap = distance(point, divider);
            assert!(gap >= D + 1.0, "sling {sling} inlane {gap}");
        }
    }
    // Outlane: post to the outer wall (left x 0, right the shooter wall x
    // 470); inlane: post to the sling (its guard on the left, its back on
    // the right): both take the ball.
    let (lp, rp) = (&l.posts[0], &l.posts[1]);
    assert!(lp.position[0] - lp.radius >= D + 1.0, "left outlane");
    assert!(
        470.0 - (rp.position[0] + rp.radius) >= D + 1.0,
        "right outlane"
    );
    // Follow the entire authored guard, including the tip that deflects
    // slow returns. The closest point can lie between its vertices.
    let gap = distance(lp.position, 10) - lp.radius;
    assert!(gap.is_finite() && gap >= D + 1.0, "left inlane mouth {gap}");
    // Entrances: the orbit lane, the ramp lane, the VUK mouth.
    assert!(l.lanes[0].width >= 40.0);
    assert!(l.ramps[0].entry_width >= 40.0);
    let corridor = l.walls[11].points[2][0] - l.walls[11].points[0][0];
    assert!(corridor >= 40.0);
}

/// Appendix F.1 item 5: every declared shot has an arrow insert with an
/// insert lamp, in front of the shot: on the line from a lower flipper's
/// pivot to the shot's entrance, within 40 mm of it and between 60 % and
/// 100 % of the way.
#[test]
fn f1_arrow_insert_in_front_of_every_shot() {
    let t = table();
    let l = layout();
    let entrances = [
        ("loop", "arrow_loop", [85.0, 615.0]),
        ("ramp", "bridge_lamp", [175.0, 515.0]),
        ("deck", "arrow_vuk", [257.0, 640.0]),
    ];
    let shots: Vec<&str> = t.shots.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(shots.len(), entrances.len());
    let pivots = ["lower_left", "lower_right"].map(|id| {
        t.flippers
            .iter()
            .find(|f| f.id == id)
            .unwrap()
            .base_position
    });
    for (shot, lamp, e) in entrances {
        assert!(shots.contains(&shot), "{shot}");
        let ins = l.inserts.iter().find(|i| i.lamp == lamp).expect(lamp);
        assert_eq!(format!("{:?}", ins.shape), "Arrow", "{lamp}");
        let def = t.lamps.iter().find(|x| x.id == lamp).expect(lamp);
        assert_eq!(format!("{:?}", def.kind), "Insert");
        let ok = pivots.iter().any(|f| {
            let (dx, dy) = (e[0] - f[0], e[1] - f[1]);
            let len = (dx * dx + dy * dy).sqrt();
            let (px, py) = (ins.position[0] - f[0], ins.position[1] - f[1]);
            let along = (px * dx + py * dy) / (len * len);
            let across = (dx * py - dy * px).abs() / len;
            (0.6..1.0).contains(&along) && across <= 40.0
        });
        assert!(ok, "{lamp} at {:?} is not in front of {shot}", ins.position);
    }
}

#[test]
fn bridge_blade_clears_the_built_scenery_for_its_whole_stroke() {
    use pin_app::orchestrator::{TableVisuals, validate_table};
    use pin_render::pbr::math::transform_point;
    use std::f32::consts::FRAC_1_SQRT_2;

    // Clip each triangle to the swept box. Checking vertices alone misses a
    // long rail straddling the slot. Coordinates are in the slide's frame.
    fn intersects(tri: [[f32; 3]; 3]) -> bool {
        let bounds = [(-6.8, 42.8), (-14.8, 14.8), (77.2, 90.8)];
        for (i, &(lo, hi)) in bounds.iter().enumerate() {
            if tri.iter().all(|p| p[i] < lo) || tri.iter().all(|p| p[i] > hi) {
                return false;
            }
        }
        let mut polygon = tri.to_vec();
        for (i, &(lo, hi)) in bounds.iter().enumerate() {
            for (sign, end) in [(1., lo), (-1., hi)] {
                let mut prev = *polygon.last().unwrap();
                let mut clipped = Vec::new();
                for p in polygon {
                    let a = sign * (prev[i] - end);
                    let b = sign * (p[i] - end);
                    if (a >= 0.) != (b >= 0.) {
                        let t = a / (a - b);
                        clipped.push([0, 1, 2].map(|k| prev[k] + t * (p[k] - prev[k])));
                    }
                    if b >= 0. {
                        clipped.push(p);
                    }
                    prev = p;
                }
                if clipped.is_empty() {
                    return false;
                }
                polygon = clipped;
            }
        }
        true
    }

    // A 12 × 28 × 12 mm head centred at u=0 slides forward 36 mm.
    // Require at least 0.8 mm of clearance, including the bolts and
    // the rolled trim added by the renderer after loading the glTF.
    let scene = sky_deck_support::on_big_stack(|| {
        TableVisuals::of(&validate_table(sky_deck_bundle()).unwrap())
    });
    let mut moving = 0;
    for m in &scene.meshes {
        let local = |p| {
            let [x, y, z] = transform_point(&m.model, p).map(|q| q * 1000.);
            let (dx, dy) = (x - 137.3, y - 989.7);
            [(dx - dy) * FRAC_1_SQRT_2, (dx + dy) * FRAC_1_SQRT_2, z]
        };
        if m.name == "mech:bridge_blade.arm" {
            // At full extension at least 5 mm of shaft stays in the
            // sleeve, whose open end is at u=-8 mm.
            let rear = m
                .positions
                .iter()
                .map(|&p| local(p)[0])
                .fold(f32::INFINITY, f32::min);
            assert!((rear + 36. + 13.).abs() < 0.01, "shaft rear {rear}");
            moving += 1;
        } else if m.name == "mech:bridge_blade.rubber" {
            moving += 1;
        } else {
            for tri in m.indices.chunks_exact(3) {
                let p = [0, 1, 2].map(|i| local(m.positions[tri[i] as usize]));
                assert!(!intersects(p), "{} in blade sweep: {p:?}", m.name);
            }
        }
    }
    assert_eq!(moving, 2);
}

#[test]
fn req_cab_006_lcd_score_display() {
    use pin_core::schema::backglass::{BackglassManifest, ScoreDisplayMode};
    let source = std::fs::read_to_string(sky_deck_bundle().join("backglass.toml")).unwrap();
    let display = BackglassManifest::from_toml_str(&source)
        .unwrap()
        .score_display;
    assert_eq!(display.mode, ScoreDisplayMode::Lcd);
    let lcd = display.lcd.unwrap();
    assert_eq!((lcd.width, lcd.height), (1920, 1080));
}
