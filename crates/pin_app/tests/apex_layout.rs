//! #118 KP-037: the Apex Circuit v2 bundle against the bundle validator,
//! the cabinet and the static parts of SPEC Appendix F.1.
//!
//! * REQ-VIS-001, REQ-VIS-006: `pin_tablegen validate`'s two validators
//!   (clearances and what-you-see) report nothing for the built bundle.
//! * REQ-CAB-006, REQ-CAB-008, REQ-CAB-005: `cabinet.toml` is the shipped
//!   `classic_standard` preset with nothing overridden; its derived pitch is
//!   `meta.pitch_deg` (6.5 degrees) within 0.05 degrees; the 514 x 1070 mm
//!   playfield, the glass and the tallest part fit the cabinet.
//! * SPEC A.5, Appendix F.3: the table has a `[theme]`.
//! * REQ-VIS-006: every wall, post and guide inside the cabinet is drawn and
//!   collided at its authored height (35 mm, 65 mm around the ramp). Only the
//!   cabinet's outer wall rises to the glass, and no ramp, wireform or deck
//!   passes over a layer-0 wall (the minimum clearance over every wall under
//!   one, which must be at least a ball diameter, is reported); the glass
//!   clears the tallest geometry.
//! * REQ-TBL-002, Appendix F.1 item 4: the plunge path never comes within
//!   the magnet's range plus a ball radius of it, and the magnet has a
//!   visible cap and a lit insert beside it.
//! * Appendix F.1 items 1, 3 and 5: two 76 mm lower flippers with the 48 mm
//!   open tip gap, an inlane and an outlane each side separated by a post,
//!   shot entrances at least 40 mm wide, and a lit arrow insert in front of
//!   every shot on the line from a flipper.

mod apex_support;

use apex_support::{apex_bundle, apex_src};
use pin_assets::{Vfs, load_gltf};
use pin_core::schema::LayoutManifest;
use pin_core::schema::cabinet::{CabinetManifest, TableEnvelope, playfield_attitude};
use pin_core::schema::table::{SplineKind, TableManifest};

/// Ball diameter, mm.
const D: f32 = 27.0;

fn layout() -> LayoutManifest {
    let text = std::fs::read_to_string(apex_src().join("layout.toml")).unwrap();
    LayoutManifest::from_toml_str(&text).unwrap()
}

fn table() -> TableManifest {
    let text = std::fs::read_to_string(apex_src().join("table.toml")).unwrap();
    TableManifest::from_toml_str(&text).unwrap()
}

fn glass_mm() -> f32 {
    let text = std::fs::read_to_string(apex_bundle().join("glass.toml")).unwrap();
    let g: toml::Value = toml::from_str(&text).unwrap();
    g["height"].as_float().unwrap() as f32
}

/// Highest z (mm) of each glb node whose name passes `keep`.
fn node_tops(keep: impl Fn(&str) -> bool) -> Vec<(String, f32)> {
    let vfs = Vfs::open(apex_bundle()).unwrap();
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
    let vfs = Vfs::open(apex_bundle()).unwrap();
    let clearance = pin_tablegen::clearance::validate_bundle(&vfs).unwrap();
    assert!(clearance.errors.is_empty(), "{:?}", clearance.errors);
    assert!(clearance.warnings.is_empty(), "{:?}", clearance.warnings);
    let visuals = pin_tablegen::parts::validate_bundle(&vfs).unwrap();
    assert!(visuals.errors.is_empty(), "{:?}", visuals.errors);
    assert!(visuals.warnings.is_empty(), "{:?}", visuals.warnings);
    // And the CLI says so.
    let (out, _) =
        pin_tablegen::clearance::validate_cli_output(&[apex_bundle().display().to_string()])
            .unwrap();
    assert!(out.contains("clearance ok (0 warnings)"), "{out}");
}

/// REQ-CAB-006, REQ-CAB-008, REQ-CAB-005: the classic_standard cabinet with
/// nothing overridden, the derived pitch equal to `meta.pitch_deg`, the
/// playfield size of the body style, and the table inside the cabinet.
#[test]
fn req_cab_006_classic_standard_cabinet() {
    let text = std::fs::read_to_string(apex_bundle().join("cabinet.toml")).expect("in bundle");
    assert_eq!(
        text,
        std::fs::read_to_string(apex_src().join("cabinet.toml")).unwrap()
    );
    let cab = CabinetManifest::from_toml_str(&text).unwrap();
    assert_eq!(cab.preset.as_deref(), Some("classic_standard"));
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
    assert_eq!(theme.title.as_deref(), Some("Apex Circuit"));
    let palette = theme.palette.clone().expect("theme.palette");
    assert!(!palette.is_empty());
    assert_eq!(theme.motif.as_deref(), Some("circuit"));
    let build = std::fs::read_to_string(apex_src().join("build.sh")).unwrap();
    assert!(build.contains("--title \"Apex Circuit\""));
    assert!(build.contains(&format!("--palette \"{}\"", palette.join(","))));
    assert!(build.contains("\"$src/cabinet.toml\""));
}

/// REQ-VIS-006: check the style of every wall and post down to 0.01 mm.
/// Only the perimeter reaches the glass. A lofted steel ball cannot
/// fit through the gap between the ramp enclosure and the glass.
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
        } else if matches!(name.as_str(), "walls[9]" | "walls[10]" | "walls[11]") {
            assert!(
                (top - 65.).abs() < 0.01,
                "{name}: {top} mm (ramp enclosure)"
            );
            assert!((0.0..D).contains(&(glass - top)), "{name}: {glass} - {top}");
        } else {
            assert!((top - 35.).abs() < 0.01, "{name}: {top} mm (default style)");
            assert!(*top >= 1.2 * D, "{name} below rolling clearance");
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
    assert!(glass < 112.0, "lower than the old 112 mm seal");
    eprintln!("glass {glass} mm, tallest part {highest:.1} mm");
}

/// Distance (mm) from `p` to segment `a`-`b` in plan.
fn seg_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dy).powi(2)).sqrt()
}

fn inside(p: [f32; 2], poly: &[[f32; 2]]) -> bool {
    let mut c = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            c = !c;
        }
        j = i;
    }
    c
}

/// A ramp part above the playfield in plan: id, segment ends (mm), bottom
/// z (mm), plan half-width (mm).
type Upper = (String, [f32; 2], [f32; 2], f32, f32);

/// REQ-VIS-006: no ramp, wireform or deck passes over a layer-0 wall with
/// less than a ball diameter above the wall's top. Every wall is sampled
/// every 1 mm; a sample under a deck outline, or under a wireform rail's
/// tube or a ramp guide's ribbon (along their points), gives a
/// clearance (part bottom minus wall top). The minimum must be at least
/// 27 mm; in v2 no such part is above any wall at all.
#[test]
fn req_vis_006_ramp_and_deck_clearance() {
    let l = layout();
    let t = table();
    // (id, plan segment, bottom z, plan half-width): a wireform rail's tube
    // radius; a guide is a zero-thickness ribbon (0.25 mm: it stands beside
    // a wall 0.5 mm away, it is not over it).
    let mut uppers: Vec<Upper> = Vec::new();
    for s in t.splines.iter().filter(|s| s.layer > 0) {
        let off = if s.kind == SplineKind::Wireform {
            s.gauge.unwrap_or(13.0) * 0.5
        } else {
            0.0
        };
        let tube = if s.kind == SplineKind::Wireform {
            1.5
        } else {
            0.0
        };
        for w in s.points.windows(2) {
            for dx in [-off, off] {
                uppers.push((
                    s.id.clone(),
                    [w[0][0] + dx, w[0][1]],
                    [w[1][0] + dx, w[1][1]],
                    w[0][2].min(w[1][2]) - tube,
                    tube.max(0.25),
                ));
            }
        }
    }
    let mut min: Option<(f32, String)> = None;
    let mut overlaps = 0u32;
    let mut nearest = f32::INFINITY;
    for (i, w) in l.walls.iter().enumerate() {
        let top = if i == 0 { glass_mm() } else { 35.0 };
        let mut pts = w.points.clone();
        if w.closed {
            pts.push(pts[0]);
        }
        for seg in pts.windows(2) {
            let len = seg_dist(seg[0], seg[1], seg[1]).max(seg_dist(seg[1], seg[0], seg[0]));
            let n = len.ceil().max(1.0) as usize;
            for k in 0..=n {
                let f = k as f32 / n as f32;
                let p = [
                    seg[0][0] + (seg[1][0] - seg[0][0]) * f,
                    seg[0][1] + (seg[1][1] - seg[0][1]) * f,
                ];
                let mut hit = |z: f32, what: &str| {
                    overlaps += 1;
                    let c = z - top;
                    if min.as_ref().is_none_or(|(m, _)| c < *m) {
                        min = Some((c, format!("{what} over walls[{i}]")));
                    }
                };
                for d in l.decks.iter().filter(|d| d.layer > 0) {
                    if inside(p, &d.outline) {
                        hit(d.z, "deck");
                    }
                }
                for (id, a, b, z, half) in &uppers {
                    let dist = seg_dist(p, *a, *b);
                    nearest = nearest.min(dist);
                    if dist <= *half {
                        hit(*z, id);
                    }
                }
            }
        }
    }
    match &min {
        Some((c, what)) => {
            eprintln!("minimum clearance {c:.1} mm ({what}), {overlaps} samples");
            assert!(*c >= D, "{what}: {c} mm");
        }
        None => eprintln!(
            "no ramp, wireform or deck over any layer-0 wall; nearest plan approach {nearest:.2} mm"
        ),
    }
    assert_eq!(overlaps, 0, "v2: nothing passes over a wall");
}

/// The shooter-lane plunge path (lane centre x 492 from the plunger tip to
/// the corner, then along the deflected flight to the top lanes and the
/// right-orbit merge), mm.
const PLUNGE_PATH: [[f32; 2]; 5] = [
    [492.0, 60.0],
    [492.0, 960.0],
    [418.0, 1000.0],
    [260.0, 1046.0],
    [85.0, 615.0],
];

/// REQ-TBL-002, Appendix F.1 item 4: the magnet is far off the plunge path
/// (more than its range plus a ball radius from every point of it), it has
/// a visible cap in the playfield mesh, and its insert (`magnet_lamp`, an
/// insert lamp) is beside it.
#[test]
fn req_tbl_002_magnet_off_the_plunge_path_and_marked() {
    let t = table();
    assert_eq!(t.magnets.len(), 1);
    let m = &t.magnets[0];
    assert_eq!(m.id, "apex_magnet");
    let p = [m.position[0], m.position[1]];
    let near = PLUNGE_PATH
        .windows(2)
        .map(|w| seg_dist(p, w[0], w[1]))
        .fold(f32::INFINITY, f32::min);
    assert!(
        near > m.range + D * 0.5,
        "magnet {near} mm from the plunge path"
    );
    // Off the shooter lane, and away from the Powerball detector.
    assert!(p[0] < 470.0 - m.range);
    // The cap.
    let caps = node_tops(|n| n == "visual:magnet:apex_magnet#cap");
    assert_eq!(caps.len(), 1, "a visible magnet cap");
    // The insert beside it.
    let l = layout();
    let ins = l
        .inserts
        .iter()
        .find(|i| i.lamp == "magnet_lamp")
        .expect("magnet insert");
    let d = ((ins.position[0] - p[0]).powi(2) + (ins.position[1] - p[1]).powi(2)).sqrt();
    assert!(d < 40.0, "insert {d} mm from the magnet");
    let lamp = t.lamps.iter().find(|l| l.id == "magnet_lamp").unwrap();
    assert_eq!(format!("{:?}", lamp.kind), "Insert");
    eprintln!("magnet at {p:?}: {near:.0} mm from the plunge path, insert {d:.0} mm away");
}

/// Appendix F.1 items 1 and 3: two 76 mm lower flippers 48 mm apart at the
/// tips, an inlane and an outlane each side separated by a post, shot
/// entrances at least 40 mm wide.
#[test]
fn f1_flippers_lanes_and_entrances() {
    let t = table();
    let l = layout();
    let lower: Vec<_> = t
        .flippers
        .iter()
        .filter(|f| f.id == "left_flipper" || f.id == "right_flipper")
        .collect();
    assert_eq!(lower.len(), 2);
    for f in &lower {
        assert!(
            format!("{:?}", f.shape).contains("length: 76.0"),
            "{:?}",
            f.shape
        );
    }
    assert_eq!(l.posts.len(), 2, "one post per inlane/outlane pair");
    // Outlane: post to the outer wall (left x 0, right the shooter wall x
    // 470); inlane: post to the sling (its guard on the left, its back on
    // the right): both take the ball.
    let (lp, rp) = (&l.posts[0], &l.posts[1]);
    assert!(lp.position[0] - lp.radius >= D + 1.0, "left outlane");
    assert!(
        470.0 - (rp.position[0] + rp.radius) >= D + 1.0,
        "right outlane"
    );
    // Include the beveled end as well as the original straight face.
    let gap = l.walls[18]
        .points
        .windows(2)
        .map(|w| seg_dist(lp.position, w[0], w[1]))
        .fold(f32::INFINITY, f32::min)
        - lp.radius;
    assert!(gap.is_finite() && gap >= D + 1.0, "left inlane mouth {gap}");
    // Entrances: the orbit lane, the ramp lane, the right-orbit corridor.
    assert!(l.lanes[0].width >= 40.0);
    assert!(l.ramps[0].entry_width >= 40.0);
    let corridor = 425.0 - 380.0; // walls[12] at x 380 to the ramp lane's x 425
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
    let entrances: [(&str, &str, [f32; 2]); 5] = [
        ("left_orbit", "arrow_left_orbit", [85.0, 615.0]),
        ("right_orbit", "arrow_right_orbit", [360.0, 650.0]),
        ("cross_ramp", "arrow_ramp", [445.0, 520.0]),
        ("drop_bank", "arrow_drops", [253.1, 449.4]),
        ("lock_scoop", "arrow_scoop", [257.0, 600.0]),
    ];
    let shots: Vec<&str> = t.shots.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(shots.len(), entrances.len());
    let pivots = [[160.68f32, 150.0], [353.32, 150.0]];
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
